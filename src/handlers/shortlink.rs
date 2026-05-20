use crate::errors::AppError;
use crate::middleware::rate_limiter::TokenBucketLimiter;
use crate::services::idempotency::{hash_body, DynIdempotency, Lookup};
use crate::services::shortlink::ShortlinkService;
use actix_web::http::StatusCode;
use actix_web::{web, HttpRequest, HttpResponse, Responder};
use serde::{Deserialize, Serialize};

#[derive(Clone)]
pub struct AppState {
    pub service: ShortlinkService,
    pub limiter: TokenBucketLimiter,
    pub idempotency: DynIdempotency,
    pub base_url: String,
}

#[derive(Debug, Deserialize)]
pub struct CreateRequest {
    pub url: String,
    #[serde(default)]
    pub code: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct CreateResponse {
    pub code: String,
    pub url: String,
    pub short_url: String,
}

pub fn configure(cfg: &mut web::ServiceConfig) {
    cfg.service(
        web::scope("")
            .route("/health", web::get().to(health))
            .route("/shorten", web::post().to(create))
            .route("/stats", web::get().to(stats))
            .route("/stats/{code}", web::get().to(stats_for_code))
            .route("/{code}", web::get().to(redirect)),
    );
}

async fn health() -> impl Responder {
    HttpResponse::Ok().json(serde_json::json!({ "status": "ok" }))
}

async fn create(
    req: HttpRequest,
    state: web::Data<AppState>,
    body: web::Bytes,
) -> Result<HttpResponse, AppError> {
    enforce_rate_limit(&req, &state.limiter).await?;

    let idem_key = req
        .headers()
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let body_hash = hash_body(&body);

    if let Some(ref key) = idem_key {
        match state.idempotency.lookup(key, &body_hash).await? {
            Lookup::Hit { status, body } => {
                let status =
                    StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
                return Ok(HttpResponse::build(status)
                    .insert_header(("content-type", "application/json"))
                    .insert_header(("idempotent-replayed", "true"))
                    .body(body));
            }
            Lookup::Mismatch => {
                return Err(AppError::IdempotencyMismatch);
            }
            Lookup::Miss => {}
        }
    }

    let parsed: CreateRequest = serde_json::from_slice(&body)
        .map_err(|e| AppError::BadRequest(format!("invalid json: {e}")))?;

    let link = state
        .service
        .create(&parsed.url, parsed.code.as_deref())
        .await?;

    let short_url = format!("{}/{}", state.base_url.trim_end_matches('/'), link.code);
    let response = CreateResponse {
        code: link.code,
        url: link.url,
        short_url,
    };
    let response_bytes = serde_json::to_vec(&response)?;

    if let Some(key) = idem_key {
        state
            .idempotency
            .save(&key, &body_hash, 201, response_bytes.clone())
            .await?;
    }

    Ok(HttpResponse::Created()
        .insert_header(("content-type", "application/json"))
        .body(response_bytes))
}

async fn redirect(
    req: HttpRequest,
    state: web::Data<AppState>,
    path: web::Path<String>,
) -> Result<HttpResponse, AppError> {
    enforce_rate_limit(&req, &state.limiter).await?;

    let code = path.into_inner();
    let link = state.service.resolve(&code).await?;
    Ok(HttpResponse::Found()
        .insert_header(("Location", link.url))
        .finish())
}

#[derive(Debug, Deserialize)]
pub struct StatsQuery {
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Serialize)]
pub struct TopEntry {
    pub code: String,
    pub url: String,
    pub hits: i64,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Serialize)]
pub struct StatsResponse {
    pub total_links: i64,
    pub total_hits: i64,
    pub top: Vec<TopEntry>,
}

#[derive(Debug, Serialize)]
pub struct LinkStats {
    pub code: String,
    pub url: String,
    pub hits: i64,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub short_url: String,
}

async fn stats(
    req: HttpRequest,
    state: web::Data<AppState>,
    query: web::Query<StatsQuery>,
) -> Result<HttpResponse, AppError> {
    enforce_rate_limit(&req, &state.limiter).await?;

    let limit = query.limit.unwrap_or(10);
    let totals = state.service.stats().await?;
    let top_links = state.service.top(limit).await?;

    let resp = StatsResponse {
        total_links: totals.total_links,
        total_hits: totals.total_hits,
        top: top_links
            .into_iter()
            .map(|l| TopEntry {
                code: l.code,
                url: l.url,
                hits: l.hits,
                created_at: l.created_at,
            })
            .collect(),
    };
    Ok(HttpResponse::Ok().json(resp))
}

async fn stats_for_code(
    req: HttpRequest,
    state: web::Data<AppState>,
    path: web::Path<String>,
) -> Result<HttpResponse, AppError> {
    enforce_rate_limit(&req, &state.limiter).await?;

    let code = path.into_inner();
    let link = state.service.get(&code).await?;
    let short_url = format!("{}/{}", state.base_url.trim_end_matches('/'), link.code);
    Ok(HttpResponse::Ok().json(LinkStats {
        code: link.code,
        url: link.url,
        hits: link.hits,
        created_at: link.created_at,
        short_url,
    }))
}

async fn enforce_rate_limit(
    req: &HttpRequest,
    limiter: &TokenBucketLimiter,
) -> Result<(), AppError> {
    let identity = client_identity(req);
    let decision = limiter.check(&identity).await?;
    if !decision.allowed {
        return Err(AppError::RateLimited {
            retry_after_secs: decision.retry_after_secs.max(1),
        });
    }
    Ok(())
}

fn client_identity(req: &HttpRequest) -> String {
    if let Some(fwd) = req.headers().get("x-forwarded-for") {
        if let Ok(s) = fwd.to_str() {
            if let Some(first) = s.split(',').next() {
                let v = first.trim();
                if !v.is_empty() {
                    return v.to_string();
                }
            }
        }
    }
    if let Some(real) = req.headers().get("x-real-ip") {
        if let Ok(s) = real.to_str() {
            if !s.is_empty() {
                return s.to_string();
            }
        }
    }
    req.peer_addr()
        .map(|a| a.ip().to_string())
        .unwrap_or_else(|| "unknown".into())
}
