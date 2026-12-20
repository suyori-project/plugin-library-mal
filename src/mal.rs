//! MyAnimeList API v2 and OAuth 2.0 helpers.

use suyori_contracts::suyori::common::v1::WatchStatus;

pub(crate) mod api;
mod cursor;
mod oauth;
mod rate;
mod read;
mod status;
mod write;

pub use rate::{RATE_LIMIT_BUCKET_NAME, RateLimitSnapshot};

/// Provider name used in Suyori external IDs.
pub const MAL_PROVIDER: &str = "mal";
/// Upper bound on the upstream list size, used when rechecking the index.
pub const MAX_PAGE_SIZE: u32 = 1000;
/// Default size for full entries, which may also need individual comments.
pub const DEFAULT_PAGE_SIZE: u32 = 25;

/// Map MAL's `status` + `is_rewatching` flag into Suyori's canonical [`WatchStatus`].
///
/// When `is_rewatching == true`, always maps to `WATCH_STATUS_REWATCHING` regardless of whether
/// MAL reports the base status as `watching` or `completed`.
pub fn mal_status_to_watch_status(status: Option<&str>, is_rewatching: bool) -> WatchStatus {
    if is_rewatching {
        return WatchStatus::WATCH_STATUS_REWATCHING;
    }
    match status.unwrap_or_default().to_ascii_lowercase().as_str() {
        "watching" => WatchStatus::WATCH_STATUS_WATCHING,
        "on_hold" => WatchStatus::WATCH_STATUS_PAUSED,
        "completed" => WatchStatus::WATCH_STATUS_COMPLETED,
        "plan_to_watch" => WatchStatus::WATCH_STATUS_PLAN_TO_WATCH,
        "dropped" => WatchStatus::WATCH_STATUS_DROPPED,
        _ => WatchStatus::WATCH_STATUS_UNSPECIFIED,
    }
}

/// Map Suyori's canonical [`WatchStatus`] into MAL's `(status, is_rewatching)` pair.
pub fn watch_status_to_mal(status: WatchStatus) -> Option<(&'static str, bool)> {
    match status {
        WatchStatus::WATCH_STATUS_WATCHING => Some(("watching", false)),
        WatchStatus::WATCH_STATUS_REWATCHING => Some(("watching", true)),
        WatchStatus::WATCH_STATUS_PAUSED => Some(("on_hold", false)),
        WatchStatus::WATCH_STATUS_COMPLETED => Some(("completed", false)),
        WatchStatus::WATCH_STATUS_PLAN_TO_WATCH => Some(("plan_to_watch", false)),
        WatchStatus::WATCH_STATUS_DROPPED => Some(("dropped", false)),
        WatchStatus::WATCH_STATUS_UNSPECIFIED => None,
    }
}

/// Scale a MAL 1..=10 integer score into Suyori's normalized 0..=100 score (`0` maps to `None`).
pub fn mal_score_to_normalized(score: Option<u32>) -> Option<u32> {
    match score {
        Some(s) if (1..=10).contains(&s) => Some(s * 10),
        _ => None,
    }
}

/// Scale Suyori's normalized 0..=100 score into MAL's 0..=10 integer score (`0` clears the rating).
pub fn normalized_score_to_mal_score(score_normalized: u32) -> u32 {
    if score_normalized == 0 {
        return 0;
    }

    ((score_normalized.min(100) + 5) / 10).max(1)
}
