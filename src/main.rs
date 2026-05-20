mod config;
mod errors;
mod handlers;
mod middleware;
mod models;
mod repository;
mod services;

use crate::config::{Config, IdempotencyDriver, StorageDriver};
use crate::handlers::shortlink::{configure, AppState};
use crate::middleware::rate_limiter::TokenBucketLimiter;
use crate::repository::{memory::MemoryRepository, postgres::PostgresRepository, DynRepo};
use crate::services::idempotency::{
    memory::MemoryIdempotencyStore, redis::RedisIdempotencyStore, DynIdempotency, NoopStore,
};
use crate::services::shortlink::ShortlinkService;
use actix_web::{web, App, HttpServer};
use std::sync::Arc;
use tracing::info;
use tracing_subscriber::EnvFilter;

#[actix_web::main]
async fn main() -> anyhow::Result<()> {
    init_tracing();
    let cfg = Config::from_env()?;
    info!(?cfg.storage_driver, host = %cfg.http_host, port = cfg.http_port, "starting shortlink");

    let repo: DynRepo = match cfg.storage_driver {
        StorageDriver::Memory => {
            let r = MemoryRepository::new(&cfg.snapshot_path).await?;
            Arc::new(r)
        }
        StorageDriver::Postgres => {
            if cfg.database_url.is_empty() {
                anyhow::bail!("DATABASE_URL is required for postgres driver");
            }
            let r =
                PostgresRepository::new(&cfg.database_url, cfg.database_max_connections).await?;
            Arc::new(r)
        }
    };

    let limiter = TokenBucketLimiter::new(
        &cfg.redis_url,
        cfg.rate_limit_capacity,
        cfg.rate_limit_refill_per_second,
        cfg.rate_limit_key_prefix.clone(),
    )
    .await?;

    let idempotency: DynIdempotency = match cfg.idempotency_driver {
        IdempotencyDriver::None => Arc::new(NoopStore),
        IdempotencyDriver::Memory => {
            Arc::new(MemoryIdempotencyStore::new(cfg.idempotency_ttl_seconds))
        }
        IdempotencyDriver::Redis => Arc::new(RedisIdempotencyStore::new(
            limiter.redis_pool().clone(),
            cfg.idempotency_key_prefix.clone(),
            cfg.idempotency_ttl_seconds,
        )),
    };
    info!(driver = ?cfg.idempotency_driver, "idempotency store ready");

    let state = AppState {
        service: ShortlinkService::new(repo.clone()),
        limiter,
        idempotency,
        base_url: cfg.base_url.clone(),
    };

    let bind = (cfg.http_host.clone(), cfg.http_port);
    let server = HttpServer::new(move || {
        App::new()
            .app_data(web::Data::new(state.clone()))
            .app_data(web::JsonConfig::default().limit(64 * 1024))
            .configure(configure)
    })
    .bind(bind)?
    .shutdown_timeout(10)
    .run();

    let handle = server.handle();
    let server_task = tokio::spawn(server);

    wait_for_shutdown_signal().await;
    info!("shutdown signal received, stopping server gracefully");
    handle.stop(true).await;

    if let Err(e) = repo.shutdown().await {
        tracing::error!("repository shutdown failed: {e}");
    }

    match server_task.await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => Err(e.into()),
        Err(e) => Err(anyhow::anyhow!("server task join error: {e}")),
    }
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,shortlink=debug"));
    tracing_subscriber::fmt().with_env_filter(filter).init();
}

#[cfg(unix)]
async fn wait_for_shutdown_signal() {
    use tokio::signal::unix::{signal, SignalKind};
    let mut sigterm = signal(SignalKind::terminate()).expect("install SIGTERM handler");
    let mut sigint = signal(SignalKind::interrupt()).expect("install SIGINT handler");
    tokio::select! {
        _ = sigterm.recv() => {},
        _ = sigint.recv() => {},
    }
}

#[cfg(not(unix))]
async fn wait_for_shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}
