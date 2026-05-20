# shortlink

Actix Web shortlink service with pluggable storage (in-memory or Postgres) and a Redis token-bucket rate limiter.

## Features

- `POST /shorten` create a shortlink (random nanoid 7-char or custom alias)
- `GET /{code}` 302 redirect, increments hit counter
- `GET /stats?limit=N` aggregate totals plus top N links by hits (default 10, max 100)
- `GET /stats/{code}` per-link stats (hits, created_at, short_url)
- `GET /health` liveness
- Optional request idempotency via `Idempotency-Key` header (memory or Redis backend)
- Storage drivers, switched via `STORAGE_DRIVER`:
  - `memory` DashMap-backed, snapshots to JSON on graceful shutdown, reloads on startup
  - `postgres` sqlx-backed
- Per-IP token-bucket rate limiter implemented in Redis via an atomic Lua script
- Graceful shutdown on SIGINT and SIGTERM

## Quick start

Bring up Postgres and Redis:

```bash
docker compose up -d
```

Copy env and run:

```bash
cp .env.example .env
cargo run
```

## API

Create with random code:

```bash
curl -X POST http://localhost:8080/shorten \
  -H 'content-type: application/json' \
  -d '{"url":"https://example.com"}'
```

Create with custom alias:

```bash
curl -X POST http://localhost:8080/shorten \
  -H 'content-type: application/json' \
  -d '{"url":"https://example.com","code":"my-link"}'
```

Resolve:

```bash
curl -i http://localhost:8080/my-link
```

Stats (aggregate + top N):

```bash
curl http://localhost:8080/stats?limit=5
```

Stats for one code:

```bash
curl http://localhost:8080/stats/my-link
```

## Rate limiter

Token bucket per client IP. Configure via env:

- `RATE_LIMIT_CAPACITY` bucket size (default `20`)
- `RATE_LIMIT_REFILL_PER_SECOND` tokens added per second (default `5`)
- `RATE_LIMIT_KEY_PREFIX` Redis key namespace (default `rl:shortlink`)

When exceeded the response is `429 Too Many Requests` with a `Retry-After` header.

## Idempotency

Clients can send `Idempotency-Key: <unique-string>` on `POST /shorten`. The first request runs normally and the response is cached. Retries with the same key replay the cached response (with `Idempotent-Replayed: true`). Reusing the same key with a different request body returns `422 Unprocessable Entity`.

Driver chosen via `IDEMPOTENCY_DRIVER`:

- `none` (default) feature off
- `memory` DashMap with TTL eviction, single-process only, lost on restart
- `redis` reuses the rate-limiter pool, survives restarts and works across replicas

Other knobs: `IDEMPOTENCY_TTL_SECONDS` (default `86400`), `IDEMPOTENCY_KEY_PREFIX` (default `idem:shortlink`).

Example:

```bash
curl -X POST http://localhost:8080/shorten \
  -H 'content-type: application/json' \
  -H 'idempotency-key: 8e3a-...-c1' \
  -d '{"url":"https://example.com"}'
```

## Switching storage

`STORAGE_DRIVER=memory` default. JSON snapshot path is `SNAPSHOT_PATH` (default `./data/snapshot.json`). The snapshot is loaded at startup and rewritten on shutdown.

`STORAGE_DRIVER=postgres` uses `DATABASE_URL`. Schema is created on startup; SQL also lives in `migrations/0001_init.sql`.

## License

MIT
