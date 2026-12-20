use reqwest::header::HeaderMap;
use std::time::{SystemTime, UNIX_EPOCH};
use suyori_contracts::buffa::MessageField;
use suyori_contracts::buffa_types::google::protobuf::Timestamp;
use suyori_contracts::connectrpc::ConnectError;
use suyori_contracts::suyori::plugin::v1::RateLimitBucket;
use tokio::{
    sync::{Mutex, RwLock, Semaphore, SemaphorePermit},
    time::{Duration, Instant, sleep_until},
};

// Shared across all pages and profiles in this plugin instance. Limit both
// request starts and outstanding lookups when list results omit comments.
pub(crate) struct DetailBudget {
    slots: Semaphore,
    next: Mutex<Option<Instant>>,
}

impl Default for DetailBudget {
    fn default() -> Self {
        Self {
            slots: Semaphore::new(3),
            next: Mutex::new(None),
        }
    }
}

impl DetailBudget {
    pub(super) async fn enter(&self) -> Result<SemaphorePermit<'_>, ConnectError> {
        let permit = self
            .slots
            .acquire()
            .await
            .map_err(|_| ConnectError::unavailable("MyAnimeList is shutting down"))?;
        let mut next = self.next.lock().await;
        if let Some(deadline) = *next {
            sleep_until(deadline).await;
        }
        *next = Some(Instant::now() + Duration::from_millis(250));
        Ok(permit)
    }
}

/// Rate-limit bucket identifier reported in `GetRateLimitStatus`.
pub const RATE_LIMIT_BUCKET_NAME: &str = "mal_api_v2";
/// Live MAL HTTP rate-limit snapshot parsed from response headers.
#[derive(Debug, Clone)]
pub struct RateLimitSnapshot {
    /// Request quota per window (`X-RateLimit-Limit`).
    pub limit: u32,
    /// Remaining requests in the current window (`X-RateLimit-Remaining`).
    pub remaining: u32,
    /// Optional reset timestamp (`X-RateLimit-Reset` or `Retry-After`).
    pub reset_at: Option<Timestamp>,
}

impl RateLimitSnapshot {
    /// Convert to Suyori's Protobuf [`RateLimitBucket`].
    pub fn to_proto(&self) -> RateLimitBucket {
        RateLimitBucket {
            bucket_name: RATE_LIMIT_BUCKET_NAME.to_owned(),
            limit: self.limit,
            remaining: self.remaining,
            reset_at: self
                .reset_at
                .clone()
                .map(MessageField::some)
                .unwrap_or_else(MessageField::none),
            ..Default::default()
        }
    }
}

pub(super) async fn record_rate_limit(
    response: &reqwest::Response,
    rate_limit: &RwLock<Option<RateLimitSnapshot>>,
) {
    let headers = response.headers();
    let throttled = response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS
        || (response.status() == reqwest::StatusCode::SERVICE_UNAVAILABLE
            && headers.contains_key("retry-after"));
    if let Some(snapshot) = snapshot(headers, throttled, SystemTime::now()) {
        *rate_limit.write().await = Some(snapshot);
    }
}

fn snapshot(headers: &HeaderMap, throttled: bool, now: SystemTime) -> Option<RateLimitSnapshot> {
    let limit = header_u32(headers, "x-ratelimit-limit");
    let remaining = header_u32(headers, "x-ratelimit-remaining");
    let mut reset = header_i64(headers, "x-ratelimit-reset");
    if throttled {
        let retry = headers
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|raw| {
                let deadline = if let Ok(seconds) = raw.trim().parse::<u64>() {
                    now.checked_add(std::time::Duration::from_secs(seconds))?
                } else {
                    httpdate::parse_http_date(raw).ok()?
                };
                i64::try_from(deadline.duration_since(UNIX_EPOCH).ok()?.as_secs()).ok()
            });
        reset = retry.or(reset);
    } else if limit.is_none() && remaining.is_none() && reset.is_none() {
        return None;
    }
    Some(RateLimitSnapshot {
        limit: limit.unwrap_or_default(),
        remaining: if throttled {
            0
        } else {
            remaining.unwrap_or_default()
        },
        reset_at: reset
            .filter(|s| (0..=253402300799).contains(s))
            .map(|seconds| Timestamp {
                seconds,
                ..Default::default()
            }),
    })
}
fn header_u32(headers: &reqwest::header::HeaderMap, name: &str) -> Option<u32> {
    headers.get(name)?.to_str().ok()?.trim().parse().ok()
}

fn header_i64(headers: &reqwest::header::HeaderMap, name: &str) -> Option<i64> {
    headers.get(name)?.to_str().ok()?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_only_headers_accept_seconds_and_dates() {
        let mut headers = HeaderMap::new();
        for (value, expected) in [("12", 12), ("Wed, 21 Oct 2015 07:28:00 GMT", 1445412480)] {
            headers.insert("retry-after", value.parse().expect("header"));
            let bucket = snapshot(&headers, true, UNIX_EPOCH).expect("429");
            assert_eq!(bucket.reset_at.map(|v| v.seconds), Some(expected));
            assert_eq!(bucket.remaining, 0);
        }
    }
}
