use crate::errors::AppError;
use deadpool_redis::{Config as RedisCfg, Pool, Runtime};
use redis::Script;
use std::sync::Arc;

/// Token-bucket rate limiter backed by Redis.
///
/// State per key:
///   <prefix>:<id>:tokens     -> current token count (float)
///   <prefix>:<id>:ts         -> last refill timestamp (ms, integer)
///
/// Refill is computed lazily on each request as:
///   delta_tokens = (now_ms - last_ts_ms) / 1000 * refill_per_sec
///   tokens = min(capacity, tokens + delta_tokens)
/// If tokens >= 1: tokens -= 1, allow.
/// Else: deny, compute retry_after = ceil((1 - tokens) / refill_per_sec).
///
/// Whole step is atomic via a Lua script.
const TOKEN_BUCKET_LUA: &str = r#"
local tokens_key = KEYS[1]
local ts_key     = KEYS[2]
local capacity   = tonumber(ARGV[1])
local refill     = tonumber(ARGV[2])
local now_ms     = tonumber(ARGV[3])
local ttl_ms     = tonumber(ARGV[4])

local tokens = tonumber(redis.call('GET', tokens_key))
local last   = tonumber(redis.call('GET', ts_key))

if tokens == nil then
    tokens = capacity
end
if last == nil then
    last = now_ms
end

local elapsed = math.max(0, now_ms - last) / 1000.0
tokens = math.min(capacity, tokens + elapsed * refill)

local allowed = 0
local retry_after_ms = 0
if tokens >= 1.0 then
    tokens = tokens - 1.0
    allowed = 1
else
    local needed = 1.0 - tokens
    if refill > 0 then
        retry_after_ms = math.ceil((needed / refill) * 1000.0)
    else
        retry_after_ms = ttl_ms
    end
end

redis.call('SET', tokens_key, tostring(tokens), 'PX', ttl_ms)
redis.call('SET', ts_key, tostring(now_ms), 'PX', ttl_ms)

return { allowed, retry_after_ms, tostring(tokens) }
"#;

#[derive(Clone)]
pub struct TokenBucketLimiter {
    pool: Pool,
    capacity: u32,
    refill_per_second: f64,
    key_prefix: Arc<String>,
    script: Arc<Script>,
}

#[derive(Debug)]
pub struct LimitDecision {
    pub allowed: bool,
    pub retry_after_secs: u64,
    #[allow(dead_code)]
    pub remaining: f64,
}

impl TokenBucketLimiter {
    pub async fn new(
        redis_url: &str,
        capacity: u32,
        refill_per_second: f64,
        key_prefix: impl Into<String>,
    ) -> Result<Self, AppError> {
        let cfg = RedisCfg::from_url(redis_url);
        let pool = cfg
            .create_pool(Some(Runtime::Tokio1))
            .map_err(|e| AppError::Redis(format!("pool: {e}")))?;

        // sanity check
        let mut conn = pool.get().await?;
        let _: String = redis::cmd("PING").query_async(&mut conn).await?;

        Ok(Self {
            pool,
            capacity,
            refill_per_second,
            key_prefix: Arc::new(key_prefix.into()),
            script: Arc::new(Script::new(TOKEN_BUCKET_LUA)),
        })
    }

    pub fn redis_pool(&self) -> &Pool {
        &self.pool
    }

    #[allow(dead_code)]
    pub fn capacity(&self) -> u32 {
        self.capacity
    }

    pub async fn check(&self, identity: &str) -> Result<LimitDecision, AppError> {
        let tokens_key = format!("{}:{}:tokens", self.key_prefix, identity);
        let ts_key = format!("{}:{}:ts", self.key_prefix, identity);

        let now_ms = chrono::Utc::now().timestamp_millis();
        // ttl: enough time to refill the full bucket twice over, min 60s
        let refill = if self.refill_per_second > 0.0 {
            self.refill_per_second
        } else {
            1.0
        };
        let ttl_ms = ((self.capacity as f64 / refill) * 2.0 * 1000.0).max(60_000.0) as i64;

        let mut conn = self.pool.get().await?;
        let result: (i64, i64, String) = self
            .script
            .key(&tokens_key)
            .key(&ts_key)
            .arg(self.capacity as f64)
            .arg(self.refill_per_second)
            .arg(now_ms)
            .arg(ttl_ms)
            .invoke_async::<(i64, i64, String)>(&mut conn)
            .await?;

        let (allowed, retry_after_ms, tokens_str) = result;
        let remaining = tokens_str.parse::<f64>().unwrap_or(0.0);

        Ok(LimitDecision {
            allowed: allowed == 1,
            retry_after_secs: ((retry_after_ms + 999) / 1000).max(0) as u64,
            remaining,
        })
    }
}
