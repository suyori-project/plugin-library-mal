//! MyAnimeList API v2 & OAuth 2.0 PKCE protocol client for the `ANIME` domain.

use std::collections::hash_map::RandomState;
use std::fmt::Write as _;
use std::hash::{BuildHasher, Hasher};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use suyori_contracts::buffa::{EnumValue, MessageField};
use suyori_contracts::buffa_types::google::protobuf::Timestamp;
use suyori_contracts::suyori::common::v1::{ExternalId, MediaDomain, WatchStatus};
use suyori_contracts::suyori::plugin::v1::{RateLimitBucket, RemoteLibraryEntry};
use thiserror::Error;
use time::format_description::well_known::Rfc3339;
use time::{Date, Month, OffsetDateTime};
use tokio::sync::RwLock;
use url::{Url, form_urlencoded};

use crate::config::MalConfig;
use crate::service::PLUGIN_ID;

/// Rate-limit bucket identifier reported in `GetRateLimitStatus`.
pub const RATE_LIMIT_BUCKET_NAME: &str = "mal_api_v2";
/// Canonical provider namespace identifier used in `ExternalId.provider`.
pub const MAL_PROVIDER: &str = "mal";
/// Maximum page size accepted by MyAnimeList `/users/@me/animelist`.
pub const MAX_PAGE_SIZE: u32 = 1000;
/// Default page size when caller does not specify `page_size`.
pub const DEFAULT_PAGE_SIZE: u32 = 100;

/// Live MyAnimeList HTTP rate-limit snapshot parsed from response headers.
#[derive(Debug, Clone)]
pub struct RateLimitSnapshot {
    /// Request quota per window (`X-RateLimit-Limit`).
    pub limit: u32,
    /// Remaining requests in the current window (`X-RateLimit-Remaining`).
    pub remaining: u32,
    /// Optional window reset timestamp (`X-RateLimit-Reset` or `Retry-After`).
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

/// Errors raised while communicating with MyAnimeList v2 REST or OAuth endpoints.
#[derive(Debug, Error)]
pub enum MalError {
    /// Caller supplied invalid input.
    #[error("invalid MyAnimeList request parameter: {0}")]
    InvalidArgument(String),

    /// Missing or invalid authentication context.
    #[error("MyAnimeList authentication required or rejected: {0}")]
    Unauthenticated(String),

    /// Required plugin configuration is missing (e.g., `MAL_CLIENT_ID` or client secret).
    #[error("MyAnimeList plugin precondition not met: {0}")]
    FailedPrecondition(String),

    /// Upstream MyAnimeList rate limit exceeded (HTTP 429).
    #[error("MyAnimeList rate limit exceeded: {0}")]
    RateLimited(String),

    /// Upstream HTTP or JSON decoding error.
    #[error("MyAnimeList upstream error: {0}")]
    Upstream(String),
}

#[derive(Debug, Deserialize)]
struct MalAnimeListResponse {
    #[serde(default)]
    data: Vec<MalAnimeListItem>,
    #[serde(default)]
    paging: Option<MalPaging>,
}

#[derive(Debug, Deserialize)]
struct MalAnimeListItem {
    node: MalAnimeNode,
    #[serde(default)]
    list_status: Option<MalListStatus>,
}

#[derive(Debug, Deserialize)]
struct MalAnimeNode {
    id: i64,
}

#[derive(Debug, Default, Deserialize)]
struct MalListStatus {
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    score: Option<u32>,
    #[serde(default)]
    num_episodes_watched: Option<u32>,
    #[serde(default)]
    is_rewatching: Option<bool>,
    #[serde(default)]
    updated_at: Option<String>,
    #[serde(default)]
    start_date: Option<String>,
    #[serde(default)]
    finish_date: Option<String>,
    #[serde(default)]
    num_times_rewatched: Option<u32>,
    #[serde(default)]
    comments: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct MalPaging {
    #[serde(default)]
    next: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct MalUserResponse {
    #[serde(default)]
    id: Option<i64>,
    #[serde(default)]
    name: Option<String>,
}

/// MyAnimeList OAuth 2.0 token response payload.
#[derive(Debug, Deserialize)]
pub struct MalOAuthTokenResponse {
    /// Bearer access token issued by MyAnimeList.
    pub access_token: String,
    /// Optional refresh token for rotation.
    #[serde(default)]
    pub refresh_token: Option<String>,
    /// Token lifetime in seconds.
    #[serde(default)]
    pub expires_in: Option<u64>,
}

/// Probe MyAnimeList API v2 reachability for `PluginService::HealthCheck`.
pub async fn probe_health(
    client: &reqwest::Client,
    config: &MalConfig,
    rate_limit: &RwLock<Option<RateLimitSnapshot>>,
) -> Result<(), MalError> {
    let url = format!("{}/users/@me", config.api_base.trim_end_matches('/'));
    let mut req = client
        .get(&url)
        .header(reqwest::header::ACCEPT, "application/json");
    if let Some(client_id) = config
        .client_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        req = req.header("X-MAL-CLIENT-ID", client_id);
    }

    let response = req
        .send()
        .await
        .map_err(|err| MalError::Upstream(format!("MyAnimeList health probe failed: {err}")))?;

    record_rate_limit(response.headers(), rate_limit).await;

    let status = response.status();
    if status.is_success() || status.as_u16() == 401 || status.as_u16() == 403 {
        return Ok(());
    }
    if status.as_u16() == 429 {
        return Err(MalError::RateLimited(
            "MyAnimeList API returned HTTP 429 during health probe".into(),
        ));
    }
    Err(MalError::Upstream(format!(
        "MyAnimeList health probe returned HTTP {}",
        status.as_u16()
    )))
}

/// Fetch a page of the authenticated user's anime list via `GET /users/@me/animelist?fields=list_status`.
pub async fn fetch_anime_list(
    client: &reqwest::Client,
    config: &MalConfig,
    access_token: &str,
    offset: usize,
    limit: u32,
    rate_limit: &RwLock<Option<RateLimitSnapshot>>,
) -> Result<(Vec<RemoteLibraryEntry>, String, String), MalError> {
    let token = require_access_token(access_token)?;
    let clamped_limit = if limit == 0 {
        DEFAULT_PAGE_SIZE
    } else {
        limit.min(MAX_PAGE_SIZE)
    };

    let endpoint = format!(
        "{}/users/@me/animelist",
        config.api_base.trim_end_matches('/')
    );
    let mut parsed_url = Url::parse(&endpoint).map_err(|err| {
        MalError::FailedPrecondition(format!("invalid MyAnimeList API URL: {err}"))
    })?;
    {
        let mut pairs = parsed_url.query_pairs_mut();
        pairs.append_pair("fields", "list_status");
        pairs.append_pair("limit", &clamped_limit.to_string());
        pairs.append_pair("offset", &offset.to_string());
        pairs.append_pair("nsfw", "true");
    }

    let mut req = client
        .get(parsed_url)
        .header(reqwest::header::ACCEPT, "application/json")
        .bearer_auth(token);
    if let Some(client_id) = config
        .client_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        req = req.header("X-MAL-CLIENT-ID", client_id);
    }

    let response = req
        .send()
        .await
        .map_err(|err| MalError::Upstream(format!("MAL /users/@me/animelist failed: {err}")))?;

    record_rate_limit(response.headers(), rate_limit).await;
    check_http_status(response.status(), "/users/@me/animelist")?;

    let payload: MalAnimeListResponse = response
        .json()
        .await
        .map_err(|err| MalError::Upstream(format!("invalid JSON from MAL animelist: {err}")))?;

    let mut entries = Vec::with_capacity(payload.data.len());
    let mut watermark_candidates = Vec::new();
    for item in payload.data {
        let status = item.list_status.unwrap_or_default();
        if let Some(ts) = status.updated_at.as_deref() {
            watermark_candidates.push(ts.to_owned());
        }
        entries.push(map_list_status_to_proto(item.node.id, &status));
    }

    let has_next = payload
        .paging
        .and_then(|p| p.next)
        .is_some_and(|n| !n.trim().is_empty());
    let next_page_token = if has_next {
        offset.saturating_add(entries.len()).to_string()
    } else {
        String::new()
    };

    let watermark = latest_iso_timestamp(watermark_candidates.iter().map(String::as_str))
        .map(|(_, raw)| raw)
        .unwrap_or_default();

    Ok((entries, next_page_token, watermark))
}

/// Update or create a single anime list entry via `PUT /anime/{id}/my_list_status`.
pub async fn update_anime_list_status(
    client: &reqwest::Client,
    config: &MalConfig,
    access_token: &str,
    entry: &RemoteLibraryEntry,
    rate_limit: &RwLock<Option<RateLimitSnapshot>>,
) -> Result<RemoteLibraryEntry, MalError> {
    let token = require_access_token(access_token)?;

    let ext = entry.external_id.as_option().ok_or_else(|| {
        MalError::InvalidArgument("RemoteLibraryEntry.external_id is required".into())
    })?;
    if !matches!(
        ext.domain,
        EnumValue::Known(MediaDomain::MEDIA_DOMAIN_ANIME | MediaDomain::MEDIA_DOMAIN_UNSPECIFIED)
    ) {
        return Err(MalError::InvalidArgument(
            "library_mal only supports MEDIA_DOMAIN_ANIME".into(),
        ));
    }

    let anime_id = parse_mal_anime_id(ext)?;

    let encoded_body = {
        let mut serializer = form_urlencoded::Serializer::new(String::new());

        match entry.status {
            EnumValue::Known(WatchStatus::WATCH_STATUS_UNSPECIFIED) => {}
            EnumValue::Known(status) => {
                if let Some((mal_status, is_rewatching)) = watch_status_to_mal(status) {
                    serializer.append_pair("status", mal_status);
                    serializer.append_pair(
                        "is_rewatching",
                        if is_rewatching { "true" } else { "false" },
                    );
                }
            }
            EnumValue::Unknown(_) => {
                return Err(MalError::InvalidArgument(
                    "unknown WatchStatus variant".into(),
                ));
            }
        }

        serializer.append_pair("num_watched_episodes", &entry.progress_count.to_string());
        serializer.append_pair("num_times_rewatched", &entry.rewatch_count.to_string());

        if let Some(score_norm) = entry.score_normalized {
            let mal_score = normalized_score_to_mal_score(score_norm);
            serializer.append_pair("score", &mal_score.to_string());
        }
        if !entry.notes.is_empty() {
            serializer.append_pair("comments", &entry.notes);
        }
        if let Some(ts) = entry.started_at.as_option()
            && let Some(date_str) = timestamp_to_mal_date(ts)
        {
            serializer.append_pair("start_date", &date_str);
        }
        if let Some(ts) = entry.completed_at.as_option()
            && let Some(date_str) = timestamp_to_mal_date(ts)
        {
            serializer.append_pair("finish_date", &date_str);
        }

        serializer.finish()
    };
    let url = format!(
        "{}/anime/{anime_id}/my_list_status",
        config.api_base.trim_end_matches('/')
    );

    let mut req = client
        .put(&url)
        .header(reqwest::header::ACCEPT, "application/json")
        .header(
            reqwest::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .bearer_auth(token)
        .body(encoded_body);
    if let Some(client_id) = config
        .client_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        req = req.header("X-MAL-CLIENT-ID", client_id);
    }

    let response = req.send().await.map_err(|err| {
        MalError::Upstream(format!(
            "MAL PUT /anime/{anime_id}/my_list_status failed: {err}"
        ))
    })?;

    record_rate_limit(response.headers(), rate_limit).await;
    check_http_status(response.status(), "/anime/{id}/my_list_status")?;

    let updated: MalListStatus = response.json().await.map_err(|err| {
        MalError::Upstream(format!(
            "invalid JSON from MAL PUT /anime/{anime_id}/my_list_status: {err}"
        ))
    })?;

    Ok(map_list_status_to_proto(anime_id, &updated))
}

/// Remove a single anime entry via `DELETE /anime/{id}/my_list_status`.
///
/// Returns `Ok(true)` if deleted, `Ok(false)` if not found (HTTP 404).
pub async fn delete_anime_list_status(
    client: &reqwest::Client,
    config: &MalConfig,
    access_token: &str,
    external_id: &ExternalId,
    rate_limit: &RwLock<Option<RateLimitSnapshot>>,
) -> Result<bool, MalError> {
    let token = require_access_token(access_token)?;
    if !matches!(
        external_id.domain,
        EnumValue::Known(MediaDomain::MEDIA_DOMAIN_ANIME | MediaDomain::MEDIA_DOMAIN_UNSPECIFIED)
    ) {
        return Err(MalError::InvalidArgument(
            "library_mal only supports MEDIA_DOMAIN_ANIME".into(),
        ));
    }

    let anime_id = parse_mal_anime_id(external_id)?;
    let url = format!(
        "{}/anime/{anime_id}/my_list_status",
        config.api_base.trim_end_matches('/')
    );

    let mut req = client
        .delete(&url)
        .header(reqwest::header::ACCEPT, "application/json")
        .bearer_auth(token);
    if let Some(client_id) = config
        .client_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        req = req.header("X-MAL-CLIENT-ID", client_id);
    }

    let response = req.send().await.map_err(|err| {
        MalError::Upstream(format!(
            "MAL DELETE /anime/{anime_id}/my_list_status failed: {err}"
        ))
    })?;

    record_rate_limit(response.headers(), rate_limit).await;

    if response.status().as_u16() == 404 {
        return Ok(false);
    }
    check_http_status(response.status(), "/anime/{id}/my_list_status")?;
    Ok(true)
}

/// Generate a 64-character URL-safe PKCE verifier/challenge valid for MyAnimeList OAuth 2.0 `plain` mode.
pub fn generate_pkce_verifier() -> String {
    let mut out = String::with_capacity(64);
    for round in 0_u64..4_u64 {
        let state = RandomState::new();
        let mut hasher = state.build_hasher();
        hasher.write_u64(round);
        let _ = write!(&mut out, "{:016x}", hasher.finish());
    }
    out
}

/// Build a MyAnimeList OAuth 2.0 PKCE authorization URL.
pub fn build_oauth_authorize_url(
    config: &MalConfig,
    redirect_uri: &str,
    state: &str,
    code_challenge: &str,
) -> Result<String, MalError> {
    let client_id = require_client_id(config)?;
    if redirect_uri.trim().is_empty() {
        return Err(MalError::InvalidArgument(
            "redirect_uri must not be empty".into(),
        ));
    }

    let authorize_url = config.oauth_authorize_url();
    let mut url = Url::parse(&authorize_url).map_err(|err| {
        MalError::FailedPrecondition(format!("invalid oauth_authorize_url: {err}"))
    })?;
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("response_type", "code");
        pairs.append_pair("client_id", client_id);
        pairs.append_pair("redirect_uri", redirect_uri);
        pairs.append_pair("code_challenge", code_challenge);
        pairs.append_pair("code_challenge_method", "plain");
        if !state.trim().is_empty() {
            pairs.append_pair("state", state);
        }
    }
    Ok(url.into())
}

/// Exchange a MyAnimeList OAuth 2.0 authorization code for access and refresh tokens.
pub async fn exchange_oauth_code(
    client: &reqwest::Client,
    config: &MalConfig,
    code: &str,
    redirect_uri: &str,
    code_verifier: Option<&str>,
) -> Result<MalOAuthTokenResponse, MalError> {
    let client_id = require_client_id(config)?;
    let client_secret = config.client_secret.as_ref().ok_or_else(|| {
        MalError::FailedPrecondition(
            "MAL_CLIENT_SECRET_FILE must be configured for OAuth token exchange".into(),
        )
    })?;
    if code.trim().is_empty() {
        return Err(MalError::InvalidArgument("code must not be empty".into()));
    }
    if redirect_uri.trim().is_empty() {
        return Err(MalError::InvalidArgument(
            "redirect_uri must not be empty".into(),
        ));
    }

    let encoded_body = {
        let mut serializer = form_urlencoded::Serializer::new(String::new());
        serializer.append_pair("client_id", client_id);
        serializer.append_pair("client_secret", client_secret.expose());
        serializer.append_pair("grant_type", "authorization_code");
        serializer.append_pair("code", code);
        serializer.append_pair("redirect_uri", redirect_uri);
        if let Some(verifier) = code_verifier.map(str::trim).filter(|s| !s.is_empty()) {
            serializer.append_pair("code_verifier", verifier);
        }
        serializer.finish()
    };

    let token_url = config.oauth_token_url();
    let response = client
        .post(&token_url)
        .header(reqwest::header::ACCEPT, "application/json")
        .header(
            reqwest::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .body(encoded_body)
        .send()
        .await
        .map_err(|err| MalError::Upstream(format!("MAL OAuth token exchange failed: {err}")))?;

    decode_oauth_token_response(response).await
}

/// Rotate an expired MyAnimeList OAuth 2.0 access token using a refresh token.
pub async fn refresh_oauth_token(
    client: &reqwest::Client,
    config: &MalConfig,
    refresh_token: &str,
) -> Result<MalOAuthTokenResponse, MalError> {
    let client_id = require_client_id(config)?;
    let client_secret = config.client_secret.as_ref().ok_or_else(|| {
        MalError::FailedPrecondition(
            "MAL_CLIENT_SECRET_FILE must be configured for OAuth token refresh".into(),
        )
    })?;
    if refresh_token.trim().is_empty() {
        return Err(MalError::InvalidArgument(
            "refresh_token must not be empty".into(),
        ));
    }

    let encoded_body = {
        let mut serializer = form_urlencoded::Serializer::new(String::new());
        serializer.append_pair("client_id", client_id);
        serializer.append_pair("client_secret", client_secret.expose());
        serializer.append_pair("grant_type", "refresh_token");
        serializer.append_pair("refresh_token", refresh_token);
        serializer.finish()
    };

    let token_url = config.oauth_token_url();
    let response = client
        .post(&token_url)
        .header(reqwest::header::ACCEPT, "application/json")
        .header(
            reqwest::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .body(encoded_body)
        .send()
        .await
        .map_err(|err| MalError::Upstream(format!("MAL OAuth token refresh failed: {err}")))?;

    decode_oauth_token_response(response).await
}

/// Best-effort lookup of the MyAnimeList username via `GET /users/@me`.
pub async fn fetch_user_handle(
    client: &reqwest::Client,
    config: &MalConfig,
    access_token: &str,
    rate_limit: &RwLock<Option<RateLimitSnapshot>>,
) -> Option<String> {
    let url = format!("{}/users/@me", config.api_base.trim_end_matches('/'));
    let mut req = client
        .get(&url)
        .header(reqwest::header::ACCEPT, "application/json")
        .bearer_auth(access_token);
    if let Some(client_id) = config
        .client_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        req = req.header("X-MAL-CLIENT-ID", client_id);
    }

    let response = req.send().await.ok()?;
    record_rate_limit(response.headers(), rate_limit).await;
    if !response.status().is_success() {
        return None;
    }

    let user: MalUserResponse = response.json().await.ok()?;
    user.name
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .or_else(|| user.id.map(|id| id.to_string()))
}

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
    let clamped = score_normalized.min(100);
    let scaled = ((clamped as f32) / 10.0).round() as u32;
    scaled.clamp(1, 10)
}

/// Convert an optional `expires_in` delta in seconds into a UTC Protobuf `Timestamp`.
pub fn expires_at_from_delta(expires_in: Option<u64>) -> Option<Timestamp> {
    let delta = expires_in?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    Some(Timestamp {
        seconds: i64::try_from(now.saturating_add(delta)).unwrap_or(i64::MAX),
        nanos: 0,
        ..Default::default()
    })
}

fn map_list_status_to_proto(anime_id: i64, status: &MalListStatus) -> RemoteLibraryEntry {
    let watch_status = mal_status_to_watch_status(
        status.status.as_deref(),
        status.is_rewatching.unwrap_or(false),
    );
    let started_at = status
        .start_date
        .as_deref()
        .and_then(parse_mal_date)
        .map(MessageField::some)
        .unwrap_or_else(MessageField::none);
    let completed_at = status
        .finish_date
        .as_deref()
        .and_then(parse_mal_date)
        .map(MessageField::some)
        .unwrap_or_else(MessageField::none);
    let updated_at = status
        .updated_at
        .as_deref()
        .and_then(parse_iso_timestamp)
        .map(|dt| Timestamp {
            seconds: dt.unix_timestamp(),
            nanos: 0,
            ..Default::default()
        })
        .map(MessageField::some)
        .unwrap_or_else(MessageField::none);

    let id_str = anime_id.to_string();

    RemoteLibraryEntry {
        external_id: MessageField::some(ExternalId {
            provider: MAL_PROVIDER.to_owned(),
            domain: EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME),
            value: id_str.clone(),
            confidence: 1.0,
            source_plugin_id: PLUGIN_ID.to_owned(),
            ..Default::default()
        }),
        status: EnumValue::from(watch_status),
        progress_count: status.num_episodes_watched.unwrap_or(0),
        watched_episodes: Vec::new(),
        rewatch_count: status.num_times_rewatched.unwrap_or(0),
        score_normalized: mal_score_to_normalized(status.score),
        started_at,
        completed_at,
        updated_at,
        notes: status.comments.clone().unwrap_or_default(),
        is_private: false,
        custom_lists: Vec::new(),
        remote_entry_id: id_str,
        ..Default::default()
    }
}

fn parse_mal_anime_id(ext: &ExternalId) -> Result<i64, MalError> {
    let provider = ext.provider.trim().to_ascii_lowercase();
    if !matches!(provider.as_str(), "mal" | "mal_id" | "myanimelist" | "") {
        return Err(MalError::InvalidArgument(format!(
            "unsupported external_id provider `{}` for library_mal",
            ext.provider
        )));
    }
    let id = ext.value.trim().parse::<i64>().map_err(|_| {
        MalError::InvalidArgument(format!(
            "invalid MAL anime ID `{}`: expected positive integer",
            ext.value
        ))
    })?;
    if id <= 0 {
        return Err(MalError::InvalidArgument(format!(
            "invalid MAL anime ID `{id}`: must be positive"
        )));
    }
    Ok(id)
}

fn parse_mal_date(raw: &str) -> Option<Timestamp> {
    let parts: Vec<&str> = raw.trim().split('-').collect();
    let year: i32 = parts.first()?.parse().ok()?;
    let month_num: u8 = parts.get(1).and_then(|m| m.parse().ok()).unwrap_or(1);
    let day: u8 = parts.get(2).and_then(|d| d.parse().ok()).unwrap_or(1);
    let month = Month::try_from(month_num).ok()?;
    let date = Date::from_calendar_date(year, month, day).ok()?;
    let dt = date.midnight().assume_utc();
    Some(Timestamp {
        seconds: dt.unix_timestamp(),
        nanos: 0,
        ..Default::default()
    })
}

fn timestamp_to_mal_date(ts: &Timestamp) -> Option<String> {
    let dt = OffsetDateTime::from_unix_timestamp(ts.seconds).ok()?;
    Some(format!(
        "{:04}-{:02}-{:02}",
        dt.year(),
        u8::from(dt.month()),
        dt.day()
    ))
}

fn parse_iso_timestamp(raw: &str) -> Option<OffsetDateTime> {
    OffsetDateTime::parse(raw.trim(), &Rfc3339).ok()
}

fn latest_iso_timestamp<'a>(
    candidates: impl Iterator<Item = &'a str>,
) -> Option<(OffsetDateTime, String)> {
    let mut best: Option<(OffsetDateTime, String)> = None;
    for raw in candidates {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(dt) = parse_iso_timestamp(trimmed) {
            let replace = match &best {
                Some((best_dt, _)) => dt > *best_dt,
                None => true,
            };
            if replace {
                best = Some((dt, trimmed.to_owned()));
            }
        }
    }
    best
}

fn require_client_id(config: &MalConfig) -> Result<&str, MalError> {
    config
        .client_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            MalError::FailedPrecondition(
                "MAL_CLIENT_ID must be configured for MyAnimeList OAuth requests".into(),
            )
        })
}

fn require_access_token(token: &str) -> Result<&str, MalError> {
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return Err(MalError::Unauthenticated(
            "access_token is required for MyAnimeList sync RPCs".into(),
        ));
    }
    Ok(trimmed)
}

async fn decode_oauth_token_response(
    response: reqwest::Response,
) -> Result<MalOAuthTokenResponse, MalError> {
    let status = response.status();
    if status.as_u16() == 400 || status.as_u16() == 401 {
        return Err(MalError::Unauthenticated(format!(
            "MyAnimeList OAuth token request rejected (HTTP {})",
            status.as_u16()
        )));
    }
    if status.as_u16() == 429 {
        return Err(MalError::RateLimited(
            "MyAnimeList OAuth token endpoint rate limited".into(),
        ));
    }
    if !status.is_success() {
        return Err(MalError::Upstream(format!(
            "MyAnimeList OAuth token endpoint returned HTTP {}",
            status.as_u16()
        )));
    }

    response
        .json::<MalOAuthTokenResponse>()
        .await
        .map_err(|err| MalError::Upstream(format!("invalid MyAnimeList OAuth token JSON: {err}")))
}

fn check_http_status(status: reqwest::StatusCode, endpoint: &str) -> Result<(), MalError> {
    if status.is_success() {
        return Ok(());
    }
    match status.as_u16() {
        401 | 403 => Err(MalError::Unauthenticated(format!(
            "MyAnimeList {endpoint} rejected credentials (HTTP {})",
            status.as_u16()
        ))),
        429 => Err(MalError::RateLimited(format!(
            "MyAnimeList {endpoint} rate limited (HTTP 429)"
        ))),
        code => Err(MalError::Upstream(format!(
            "MyAnimeList {endpoint} returned HTTP {code}"
        ))),
    }
}

async fn record_rate_limit(
    headers: &reqwest::header::HeaderMap,
    rate_limit: &RwLock<Option<RateLimitSnapshot>>,
) {
    if let Some(snapshot) = parse_rate_limit_headers(headers) {
        *rate_limit.write().await = Some(snapshot);
    }
}

fn parse_rate_limit_headers(headers: &reqwest::header::HeaderMap) -> Option<RateLimitSnapshot> {
    let limit = header_u32(headers, "x-ratelimit-limit")?;
    let remaining = header_u32(headers, "x-ratelimit-remaining").unwrap_or(0);
    let reset_at = if let Some(epoch_secs) = header_i64(headers, "x-ratelimit-reset") {
        Some(Timestamp {
            seconds: epoch_secs,
            nanos: 0,
            ..Default::default()
        })
    } else if let Some(retry_after) = header_u64(headers, "retry-after") {
        expires_at_from_delta(Some(retry_after))
    } else {
        None
    };

    Some(RateLimitSnapshot {
        limit,
        remaining,
        reset_at,
    })
}

fn header_u32(headers: &reqwest::header::HeaderMap, name: &str) -> Option<u32> {
    headers.get(name)?.to_str().ok()?.trim().parse().ok()
}

fn header_u64(headers: &reqwest::header::HeaderMap, name: &str) -> Option<u64> {
    headers.get(name)?.to_str().ok()?.trim().parse().ok()
}

fn header_i64(headers: &reqwest::header::HeaderMap, name: &str) -> Option<i64> {
    headers.get(name)?.to_str().ok()?.trim().parse().ok()
}
