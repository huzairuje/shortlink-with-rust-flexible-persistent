# CLAUDE.md

Guidance for Claude Code (claude.ai/code) when working on this repo.

## Project

Actix Web shortlink service. Two storage backends behind one async trait, plus a Redis token-bucket rate limiter.

## Commands

```bash
# bring up infra (postgres + redis)
docker compose up -d
docker compose down

# run with default in-memory storage
cargo run

# run against postgres
STORAGE_DRIVER=postgres cargo run

# build / check / test
cargo check
cargo build --release
cargo test
cargo fmt
cargo clippy --all-targets -- -D warnings
```

Environment: copy `.env.example` to `.env`. Key vars: `STORAGE_DRIVER`, `SNAPSHOT_PATH`, `DATABASE_URL`, `REDIS_URL`, `RATE_LIMIT_CAPACITY`, `RATE_LIMIT_REFILL_PER_SECOND`.

## Architecture

```
src/
  main.rs              bootstrap + graceful shutdown (SIGINT/SIGTERM)
  config.rs            env-based config, StorageDriver enum
  errors.rs            AppError + ResponseError mapping
  models/              Shortlink struct
  repository/
    mod.rs             ShortlinkRepository async trait
    memory.rs          DashMap impl, JSON snapshot on shutdown / load on boot
    postgres.rs        sqlx impl, ensures table on startup
  services/shortlink.rs  business logic, code generation, URL validation
  middleware/rate_limiter.rs  Redis token-bucket via Lua script
  handlers/shortlink.rs  Actix routes + per-request limiter check
migrations/0001_init.sql  Postgres schema
```

Handlers depend on `ShortlinkService`, which depends on `DynRepo = Arc<dyn ShortlinkRepository>`. Swap drivers by changing `STORAGE_DRIVER` only. Handlers do not know which backend is active.

Endpoints:
- `POST /shorten` create (random or custom code), honors `Idempotency-Key` header
- `GET /{code}` 302 redirect + hit increment
- `GET /stats?limit=N` totals + top N (limit clamped to 1..=100, default 10)
- `GET /stats/{code}` per-link stats
- `GET /health` liveness

## Idempotency

`POST /shorten` checks for `Idempotency-Key`. Flow lives in `src/handlers/shortlink.rs::create`:

1. Hash the raw request body (sha256) to detect payload reuse.
2. `store.lookup(key, hash)`:
   - `Hit` replay cached response with `Idempotent-Replayed: true`.
   - `Mismatch` return `AppError::IdempotencyMismatch` (422).
   - `Miss` run service, then `store.save(key, hash, status, body)`.

Drivers in `src/services/idempotency/`:
- `NoopStore` always returns `Miss`. Used when `IDEMPOTENCY_DRIVER=none`.
- `MemoryIdempotencyStore` DashMap + 60s background sweeper for TTL eviction.
- `RedisIdempotencyStore` shares the limiter's `deadpool-redis` pool. Three keys per record (`:hash`, `:status`, `:body`) all set with the same `PX` TTL via a pipelined `MULTI`.

The driver is independent of `STORAGE_DRIVER` so any combination works.

## Rate limiter

Token bucket, per-IP, atomic in Redis. The Lua script in `src/middleware/rate_limiter.rs` reads `tokens` and `ts`, lazily refills `min(capacity, tokens + elapsed * refill)`, decrements on allow, and computes `retry_after_ms` on deny. Both keys are written with `PX` TTL so idle entries expire. Identity comes from `X-Forwarded-For`, then `X-Real-IP`, then peer address.

## In-memory persistence

`MemoryRepository::new` reads `SNAPSHOT_PATH` if it exists and rebuilds the map. `ShortlinkRepository::shutdown` flushes the map back to JSON. `main.rs` calls `repo.shutdown()` after the server stops accepting connections so writes drain first.

Hits are stored as `AtomicI64` so increments do not block the map.

## Conventions

- Errors flow as `Result<_, AppError>` from the trait through services and handlers. `AppError` implements `ResponseError`, so `?` in handlers maps to the right HTTP status.
- New endpoints: add a function in `handlers/shortlink.rs` and register it inside `configure`.
- New repository method: add to the trait in `repository/mod.rs`, then both `memory.rs` and `postgres.rs`.
- Validation lives in the service layer, not the handler.
- Use `tracing` macros for logs. Keep `RUST_LOG` honoring the env filter set in `init_tracing`.

## Adding a storage driver

1. Implement `ShortlinkRepository` (async trait) in a new module under `src/repository/`.
2. Add a variant to `StorageDriver` in `src/config.rs` and parse it in `Config::from_env`.
3. Wire it in the match block in `main.rs`.

## Notes

- Default short-code length is 7 (`CODE_LEN` in `services/shortlink.rs`); custom aliases allow `[A-Za-z0-9_-]{1,32}`.
- `BASE_URL` controls the `short_url` returned by `POST /shorten`.
- Postgres schema is also auto-created on startup, so the `migrations/` SQL is mainly for reference and seeding via docker entrypoint.
