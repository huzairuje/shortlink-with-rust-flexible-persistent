use crate::errors::AppError;
use crate::services::idempotency::{IdempotencyStore, Lookup};
use async_trait::async_trait;
use dashmap::DashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::time;
use tracing::debug;

#[derive(Debug, Clone)]
struct Entry {
    body_hash: String,
    status: u16,
    body: Vec<u8>,
    expires_at: Instant,
}

pub struct MemoryIdempotencyStore {
    inner: Arc<DashMap<String, Entry>>,
    ttl: Duration,
}

impl MemoryIdempotencyStore {
    pub fn new(ttl_seconds: u64) -> Self {
        let store = Self {
            inner: Arc::new(DashMap::new()),
            ttl: Duration::from_secs(ttl_seconds.max(1)),
        };
        store.spawn_sweeper();
        store
    }

    fn spawn_sweeper(&self) {
        let inner = self.inner.clone();
        tokio::spawn(async move {
            let mut ticker = time::interval(Duration::from_secs(60));
            ticker.tick().await; // skip first immediate tick
            loop {
                ticker.tick().await;
                let now = Instant::now();
                let before = inner.len();
                inner.retain(|_, e| e.expires_at > now);
                let removed = before.saturating_sub(inner.len());
                if removed > 0 {
                    debug!("idempotency sweeper removed {removed} expired entries");
                }
            }
        });
    }
}

#[async_trait]
impl IdempotencyStore for MemoryIdempotencyStore {
    async fn lookup(&self, key: &str, body_hash: &str) -> Result<Lookup, AppError> {
        let now = Instant::now();
        match self.inner.get(key) {
            Some(entry) if entry.expires_at <= now => {
                drop(entry);
                self.inner.remove(key);
                Ok(Lookup::Miss)
            }
            Some(entry) => {
                if entry.body_hash == body_hash {
                    Ok(Lookup::Hit {
                        status: entry.status,
                        body: entry.body.clone(),
                    })
                } else {
                    Ok(Lookup::Mismatch)
                }
            }
            None => Ok(Lookup::Miss),
        }
    }

    async fn save(
        &self,
        key: &str,
        body_hash: &str,
        status: u16,
        body: Vec<u8>,
    ) -> Result<(), AppError> {
        self.inner.insert(
            key.to_string(),
            Entry {
                body_hash: body_hash.to_string(),
                status,
                body,
                expires_at: Instant::now() + self.ttl,
            },
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn miss_then_hit() {
        let store = MemoryIdempotencyStore::new(60);
        assert!(matches!(
            store.lookup("k1", "h1").await.unwrap(),
            Lookup::Miss
        ));
        store
            .save("k1", "h1", 201, b"{\"ok\":true}".to_vec())
            .await
            .unwrap();
        match store.lookup("k1", "h1").await.unwrap() {
            Lookup::Hit { status, body } => {
                assert_eq!(status, 201);
                assert_eq!(body, b"{\"ok\":true}");
            }
            other => panic!("expected Hit, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn mismatch_on_different_hash() {
        let store = MemoryIdempotencyStore::new(60);
        store.save("k", "hashA", 201, b"{}".to_vec()).await.unwrap();
        assert!(matches!(
            store.lookup("k", "hashB").await.unwrap(),
            Lookup::Mismatch
        ));
    }

    #[tokio::test]
    async fn lazy_eviction_on_lookup() {
        let store = MemoryIdempotencyStore::new(1);
        store
            .save("expiring", "h", 200, b"x".to_vec())
            .await
            .unwrap();
        // force expiry by overwriting with already-elapsed deadline
        store.inner.alter("expiring", |_, mut e| {
            e.expires_at = Instant::now() - Duration::from_secs(1);
            e
        });
        assert!(matches!(
            store.lookup("expiring", "h").await.unwrap(),
            Lookup::Miss
        ));
    }
}
