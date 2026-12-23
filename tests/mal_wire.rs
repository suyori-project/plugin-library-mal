//! Exercise the full wire surface through an independent service process.
#[path = "support/read.rs"]
mod read;
#[path = "support/wire.rs"]
mod wire;
#[path = "support/write.rs"]
mod write;
use serde_json::{Value, json};
use url::Url;
use wire::Wire;

const ANIME: &str = "MEDIA_DOMAIN_ANIME";
const STAMP: &str = "2026-07-02T19:11:00+00:00";
const REDIRECT: &str = "https://suyori.example.invalid/link/mal";

fn status() -> Value {
    serde_json::from_str(include_str!("fixtures/status.json")).expect("MAL PATCH example")
}

fn key(id: u64) -> Value {
    json!({"provider":"mal","domain":ANIME,"value":id.to_string()})
}

fn row(id: u64) -> Value {
    let mut state = status();
    state["updated_at"] = json!(STAMP);
    json!({"node":{"id":id},"list_status":state})
}

fn grant(name: &str) -> Value {
    json!({"token_type":"Bearer","access_token":name,"refresh_token":format!("next-{name}"),"expires_in":2415600})
}

#[tokio::test]
async fn capabilities_authentication_and_health_recover_from_failures() {
    let w = Wire::new().await;
    assert_eq!(
        w.rpc("GetManifest", json!({})).await["manifest"]["id"],
        "library_mal"
    );
    let caps = &w.rpc("GetLibraryCapabilities", json!({})).await["capabilities"];
    assert_eq!(caps["supportedDomains"], json!([ANIME]));
    assert_eq!(caps["nativeIdProvider"], "mal");
    assert_eq!(
        caps["supportedIdProviders"],
        json!(["mal", "mal_id", "myanimelist"])
    );
    assert_eq!(
        caps["supportedStatuses"]
            .as_array()
            .expect("statuses")
            .len(),
        6
    );
    for field in [
        "supportsNotes",
        "supportsRewatchCount",
        "supportsOauthLinking",
        "supportsDelete",
    ] {
        assert_eq!(caps[field], true);
    }
    assert!(caps.get("supportsDeltaCursor").is_none());
    assert_eq!(
        w.library("GetActivityWatermark", json!({})).await["code"],
        "unimplemented"
    );
    for (status, state) in [
        (200, "HEALTH_STATE_HEALTHY"),
        (403, "HEALTH_STATE_UNHEALTHY"),
        (429, "HEALTH_STATE_DEGRADED"),
        (503, "HEALTH_STATE_UNHEALTHY"),
        (200, "HEALTH_STATE_HEALTHY"),
    ] {
        w.queue(status, json!({"data":[{"node":{"id":1}}],"paging":{}}));
        assert_eq!(w.rpc("HealthCheck", json!({})).await["state"], state);
    }
    assert!(w.calls().iter().all(|call| call.profile == "anonymous"
        && call.path == "/v2/anime/ranking"
        && call.query["ranking_type"] == "all"
        && call.query["limit"] == "1"));
    for name in [
        "ListRemoteEntries",
        "ListRemoteDelta",
        "UpsertRemoteEntries",
        "DeleteRemoteEntries",
    ] {
        assert_eq!(w.rpc(name, json!({})).await["code"], "unauthenticated");
    }
    assert_eq!(
        w.delta("MEDIA_DOMAIN_SHOW", "", "").await["code"],
        "invalid_argument"
    );
    assert!(w.calls().is_empty());
    let forbidden =
        serde_json::from_str(include_str!("fixtures/forbidden.json")).expect("anonymous rejection");
    w.queue(403, forbidden);
    assert_eq!(w.delta(ANIME, "", "").await["code"], "permission_denied");
    w.queue(401, json!({}));
    assert_eq!(w.delta(ANIME, "", "").await["code"], "unauthenticated");
    w.queue(200, json!({"data":[],"paging":{}}));
    assert_eq!(w.delta(ANIME, "", "").await["isFullSnapshot"], true);
    assert_eq!(
        w.rpc("GetRateLimitStatus", json!({})).await["buckets"][0]["remaining"],
        90
    );
    assert_eq!(w.calls().len(), 3);
}

async fn start(w: &Wire, profile: &str) -> (String, String) {
    let state = format!("flow-{profile}");
    let out = w
        .rpc(
            "StartTrackerOAuth",
            json!({"redirectUri":REDIRECT,"state":state}),
        )
        .await;
    let url = Url::parse(out["authorizationUrl"].as_str().expect("authorization")).expect("URL");
    assert_eq!(url.path(), "/v1/oauth2/authorize");
    let params = url
        .query_pairs()
        .into_owned()
        .collect::<std::collections::HashMap<_, _>>();
    assert_eq!(params["client_id"], "fixture");
    assert_eq!(params["response_type"], "code");
    assert_eq!(params["state"], state);
    assert_eq!(params["redirect_uri"], REDIRECT);
    assert_eq!(params["code_challenge_method"], "plain");
    let challenge = params["code_challenge"].clone();
    assert!((43..=128).contains(&challenge.len()));
    assert!(
        challenge
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
    );
    (
        out["flowContext"].as_str().expect("opaque context").into(),
        challenge,
    )
}

#[tokio::test]
async fn reverse_callbacks_after_restart_use_their_own_pkce_seed_and_profile() {
    let mut w = Wire::new().await;
    let (a, b) = tokio::join!(start(&w, "alice"), start(&w, "bob"));
    assert!(a.0 != b.0 && a.1 != b.1);
    assert!(w.calls().is_empty());
    w.restart().await;
    for (profile, (context, challenge)) in [("bob", b), ("alice", a)] {
        w.queue(200, grant(profile));
        w.queue(200, json!({"name":profile,"id":123}));
        let response = w
            .rpc(
                "ExchangeTrackerOAuth",
                json!({
                    "redirectUri":REDIRECT,"code":"fixture-code","flowContext":context
                }),
            )
            .await;
        assert!(response["auth"]["accessToken"] == profile);
        assert!(response["auth"]["accountHandle"] == profile);
        assert!(response["auth"]["expiresAt"].is_string());
        let calls = w.calls();
        assert_eq!(calls[0].path, "/v1/oauth2/token");
        assert_eq!(calls[0].data["grant_type"], "authorization_code");
        assert_eq!(calls[0].data["redirect_uri"], REDIRECT);
        assert!(calls[0].data["code_verifier"] == challenge);
        assert_eq!(calls[1].path, "/v2/users/@me");
        assert_eq!(calls[1].profile, if profile == "alice" { "a" } else { "b" });
    }
    w.queue(200, grant("rotated"));
    let rotated = w
        .rpc(
            "RefreshTrackerOAuth",
            json!({"refreshToken":"old","redirectUri":REDIRECT}),
        )
        .await;
    assert!(rotated["auth"]["accessToken"] == "rotated");
    assert!(rotated["auth"]["refreshToken"] == "next-rotated");
    let calls = w.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].data["grant_type"], "refresh_token");
    assert!(calls[0].data.get("redirect_uri").is_none());
    assert!(calls[0].data.get("code_verifier").is_none());
}

#[tokio::test]
async fn public_client_uses_no_secret_and_incomplete_grants_never_link() {
    let w = Wire::application(false).await;
    let (context, _) = start(&w, "alice").await;
    for (name, data) in [
        ("StartTrackerOAuth", json!({"redirectUri":REDIRECT})),
        (
            "StartTrackerOAuth",
            json!({"redirectUri":"http://example.invalid","state":"state"}),
        ),
        (
            "ExchangeTrackerOAuth",
            json!({"redirectUri":REDIRECT,"code":"value"}),
        ),
        (
            "ExchangeTrackerOAuth",
            json!({"redirectUri":"https://other.invalid/cb","code":"value","flowContext":context}),
        ),
        ("RefreshTrackerOAuth", json!({})),
    ] {
        assert_eq!(w.rpc(name, data).await["code"], "invalid_argument");
    }
    assert!(w.calls().is_empty());
    let request = json!({"redirectUri":REDIRECT,"code":"value","flowContext":context});
    w.queue(400, json!({"error":"invalid_grant"}));
    assert_eq!(
        w.rpc("ExchangeTrackerOAuth", request.clone()).await["code"],
        "unauthenticated"
    );
    w.queue(200, json!({"token_type":"Bearer","expires_in":900}));
    assert_eq!(
        w.rpc("ExchangeTrackerOAuth", request).await["code"],
        "unavailable"
    );
    w.queue(200, grant("alice"));
    let result = w
        .rpc("RefreshTrackerOAuth", json!({"refreshToken":"old"}))
        .await;
    assert!(result["auth"]["accessToken"] == "alice");
    assert_eq!(w.calls().len(), 3);
}
