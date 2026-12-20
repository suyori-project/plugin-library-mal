//! In-process SDK conformance and operator configuration checks.
use axum::{Json, Router, routing::get};
use serde_json::json;
use suyori_plugin_library_mal::{MalConfig, build_router};
use suyori_plugin_sdk::conformance::assert_plugin_conformance;

#[tokio::test]
async fn plugin_conformance_passes_against_mock_mal() {
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("loopback");
    let base = format!("http://{}", socket.local_addr().expect("address"));
    let app = Router::new().route(
        "/anime/ranking",
        get(|| async {
            Json(json!({"data":[{"node":{"id":1},"ranking":{"rank":1}}],"paging":{}}))
        }),
    );
    let task = tokio::spawn(async move {
        axum::serve(socket, app).await.expect("provider");
    });
    let config = MalConfig::default()
        .with_api_base(base)
        .with_client_id("fixture");
    assert_plugin_conformance(build_router(config))
        .await
        .expect("SDK conformance");
    task.abort();
}

#[test]
fn only_mounted_secrets_are_accepted_and_debug_output_is_redacted() {
    assert!(
        MalConfig::default()
            .with_client_secret_file("/not-a-file-uri")
            .is_err()
    );
    let config = MalConfig::default()
        .with_client_secret_file(concat!(
            "file://",
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/application.txt"
        ))
        .expect("fixture");
    assert!(!format!("{config:?}").contains("fixture-application"));
    for invalid in [
        "https://user@example.invalid/api",
        "https://example.invalid/api?query=value",
        "https://example.invalid/api#ref",
    ] {
        assert!(
            MalConfig::default()
                .with_api_base(invalid)
                .validate_urls()
                .is_err()
        );
    }
}
