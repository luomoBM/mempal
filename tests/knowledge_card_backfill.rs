mod common;

use common::{
    CliHome, assert_has, assert_json, evidence_drawer, knowledge_card, knowledge_drawer, svec,
    table_count,
};
use mempal::core::db::Database;
use mempal::core::types::{
    Drawer, KnowledgeCardFilter, KnowledgeEventType,
    KnowledgeEvidenceRole::{Counterexample, Supporting, Teaching, Verification},
    KnowledgeStatus::Promoted,
    KnowledgeTier::Shu,
};
use mempal::knowledge_card_backfill::{
    KnowledgeCardBackfillApplyOptions, KnowledgeCardBackfillApplyResult,
    KnowledgeCardBackfillStatus, apply_backfill, build_backfill_report, prospective_card_id,
};
use serde_json::json;

fn kn(id: &str, field: &str) -> Drawer {
    let mut d = knowledge_drawer(
        id,
        "knowledge",
        Shu,
        Promoted,
        &format!("Statement for {id}."),
        &format!("Content for {id}."),
    );
    d.field = field.into();
    d.anchor_id = "repo://mempal".into();
    d.supporting_refs = svec(&["drawer_evidence"]);
    d
}

fn ev(id: &str) -> Drawer {
    let mut d = evidence_drawer(id, &format!("Evidence for {id}."), "evidence");
    d.field = "rust".into();
    d.anchor_id = "repo://mempal".into();
    d
}

fn seed_existing_card(db: &Database, source_drawer_id: &str) {
    let mut c = knowledge_card(
        &prospective_card_id(source_drawer_id),
        Shu,
        Promoted,
        "rust",
        "Existing card.",
    );
    c.anchor_id = "repo://mempal".into();
    db.insert_knowledge_card(&c).expect("existing card");
}

fn run_apply(db: &Database, execute: bool) -> KnowledgeCardBackfillApplyResult {
    apply_backfill(
        db,
        &KnowledgeCardFilter::default(),
        KnowledgeCardBackfillApplyOptions { execute },
    )
    .expect("apply")
}

#[test]
fn test_knowledge_card_backfill_report_and_side_effects() {
    let (_home, db) = CliHome::with_db();
    db.insert_drawer(&kn("drawer_ready", "rust"))
        .expect("ready");
    let mut missing = kn("drawer_missing", "rust");
    missing.statement = None;
    missing.tier = None;
    db.insert_drawer(&missing).expect("missing");
    db.insert_drawer(&kn("drawer_existing", "rust"))
        .expect("existing");
    seed_existing_card(&db, "drawer_existing");

    let (d_before, c_before) = (
        db.drawer_count().expect("d"),
        db.knowledge_card_count().expect("c"),
    );
    let report = build_backfill_report(&db, &KnowledgeCardFilter::default()).expect("report");
    assert_eq!(report.ready_count, 1);
    assert_eq!(report.skipped_count, 1);
    assert_eq!(report.already_exists_count, 1);

    let find = |id: &str| {
        report
            .candidates
            .iter()
            .find(|i| i.source_drawer_id == id)
            .expect("cand")
    };
    let ready = find("drawer_ready");
    assert_eq!(ready.status, KnowledgeCardBackfillStatus::Ready);
    assert_eq!(
        ready.prospective_card_id,
        prospective_card_id("drawer_ready")
    );

    let skipped = find("drawer_missing");
    assert_eq!(skipped.status, KnowledgeCardBackfillStatus::Skipped);
    assert!(
        skipped.reasons.contains(&"missing statement".into())
            && skipped.reasons.contains(&"missing tier".into())
    );
    assert_eq!(
        find("drawer_existing").status,
        KnowledgeCardBackfillStatus::AlreadyExists
    );

    for _ in 0..2 {
        assert_eq!(
            build_backfill_report(&db, &KnowledgeCardFilter::default())
                .expect("r")
                .ready_count,
            1
        );
    }
    assert_eq!(db.drawer_count().expect("d"), d_before);
    assert_eq!(db.knowledge_card_count().expect("c"), c_before);
}

#[test]
fn test_knowledge_card_backfill_apply_dry_run_execute_idempotent_and_invalid_refs() {
    let (_home, db) = CliHome::with_db();
    db.insert_drawer(&ev("drawer_evidence")).expect("ev");
    db.insert_drawer(&kn("drawer_ready", "rust")).expect("kn");
    let counts = |db: &Database| {
        (
            db.drawer_count().expect("d"),
            db.knowledge_card_count().expect("c"),
            table_count(db, "knowledge_evidence_links"),
            table_count(db, "knowledge_events"),
        )
    };
    let before = counts(&db);
    let dry = run_apply(&db, false);
    assert!(dry.dry_run && dry.link_errors.is_empty());
    assert_eq!(dry.ready_count, 1);
    assert_eq!(dry.created_count, 0);
    assert_eq!(dry.linked_count, 0);
    assert_eq!(dry.event_count, 0);
    assert_eq!(counts(&db), before);

    let (_h2, db2) = CliHome::with_db();
    for id in ["d_sup", "d_ver", "d_cex", "d_teach"] {
        db2.insert_drawer(&ev(id)).expect("ev");
    }
    let mut d = kn("drawer_ready", "rust");
    d.supporting_refs = svec(&["d_sup"]);
    d.verification_refs = svec(&["d_ver"]);
    d.counterexample_refs = svec(&["d_cex"]);
    d.teaching_refs = svec(&["d_teach"]);
    db2.insert_drawer(&d).expect("kn");

    let first = run_apply(&db2, true);
    let card_id = prospective_card_id("drawer_ready");
    assert!(!first.dry_run && first.link_errors.is_empty());
    assert_eq!(first.created_count, 1);
    assert_eq!(first.linked_count, 4);
    assert_eq!(first.event_count, 1);
    let card = db2.get_knowledge_card(&card_id).expect("g").expect("e");
    assert_eq!(card.statement, "Statement for drawer_ready.");
    let mut roles: Vec<_> = db2
        .knowledge_evidence_links(&card_id)
        .expect("l")
        .into_iter()
        .map(|l| l.role)
        .collect();
    roles.sort_by_key(|r| format!("{r:?}"));
    assert_eq!(
        roles,
        vec![Counterexample, Supporting, Teaching, Verification]
    );
    let evs = db2.knowledge_events(&card_id).expect("e");
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0].event_type, KnowledgeEventType::Created);

    let l_before = table_count(&db2, "knowledge_evidence_links");
    let e_before = table_count(&db2, "knowledge_events");
    let second = run_apply(&db2, true);
    assert_eq!(second.created_count, 0);
    assert_eq!(second.already_exists_count, 1);
    assert_eq!(table_count(&db2, "knowledge_evidence_links"), l_before);
    assert_eq!(table_count(&db2, "knowledge_events"), e_before);

    let (_h3, db3) = CliHome::with_db();
    db3.insert_drawer(&ev("drawer_evidence")).expect("ev");
    let mut d3 = kn("drawer_ready", "rust");
    d3.supporting_refs = svec(&["drawer_evidence", "drawer_missing"]);
    db3.insert_drawer(&d3).expect("kn");
    let res = run_apply(&db3, true);
    assert_eq!(res.created_count, 1);
    assert_eq!(res.linked_count, 1);
    assert_eq!(res.link_errors.len(), 1);
    assert_eq!(res.link_errors[0].card_id, card_id);
    assert_eq!(res.link_errors[0].evidence_drawer_id, "drawer_missing");
    assert!(db3.get_knowledge_card(&card_id).expect("g").is_some());
}

#[test]
fn test_cli_knowledge_card_backfill_plan_apply_filters_and_invalid_formats() {
    let (home, db) = CliHome::with_db();
    db.insert_drawer(&ev("drawer_evidence")).expect("ev");
    db.insert_drawer(&kn("drawer_rust", "rust")).expect("rust");
    db.insert_drawer(&kn("drawer_docs", "docs")).expect("docs");
    let mut missing = kn("drawer_missing", "rust");
    missing.statement = None;
    db.insert_drawer(&missing).expect("missing");
    db.insert_drawer(&kn("drawer_existing", "rust"))
        .expect("existing");
    seed_existing_card(&db, "drawer_existing");

    let plan_plain = home.ok_s("knowledge-card backfill-plan");
    assert_has(
        &plan_plain,
        &[
            "ready=2 skipped=1 already_exists=1",
            "drawer_rust",
            &prospective_card_id("drawer_rust"),
        ],
    );

    let plan_json = home.json_s("knowledge-card backfill-plan --field rust --format json");
    assert_eq!(plan_json["ready_count"], 1);
    let cands = plan_json["candidates"].as_array().expect("cands");
    assert!(cands.iter().any(|c| c["source_drawer_id"] == "drawer_rust"));
    assert!(!cands.iter().any(|c| c["source_drawer_id"] == "drawer_docs"));

    assert_has(
        &home.ok_s("knowledge-card backfill-apply"),
        &["dry_run=true", "created_count=0"],
    );
    assert_eq!(db.knowledge_card_count().expect("c"), 1);

    let exec = home.json_s("knowledge-card backfill-apply --execute --field rust --format json");
    assert_json(
        &exec,
        json!({"dry_run": false, "created_count": 1, "linked_count": 1}),
    );
    assert!(
        db.get_knowledge_card(&prospective_card_id("drawer_rust"))
            .expect("g")
            .is_some()
    );
    assert!(
        db.get_knowledge_card(&prospective_card_id("drawer_docs"))
            .expect("g")
            .is_none()
    );

    assert!(
        home.err_s("knowledge-card backfill-plan --format yaml")
            .contains("unsupported knowledge-card backfill-plan format")
    );
    assert!(
        home.err_s("knowledge-card backfill-apply --format yaml")
            .contains("unsupported knowledge-card backfill-apply format")
    );
}
