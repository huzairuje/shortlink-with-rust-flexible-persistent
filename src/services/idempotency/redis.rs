use crate::errors::AppError;
use crate::services::idempotency::{IdempotencyStore, Lookup};
use async_trait::async_trait;
use deadpool_redis::Pool;
use redis::AsyncCommands;
use std::sync::Arc;

/// Redis-backed idempotency store.
///
/// Layout per key:
///   <prefix>:<key>:hash    -> body_hash (string)
///   <prefix>:<key>:status  -> status code (string repr)
///   <prefix>:<key>:body    -> serialized response bytes
///
/// All three keys share the same TTL via `PX`.
pub struct RedisIdempotencyStore {
    pool: Pool,
    prefix: Arc<String>,
    ttl_ms: u64,
}

impl RedisIdempotencyStore {
    pub fn new(pool: Pool, prefix: impl Into<String>, ttl_seconds: u64) -> Self {
        Self {
            pool,
            prefix: Arc::new(prefix.into()),
            ttl_ms: ttl_seconds.max(1) * 1000,
        }
    }

    fn k(&self, key: &str, suffix: &str) -> String {
        format!("{}:{}:{}", self.prefix, key, suffix)
    }
}

#[async_trait]
impl IdempotencyStore for RedisIdempotencyStore {
    async fn lookup(&self, key: &str, body_hash: &str) -> Result<Lookup, AppError> {
        let mut conn = self.pool.get().await?;
        let hash_key = self.k(key, "hash");
        let stored_hash: Option<String> = conn.get(&hash_key).await?;

        let Some(stored) = stored_hash else {
            return Ok(Lookup::Miss);
        };

        if stored != body_hash {
            return Ok(Lookup::Mismatch);
        }

        let status_key = self.k(key, "status");
        let body_key = self.k(key, "body");
        let status: Option<u16> = conn.get(&status_key).await?;
        let body: Option<Vec<u8>> = conn.get(&body_key).await?;

        match (status, body) {
            (Some(status), Some(body)) => Ok(Lookup::Hit { status, body }),
            // Hash present but no payload yet: another request is mid-flight.
            // Treat as Miss so the second caller proceeds; the repository conflict
            // will surface if both ultimately try to insert the same custom code.
            _ => Ok(Lookup::Miss),
        }
    }

    async fn save(
        &self,
        key: &str,
        body_hash: &str,
        status: u16,
        body: Vec<u8>,
    ) -> Result<(), AppError> {
        let mut conn = self.pool.get().await?;
        let _: () = redis::pipe()
            .atomic()
            .cmd("SET")
            .arg(self.k(key, "hash"))
            .arg(body_hash)
            .arg("PX")
            .arg(self.ttl_ms)
            .ignore()
            .cmd("SET")
            .arg(self.k(key, "status"))
            .arg(status)
            .arg("PX")
            .arg(self.ttl_ms)
            .ignore()
            .cmd("SET")
            .arg(self.k(key, "body"))
            .arg(body)
            .arg("PX")
            .arg(self.ttl_ms)
            .ignore()
            .query_async(&mut conn)
            .await?;
        Ok(())
    }
}
