pub mod memory;
pub mod redis;

use crate::errors::AppError;
use async_trait::async_trait;
use sha2::{Digest, Sha256};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub enum Lookup {
    /// Same key + same body hash. Replay the cached response.
    Hit { status: u16, body: Vec<u8> },
    /// First time we've seen this key, caller should proceed and then call `save`.
    Miss,
    /// Same key, different body hash. Caller should return 422.
    Mismatch,
}

#[async_trait]
pub trait IdempotencyStore: Send + Sync + 'static {
    async fn lookup(&self, key: &str, body_hash: &str) -> Result<Lookup, AppError>;
    async fn save(
        &self,
        key: &str,
        body_hash: &str,
        status: u16,
        body: Vec<u8>,
    ) -> Result<(), AppError>;
}

pub type DynIdempotency = Arc<dyn IdempotencyStore>;

/// Hex-encoded sha256 of the request body.
pub fn hash_body(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

/// No-op store used when `IDEMPOTENCY_DRIVER=none`. Always returns `Miss`.
pub struct NoopStore;

#[async_trait]
impl IdempotencyStore for NoopStore {
    async fn lookup(&self, _key: &str, _body_hash: &str) -> Result<Lookup, AppError> {
        Ok(Lookup::Miss)
    }

    async fn save(
        &self,
        _key: &str,
        _body_hash: &str,
        _status: u16,
        _body: Vec<u8>,
    ) -> Result<(), AppError> {
        Ok(())
    }
}
