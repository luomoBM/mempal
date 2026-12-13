//! Integration tests for P9-A fact checker and `kg invalidate`.

mod common;

use std::time::{SystemTime, UNIX_EPOCH};

use common::{CliHome, assert_has, assert_ok, new_db, stdout_str};
use mempal::core::db::Database;
use mempal::core::types::Triple;
use mempal::core::utils::build_triple_id;
use mempal::factcheck::{FactCheckError, FactCheckReport, FactIssue, check, validate_scope};

const NOW_SECS: u64 = 1_800_000_000;
const NOW_RFC3339: &str = "2027-01-15T08:00:00Z";

fn seed_triple(db: &Database, s: &str, p: &str, o: &str, from: u64, to: Option<u64>) -> String {
    let id = build_triple_id(s, p, o);
    let t = Triple {
        id: id.clone(),
        subject: s.into(),
        predicate: p.into(),
        object: o.into(),
        valid_from: Some(from.to_string()),
        valid_to: to.map(|v| v.to_string()),
        confidence: 1.0,
        source_drawer: None,
    };
    db.insert_triple(&t).expect("insert triple");
    id
}

#[test]
fn test_fact_check_detects_conflicts_contradictions_staleness_and_boundaries() {
    let (_t1, db) = new_db();
    seed_triple(&db, "Bob", "husband_of", "Alice", NOW_SECS - 86_400, None);
    let snap = |d: &Database| {
        (
            d.schema_version().expect("s"),
            d.drawer_count().expect("d"),
            d.triple_count().expect("t"),
        )
    };
    let before = snap(&db);

    let name_rep = check("Bobby is Alice's husband", &db, NOW_SECS, None).expect("check");
    assert!(name_rep.issues.iter().any(|i| matches!(i, FactIssue::SimilarNameConflict { mentioned, known_entity, .. } if mentioned == "Bobby" && known_entity == "Bob")));

    let rel_rep = check("Bob is Alice's brother", &db, NOW_SECS, None).expect("check");
    assert!(rel_rep.issues.iter().any(|i| matches!(i, FactIssue::RelationContradiction { subject, text_claim, kg_fact, .. } if subject == "Bob" && text_claim == "brother_of" && kg_fact == "husband_of")));

    let raw = serde_json::to_string(&rel_rep).expect("ser");
    let val: serde_json::Value = serde_json::from_str(&raw).expect("val");
    assert!(
        val.get("issues").is_some()
            && val.get("checked_entities").is_some()
            && val.get("kg_triples_scanned").is_some()
    );
    assert_eq!(
        serde_json::from_str::<FactCheckReport>(&raw)
            .expect("de")
            .issues
            .len(),
        rel_rep.issues.len()
    );

    let ok_rep = check(
        "Bob and Alice went hiking together today.",
        &db,
        NOW_SECS,
        None,
    )
    .expect("check");
    assert!(ok_rep.issues.is_empty());
    assert!(
        ok_rep.checked_entities.iter().any(|e| e == "Bob")
            && ok_rep.checked_entities.iter().any(|e| e == "Alice")
    );

    let empty = check("", &db, NOW_SECS, None).expect("empty");
    assert!(empty.issues.is_empty() && empty.checked_entities.is_empty());
    assert_eq!(snap(&db), before);

    let (_t2, db2) = new_db();
    seed_triple(
        &db2,
        "Alice",
        "works_at",
        "Acme",
        NOW_SECS - 1000,
        Some(NOW_SECS),
    );
    assert!(
        !check("Alice works at Acme", &db2, NOW_SECS, None)
            .expect("eq")
            .issues
            .iter()
            .any(|i| matches!(i, FactIssue::StaleFact { .. }))
    );
    let stale = check("Alice works at Acme", &db2, NOW_SECS + 1, None).expect("after");
    assert!(stale.issues.iter().any(|i| matches!(i, FactIssue::StaleFact { subject, predicate, object, .. } if subject == "Alice" && predicate == "works_at" && object == "Acme")));

    let (_t3, db3) = new_db();
    assert!(
        check("Alice and Bob went to the store.", &db3, NOW_SECS, None)
            .expect("empty kg")
            .issues
            .is_empty()
    );
    seed_triple(&db3, "Alice", "works_at", "Acme", NOW_SECS - 86_400, None);
    let wall_now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time")
        .as_secs();
    assert!(
        !check("Alice works at Acme", &db3, wall_now, None)
            .expect("wall")
            .issues
            .iter()
            .any(|i| matches!(i, FactIssue::StaleFact { .. }))
    );

    let (_t4, db4) = new_db();
    seed_triple(&db4, "Kevyn", "works_at", "Acme", NOW_SECS - 86_400, None);
    let scoped = check(
        "Kevin is on the team.",
        &db4,
        NOW_SECS,
        Some(("mempal", None)),
    )
    .expect("scoped");
    assert!(
        scoped
            .issues
            .iter()
            .any(|i| matches!(i, FactIssue::SimilarNameConflict { .. }))
    );
    assert!(matches!(
        validate_scope(None, Some("design")),
        Err(FactCheckError::InvalidScope(_))
    ));
}

#[test]
fn test_cli_fact_check_stdin_and_kg_invalidate() {
    let (home, db) = CliHome::with_db();
    seed_triple(&db, "Bob", "husband_of", "Alice", NOW_SECS - 86_400, None);
    let out = home.run_stdin(
        &["fact-check", "-", "--now", NOW_RFC3339],
        "Bob is Alice's brother",
    );
    assert_ok(&out);
    assert_has(
        &stdout_str(&out),
        &["\"relation_contradiction\"", "\"husband_of\""],
    );

    let (h2, db2) = CliHome::with_db();
    let alice_id = seed_triple(
        &db2,
        "Alice",
        "owns",
        "AuthService",
        NOW_SECS - 86_400,
        None,
    );
    let bob_id = seed_triple(
        &db2,
        "Bob",
        "owns",
        "BillingService",
        NOW_SECS - 86_400,
        None,
    );
    drop(db2);
    assert!(
        h2.ok(&["kg", "invalidate", &alice_id])
            .contains(&format!("triple {alice_id} invalidated"))
    );
    assert!(
        h2.ok(&["kg", "invalidate", &alice_id])
            .contains("not found or already invalidated")
    );
    h2.ok(&["kg", "invalidate", &bob_id, "--valid-to", "1700000000"]);
    let reopened = h2.db();
    assert!(
        reopened
            .query_triples(None, None, None, true)
            .expect("active")
            .is_empty()
    );
    assert_eq!(
        reopened.timeline_for_entity("Bob").expect("tl")[0]
            .valid_to
            .as_deref(),
        Some("1700000000")
    );

    let (h3, db3) = CliHome::with_db();
    let id = seed_triple(&db3, "Alice", "works_at", "Acme", NOW_SECS - 86_400, None);
    drop(db3);
    for bad in [
        "2026-01-01",
        "2026-01-01T00:00:00Z",
        "",
        "-100",
        "not-a-timestamp",
    ] {
        let err = h3.err(&["kg", "invalidate", &id, &format!("--valid-to={bad}")]);
        assert!(
            err.to_ascii_lowercase().contains("unix epoch seconds"),
            "bad={bad} err={err}"
        );
    }
    let active = h3
        .db()
        .query_triples(None, None, None, true)
        .expect("active");
    assert_eq!(
        (active.len(), active[0].id.as_str(), &active[0].valid_to),
        (1, id.as_str(), &None)
    );

    h3.ok(&["kg", "invalidate", &id, "--valid-to", "1000000000"]);
    let db3 = h3.db();
    assert!(
        db3.query_triples(None, None, None, true)
            .expect("active")
            .is_empty()
    );
    let rep = check("Alice works at Acme", &db3, NOW_SECS, None).expect("check");
    assert!(rep.issues.iter().any(|i| matches!(i, FactIssue::StaleFact { triple_id, subject, predicate, object, valid_to } if triple_id == &id && subject == "Alice" && predicate == "works_at" && object == "Acme" && valid_to == "1000000000")));
    drop(db3);

    let fc = h3.run_stdin(
        &["fact-check", "-", "--now", NOW_RFC3339],
        "Alice works at Acme",
    );
    assert_ok(&fc);
    assert_has(&stdout_str(&fc), &["\"stale_fact\"", "\"1000000000\""]);
}
