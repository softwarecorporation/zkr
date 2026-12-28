use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::Write,
    process::{Command, Stdio},
    time::{SystemTime, UNIX_EPOCH},
};

fn run(database: &str, command: &str, input: Value) -> Value {
    let mut child = Command::new(env!("CARGO_BIN_EXE_zkr"))
        .args(["--db", database, command])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.to_string().as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    serde_json::from_slice(&output.stdout).unwrap()
}

fn run_failure(database: &str, command: &str, input: Value) -> String {
    let mut child = Command::new(env!("CARGO_BIN_EXE_zkr"))
        .args(["--db", database, command])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.to_string().as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(!output.status.success());
    String::from_utf8(output.stderr).unwrap()
}

#[test]
fn json_cli_rejects_oversized_requests_before_deserialization() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!("zkr-oversized-{nonce}.db"));
    let failure = run_failure(
        path.to_str().unwrap(),
        "remember",
        json!({ "text": "x".repeat(1024 * 1024) }),
    );
    assert!(failure.contains("request exceeds 1048576 bytes"));
}

#[test]
fn json_cli_remembers_and_returns_cited_search_results() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!("zkr-{nonce}.db"));
    let database = path.to_str().unwrap();
    let remembered = run(
        database,
        "remember",
        json!({
            "tenant_id": "tenant",
            "person_id": "person",
            "kind": "conversation",
            "text": "Sam works at Acme",
            "captured_at": 10,
            "recorded_at": 10,
            "claim": { "subject": "Sam", "predicate": "employer", "value": "Acme", "kind": "fact", "valid_from": 10 }
        }),
    );
    let found = run(
        database,
        "search",
        json!({ "tenant_id": "tenant", "person_id": "person", "query": "Acme", "limit": 1 }),
    );
    assert_eq!(
        found["items"][0]["evidence_ids"][0],
        remembered["evidence_id"]
    );
    let exact = run(
        database,
        "get",
        json!({
            "tenant_id": "tenant",
            "person_id": "person",
            "target": found["items"][0]["memory"]
        }),
    );
    assert_eq!(exact["excerpt"], "Sam employer Acme");
    let projections = run(
        database,
        "projections",
        json!({ "tenant_id": "tenant", "person_id": "person", "model": "test/model", "version": "1", "limit": 1 }),
    );
    assert_eq!(projections[0]["state"], "missing");
    assert!(
        projections[0]["input"]["input_hash"]
            .as_str()
            .unwrap()
            .starts_with("sha256:")
    );
    std::fs::remove_file(path).unwrap();
}

#[test]
fn embedding_batch_rolls_back_when_a_later_target_is_stale() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("batch.db");
    let db = path.to_str().unwrap();
    run(
        db,
        "remember",
        json!({"tenant_id":"t","person_id":"p","kind":"conversation","text":"winter","captured_at":10,"recorded_at":10}),
    );
    let audit = || {
        run(
            db,
            "projections",
            json!({"tenant_id":"t","person_id":"p","model":"local","version":"1","limit":10}),
        )
    };
    let missing = audit();
    let items: Vec<_> = missing.as_array().unwrap().iter().map(|issue| json!({
        "tenant_id":"t","person_id":"p","target":issue["input"]["target"],
        "embedding":{"model":"local","version":"1","input_hash":issue["input"]["input_hash"],"vector":[0.0,1.0],"normalization":"l2","distance":"cosine"}
    })).collect();
    assert_eq!(items.len(), 2);
    let mut bad = json!({"items":items});
    bad["items"][1]["embedding"]["input_hash"] = json!("stale");
    assert!(run_failure(db, "embed-batch", bad).contains("input_hash"));
    assert_eq!(audit(), missing);
    run(db, "embed-batch", json!({"items":items}));
    assert_eq!(audit(), json!([]));
}

#[test]
fn json_cli_retrieves_raw_capture_without_a_claim() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!("zkr-raw-{nonce}.db"));
    let database = path.to_str().unwrap();
    let remembered = run(
        database,
        "remember",
        json!({
            "tenant_id": "tenant",
            "person_id": "person",
            "kind": "screen",
            "text": "Roadmap review is Thursday",
            "captured_at": 10,
            "recorded_at": 10
        }),
    );
    let found = run(
        database,
        "search",
        json!({ "tenant_id": "tenant", "person_id": "person", "query": "Thursday", "limit": 1 }),
    );
    assert_eq!(found["items"][0]["memory"]["kind"], "source");
    assert_eq!(
        found["items"][0]["evidence_ids"][0],
        remembered["evidence_id"]
    );
    std::fs::remove_file(path).unwrap();
}

#[test]
fn json_cli_wakes_and_naps_with_cited_memory() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!("zkr-session-{nonce}.db"));
    let database = path.to_str().unwrap();
    let remembered = run(
        database,
        "remember",
        json!({
            "tenant_id": "tenant",
            "person_id": "person",
            "kind": "conversation",
            "text": "The rollout is Friday",
            "captured_at": 10,
            "recorded_at": 10
        }),
    );
    let nap = run(
        database,
        "nap",
        json!({
            "tenant_id": "tenant",
            "person_id": "person",
            "summary": "The rollout is Friday.",
            "evidence_ids": [remembered["evidence_id"]],
            "recorded_at": 11
        }),
    );
    assert!(nap["summary_id"].is_string());
    let wake = run(
        database,
        "wake",
        json!({ "tenant_id": "tenant", "person_id": "person", "query": "rollout", "limit": 1, "max_bytes": 100 }),
    );
    assert_eq!(
        wake["items"][0]["evidence_ids"][0],
        remembered["evidence_id"]
    );
    assert_eq!(wake["summaries"][0]["id"], nap["summary_id"]);
    assert!(run(
        database,
        "zoom",
        json!({ "tenant_id": "tenant", "person_id": "person", "summary_id": nap["summary_id"] }),
    )["children"]
        .as_array()
        .unwrap()
        .is_empty());
    std::fs::remove_file(path).unwrap();
}

#[test]
fn json_cli_stores_a_profile_and_explicit_contradiction() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!("zkr-profile-{nonce}.db"));
    let database = path.to_str().unwrap();
    let profile_claim = run(
        database,
        "remember",
        json!({
            "tenant_id": "tenant",
            "person_id": "person",
            "kind": "conversation",
            "text": "Sam works at Acme",
            "captured_at": 10,
            "recorded_at": 10,
            "claim": { "subject": "Sam", "predicate": "employer", "value": "Acme", "kind": "profile_fact", "valid_from": 10 }
        }),
    );
    let profile = run(
        database,
        "profile",
        json!({
            "tenant_id": "tenant",
            "person_id": "person",
            "stability": "current",
            "claim_id": profile_claim["claim_id"],
            "recorded_at": 11
        }),
    );
    assert_eq!(profile["key"], "employer");
    let scope = json!({ "tenant_id": "tenant", "person_id": "person", "limit": 10 });
    assert_eq!(run(database, "profiles", scope.clone())[0]["value"], "Acme");
    run(
        database,
        "nap",
        json!({"tenant_id":"tenant", "person_id":"person", "summary":"Sam works at Acme", "evidence_ids":[profile_claim["evidence_id"]], "recorded_at":11}),
    );
    let contradiction = run(
        database,
        "remember",
        json!({
            "tenant_id": "tenant",
            "person_id": "person",
            "kind": "conversation",
            "text": "Sam left Acme",
            "captured_at": 12,
            "recorded_at": 12
        }),
    );
    assert_eq!(
        run(
            database,
            "link",
            json!({
                "tenant_id": "tenant",
                "person_id": "person",
                "claim_id": profile_claim["claim_id"],
                "evidence_id": contradiction["evidence_id"],
                "relation": "contradicts",
                "confidence_basis_points": 9000
            }),
        )["ok"],
        true
    );
    assert_eq!(run(database, "profiles", scope), json!([]));
    let mut query = json!({"tenant_id":"tenant", "person_id":"person", "query":"employer"});
    let wake = run(database, "wake", query.clone());
    assert_eq!(wake["summaries"], json!([]));
    assert_eq!(wake["items"][0]["caution"], "contested");
    assert_eq!(
        wake["items"][0]["evidence_ids"],
        json!([profile_claim["evidence_id"], contradiction["evidence_id"]])
    );
    query["as_of"] = json!({"valid_at":11,"recorded_at":11});
    assert_eq!(
        run(database, "search", query)["items"][0]["excerpt"],
        "Sam employer Acme"
    );
    std::fs::remove_file(path).unwrap();
}

#[test]
fn interpretation_replay_keeps_alternatives_scoped_and_out_of_summaries() {
    let dir = tempfile::tempdir().unwrap();
    let origin = dir.path().join("origin.db");
    let replica = dir.path().join("replica.db");
    let (db, copy) = (origin.to_str().unwrap(), replica.to_str().unwrap());
    let mut input = json!({"tenant_id":"t","person_id":"p","kind":"conversation","text":"Great, a red-eye.",
        "captured_at":1,"recorded_at":1,"ingestion_key":"turn-1",
        "meaning":{"speaker":"p","readings":[
            {"intent":"literal","paraphrase":"I welcome this flight","commitment":"assertion","temporal_scope":"current"},
            {"intent":"sarcasm","paraphrase":"I dread this flight","commitment":"none","temporal_scope":"temporary"}]}});
    let saved = run(db, "remember", input.clone());
    assert_eq!(run(db, "remember", input.clone()), saved);
    input["meaning"]["selected"] = json!(1);
    assert!(run_failure(db, "remember", input.clone()).contains("conflicts"));
    input["person_id"] = json!("other");
    input["meaning"]["context_evidence_id"] = saved["evidence_id"].clone();
    assert!(run_failure(db, "remember", input).contains("not found"));
    let page = run(
        db,
        "export",
        json!({"tenant_id":"t","person_id":"p","export_format":1}),
    );
    run(
        copy,
        "apply",
        json!({"tenant_id":"t","person_id":"p","export_format":1,"commits":page["commits"]}),
    );
    let query = json!({"tenant_id":"t","person_id":"p","query":"red"});
    let result = run(copy, "search", query.clone());
    assert_eq!(result, run(db, "search", query));
    assert_eq!(
        result["items"][0]["meaning"]["readings"][1]["paraphrase"],
        "I dread this flight"
    );
    assert_eq!(result["items"][0]["caution"], "unresolved");
    for command in ["nap", "review"] {
        assert!(run_failure(copy,command,json!({"tenant_id":"t","person_id":"p","day":"2026-12-28","recorded_at":2,"summary":"Likes red-eyes", "evidence_ids":[saved["evidence_id"]]})).contains("unavailable"));
    }
}

#[test]
fn json_cli_rejects_ingestion_key_conflicts_and_deleted_replays() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!("zkr-idempotency-{nonce}.db"));
    let database = path.to_str().unwrap();
    let input = json!({
        "tenant_id": "tenant",
        "person_id": "person",
        "ingestion_key": "capture-1",
        "kind": "screen",
        "text": "Roadmap review is Thursday",
        "captured_at": 10,
        "recorded_at": 10
    });
    let remembered = run(database, "remember", input.clone());
    assert_eq!(run(database, "remember", input.clone()), remembered);
    let mut changed = input.clone();
    changed["text"] = json!("Changed replay content");
    assert!(run_failure(database, "remember", changed).contains("ingestion_key conflicts"));
    run(
        database,
        "delete",
        json!({
            "tenant_id": "tenant",
            "person_id": "person",
            "source_id": remembered["source_id"],
            "deleted_at": 20
        }),
    );
    assert!(run_failure(database, "remember", input).contains("record not found"));
    std::fs::remove_file(path).unwrap();
}

#[test]
fn database_help_matches_the_documented_command() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let database = std::env::temp_dir().join(format!("zkr-help-{nonce}.db"));
    let output = Command::new(env!("CARGO_BIN_EXE_zkr"))
        .args(["--db", database.to_str().unwrap(), "help"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let help = String::from_utf8(output.stdout).unwrap();
    assert!(help.contains("get"));
    assert!(help.contains("export"));
    assert!(!database.exists());
}

#[test]
fn json_cli_round_trips_transcript_evidence_locator() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!("zkr-locator-{nonce}.db"));
    let database = path.to_str().unwrap();
    let input = json!({
        "tenant_id": "tenant",
        "person_id": "person",
        "ingestion_key": "transcript-1",
        "kind": "audio",
        "text": "Schedule the review tomorrow",
        "captured_at": 10,
        "recorded_at": 10,
        "locator": {
            "device_id": "omi-1",
            "provider": "deepgram",
            "stream_id": "stream-1",
            "segment_id": "segment-4",
            "start_ms": 1200,
            "end_ms": 2900
        }
    });
    let remembered = run(database, "remember", input.clone());
    assert_eq!(run(database, "remember", input), remembered);
    let locator = run(
        database,
        "locator",
        json!({
            "tenant_id": "tenant",
            "person_id": "person",
            "evidence_id": remembered["evidence_id"]
        }),
    );
    assert_eq!(locator["device_id"], "omi-1");
    assert_eq!(locator["provider"], "deepgram");
    assert_eq!(locator["start_ms"], 1200);
    assert_eq!(locator["end_ms"], 2900);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn json_cli_exports_a_frozen_scoped_commit_page() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!("zkr-export-{nonce}.db"));
    let database = path.to_str().unwrap();
    run(
        database,
        "remember",
        json!({
            "tenant_id": "tenant",
            "person_id": "person",
            "kind": "conversation",
            "text": "Sam works at Acme",
            "captured_at": 10,
            "recorded_at": 11,
            "claim": { "subject": "Sam", "predicate": "employer", "value": "Acme", "kind": "fact", "valid_from": 10 }
        }),
    );
    let page = run(
        database,
        "export",
        json!({
            "export_format": 1,
            "tenant_id": "tenant",
            "person_id": "person",
            "after_commit": 0,
            "limit": 10
        }),
    );
    assert_eq!(page["complete"], true);
    assert_eq!(page["export_format"], 1);
    assert_eq!(page["high_water_mark"], page["next_after_commit"]);
    assert_eq!(page["commits"].as_array().unwrap().len(), 1);
    let records = page["commits"][0]["records"].as_array().unwrap();
    assert!(records.iter().any(|record| record["kind"] == "source"));
    assert!(records.iter().any(|record| record["kind"] == "evidence"));
    assert!(records.iter().any(|record| record["kind"] == "claim"));
    assert!(
        records
            .iter()
            .any(|record| record["kind"] == "claim_evidence")
    );
    std::fs::remove_file(path).unwrap();
}

#[test]
fn json_cli_rejects_invalid_export_cursors() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!("zkr-export-error-{nonce}.db"));
    let failure = run_failure(
        path.to_str().unwrap(),
        "export",
        json!({
            "export_format": 1,
            "tenant_id": "tenant",
            "person_id": "person",
            "after_commit": -1,
            "limit": 10
        }),
    );
    assert!(failure.contains("after_commit must not be negative"));
    std::fs::remove_file(path).unwrap();
}

#[test]
fn json_cli_split_correction_requires_a_complete_commit_before_cursor_advance() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!("zkr-export-correction-{nonce}.db"));
    let database = path.to_str().unwrap();
    let remembered = run(
        database,
        "remember",
        json!({
            "tenant_id": "tenant",
            "person_id": "person",
            "kind": "conversation",
            "text": "Sam works at Acme",
            "captured_at": 10,
            "recorded_at": 11,
            "claim": { "subject": "Sam", "predicate": "employer", "value": "Acme", "kind": "fact", "valid_from": 10 }
        }),
    );
    run(
        database,
        "correct",
        json!({
            "tenant_id": "tenant",
            "person_id": "person",
            "claim_id": remembered["claim_id"],
            "text": "Sam works at Beta",
            "value": "Beta",
            "valid_at": 20,
            "recorded_at": 21
        }),
    );

    let mut request_cursor = (0, -1);
    let mut applied_cursor = (0, -1);
    let mut high_water = None;
    let mut staged = BTreeMap::<i64, (i64, Vec<i64>, Vec<String>)>::new();
    let mut correction_sequence = None;
    loop {
        let page = run(
            database,
            "export",
            json!({
                "export_format": 1,
                "tenant_id": "tenant",
                "person_id": "person",
                "after_commit": request_cursor.0,
                "after_event_index": request_cursor.1,
                "high_water_mark": high_water,
                "limit": 1
            }),
        );
        high_water = Some(page["high_water_mark"].as_i64().unwrap());
        for commit in page["commits"].as_array().unwrap() {
            let sequence = commit["sequence"].as_i64().unwrap();
            let event_count = commit["event_count"].as_i64().unwrap();
            let first_index = commit["first_event_index"].as_i64().unwrap();
            let records = commit["records"].as_array().unwrap();
            let entry = staged
                .entry(sequence)
                .or_insert_with(|| (event_count, Vec::new(), Vec::new()));
            assert_eq!(entry.0, event_count);
            for (offset, record) in records.iter().enumerate() {
                entry.1.push(first_index + offset as i64);
                let kind = record["kind"].as_str().unwrap().to_owned();
                if kind == "correction" {
                    correction_sequence = Some(sequence);
                }
                entry.2.push(kind);
            }
            if entry.1.len() as i64 == event_count {
                assert_eq!(entry.1, (0..event_count).collect::<Vec<_>>());
                applied_cursor = (sequence, event_count - 1);
            } else if correction_sequence == Some(sequence) {
                assert!(applied_cursor.0 < sequence);
            }
        }
        request_cursor = (
            page["next_after_commit"].as_i64().unwrap(),
            page["next_after_event_index"].as_i64().unwrap(),
        );
        if page["complete"] == true {
            break;
        }
    }
    let correction_sequence = correction_sequence.unwrap();
    assert_eq!(applied_cursor.0, correction_sequence);
    assert!(
        staged[&correction_sequence]
            .2
            .contains(&"correction".to_owned())
    );
    std::fs::remove_file(path).unwrap();
}

#[test]
fn json_cli_applies_an_exported_page_into_an_empty_replica() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let origin_path = std::env::temp_dir().join(format!("zkr-apply-origin-{nonce}.db"));
    let replica_path = std::env::temp_dir().join(format!("zkr-apply-replica-{nonce}.db"));
    let origin = origin_path.to_str().unwrap();
    let replica = replica_path.to_str().unwrap();
    run(
        origin,
        "remember",
        json!({
            "tenant_id": "tenant",
            "person_id": "person",
            "kind": "conversation",
            "text": "Sam works at Acme",
            "captured_at": 10,
            "recorded_at": 10,
            "claim": {
                "subject": "Sam",
                "predicate": "employer",
                "value": "Acme",
                "kind": "fact",
                "valid_from": 10
            }
        }),
    );
    let page = run(
        origin,
        "export",
        json!({
            "export_format": 1,
            "tenant_id": "tenant",
            "person_id": "person",
            "after_commit": 0,
            "limit": 100
        }),
    );
    assert_eq!(page["complete"], true);
    let request = json!({
        "export_format": 1,
        "database_schema_version": page["database_schema_version"],
        "tenant_id": "tenant",
        "person_id": "person",
        "commits": page["commits"]
    });
    let applied = run(replica, "apply", request.clone());
    assert_eq!(applied["commits_applied"], 1);
    assert_eq!(applied["records_applied"], 4);
    let replayed = run(replica, "apply", request);
    assert_eq!(replayed["records_applied"], 0);
    assert_eq!(replayed["records_skipped"], 4);
    assert_eq!(
        run(
            replica,
            "export",
            json!({
                "export_format": 1,
                "tenant_id": "tenant",
                "person_id": "person",
                "after_commit": 0,
                "limit": 100
            }),
        )["commits"],
        page["commits"]
    );
    let pack = run(
        replica,
        "search",
        json!({ "tenant_id": "tenant", "person_id": "person", "query": "Acme", "limit": 5 }),
    );
    assert!(!pack["items"].as_array().unwrap().is_empty());
    std::fs::remove_file(origin_path).unwrap();
    std::fs::remove_file(replica_path).unwrap();
}

#[test]
fn json_cli_stores_and_gates_a_feature_flagged_product_plan() {
    let plan = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/personality_product_plan.txt"),
    )
    .unwrap();
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!("zkr-feature-plan-{nonce}.db"));
    let database = path.to_str().unwrap();
    let remembered = run(
        database,
        "remember",
        json!({
            "tenant_id": "tenant",
            "person_id": "person",
            "kind": "document",
            "text": plan,
            "captured_at": 10,
            "recorded_at": 10,
            "feature_flag": "personality"
        }),
    );
    assert!(remembered["source_id"].is_string());
    let hidden = run(
        database,
        "search",
        json!({ "tenant_id": "tenant", "person_id": "person", "query": "personality", "limit": 5 }),
    );
    assert!(hidden["items"].as_array().unwrap().is_empty());
    let enabled = run(
        database,
        "search",
        json!({ "tenant_id": "tenant", "person_id": "person", "query": "personality", "limit": 5, "enabled_features": ["personality"] }),
    );
    let items = enabled["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["memory"]["kind"], "source");
    std::fs::remove_file(path).unwrap();
}

#[test]
fn json_cli_reads_evidence_dossiers_and_compares_two_temporal_points() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!("zkr-dossier-{nonce}.db"));
    let database = path.to_str().unwrap();
    let remembered = run(
        database,
        "remember",
        json!({
            "tenant_id": "tenant",
            "person_id": "person",
            "kind": "conversation",
            "text": "Sam works at Acme",
            "captured_at": 0,
            "recorded_at": 10,
            "claim": { "subject": "Sam", "predicate": "employer", "value": "Acme", "kind": "fact", "valid_from": 0 }
        }),
    );
    let old_claim_id = remembered["claim_id"].as_str().unwrap();
    let original_evidence_id = remembered["evidence_id"].as_str().unwrap();
    let rumor = run(
        database,
        "remember",
        json!({
            "tenant_id": "tenant",
            "person_id": "person",
            "kind": "conversation",
            "text": "A rumor says Initech",
            "captured_at": 10,
            "recorded_at": 10
        }),
    );
    let linked = run(
        database,
        "link",
        json!({
            "tenant_id": "tenant",
            "person_id": "person",
            "claim_id": old_claim_id,
            "evidence_id": rumor["evidence_id"],
            "relation": "contradicts",
            "confidence_basis_points": 2500
        }),
    );
    assert_eq!(linked, json!({ "ok": true }));
    let dossier = run(
        database,
        "evidence-dossier",
        json!({ "tenant_id": "tenant", "person_id": "person", "claim_id": old_claim_id }),
    );
    assert_eq!(dossier["claim"]["value"], "Acme");
    assert_eq!(dossier["supports"].as_array().unwrap().len(), 1);
    assert_eq!(dossier["supports"][0]["evidence_id"], original_evidence_id);
    assert_eq!(dossier["contradictions"].as_array().unwrap().len(), 1);
    assert_eq!(
        dossier["contradictions"][0]["evidence_id"],
        rumor["evidence_id"]
    );
    assert_eq!(
        dossier["contradictions"][0]["quote"],
        "A rumor says Initech"
    );
    assert_eq!(dossier["contested"], true);
    assert_eq!(dossier["complete"], true);
    assert_eq!(dossier["gaps"], json!([]));

    let corrected = run(
        database,
        "correct",
        json!({
            "tenant_id": "tenant",
            "person_id": "person",
            "claim_id": old_claim_id,
            "text": "Sam works at Beta",
            "value": "Beta",
            "valid_at": 15,
            "recorded_at": 20
        }),
    );
    let new_claim_id = corrected["claim_id"].as_str().unwrap();
    let correction_evidence_id = corrected["evidence_id"].as_str().unwrap();
    let old_dossier = run(
        database,
        "evidence-dossier",
        json!({ "tenant_id": "tenant", "person_id": "person", "claim_id": old_claim_id }),
    );
    assert_eq!(old_dossier["claim"]["status"], "superseded");
    assert_eq!(old_dossier["superseded_by"], json!([new_claim_id]));
    assert_eq!(old_dossier["replaces"], json!([]));
    let new_dossier = run(
        database,
        "evidence-dossier",
        json!({ "tenant_id": "tenant", "person_id": "person", "claim_id": new_claim_id }),
    );
    assert_eq!(new_dossier["replaces"], json!([old_claim_id]));
    assert_eq!(new_dossier["superseded_by"], json!([]));

    let comparison = run(
        database,
        "temporal-compare",
        json!({
            "tenant_id": "tenant",
            "person_id": "person",
            "subject": "Sam",
            "predicate": "employer",
            "from": { "valid_at": 5, "recorded_at": 10 },
            "to": { "valid_at": 16, "recorded_at": 25 }
        }),
    );
    assert_eq!(
        comparison["from"]["beliefs"][0]["claim"]["id"],
        old_claim_id
    );
    assert_eq!(comparison["to"]["beliefs"][0]["claim"]["id"], new_claim_id);
    assert_eq!(comparison["gained_claims"], json!([new_claim_id]));
    assert_eq!(comparison["lost_claims"], json!([old_claim_id]));
    assert_eq!(
        comparison["evidence_gained"],
        json!([correction_evidence_id])
    );
    assert_eq!(comparison["evidence_lost"], json!([original_evidence_id]));
    assert_eq!(comparison["complete"], true);
    assert_eq!(comparison["gaps"], json!([]));
    let limitations = comparison["limitations"].as_array().unwrap();
    assert_eq!(limitations.len(), 2);
    assert!(
        limitations[0]
            .as_str()
            .unwrap()
            .contains("no recorded timestamp")
    );
    assert!(
        limitations[1]
            .as_str()
            .unwrap()
            .contains("deleted evidence")
    );

    let missing = run_failure(
        database,
        "evidence-dossier",
        json!({ "tenant_id": "tenant", "person_id": "person", "claim_id": "missing" }),
    );
    assert!(missing.contains("record not found"));
    std::fs::remove_file(path).unwrap();
}
