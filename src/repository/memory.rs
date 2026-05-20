use crate::errors::AppError;
use crate::models::Shortlink;
use crate::repository::{RepoStats, ShortlinkRepository};
use async_trait::async_trait;
use dashmap::DashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use tokio::fs;
use tracing::{info, warn};

#[derive(Debug)]
struct Entry {
    url: String,
    created_at: chrono::DateTime<chrono::Utc>,
    hits: AtomicI64,
}

impl Entry {
    fn snapshot(&self, code: &str) -> Shortlink {
        Shortlink {
            code: code.to_string(),
            url: self.url.clone(),
            created_at: self.created_at,
            hits: self.hits.load(Ordering::Relaxed),
        }
    }
}

pub struct MemoryRepository {
    inner: Arc<DashMap<String, Entry>>,
    snapshot_path: PathBuf,
}

impl MemoryRepository {
    pub async fn new(snapshot_path: impl Into<PathBuf>) -> Result<Self, AppError> {
        let snapshot_path = snapshot_path.into();
        let inner: Arc<DashMap<String, Entry>> = Arc::new(DashMap::new());

        if fs::try_exists(&snapshot_path).await.unwrap_or(false) {
            match fs::read(&snapshot_path).await {
                Ok(bytes) if !bytes.is_empty() => {
                    let items: Vec<Shortlink> = serde_json::from_slice(&bytes)?;
                    for item in items {
                        inner.insert(
                            item.code,
                            Entry {
                                url: item.url,
                                created_at: item.created_at,
                                hits: AtomicI64::new(item.hits),
                            },
                        );
                    }
                    info!(
                        "loaded {} shortlinks from snapshot {}",
                        inner.len(),
                        snapshot_path.display()
                    );
                }
                Ok(_) => {}
                Err(e) => warn!("failed to read snapshot: {e}"),
            }
        }

        Ok(Self {
            inner,
            snapshot_path,
        })
    }

    async fn flush(&self) -> Result<(), AppError> {
        let items: Vec<Shortlink> = self
            .inner
            .iter()
            .map(|kv| kv.value().snapshot(kv.key()))
            .collect();

        if let Some(parent) = self.snapshot_path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).await?;
            }
        }

        let bytes = serde_json::to_vec_pretty(&items)?;
        fs::write(&self.snapshot_path, bytes).await?;
        info!(
            "flushed {} shortlinks to {}",
            items.len(),
            self.snapshot_path.display()
        );
        Ok(())
    }
}

#[async_trait]
impl ShortlinkRepository for MemoryRepository {
    async fn create(&self, link: Shortlink) -> Result<Shortlink, AppError> {
        if self.inner.contains_key(&link.code) {
            return Err(AppError::Conflict(format!("code '{}' exists", link.code)));
        }
        self.inner.insert(
            link.code.clone(),
            Entry {
                url: link.url.clone(),
                created_at: link.created_at,
                hits: AtomicI64::new(link.hits),
            },
        );
        Ok(link)
    }

    async fn get(&self, code: &str) -> Result<Shortlink, AppError> {
        self.inner
            .get(code)
            .map(|e| e.snapshot(code))
            .ok_or(AppError::NotFound)
    }

    async fn increment_hits(&self, code: &str) -> Result<(), AppError> {
        match self.inner.get(code) {
            Some(entry) => {
                entry.hits.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }
            None => Err(AppError::NotFound),
        }
    }

    async fn exists(&self, code: &str) -> Result<bool, AppError> {
        Ok(self.inner.contains_key(code))
    }

    async fn stats(&self) -> Result<RepoStats, AppError> {
        let mut total_links: i64 = 0;
        let mut total_hits: i64 = 0;
        for kv in self.inner.iter() {
            total_links += 1;
            total_hits += kv.value().hits.load(Ordering::Relaxed);
        }
        Ok(RepoStats {
            total_links,
            total_hits,
        })
    }

    async fn top(&self, limit: usize) -> Result<Vec<Shortlink>, AppError> {
        let mut all: Vec<Shortlink> = self
            .inner
            .iter()
            .map(|kv| kv.value().snapshot(kv.key()))
            .collect();
        all.sort_by(|a, b| b.hits.cmp(&a.hits).then(a.code.cmp(&b.code)));
        all.truncate(limit);
        Ok(all)
    }

    async fn shutdown(&self) -> Result<(), AppError> {
        self.flush().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[tokio::test]
    async fn create_and_get_roundtrip() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("snap.json");
        let repo = MemoryRepository::new(&path).await.unwrap();

        let link = Shortlink::new("abc".into(), "https://example.com/".into());
        repo.create(link.clone()).await.unwrap();

        let got = repo.get("abc").await.unwrap();
        assert_eq!(got.url, "https://example.com/");
        assert_eq!(got.hits, 0);
    }

    #[tokio::test]
    async fn duplicate_create_conflicts() {
        let dir = tempdir().unwrap();
        let repo = MemoryRepository::new(dir.path().join("snap.json"))
            .await
            .unwrap();
        let link = Shortlink::new("dup".into(), "https://x.test/".into());
        repo.create(link.clone()).await.unwrap();
        let err = repo.create(link).await.unwrap_err();
        assert!(matches!(err, AppError::Conflict(_)));
    }

    #[tokio::test]
    async fn increment_hits_persists_via_snapshot() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("snap.json");

        {
            let repo = MemoryRepository::new(&path).await.unwrap();
            repo.create(Shortlink::new("k".into(), "https://a.test/".into()))
                .await
                .unwrap();
            repo.increment_hits("k").await.unwrap();
            repo.increment_hits("k").await.unwrap();
            repo.shutdown().await.unwrap();
        }

        let repo2 = MemoryRepository::new(&path).await.unwrap();
        let got = repo2.get("k").await.unwrap();
        assert_eq!(got.hits, 2);
    }

    #[tokio::test]
    async fn missing_returns_not_found() {
        let dir = tempdir().unwrap();
        let repo = MemoryRepository::new(dir.path().join("snap.json"))
            .await
            .unwrap();
        let err = repo.get("nope").await.unwrap_err();
        assert!(matches!(err, AppError::NotFound));
    }
}
