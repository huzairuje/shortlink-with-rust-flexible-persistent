CREATE TABLE IF NOT EXISTS shortlinks (
    code        TEXT PRIMARY KEY,
    url         TEXT NOT NULL,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    hits        BIGINT NOT NULL DEFAULT 0
);

CREATE INDEX IF NOT EXISTS idx_shortlinks_created_at ON shortlinks (created_at DESC);
