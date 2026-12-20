use super::*;

fn page(entries: Value) -> Value {
    json!({"data":entries,"paging":{}})
}

fn more(entries: Value, offset: u32) -> Value {
    json!({"data":entries,"paging":{"next":format!("https://api.myanimelist.net/v2/users/@me/animelist?offset={offset}")}})
}

#[tokio::test]
async fn official_list_example_requests_details_and_rechecks_exact_paging_after_restart() {
    let mut w = Wire::new().await;
    let sample: Value =
        serde_json::from_str(include_str!("../fixtures/list.json")).expect("official example");
    w.queue(200, sample.clone());
    for (i, entry) in sample["data"].as_array().expect("list").iter().enumerate() {
        let id = entry["node"]["id"].as_u64().expect("media id");
        let mut detail = json!({"updated_at":entry["list_status"]["updated_at"],
            "start_date":"2026-01-01","finish_date":"2026-07-02","num_times_rewatched":i+1});
        if i == 0 {
            detail["comments"] = json!("known note");
        }
        if i == 1 {
            detail["comments"] = json!("");
        }
        w.detail(id, 200, json!({"id":id,"my_list_status":detail}));
    }
    let first = w.delta(ANIME, "", "").await;
    assert_eq!(first["isFullSnapshot"], true);
    assert!(first.get("nextCursor").is_none());
    let entries = first["upserted"].as_array().expect("first page");
    assert_eq!(entries.len(), 4);
    assert_eq!(entries[0]["notes"], "known note");
    assert_eq!(entries[0]["startedAt"], "2026-01-01T00:00:00Z");
    assert_eq!(entries[0]["completedAt"], "2026-07-02T00:00:00Z");
    assert_eq!(entries[0]["clearScore"], true);
    assert_eq!(entries[1]["clearNotes"], true);
    assert!(entries[2].get("clearNotes").is_none() && entries[2].get("notes").is_none());
    assert_eq!(entries[3]["rewatchCount"], 4);
    let calls = w.calls();
    assert_eq!(calls.len(), 5);
    assert_eq!(calls[0].path, "/v2/users/@me/animelist");
    let query = &calls[0].query;
    assert_eq!(query["offset"], "0");
    assert_eq!(query["limit"], "25");
    assert_eq!(query["nsfw"], "true");
    assert_eq!(query["sort"], "list_updated_at");
    assert!(query["fields"].starts_with("list_status{"));
    for field in [
        "start_date",
        "finish_date",
        "num_times_rewatched",
        "comments",
        "updated_at",
    ] {
        assert!(query["fields"].contains(field));
    }
    assert!(
        calls[1..]
            .iter()
            .all(|c| c.query["fields"].starts_with("my_list_status{") && c.profile == "a")
    );
    assert!(
        calls[4]
            .timestamp
            .duration_since(calls[1].timestamp)
            .as_millis()
            >= 600
    );
    let next = first["nextPageToken"].as_str().expect("continuation");
    w.restart().await;
    let foreign = w
        .rpc(
            "ListRemoteDelta",
            json!({"auth":{"accessToken":"bob"},"domain":ANIME,"pageToken":next}),
        )
        .await;
    assert_eq!(foreign["code"], "invalid_argument");
    assert!(w.calls().is_empty());
    w.queue(200, page(json!([row(99999)])));
    let mut index = sample["data"].as_array().expect("rows").clone();
    index.push(row(99999));
    w.queue(200, page(json!(index)));
    let last = w.delta(ANIME, "", next).await;
    assert_eq!(last["upserted"][0]["externalId"]["value"], "99999");
    assert!(last.get("nextPageToken").is_none());
    let cursor = last["nextCursor"].as_str().expect("snapshot cursor");
    let calls = w.calls();
    assert_eq!(calls[0].query["offset"], "4");
    assert_eq!(calls[1].query["fields"], "list_status{updated_at}");
    assert_eq!(calls[1].query["limit"], "1000");
    w.queue(200, page(json!([])));
    let empty = w.delta(ANIME, cursor, "").await;
    assert_eq!(empty["isFullSnapshot"], true);
    assert_ne!(empty["nextCursor"], cursor);
    assert!(empty.get("upserted").is_none());
    assert_eq!(w.calls().len(), 1);
}

#[tokio::test]
async fn all_six_statuses_and_explicit_dates_and_comments_map_to_the_profile() {
    let w = Wire::new().await;
    let states = [
        ("watching", false, "WATCH_STATUS_WATCHING"),
        ("completed", true, "WATCH_STATUS_REWATCHING"),
        ("on_hold", false, "WATCH_STATUS_PAUSED"),
        ("completed", false, "WATCH_STATUS_COMPLETED"),
        ("plan_to_watch", false, "WATCH_STATUS_PLAN_TO_WATCH"),
        ("dropped", false, "WATCH_STATUS_DROPPED"),
    ];
    let mut rows = Vec::new();
    for (index, (base, rewatching, _)) in states.iter().enumerate() {
        let mut record = row(index as u64 + 1);
        record["list_status"]["status"] = json!(base);
        record["list_status"]["is_rewatching"] = json!(rewatching);
        record["list_status"]["start_date"] = json!("2026-03");
        record["list_status"]["finish_date"] = json!("2026-07-02");
        rows.push(record);
    }
    w.queue(200, page(json!(rows)));
    let out = w
        .rpc(
            "ListRemoteEntries",
            json!({"domain":ANIME,"auth":{"accessToken":"bob"},"page":{"pageSize":6}}),
        )
        .await;
    assert_eq!(out["page"]["totalSize"], "6");
    for (i, (_, _, expected)) in states.iter().enumerate() {
        let entry = &out["entries"][i];
        assert_eq!(entry["status"], *expected);
        assert_eq!(entry["progressCount"], 3);
        assert_eq!(entry["scoreNormalized"], 80);
        assert_eq!(entry["notes"], "fixture note");
        assert_eq!(entry["completedAt"], "2026-07-02T00:00:00Z");
        assert!(entry.get("startedAt").is_none());
    }
    let calls = w.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].profile, "b");
    assert_eq!(calls[0].query["limit"], "6");
}

#[tokio::test]
async fn throttled_detail_fails_the_whole_page_and_retries_from_the_same_position() {
    let w = Wire::new().await;
    w.queue(200, more(json!([row(10)]), 1));
    let first = w.delta(ANIME, "", "").await;
    let continuation = first["nextPageToken"].as_str().expect("token");
    let mut item = row(20);
    item["list_status"]
        .as_object_mut()
        .expect("status")
        .remove("comments");
    for status in [429, 503] {
        w.queue(200, page(json!([item])));
        w.detail(20, status, json!({}));
        let failed = w.delta(ANIME, "", continuation).await;
        assert_eq!(
            failed["code"],
            if status == 429 {
                "resource_exhausted"
            } else {
                "unavailable"
            }
        );
        assert!(failed.get("nextCursor").is_none());
        if status == 429 {
            let limits = w.rpc("GetRateLimitStatus", json!({})).await;
            assert!(limits["buckets"][0]["resetAt"].is_string());
        }
    }
    w.queue(200, page(json!([item])));
    w.detail(
        20,
        200,
        json!({"id":20,"my_list_status":{"updated_at":STAMP,"comments":"recovered"}}),
    );
    w.queue(200, page(json!([row(10), row(20)])));
    let resumed = w.delta(ANIME, "", continuation).await;
    assert_eq!(resumed["upserted"][0]["notes"], "recovered");
    assert!(resumed["nextCursor"].is_string());
    assert_eq!(
        w.calls()
            .iter()
            .filter(|c| c.query.get("offset").is_some_and(|v| v == "1"))
            .count(),
        3
    );
}

#[tokio::test]
async fn bad_pages_and_mid_scan_changes_never_commit_deletions() {
    let w = Wire::new().await;
    for invalid in [
        json!({}),
        json!({"data":[]}),
        page(json!([{"node":{"id":5}}])),
        more(json!([]), 0),
        more(json!([row(5)]), 2),
        page(json!([row(5), row(5)])),
    ] {
        w.queue(200, invalid);
        let result = w.delta(ANIME, "", "").await;
        assert!(result["code"].is_string());
        assert!(result.get("nextCursor").is_none());
    }
    w.queue(200, more(json!([row(5)]), 1));
    let first = w.delta(ANIME, "", "").await;
    let next = first["nextPageToken"].as_str().expect("next");
    w.queue(200, page(json!([row(6)])));
    w.queue(200, page(json!([row(6)])));
    assert_eq!(w.delta(ANIME, "", next).await["code"], "aborted");
    assert_eq!(w.calls().len(), 9);
}
