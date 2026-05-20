use serde::Deserialize;
use std::env;

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    pub http_host: String,
    pub http_port: u16,
    pub base_url: String,

    pub storage_driver: StorageDriver,
    pub snapshot_path: String,

    pub database_url: String,
    pub database_max_connections: u32,

    pub redis_url: String,

    pub rate_limit_capacity: u32,
    pub rate_limit_refill_per_second: f64,
    pub rate_limit_key_prefix: String,

    pub idempotency_driver: IdempotencyDriver,
    pub idempotency_ttl_seconds: u64,
    pub idempotency_key_prefix: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StorageDriver {
    Memory,
    Postgres,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IdempotencyDriver {
    None,
    Memory,
    Redis,
}

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        let _ = dotenvy::dotenv();

        let storage_driver = match env::var("STORAGE_DRIVER")
            .unwrap_or_else(|_| "memory".into())
            .to_lowercase()
            .as_str()
        {
            "memory" => StorageDriver::Memory,
            "postgres" | "postgresql" => StorageDriver::Postgres,
            other => anyhow::bail!("invalid STORAGE_DRIVER: {other}"),
        };

        let idempotency_driver = match env::var("IDEMPOTENCY_DRIVER")
            .unwrap_or_else(|_| "none".into())
            .to_lowercase()
            .as_str()
        {
            "none" | "off" | "" => IdempotencyDriver::None,
            "memory" => IdempotencyDriver::Memory,
            "redis" => IdempotencyDriver::Redis,
            other => anyhow::bail!("invalid IDEMPOTENCY_DRIVER: {other}"),
        };

        Ok(Self {
            http_host: env::var("HTTP_HOST").unwrap_or_else(|_| "0.0.0.0".into()),
            http_port: parse_env("HTTP_PORT", 8080)?,
            base_url: env::var("BASE_URL").unwrap_or_else(|_| "http://localhost:8080".into()),

            storage_driver,
            snapshot_path: env::var("SNAPSHOT_PATH")
                .unwrap_or_else(|_| "./data/snapshot.json".into()),

            database_url: env::var("DATABASE_URL").unwrap_or_default(),
            database_max_connections: parse_env("DATABASE_MAX_CONNECTIONS", 10)?,

            redis_url: env::var("REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:6379".into()),

            rate_limit_capacity: parse_env("RATE_LIMIT_CAPACITY", 20)?,
            rate_limit_refill_per_second: parse_env("RATE_LIMIT_REFILL_PER_SECOND", 5.0)?,
            rate_limit_key_prefix: env::var("RATE_LIMIT_KEY_PREFIX")
                .unwrap_or_else(|_| "rl:shortlink".into()),

            idempotency_driver,
            idempotency_ttl_seconds: parse_env("IDEMPOTENCY_TTL_SECONDS", 86_400u64)?,
            idempotency_key_prefix: env::var("IDEMPOTENCY_KEY_PREFIX")
                .unwrap_or_else(|_| "idem:shortlink".into()),
        })
    }
}

fn parse_env<T>(key: &str, default: T) -> anyhow::Result<T>
where
    T: std::str::FromStr,
    <T as std::str::FromStr>::Err: std::fmt::Display,
{
    match env::var(key) {
        Ok(v) => v
            .parse::<T>()
            .map_err(|e| anyhow::anyhow!("invalid {key}: {e}")),
        Err(_) => Ok(default),
    }
}
