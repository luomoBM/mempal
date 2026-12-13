mod common;

use common::{
    CliHome, assert_json, evidence_drawer, evidence_link, knowledge_card, knowledge_drawer,
};
use mempal::core::db::Database;
use mempal::core::types::{
    KnowledgeEventType,
    KnowledgeEvidenceRole::{Counterexample, Supporting, Verification},
    KnowledgeStatus::{self, Candidate, Demoted, Promoted},
    KnowledgeTier::{self, DaoRen, Qi, Shu},
};
use serde_json::json;

fn seed_card(db: &Database, id: &str, tier: KnowledgeTier, status: KnowledgeStatus, field: &str) {
    let mut c = knowledge_card(id, tier, status, field, &format!("Statement for {id}."));
    c.anchor_id = "repo://mempal".into();
    db.insert_knowledge_card(&c).expect("insert card");
}

fn seed_ev(db: &Database, id: &str) {
    db.insert_drawer(&evidence_drawer(id, "Evidence body.", "phase2"))
        .expect("ev");
}

#[test]
fn test_cli_knowledge_card_create_get_list_and_invalid_format() {
    let (home, db) = CliHome::with_db();
    let created = home.ok_s(
        "knowledge-card create --id card_cli --statement 'Evidence-backed knowledge cards are managed separately.' --content 'Cards store distilled statements and link back to raw evidence drawers.' --tier dao_ren --status promoted --domain project --field rust --anchor-kind repo --anchor-id repo://mempal --intent-tag memory --tool-need cargo",
    );
    assert!(created.contains("card_id=card_cli"));

    let v = home.json_s("knowledge-card get card_cli --format json");
    assert_json(
        &v,
        json!({"id": "card_cli", "statement": "Evidence-backed knowledge cards are managed separately.", "tier": "dao_ren", "status": "promoted", "domain": "project", "field": "rust", "anchor_kind": "repo", "anchor_id": "repo://mempal", "trigger_hints.intent_tags.0": "memory"}),
    );

    let gen_out = home.ok_s(
        "knowledge-card create --statement 'Generated card ids are stable.' --content 'CLI hashes card metadata.' --tier shu --status promoted --field rust --anchor-id repo://mempal",
    );
    let gen_id = gen_out
        .split_whitespace()
        .find_map(|p| p.strip_prefix("card_id="))
        .expect("gen id");
    assert!(gen_id.starts_with("card_"));
    assert!(
        home.ok(&["knowledge-card", "get", gen_id])
            .contains("Generated card ids are stable.")
    );

    seed_card(&db, "card_match", DaoRen, Promoted, "rust");
    seed_card(&db, "card_wrong_tier", Shu, Promoted, "rust");
    seed_card(&db, "card_wrong_field", DaoRen, Promoted, "docs");
    let listed = home.ok_s("knowledge-card list --tier dao_ren --status promoted --field rust");
    assert!(
        listed.contains("card_match")
            && !listed.contains("card_wrong_tier")
            && !listed.contains("card_wrong_field")
    );
    assert!(
        home.err_s("knowledge-card list --format yaml")
            .contains("unsupported knowledge-card format")
    );
}

#[test]
fn test_cli_knowledge_card_link_events_gate_promote_and_demote() {
    let (home, db) = CliHome::with_db();
    seed_card(&db, "card_cli", Shu, Promoted, "rust");
    seed_ev(&db, "drawer_evidence");
    db.insert_drawer(&knowledge_drawer(
        "drawer_knowledge",
        "phase2",
        Shu,
        Promoted,
        "Knowledge statement.",
        "Knowledge body.",
    ))
    .expect("kn");

    assert!(
        home.ok_s("knowledge-card link card_cli drawer_evidence --role supporting")
            .contains("link_id=")
    );
    assert!(
        home.err_s("knowledge-card link card_cli drawer_knowledge --role supporting")
            .contains("must be an evidence drawer")
    );

    assert!(
        home.ok_s("knowledge-card event card_cli --type created --reason seeded --actor codex")
            .contains("event_id=")
    );
    let evs = home.json_s("knowledge-card events card_cli --format json");
    assert_eq!(evs.as_array().expect("events").len(), 1);
    assert_json(
        &evs[0],
        json!({"card_id": "card_cli", "event_type": "created", "reason": "seeded", "actor": "codex"}),
    );

    seed_card(&db, "card_gate", Shu, Promoted, "rust");
    for id in [
        "drawer_supporting",
        "drawer_verification",
        "drawer_counterexample",
    ] {
        seed_ev(&db, id);
    }
    db.insert_knowledge_evidence_link(&evidence_link(
        "l_sup",
        "card_gate",
        "drawer_supporting",
        Supporting,
    ))
    .expect("l1");
    db.insert_knowledge_evidence_link(&evidence_link(
        "l_ver",
        "card_gate",
        "drawer_verification",
        Verification,
    ))
    .expect("l2");
    let gate = home.json_s("knowledge-card gate card_gate --target-status promoted --format json");
    assert_json(
        &gate,
        json!({"card_id": "card_gate", "allowed": true, "evidence_counts.supporting": 1, "evidence_counts.verification": 1}),
    );

    seed_card(&db, "card_promote", Qi, Candidate, "rust");
    db.insert_knowledge_evidence_link(&evidence_link(
        "l_ps",
        "card_promote",
        "drawer_supporting",
        Supporting,
    ))
    .expect("l3");
    let prom = home.json_s("knowledge-card promote card_promote --status promoted --verification-ref drawer_verification --reason 'verified in CLI test' --format json");
    assert_json(
        &prom,
        json!({"old_status": "candidate", "new_status": "promoted"}),
    );
    assert_eq!(
        db.get_knowledge_card("card_promote")
            .expect("g")
            .expect("e")
            .status,
        Promoted
    );
    let p_evs = db.knowledge_events("card_promote").expect("evs");
    assert_eq!(
        (p_evs.len(), &p_evs[0].event_type),
        (1, &KnowledgeEventType::Promoted)
    );

    seed_card(&db, "card_blocked", Shu, Promoted, "rust");
    let blk = home.err_s("knowledge-card promote card_blocked --status promoted --verification-ref drawer_verification --reason 'missing support'");
    assert!(blk.contains("promotion gate failed"), "{blk}");
    assert_eq!(
        db.get_knowledge_card("card_blocked")
            .expect("g")
            .expect("e")
            .status,
        Promoted
    );
    assert_eq!(
        db.knowledge_evidence_links("card_blocked")
            .expect("l")
            .len(),
        0
    );
    assert_eq!(db.knowledge_events("card_blocked").expect("e").len(), 0);

    seed_card(&db, "card_demote", Shu, Promoted, "rust");
    let dem = home.json_s("knowledge-card demote card_demote --status demoted --evidence-ref drawer_counterexample --reason contradicted --reason-type contradicted --format json");
    assert_json(
        &dem,
        json!({"old_status": "promoted", "new_status": "demoted"}),
    );
    assert_eq!(
        db.get_knowledge_card("card_demote")
            .expect("g")
            .expect("e")
            .status,
        Demoted
    );
    assert_eq!(
        db.knowledge_evidence_links("card_demote").expect("l")[0].role,
        Counterexample
    );
    let d_evs = db.knowledge_events("card_demote").expect("e");
    assert_eq!(
        (d_evs.len(), &d_evs[0].event_type),
        (1, &KnowledgeEventType::Demoted)
    );
}
