use crate::errors::AppError;
use crate::models::Shortlink;
use crate::repository::{RepoStats, ShortlinkRepository};
use async_trait::async_trait;
use sqlx::postgres::{PgPool, PgPoolOptions};

pub struct PostgresRepository {
    pool: PgPool,
}

impl PostgresRepository {
    pub async fn new(database_url: &str, max_connections: u32) -> Result<Self, AppError> {
        let pool = PgPoolOptions::new()
            .max_connections(max_connections)
            .connect(database_url)
            .await
            .map_err(|e| AppError::Storage(format!("connect: {e}")))?;

        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS shortlinks (
                code        TEXT PRIMARY KEY,
                url         TEXT NOT NULL,
                created_at  TIMESTAMPTZ NOT NULL DEFAULT NOW(),
                hits        BIGINT NOT NULL DEFAULT 0
            )
            "#,
        )
        .execute(&pool)
        .await
        .map_err(|e| AppError::Storage(format!("init schema: {e}")))?;

        Ok(Self { pool })
    }
}

#[async_trait]
impl ShortlinkRepository for PostgresRepository {
    async fn create(&self, link: Shortlink) -> Result<Shortlink, AppError> {
        let result = sqlx::query(
            r#"
            INSERT INTO shortlinks (code, url, created_at, hits)
            VALUES ($1, $2, $3, $4)
            ON CONFLICT (code) DO NOTHING
            "#,
        )
        .bind(&link.code)
        .bind(&link.url)
        .bind(link.created_at)
        .bind(link.hits)
        .execute(&self.pool)
        .await?;

        if result.rows_affected() == 0 {
            return Err(AppError::Conflict(format!("code '{}' exists", link.code)));
        }
        Ok(link)
    }

    async fn get(&self, code: &str) -> Result<Shortlink, AppError> {
        let row: Option<(String, String, chrono::DateTime<chrono::Utc>, i64)> =
            sqlx::query_as(r#"SELECT code, url, created_at, hits FROM shortlinks WHERE code = $1"#)
                .bind(code)
                .fetch_optional(&self.pool)
                .await?;

        match row {
            Some((code, url, created_at, hits)) => Ok(Shortlink {
                code,
                url,
                created_at,
                hits,
            }),
            None => Err(AppError::NotFound),
        }
    }

    async fn increment_hits(&self, code: &str) -> Result<(), AppError> {
        let res = sqlx::query(r#"UPDATE shortlinks SET hits = hits + 1 WHERE code = $1"#)
            .bind(code)
            .execute(&self.pool)
            .await?;
        if res.rows_affected() == 0 {
            return Err(AppError::NotFound);
        }
        Ok(())
    }

    async fn exists(&self, code: &str) -> Result<bool, AppError> {
        let row: Option<(i32,)> = sqlx::query_as(r#"SELECT 1 FROM shortlinks WHERE code = $1"#)
            .bind(code)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.is_some())
    }

    async fn stats(&self) -> Result<RepoStats, AppError> {
        let row: (i64, Option<i64>) = sqlx::query_as(
            r#"SELECT COUNT(*)::BIGINT, COALESCE(SUM(hits), 0)::BIGINT FROM shortlinks"#,
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(RepoStats {
            total_links: row.0,
            total_hits: row.1.unwrap_or(0),
        })
    }

    async fn top(&self, limit: usize) -> Result<Vec<Shortlink>, AppError> {
        let rows: Vec<(String, String, chrono::DateTime<chrono::Utc>, i64)> = sqlx::query_as(
            r#"SELECT code, url, created_at, hits FROM shortlinks ORDER BY hits DESC, code ASC LIMIT $1"#,
        )
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(code, url, created_at, hits)| Shortlink {
                code,
                url,
                created_at,
                hits,
            })
            .collect())
    }
}
