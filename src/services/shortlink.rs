use crate::errors::AppError;
use crate::models::Shortlink;
use crate::repository::{DynRepo, RepoStats};
use nanoid::nanoid;
use url::Url;

const CODE_ALPHABET: [char; 62] = [
    '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', 'A', 'B', 'C', 'D', 'E', 'F', 'G', 'H', 'I',
    'J', 'K', 'L', 'M', 'N', 'O', 'P', 'Q', 'R', 'S', 'T', 'U', 'V', 'W', 'X', 'Y', 'Z', 'a', 'b',
    'c', 'd', 'e', 'f', 'g', 'h', 'i', 'j', 'k', 'l', 'm', 'n', 'o', 'p', 'q', 'r', 's', 't', 'u',
    'v', 'w', 'x', 'y', 'z',
];
const CODE_LEN: usize = 7;
const MAX_CODE_LEN: usize = 32;
const MAX_GENERATE_ATTEMPTS: usize = 8;

#[derive(Clone)]
pub struct ShortlinkService {
    repo: DynRepo,
}

impl ShortlinkService {
    pub fn new(repo: DynRepo) -> Self {
        Self { repo }
    }

    pub async fn create(
        &self,
        raw_url: &str,
        custom_code: Option<&str>,
    ) -> Result<Shortlink, AppError> {
        let url = validate_url(raw_url)?;

        let code = match custom_code {
            Some(c) => {
                let c = c.trim();
                validate_custom_code(c)?;
                if self.repo.exists(c).await? {
                    return Err(AppError::Conflict(format!("code '{c}' already exists")));
                }
                c.to_string()
            }
            None => self.generate_unique_code().await?,
        };

        let link = Shortlink::new(code, url);
        self.repo.create(link).await
    }

    pub async fn resolve(&self, code: &str) -> Result<Shortlink, AppError> {
        let link = self.repo.get(code).await?;
        // best-effort hit increment
        if let Err(e) = self.repo.increment_hits(code).await {
            tracing::warn!("hit increment failed for {code}: {e}");
        }
        Ok(link)
    }

    #[allow(dead_code)]
    pub async fn get(&self, code: &str) -> Result<Shortlink, AppError> {
        self.repo.get(code).await
    }

    pub async fn stats(&self) -> Result<RepoStats, AppError> {
        self.repo.stats().await
    }

    pub async fn top(&self, limit: usize) -> Result<Vec<Shortlink>, AppError> {
        let limit = limit.clamp(1, 100);
        self.repo.top(limit).await
    }

    async fn generate_unique_code(&self) -> Result<String, AppError> {
        for _ in 0..MAX_GENERATE_ATTEMPTS {
            let candidate = nanoid!(CODE_LEN, &CODE_ALPHABET);
            if !self.repo.exists(&candidate).await? {
                return Ok(candidate);
            }
        }
        Err(AppError::Internal("failed to generate unique code".into()))
    }
}

fn validate_url(raw: &str) -> Result<String, AppError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::BadRequest("url is required".into()));
    }
    let parsed =
        Url::parse(trimmed).map_err(|e| AppError::BadRequest(format!("invalid url: {e}")))?;
    match parsed.scheme() {
        "http" | "https" => Ok(parsed.to_string()),
        s => Err(AppError::BadRequest(format!("unsupported scheme: {s}"))),
    }
}

fn validate_custom_code(code: &str) -> Result<(), AppError> {
    if code.is_empty() {
        return Err(AppError::BadRequest("code cannot be empty".into()));
    }
    if code.len() > MAX_CODE_LEN {
        return Err(AppError::BadRequest(format!(
            "code exceeds {MAX_CODE_LEN} chars"
        )));
    }
    if !code
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(AppError::BadRequest(
            "code may only contain letters, digits, '-' or '_'".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::memory::MemoryRepository;
    use std::sync::Arc;
    use tempfile::tempdir;

    async fn make_service() -> (ShortlinkService, tempfile::TempDir) {
        let dir = tempdir().unwrap();
        let repo = MemoryRepository::new(dir.path().join("snap.json"))
            .await
            .unwrap();
        (ShortlinkService::new(Arc::new(repo)), dir)
    }

    #[tokio::test]
    async fn create_with_random_code() {
        let (svc, _g) = make_service().await;
        let link = svc.create("https://example.com", None).await.unwrap();
        assert_eq!(link.code.len(), CODE_LEN);
        assert!(link.url.starts_with("https://example.com"));
    }

    #[tokio::test]
    async fn create_with_custom_code() {
        let (svc, _g) = make_service().await;
        let link = svc
            .create("https://example.com", Some("my_alias-1"))
            .await
            .unwrap();
        assert_eq!(link.code, "my_alias-1");
    }

    #[tokio::test]
    async fn rejects_invalid_url() {
        let (svc, _g) = make_service().await;
        let err = svc.create("ftp://nope", None).await.unwrap_err();
        assert!(matches!(err, AppError::BadRequest(_)));
    }

    #[tokio::test]
    async fn rejects_empty_url() {
        let (svc, _g) = make_service().await;
        let err = svc.create("   ", None).await.unwrap_err();
        assert!(matches!(err, AppError::BadRequest(_)));
    }

    #[tokio::test]
    async fn rejects_bad_custom_code() {
        let (svc, _g) = make_service().await;
        let err = svc
            .create("https://example.com", Some("bad code!"))
            .await
            .unwrap_err();
        assert!(matches!(err, AppError::BadRequest(_)));
    }

    #[tokio::test]
    async fn duplicate_custom_code_conflicts() {
        let (svc, _g) = make_service().await;
        svc.create("https://example.com", Some("same"))
            .await
            .unwrap();
        let err = svc
            .create("https://example.org", Some("same"))
            .await
            .unwrap_err();
        assert!(matches!(err, AppError::Conflict(_)));
    }

    #[tokio::test]
    async fn resolve_increments_hits() {
        let (svc, _g) = make_service().await;
        let link = svc
            .create("https://example.com", Some("hit"))
            .await
            .unwrap();
        for _ in 0..3 {
            svc.resolve(&link.code).await.unwrap();
        }
        let got = svc.get(&link.code).await.unwrap();
        assert_eq!(got.hits, 3);
    }

    #[tokio::test]
    async fn stats_aggregates_totals() {
        let (svc, _g) = make_service().await;
        svc.create("https://a.test", Some("a")).await.unwrap();
        svc.create("https://b.test", Some("b")).await.unwrap();
        svc.resolve("a").await.unwrap();
        svc.resolve("a").await.unwrap();
        svc.resolve("b").await.unwrap();

        let s = svc.stats().await.unwrap();
        assert_eq!(s.total_links, 2);
        assert_eq!(s.total_hits, 3);
    }

    #[tokio::test]
    async fn top_orders_by_hits_desc() {
        let (svc, _g) = make_service().await;
        svc.create("https://a.test", Some("a")).await.unwrap();
        svc.create("https://b.test", Some("b")).await.unwrap();
        svc.create("https://c.test", Some("c")).await.unwrap();
        for _ in 0..5 {
            svc.resolve("b").await.unwrap();
        }
        for _ in 0..2 {
            svc.resolve("a").await.unwrap();
        }

        let top = svc.top(10).await.unwrap();
        assert_eq!(top.len(), 3);
        assert_eq!(top[0].code, "b");
        assert_eq!(top[0].hits, 5);
        assert_eq!(top[1].code, "a");
        assert_eq!(top[1].hits, 2);
        assert_eq!(top[2].code, "c");
        assert_eq!(top[2].hits, 0);
    }

    #[tokio::test]
    async fn top_clamps_limit() {
        let (svc, _g) = make_service().await;
        for i in 0..5 {
            svc.create("https://x.test", Some(&format!("k{i}")))
                .await
                .unwrap();
        }
        // limit 0 clamps to 1
        let top = svc.top(0).await.unwrap();
        assert_eq!(top.len(), 1);
    }
}
