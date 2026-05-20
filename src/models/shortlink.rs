use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Shortlink {
    pub code: String,
    pub url: String,
    pub created_at: DateTime<Utc>,
    pub hits: i64,
}

impl Shortlink {
    pub fn new(code: String, url: String) -> Self {
        Self {
            code,
            url,
            created_at: Utc::now(),
            hits: 0,
        }
    }
}
