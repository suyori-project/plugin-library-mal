//! Integration tests for `suyori-plugin-library-mal` against a loopback mock MyAnimeList v2 server.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router as AxumRouter};
use http::Uri;
use serde_json::{Value, json};
use suyori_contracts::buffa::{EnumValue, MessageField};
use suyori_contracts::connectrpc::client::{ClientConfig, ServiceTransport};
use suyori_contracts::connectrpc::{ConnectRpcService, ErrorCode, Protocol};
use suyori_contracts::suyori::common::v1::{ExternalId, MediaDomain, WatchStatus};
use suyori_contracts::suyori::plugin::v1::{
    DeleteRemoteEntriesRequest, ExchangeTrackerOAuthRequest, GetActivityWatermarkRequest,
    GetLibraryCapabilitiesRequest, GetRateLimitStatusRequest, LibraryPluginServiceClient,
    ListRemoteDeltaRequest, ListRemoteEntriesRequest, PluginServiceClient,
    RefreshTrackerOAuthRequest, RemoteLibraryEntry, StartTrackerOAuthRequest, TrackerAuthContext,
    UpsertRemoteEntriesRequest,
};
use suyori_plugin_library_mal::{MalConfig, build_router};
use suyori_plugin_sdk::conformance::assert_plugin_conformance;
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use url::{Url, form_urlencoded};

type PutUpdateLog = Arc<Mutex<Vec<(i64, HashMap<String, String>)>>>;

#[derive(Clone)]
struct MockMalState {
    expected_client_id: String,
    expected_client_secret: String,
    expected_token: String,
    refreshed_token: String,
    expected_pkce: Arc<Mutex<Option<String>>>,
    put_updates: PutUpdateLog,
    deleted_ids: Arc<Mutex<Vec<i64>>>,
    animelist_fields: Arc<Mutex<Vec<String>>>,
}

async fn spawn_mock_mal(
    expected_client_id: &str,
    expected_client_secret: &str,
    expected_token: &str,
    refreshed_token: &str,
) -> (String, MockMalState, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback mock MAL");
    let addr = listener.local_addr().expect("read local addr");
    let base_url = format!("http://{addr}");

    let state = MockMalState {
        expected_client_id: expected_client_id.to_owned(),
        expected_client_secret: expected_client_secret.to_owned(),
        expected_token: expected_token.to_owned(),
        refreshed_token: refreshed_token.to_owned(),
        expected_pkce: Arc::new(Mutex::new(None)),
        put_updates: Arc::new(Mutex::new(Vec::new())),
        deleted_ids: Arc::new(Mutex::new(Vec::new())),
        animelist_fields: Arc::new(Mutex::new(Vec::new())),
    };

    let app = AxumRouter::new()
        .route("/v2/users/@me", get(mock_users_me))
        .route("/v2/users/@me/animelist", get(mock_animelist))
        .route("/v2/anime/{id}/my_list_status", put(mock_put_list_status))
        .route(
            "/v2/anime/{id}/my_list_status",
            delete(mock_delete_list_status),
        )
        .route("/v1/oauth2/token", post(mock_oauth_token))
        .with_state(state.clone());

    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (base_url, state, handle)
}

fn rate_limit_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert("x-ratelimit-limit", HeaderValue::from_static("60"));
    headers.insert("x-ratelimit-remaining", HeaderValue::from_static("52"));
    headers.insert("x-ratelimit-reset", HeaderValue::from_static("1800002400"));
    headers
}

fn check_bearer(state: &MockMalState, headers: &HeaderMap) -> bool {
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    auth == format!("Bearer {}", state.expected_token)
        || auth == format!("Bearer {}", state.refreshed_token)
}

async fn mock_users_me(
    State(state): State<MockMalState>,
    headers: HeaderMap,
) -> (StatusCode, HeaderMap, Json<Value>) {
    let resp_headers = rate_limit_headers();
    if !check_bearer(&state, &headers) {
        return (
            StatusCode::UNAUTHORIZED,
            resp_headers,
            Json(json!({ "error": "invalid_token" })),
        );
    }
    (
        StatusCode::OK,
        resp_headers,
        Json(json!({
            "id": 123456,
            "name": "mal_tester"
        })),
    )
}

async fn mock_animelist(
    State(state): State<MockMalState>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> (StatusCode, HeaderMap, Json<Value>) {
    let resp_headers = rate_limit_headers();
    if !check_bearer(&state, &headers) {
        return (
            StatusCode::UNAUTHORIZED,
            resp_headers,
            Json(json!({ "error": "invalid_token" })),
        );
    }

    if let Some(fields) = query.get("fields") {
        state.animelist_fields.lock().await.push(fields.clone());
    }

    // Return all 6 canonical watch statuses including on_hold (PAUSED) and is_rewatching (REWATCHING).
    (
        StatusCode::OK,
        resp_headers,
        Json(json!({
            "data": [
                {
                    "node": { "id": 52991, "title": "Sousou no Frieren" },
                    "list_status": {
                        "status": "watching",
                        "score": 9,
                        "num_episodes_watched": 18,
                        "is_rewatching": false,
                        "updated_at": "2025-05-01T10:00:00+00:00",
                        "start_date": "2025-01-15",
                        "num_times_rewatched": 0,
                        "comments": "Brilliant pacing"
                    }
                },
                {
                    "node": { "id": 5114, "title": "Fullmetal Alchemist: Brotherhood" },
                    "list_status": {
                        "status": "completed",
                        "score": 10,
                        "num_episodes_watched": 24,
                        "is_rewatching": true,
                        "updated_at": "2025-05-05T12:00:00+00:00",
                        "start_date": "2023-01-01",
                        "finish_date": "2023-02-01",
                        "num_times_rewatched": 2,
                        "comments": "Third rewatch"
                    }
                },
                {
                    "node": { "id": 19, "title": "Monster" },
                    "list_status": {
                        "status": "on_hold",
                        "score": 8,
                        "num_episodes_watched": 30,
                        "is_rewatching": false,
                        "updated_at": "2025-04-20T09:00:00+00:00",
                        "num_times_rewatched": 0,
                        "comments": "Paused mid-arc"
                    }
                },
                {
                    "node": { "id": 9253, "title": "Steins;Gate" },
                    "list_status": {
                        "status": "completed",
                        "score": 10,
                        "num_episodes_watched": 24,
                        "is_rewatching": false,
                        "updated_at": "2025-03-10T08:00:00+00:00",
                        "finish_date": "2025-03-10",
                        "num_times_rewatched": 1,
                        "comments": ""
                    }
                },
                {
                    "node": { "id": 1, "title": "Cowboy Bebop" },
                    "list_status": {
                        "status": "plan_to_watch",
                        "score": 0,
                        "num_episodes_watched": 0,
                        "is_rewatching": false,
                        "updated_at": "2025-02-01T07:00:00+00:00",
                        "num_times_rewatched": 0
                    }
                },
                {
                    "node": { "id": 9999, "title": "Dropped Show" },
                    "list_status": {
                        "status": "dropped",
                        "score": 4,
                        "num_episodes_watched": 3,
                        "is_rewatching": false,
                        "updated_at": "2025-01-12T06:00:00+00:00",
                        "num_times_rewatched": 0,
                        "comments": "Not my style"
                    }
                }
            ],
            "paging": {}
        })),
    )
}

async fn mock_put_list_status(
    State(state): State<MockMalState>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    body: String,
) -> (StatusCode, HeaderMap, Json<Value>) {
    let resp_headers = rate_limit_headers();
    if !check_bearer(&state, &headers) {
        return (
            StatusCode::UNAUTHORIZED,
            resp_headers,
            Json(json!({ "error": "invalid_token" })),
        );
    }

    let form: HashMap<String, String> = form_urlencoded::parse(body.as_bytes())
        .into_owned()
        .collect();
    state.put_updates.lock().await.push((id, form.clone()));

    let status = form
        .get("status")
        .cloned()
        .unwrap_or_else(|| "watching".into());
    let is_rewatching = form.get("is_rewatching").map(String::as_str) == Some("true");
    let score = form
        .get("score")
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    let num_episodes_watched = form
        .get("num_watched_episodes")
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    let num_times_rewatched = form
        .get("num_times_rewatched")
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    let comments = form.get("comments").cloned().unwrap_or_default();

    (
        StatusCode::OK,
        resp_headers,
        Json(json!({
            "status": status,
            "score": score,
            "num_episodes_watched": num_episodes_watched,
            "is_rewatching": is_rewatching,
            "updated_at": "2025-05-06T12:00:00+00:00",
            "num_times_rewatched": num_times_rewatched,
            "comments": comments
        })),
    )
}

async fn mock_delete_list_status(
    State(state): State<MockMalState>,
    Path(id): Path<i64>,
    headers: HeaderMap,
) -> (StatusCode, HeaderMap) {
    let resp_headers = rate_limit_headers();
    if !check_bearer(&state, &headers) {
        return (StatusCode::UNAUTHORIZED, resp_headers);
    }

    if id == 404404 {
        return (StatusCode::NOT_FOUND, resp_headers);
    }

    state.deleted_ids.lock().await.push(id);
    (StatusCode::OK, resp_headers)
}

async fn mock_oauth_token(
    State(state): State<MockMalState>,
    body: String,
) -> (StatusCode, Json<Value>) {
    let form: HashMap<String, String> = form_urlencoded::parse(body.as_bytes())
        .into_owned()
        .collect();

    if form.get("client_id").map(String::as_str) != Some(state.expected_client_id.as_str())
        || form.get("client_secret").map(String::as_str)
            != Some(state.expected_client_secret.as_str())
    {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "invalid_client" })),
        );
    }

    match form.get("grant_type").map(String::as_str) {
        Some("authorization_code") => {
            let expected_pkce = state.expected_pkce.lock().await.clone();
            if form.get("code").map(String::as_str) != Some("mal-auth-code")
                || expected_pkce.as_deref() != form.get("code_verifier").map(String::as_str)
            {
                return (
                    StatusCode::UNAUTHORIZED,
                    Json(json!({ "error": "invalid_grant" })),
                );
            }
            (
                StatusCode::OK,
                Json(json!({
                    "token_type": "Bearer",
                    "expires_in": 2678400,
                    "access_token": state.expected_token,
                    "refresh_token": "mal-refresh-1"
                })),
            )
        }
        Some("refresh_token") => {
            if form.get("refresh_token").map(String::as_str) != Some("mal-refresh-1") {
                return (
                    StatusCode::UNAUTHORIZED,
                    Json(json!({ "error": "invalid_grant" })),
                );
            }
            (
                StatusCode::OK,
                Json(json!({
                    "token_type": "Bearer",
                    "expires_in": 2678400,
                    "access_token": state.refreshed_token,
                    "refresh_token": "mal-refresh-2"
                })),
            )
        }
        _ => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "unsupported_grant_type" })),
        ),
    }
}

fn write_temp_secret(name: &str, value: &str) -> (std::path::PathBuf, String) {
    let dir =
        std::env::temp_dir().join(format!("suyori-lib-mal-test-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let path = dir.join("secret");
    std::fs::write(&path, format!("{value}\n")).expect("write temp secret");
    let uri = format!("file://{}", path.display());
    (dir, uri)
}

#[tokio::test]
async fn plugin_conformance_passes_against_mock_mal() {
    let (base_url, _state, handle) =
        spawn_mock_mal("mal-cid", "mal-secret-val", "mal-token-1", "mal-token-2").await;
    let config = MalConfig::default()
        .with_api_base(format!("{base_url}/v2"))
        .with_oauth_base(format!("{base_url}/v1/oauth2"))
        .with_client_id("mal-cid");

    assert_plugin_conformance(build_router(config))
        .await
        .expect("plugin conformance must pass");

    handle.abort();
}

#[tokio::test]
async fn mal_all_six_statuses_pull_upsert_delete_and_oauth() {
    let (base_url, state, handle) =
        spawn_mock_mal("mal-cid", "mal-secret-val", "mal-token-1", "mal-token-2").await;
    let (dir, secret_uri) = write_temp_secret("oauth", "mal-secret-val");

    let config = MalConfig::default()
        .with_api_base(format!("{base_url}/v2"))
        .with_oauth_base(format!("{base_url}/v1/oauth2"))
        .with_client_id("mal-cid")
        .with_client_secret_file(&secret_uri)
        .expect("read mal oauth secret");

    // Verify SecretString redaction in Debug output.
    assert!(!format!("{config:?}").contains("mal-secret-val"));

    let router = build_router(config);
    let svc = ConnectRpcService::new(router);
    let base_uri: Uri = "http://localhost".parse().expect("valid synthetic URI");
    let client_cfg = ClientConfig::new(base_uri).with_protocol(Protocol::Connect);

    let lib_client =
        LibraryPluginServiceClient::new(ServiceTransport::new(svc.clone()), client_cfg.clone());
    let plugin_client = PluginServiceClient::new(ServiceTransport::new(svc), client_cfg);

    // 1. Capabilities: ANIME only, ALL 6 native statuses, rewatch_count + notes + oauth
    let caps = lib_client
        .get_library_capabilities(GetLibraryCapabilitiesRequest::default())
        .await
        .expect("capabilities")
        .into_view()
        .to_owned_message()
        .capabilities
        .into_option()
        .expect("capabilities present");
    assert_eq!(
        caps.supported_domains,
        vec![EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME)]
    );
    assert_eq!(caps.supported_statuses.len(), 6);
    for expected_status in [
        WatchStatus::WATCH_STATUS_WATCHING,
        WatchStatus::WATCH_STATUS_REWATCHING,
        WatchStatus::WATCH_STATUS_PAUSED,
        WatchStatus::WATCH_STATUS_COMPLETED,
        WatchStatus::WATCH_STATUS_PLAN_TO_WATCH,
        WatchStatus::WATCH_STATUS_DROPPED,
    ] {
        assert!(
            caps.supported_statuses
                .contains(&EnumValue::from(expected_status)),
            "missing status {expected_status:?}"
        );
    }
    assert!(caps.supports_pull);
    assert!(caps.supports_push);
    assert!(caps.supports_delete);
    assert!(caps.supports_rewatch_count);
    assert!(caps.supports_notes);
    assert!(caps.supports_oauth_linking);
    assert!(!caps.supports_activity_watermark);
    assert!(!caps.supports_delta_cursor);
    assert_eq!(caps.score_max, 10);
    assert!((caps.score_step - 1.0).abs() < f32::EPSILON);

    let auth = TrackerAuthContext {
        account_handle: "mal_tester".into(),
        access_token: "mal-token-1".into(),
        ..Default::default()
    };

    // 2. Pull all 6 statuses via /users/@me/animelist?fields=list_status
    let list_resp = lib_client
        .list_remote_entries(ListRemoteEntriesRequest {
            auth: MessageField::some(auth.clone()),
            domain: EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME),
            ..Default::default()
        })
        .await
        .expect("list animelist")
        .into_view()
        .to_owned_message();
    assert_eq!(list_resp.entries.len(), 6);
    assert_eq!(
        *state.animelist_fields.lock().await,
        vec!["list_status".to_owned()]
    );

    let by_id = |id: &str| {
        list_resp
            .entries
            .iter()
            .find(|e| e.external_id.as_option().is_some_and(|x| x.value == id))
            .expect("entry present")
    };

    assert_eq!(
        by_id("52991").status,
        EnumValue::from(WatchStatus::WATCH_STATUS_WATCHING)
    );
    assert_eq!(by_id("52991").score_normalized, Some(90));
    assert_eq!(by_id("52991").notes, "Brilliant pacing");
    assert!(by_id("52991").started_at.is_set());

    // is_rewatching=true -> REWATCHING
    assert_eq!(
        by_id("5114").status,
        EnumValue::from(WatchStatus::WATCH_STATUS_REWATCHING)
    );
    assert_eq!(by_id("5114").rewatch_count, 2);
    assert_eq!(by_id("5114").score_normalized, Some(100));
    assert_eq!(by_id("5114").notes, "Third rewatch");

    // on_hold -> PAUSED
    assert_eq!(
        by_id("19").status,
        EnumValue::from(WatchStatus::WATCH_STATUS_PAUSED)
    );
    assert_eq!(by_id("19").score_normalized, Some(80));
    assert_eq!(by_id("19").notes, "Paused mid-arc");

    assert_eq!(
        by_id("9253").status,
        EnumValue::from(WatchStatus::WATCH_STATUS_COMPLETED)
    );
    assert!(by_id("9253").completed_at.is_set());

    assert_eq!(
        by_id("1").status,
        EnumValue::from(WatchStatus::WATCH_STATUS_PLAN_TO_WATCH)
    );
    assert_eq!(by_id("1").score_normalized, None);

    assert_eq!(
        by_id("9999").status,
        EnumValue::from(WatchStatus::WATCH_STATUS_DROPPED)
    );
    assert_eq!(by_id("9999").score_normalized, Some(40));

    // Reject non-ANIME domain
    let bad_domain = lib_client
        .list_remote_entries(ListRemoteEntriesRequest {
            auth: MessageField::some(auth.clone()),
            domain: EnumValue::from(MediaDomain::MEDIA_DOMAIN_SHOW),
            ..Default::default()
        })
        .await
        .expect_err("SHOW domain must fail on MAL");
    assert_eq!(bad_domain.code, ErrorCode::InvalidArgument);

    // Watermark and Delta are unimplemented on MAL v2
    let wm_err = lib_client
        .get_activity_watermark(GetActivityWatermarkRequest {
            auth: MessageField::some(auth.clone()),
            domains: vec![EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME)],
            ..Default::default()
        })
        .await
        .expect_err("MAL watermark is unimplemented");
    assert_eq!(wm_err.code, ErrorCode::Unimplemented);

    let delta_err = lib_client
        .list_remote_delta(ListRemoteDeltaRequest {
            auth: MessageField::some(auth.clone()),
            domain: EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME),
            since_cursor: String::new(),
            ..Default::default()
        })
        .await
        .expect_err("MAL delta is unimplemented");
    assert_eq!(delta_err.code, ErrorCode::Unimplemented);

    // 3. UpsertRemoteEntries testing PAUSED -> on_hold and REWATCHING -> is_rewatching=true
    let upsert = lib_client
        .upsert_remote_entries(UpsertRemoteEntriesRequest {
            auth: MessageField::some(auth.clone()),
            entries: vec![
                RemoteLibraryEntry {
                    external_id: MessageField::some(ExternalId {
                        provider: "mal".into(),
                        domain: EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME),
                        value: "19".into(),
                        confidence: 1.0,
                        source_plugin_id: "library_mal".into(),
                        ..Default::default()
                    }),
                    status: EnumValue::from(WatchStatus::WATCH_STATUS_PAUSED),
                    progress_count: 35,
                    rewatch_count: 0,
                    score_normalized: Some(85),
                    notes: "Hold at ep 35".into(),
                    ..Default::default()
                },
                RemoteLibraryEntry {
                    external_id: MessageField::some(ExternalId {
                        provider: "mal".into(),
                        domain: EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME),
                        value: "5114".into(),
                        confidence: 1.0,
                        source_plugin_id: "library_mal".into(),
                        ..Default::default()
                    }),
                    status: EnumValue::from(WatchStatus::WATCH_STATUS_REWATCHING),
                    progress_count: 10,
                    rewatch_count: 3,
                    score_normalized: Some(100),
                    notes: "Rewatch #4".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        })
        .await
        .expect("upsert")
        .into_view()
        .to_owned_message();
    assert!(upsert.failed_external_ids.is_empty());
    assert_eq!(upsert.saved.len(), 2);
    assert_eq!(
        upsert.saved[0].status,
        EnumValue::from(WatchStatus::WATCH_STATUS_PAUSED)
    );
    assert_eq!(upsert.saved[0].score_normalized, Some(90));
    assert_eq!(
        upsert.saved[1].status,
        EnumValue::from(WatchStatus::WATCH_STATUS_REWATCHING)
    );
    assert_eq!(upsert.saved[1].rewatch_count, 3);

    let puts = state.put_updates.lock().await;
    assert_eq!(puts.len(), 2);
    assert_eq!(puts[0].0, 19);
    assert_eq!(puts[0].1.get("status").map(String::as_str), Some("on_hold"));
    assert_eq!(
        puts[0].1.get("is_rewatching").map(String::as_str),
        Some("false")
    );
    assert_eq!(puts[0].1.get("score").map(String::as_str), Some("9"));
    assert_eq!(
        puts[0].1.get("comments").map(String::as_str),
        Some("Hold at ep 35")
    );

    assert_eq!(puts[1].0, 5114);
    assert_eq!(
        puts[1].1.get("status").map(String::as_str),
        Some("watching")
    );
    assert_eq!(
        puts[1].1.get("is_rewatching").map(String::as_str),
        Some("true")
    );
    assert_eq!(
        puts[1].1.get("num_times_rewatched").map(String::as_str),
        Some("3")
    );
    drop(puts);

    // 4. DeleteRemoteEntries (200 deleted, 404 skipped cleanly)
    let del = lib_client
        .delete_remote_entries(DeleteRemoteEntriesRequest {
            auth: MessageField::some(auth),
            external_ids: vec![
                ExternalId {
                    provider: "mal".into(),
                    domain: EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME),
                    value: "9999".into(),
                    confidence: 1.0,
                    source_plugin_id: "library_mal".into(),
                    ..Default::default()
                },
                ExternalId {
                    provider: "mal".into(),
                    domain: EnumValue::from(MediaDomain::MEDIA_DOMAIN_ANIME),
                    value: "404404".into(),
                    confidence: 1.0,
                    source_plugin_id: "library_mal".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        })
        .await
        .expect("delete")
        .into_view()
        .to_owned_message();
    assert_eq!(del.deleted_external_ids, vec!["9999".to_owned()]);
    assert_eq!(*state.deleted_ids.lock().await, vec![9999]);

    // 5. OAuth2 PKCE Start, Exchange, and Refresh
    let start_oauth = lib_client
        .start_tracker_o_auth(StartTrackerOAuthRequest {
            redirect_uri: "https://suyori.example.invalid/oauth/mal".into(),
            state: "mal-state-1".into(),
            ..Default::default()
        })
        .await
        .expect("start oauth")
        .into_view()
        .to_owned_message();
    let parsed = Url::parse(&start_oauth.authorization_url).expect("valid url");
    let q: HashMap<String, String> = parsed.query_pairs().into_owned().collect();
    assert_eq!(q.get("client_id").map(String::as_str), Some("mal-cid"));
    assert_eq!(q.get("response_type").map(String::as_str), Some("code"));
    assert_eq!(q.get("state").map(String::as_str), Some("mal-state-1"));
    assert_eq!(
        q.get("code_challenge_method").map(String::as_str),
        Some("plain")
    );
    let challenge = q
        .get("code_challenge")
        .cloned()
        .expect("code_challenge present");
    assert!((43..=128).contains(&challenge.len()));
    *state.expected_pkce.lock().await = Some(challenge);

    let exchange = lib_client
        .exchange_tracker_o_auth(ExchangeTrackerOAuthRequest {
            code: "mal-auth-code".into(),
            redirect_uri: "https://suyori.example.invalid/oauth/mal".into(),
            ..Default::default()
        })
        .await
        .expect("exchange oauth")
        .into_view()
        .to_owned_message();
    let ex_auth = exchange.auth.into_option().expect("auth");
    assert_eq!(ex_auth.access_token, "mal-token-1");
    assert_eq!(ex_auth.refresh_token, "mal-refresh-1");
    assert_eq!(ex_auth.account_handle, "mal_tester");
    assert!(ex_auth.expires_at.is_set());

    let refresh = lib_client
        .refresh_tracker_o_auth(RefreshTrackerOAuthRequest {
            refresh_token: "mal-refresh-1".into(),
            ..Default::default()
        })
        .await
        .expect("refresh oauth")
        .into_view()
        .to_owned_message();
    let ref_auth = refresh.auth.into_option().expect("refreshed auth");
    assert_eq!(ref_auth.access_token, "mal-token-2");
    assert_eq!(ref_auth.refresh_token, "mal-refresh-2");
    assert_eq!(ref_auth.account_handle, "mal_tester");
    assert!(ref_auth.expires_at.is_set());

    // 6. Rate-limit bucket reported via PluginService
    let limits = plugin_client
        .get_rate_limit_status(GetRateLimitStatusRequest::default())
        .await
        .expect("rate limits")
        .into_view()
        .to_owned_message();
    assert_eq!(limits.buckets.len(), 1);
    assert_eq!(limits.buckets[0].bucket_name, "mal_api_v2");
    assert_eq!(limits.buckets[0].limit, 60);
    assert_eq!(limits.buckets[0].remaining, 52);

    handle.abort();
    let _ = std::fs::remove_dir_all(&dir);
}
