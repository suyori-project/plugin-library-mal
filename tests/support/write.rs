use super::*;
use axum::http::Method;

async fn upsert(w: &Wire, entries: Value) -> Value {
    w.library("UpsertRemoteEntries", json!({"entries":entries}))
        .await
}

#[tokio::test]
async fn patch_uses_documented_form_and_round_trips_the_provider_response() {
    let w = Wire::new().await;
    let mut watching = status();
    watching["status"] = json!("watching");
    watching["is_rewatching"] = json!(true);
    watching["num_times_rewatched"] = json!(2);
    watching["comments"] = json!("Series + notes & punctuation");
    w.queue(200, watching);
    let mut paused = status();
    paused["status"] = json!("on_hold");
    w.queue(200, paused);
    let out=upsert(&w,json!([
        {"externalId":key(51),"status":"WATCH_STATUS_REWATCHING","progressCount":3,"rewatchCount":2,
            "notes":"Series + notes & punctuation","scoreNormalized":77},
        {"externalId":key(52),"status":"WATCH_STATUS_PAUSED","progressCount":3}
    ])).await;
    assert_eq!(out["saved"][0]["status"], "WATCH_STATUS_REWATCHING");
    assert_eq!(out["saved"][0]["scoreNormalized"], 80);
    assert_eq!(out["saved"][0]["rewatchCount"], 2);
    assert_eq!(out["saved"][1]["status"], "WATCH_STATUS_PAUSED");
    assert_eq!(out["saved"][1]["notes"], "fixture note");
    let calls = w.calls();
    assert!(
        calls
            .iter()
            .all(|c| c.method == Method::PATCH && c.profile == "a")
    );
    assert_eq!(calls[0].path, "/v2/anime/51/my_list_status");
    assert_eq!(
        calls[0].data,
        json!({"num_watched_episodes":"3","num_times_rewatched":"2","score":"8",
        "status":"watching","is_rewatching":"true","comments":"Series + notes & punctuation"})
    );
    assert_eq!(
        calls[1].data,
        json!({"num_watched_episodes":"3","num_times_rewatched":"0",
        "status":"on_hold","is_rewatching":"false"})
    );
}

#[tokio::test]
async fn explicit_clears_never_reset_progress_and_unknown_notes_never_acknowledge_a_clear() {
    let w = Wire::new().await;
    let mut clear = status();
    clear["score"] = json!(0);
    clear["comments"] = json!("");
    w.queue(200, clear);
    let mut unknown = status();
    unknown
        .as_object_mut()
        .expect("response")
        .remove("comments");
    w.queue(200, unknown.clone());
    w.detail(
        53,
        200,
        json!({"id":53,"my_list_status":{"updated_at":unknown["updated_at"]}}),
    );
    let out = upsert(
        &w,
        json!([
            {"externalId":key(52),"clearScore":true,"clearNotes":true},
            {"externalId":key(53),"clearNotes":true},
            {"externalId":key(54),"clearScore":true,"scoreNormalized":55},
            {"externalId":key(55),"clearCustomLists":true}
        ]),
    )
    .await;
    assert_eq!(out["saved"][0]["clearNotes"], true);
    assert_eq!(out["saved"][0]["clearScore"], true);
    assert_eq!(out["saved"][0]["progressCount"], 3);
    assert_eq!(out["saved"].as_array().expect("saved").len(), 1);
    let mut failed = out["failedExternalIds"]
        .as_array()
        .expect("failures")
        .iter()
        .map(|v| v.as_str().expect("id"))
        .collect::<Vec<_>>();
    failed.sort();
    assert_eq!(failed, vec!["53", "54", "55"]);
    let calls = w.calls();
    assert_eq!(calls[0].data, json!({"score":"0","comments":""}));
    assert_eq!(calls[1].data, json!({"comments":""}));
    assert_eq!(calls[2].path, "/v2/anime/53");
}

#[tokio::test]
async fn per_item_refusals_are_distinct_from_transport_failures_and_recovery() {
    let w = Wire::new().await;
    let input = json!([{"externalId":key(61),"scoreNormalized":80}]);
    for (code, expected) in [
        (429, "resource_exhausted"),
        (503, "unavailable"),
        (401, "unauthenticated"),
        (200, "unavailable"),
    ] {
        w.queue(code, json!({"message":"provider detail"}));
        let response = upsert(&w, input.clone()).await;
        assert_eq!(response["code"], expected);
        assert!(!response.to_string().contains("provider detail"));
    }
    w.queue(422, json!({}));
    w.queue(200, status());
    let response = upsert(
        &w,
        json!([
            {"externalId":key(62),"scoreNormalized":80},
            {"externalId":key(61),"scoreNormalized":80}
        ]),
    )
    .await;
    assert_eq!(response["saved"][0]["remoteEntryId"], "61");
    assert_eq!(response["failedExternalIds"], json!(["62"]));
    assert!(
        w.calls()
            .iter()
            .all(|call| call.data == json!({"score":"8"}))
    );
}

#[tokio::test]
async fn delete_acknowledges_removed_items_and_omits_provider_404() {
    let w = Wire::new().await;
    let invalid = json!({"externalIds":[key(1),{"domain":"MEDIA_DOMAIN_MOVIE","provider":"mal","value":"1"}]});
    assert_eq!(
        w.library("DeleteRemoteEntries", invalid).await["code"],
        "invalid_argument"
    );
    assert!(w.calls().is_empty());
    let input = json!({"externalIds":[key(31),key(32)]});
    w.queue(503, json!({}));
    assert_eq!(
        w.library("DeleteRemoteEntries", input.clone()).await["code"],
        "unavailable"
    );
    w.queue(200, Value::Null);
    w.queue(404, Value::Null);
    let deleted = w.library("DeleteRemoteEntries", input).await;
    assert_eq!(deleted["deletedExternalIds"], json!(["31"]));
    let calls = w.calls();
    assert!(
        calls
            .iter()
            .all(|c| c.method == Method::DELETE && c.profile == "a")
    );
    assert_eq!(calls[1].path, "/v2/anime/31/my_list_status");
    assert_eq!(calls[2].path, "/v2/anime/32/my_list_status");
}
