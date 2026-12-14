mod common;

use common::{
    CliHome, assert_has, assert_json, evidence_drawer, evidence_link, insert_with_vec,
    knowledge_card, knowledge_drawer, vec384,
};
use mempal::core::db::Database;
use mempal::core::types::{
    KnowledgeEvidenceRole::Supporting, KnowledgeStatus::Promoted, KnowledgeTier::Shu,
    RuntimeAdoptionFilter,
};
use serde_json::{Value, json};

fn seed_brief(db: &Database) {
    let mut ev = evidence_drawer(
        "brief_evidence_alice",
        "Alice pricing meeting: three unresolved action items remain before the next call.",
        "brief",
    );
    ev.importance = 3;
    insert_with_vec(db, &ev, &vec384(0.25));

    let mut kn = knowledge_drawer(
        "brief_knowledge_alice",
        "brief",
        Shu,
        Promoted,
        "Alice pricing has unresolved action items.",
        "Use the Alice pricing evidence before making commitments.",
    );
    kn.importance = 4;
    kn.supporting_refs = vec!["brief_evidence_alice".into()];
    insert_with_vec(db, &kn, &vec384(0.25));

    let card = knowledge_card(
        "brief_card_alice",
        Shu,
        Promoted,
        "general",
        "Alice pricing card: pricing risk needs review.",
    );
    db.insert_knowledge_card(&card).expect("card");
    let link = evidence_link(
        "link_brief_card_alice_brief_evidence_alice",
        "brief_card_alice",
        "brief_evidence_alice",
        Supporting,
    );
    db.insert_knowledge_evidence_link(&link).expect("link");
}

#[test]
fn test_cli_brief_json_plain_empty_and_invalid_format() {
    let (home, db) = CliHome::with_db();
    seed_brief(&db);

    let brief: Value = serde_json::from_str(&home.ok_embed_s(
        "Alice pricing",
        vec384(0.25),
        "brief 'Alice pricing' --format json",
    ))
    .expect("brief json");
    assert_json(
        &brief,
        json!({"query": "Alice pricing", "key_facts.0.citation.drawer_id": "brief_knowledge_alice", "key_facts.0.citation.source_file": "knowledge://project/brief/brief_knowledge_alice", "cards.0.card_id": "brief_card_alice", "cards.0.evidence_citations.0.evidence_drawer_id": "brief_evidence_alice"}),
    );
    assert!(
        brief["summary"]["narrative"]
            .as_str()
            .expect("n")
            .contains("cited")
    );
    assert!(!brief["key_facts"].as_array().expect("kf").is_empty());
    assert!(!brief["evidence"].as_array().expect("ev").is_empty());
    assert_eq!(brief["evidence"][0]["citation"]["provenance"], "human");
    assert!(
        brief["key_facts"][0]["citation"]
            .get("provenance")
            .is_none()
    );
    assert!(brief["cards"][0]["citation"].get("provenance").is_none());
    assert!(
        brief["uncertainty"].is_array()
            && !brief["next_actions"].as_array().expect("na").is_empty()
    );
    assert!(
        db.list_runtime_adoption_events(&RuntimeAdoptionFilter::default(), 10)
            .expect("e")
            .is_empty()
    );

    let plain = home.ok_embed_s("Alice pricing", vec384(0.25), "brief 'Alice pricing'");
    assert_has(
        &plain,
        &[
            "## Summary",
            "## Key Facts",
            "## Evidence",
            "## Uncertainty",
            "## Next Actions",
            "drawer: brief_knowledge_alice",
            "source: knowledge://project/brief/brief_knowledge_alice",
        ],
    );

    let (empty_home, _edb) = CliHome::with_db();
    let eb: Value = serde_json::from_str(&empty_home.ok_embed_s(
        "Unknown account",
        vec384(0.25),
        "brief 'Unknown account' --format json",
    ))
    .expect("empty brief json");
    assert_eq!(eb["evidence"].as_array().expect("ev").len(), 0);
    assert!(
        eb["uncertainty"]
            .as_array()
            .expect("u")
            .iter()
            .any(|i| i["kind"] == "no_evidence")
    );
    assert!(
        eb["next_actions"]
            .as_array()
            .expect("na")
            .iter()
            .any(|i| i.as_str().expect("s").contains("Ingest"))
    );
    assert!(
        empty_home
            .err_s("brief 'Alice pricing' --format yaml")
            .contains("unsupported brief format")
    );
}
