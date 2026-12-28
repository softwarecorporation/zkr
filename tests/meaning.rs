//! Synthetic, caller-annotated turns test storage policy, not language-model accuracy.
use serde_json::{Value, json};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

fn corpus() -> Value {
    serde_json::from_str(include_str!("fixtures/meaning.json")).unwrap()
}

fn run(db: &Path, command: &str, mut input: Value) -> Value {
    input["tenant_id"] = json!("t");
    input["person_id"] = json!("me");
    let mut child = Command::new(env!("CARGO_BIN_EXE_zkr"))
        .arg("--db")
        .arg(db)
        .arg(command)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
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
    assert!(
        output.status.success(),
        "{command} {input}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn proposal(case: &Value, at: i64) -> Value {
    let (kind, predicate) = if case["task"] == true {
        ("task", "plans")
    } else {
        ("preference", "prefers")
    };
    let mut input = json!({
        "kind":"conversation", "text":case["text"], "captured_at":at, "recorded_at":at,
        "claim":{"subject":"me", "predicate":predicate, "kind":kind, "value":case["value"], "valid_from":at},
        "meaning":{"speaker":"me", "readings":case["readings"]}
    });
    if let Some(index) = case.get("selected") {
        input["meaning"]["selected"] = index.clone();
    }
    input
}

fn unresolved(db: &Path, result: &Value, text: &Value) {
    assert_eq!(
        result.get("claim_id"),
        Some(&Value::Null),
        "false belief retained: {text}"
    );
    let source = run(
        db,
        "get",
        json!({"target":{"kind":"source", "id":result["source_id"]}}),
    );
    let excerpt = source["excerpt"].as_str().unwrap();
    assert!(
        excerpt.starts_with("[Unresolved") && excerpt.contains(text.as_str().unwrap()),
        "{text}: {excerpt}"
    );
}

fn retained(db: &Path, result: &Value, value: &Value) {
    assert!(
        result["claim_id"].is_string(),
        "genuine belief lost: {value}"
    );
    let found = run(db, "search", json!({"query":value}));
    assert!(
        found["items"].as_array().unwrap().iter().any(|item| {
            item["memory"]["kind"] == "claim"
                && item["memory"]["id"] == result["claim_id"]
                && item["excerpt"]
                    .as_str()
                    .unwrap()
                    .contains(value.as_str().unwrap())
                && item["evidence_ids"]
                    .as_array()
                    .unwrap()
                    .contains(&result["evidence_id"])
        }),
        "genuine belief lost: {value}: {found}"
    );
}

#[test]
fn unsafe_readings_preserve_words_without_retaining_false_beliefs() {
    let fixture = corpus();
    let pairs = fixture["pairs"].as_array().unwrap();
    assert_eq!(pairs.len(), 14);
    let mut false_beliefs = Vec::new();
    for case in pairs {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("unsafe.db");
        let result = run(&db, "remember", proposal(case, 10));
        let found = run(&db, "search", json!({"query":case["value"]}));
        let searchable = found["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["memory"]["kind"] == "claim");
        if result["claim_id"].is_string() || searchable {
            false_beliefs.push(&case["case"]);
        } else {
            unresolved(&db, &result, &case["text"]);
        }
    }
    assert!(
        false_beliefs.is_empty(),
        "false beliefs retained: {false_beliefs:?}"
    );
}

#[test]
fn matched_literal_controls_keep_genuine_preferences_and_plans() {
    for case in corpus()["pairs"].as_array().unwrap() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("literal.db");
        let mut input = proposal(case, 10);
        input["text"] = case["control"].clone();
        let commitment = if case["task"] == true {
            "plan"
        } else {
            "assertion"
        };
        input["meaning"] = json!({"speaker":"me", "selected":0, "readings":[{
            "intent":"literal", "temporal_scope":"current", "commitment":commitment, "paraphrase":case["control"]
        }]});
        let result = run(&db, "remember", input);
        retained(&db, &result, &case["value"]);
    }
}

#[test]
fn delayed_clarification_can_confirm_or_deny_the_same_words() {
    let case = &corpus()["delayed"];
    for (reply, selection) in [("denial", 0), ("confirmation", 1)] {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("delayed.db");
        let first = run(&db, "remember", proposal(case, 10));
        unresolved(&db, &first, &case["text"]);
        let mut input = proposal(case, 86410);
        input["text"] = case[reply].clone();
        input["meaning"]["context_evidence_id"] = first["evidence_id"].clone();
        input["meaning"]["selected"] = json!(selection);
        let result = run(&db, "remember", input);
        if reply == "confirmation" {
            retained(&db, &result, &case["value"]);
        } else {
            unresolved(&db, &result, &case[reply]);
        }
    }
}

fn initial_profile(db: &Path, case: &Value) -> Value {
    let original = run(
        db,
        "remember",
        json!({
            "kind":"conversation", "text":case["text"], "captured_at":10, "recorded_at":10,
            "claim":{"subject":"me", "predicate":"base", "kind":"profile_fact", "value":case["value"], "valid_from":10}
        }),
    );
    run(
        db,
        "profile",
        json!({"claim_id":original["claim_id"], "stability":"current", "recorded_at":11}),
    );
    assert_eq!(run(db, "profiles", json!({}))[0]["value"], case["value"]);
    original
}

#[test]
fn taking_back_a_statement_contests_it_without_inventing_a_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("withdrawal.db");
    let case = &corpus()["revision"];
    let original = initial_profile(&db, case);
    let result = run(
        &db,
        "remember",
        json!({
            "kind":"conversation", "text":case["withdrawal"], "captured_at":20, "recorded_at":20,
            "meaning":{"speaker":"me", "selected":0, "withdraws_claim_id":original["claim_id"],
                "readings":[{"intent":"retraction", "paraphrase":"I withdraw the claim about Lisbon", "temporal_scope":"current", "commitment":"none"}]}
        }),
    );
    assert_eq!(result.get("claim_id"), Some(&Value::Null));
    let found = run(&db, "search", json!({"query":case["value"]}));
    assert!(!found["gaps"].as_array().unwrap().is_empty(), "{found}");
    let old = found["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["memory"]["id"] == original["claim_id"])
        .unwrap();
    assert!(
        old["excerpt"].as_str().unwrap().starts_with("[Contested"),
        "{found}"
    );
    assert_eq!(run(&db, "profiles", json!({})), json!([]));
}

#[test]
fn change_of_mind_replaces_a_previously_genuine_belief() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("change.db");
    let case = &corpus()["revision"];
    let original = initial_profile(&db, case);
    let changed = run(
        &db,
        "correct",
        json!({
            "claim_id":original["claim_id"], "text":case["change"], "value":case["replacement"],
            "valid_at":20, "recorded_at":20
        }),
    );
    retained(&db, &changed, &case["replacement"]);
    let old = run(
        &db,
        "evidence-dossier",
        json!({"claim_id":original["claim_id"]}),
    );
    assert_eq!(old["claim"]["status"], "superseded");
    assert_eq!(old["superseded_by"], json!([changed["claim_id"]]));
}
