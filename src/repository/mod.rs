pub mod memory;
pub mod postgres;

use crate::errors::AppError;
use crate::models::Shortlink;
use async_trait::async_trait;
use serde::Serialize;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, Serialize)]
pub struct RepoStats {
    pub total_links: i64,
    pub total_hits: i64,
}

#[async_trait]
pub trait ShortlinkRepository: Send + Sync + 'static {
    async fn create(&self, link: Shortlink) -> Result<Shortlink, AppError>;
    async fn get(&self, code: &str) -> Result<Shortlink, AppError>;
    async fn increment_hits(&self, code: &str) -> Result<(), AppError>;
    async fn exists(&self, code: &str) -> Result<bool, AppError>;

    async fn stats(&self) -> Result<RepoStats, AppError>;
    async fn top(&self, limit: usize) -> Result<Vec<Shortlink>, AppError>;

    /// Hook called on graceful shutdown. Memory repo flushes to JSON; Postgres is a no-op.
    async fn shutdown(&self) -> Result<(), AppError> {
        Ok(())
    }
}

pub type DynRepo = Arc<dyn ShortlinkRepository>;
