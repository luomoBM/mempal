mod common;

use std::path::Path;

use common::{
    CliHome, StubEmbedder, assert_json, evidence_drawer, evidence_link, insert_with_vec,
    knowledge_card, new_db, table_count, vec384,
};
use mempal::core::db::Database;
use mempal::core::types::{
    KnowledgeEvidenceRole::Supporting,
    KnowledgeStatus::{self, Candidate, Canonical, Promoted},
    KnowledgeTier::Shu,
    MemoryDomain::Project,
};
use mempal::knowledge_card_retrieval::{KnowledgeCardRetrievalRequest, retrieve_knowledge_cards};
use mempal::search::{SearchOptions, search_with_options};
use serde_json::{Value, json};

fn seed_ev(db: &Database, id: &str, body: &str) {
    let mut d = evidence_drawer(id, body, "retrieval");
    d.source_file = Some(format!("tests://retrieval/{id}.md"));
    d.importance = 3;
    insert_with_vec(db, &d, &vec384(0.25));
}

fn seed_card_link(
    db: &Database,
    cid: &str,
    st: KnowledgeStatus,
    stmt: &str,
    lid: &str,
    ev_id: &str,
) {
    db.insert_knowledge_card(&knowledge_card(cid, Shu, st, "general", stmt))
        .expect("card");
    db.insert_knowledge_evidence_link(&evidence_link(lid, cid, ev_id, Supporting))
        .expect("link");
}

fn req(query: &str, cwd: &Path, top_k: usize) -> KnowledgeCardRetrievalRequest {
    KnowledgeCardRetrievalRequest {
        query: query.into(),
        domain: Project,
        field: "general".into(),
        cwd: cwd.to_path_buf(),
        top_k,
        evidence_top_k: 10,
    }
}

#[test]
fn test_cli_knowledge_card_retrieve_rejects_zero_top_k() {
    let (home, _db) = CliHome::with_db();
    assert!(
        home.err_s("knowledge-card retrieve alpha --top-k 0 --format json")
            .contains("--top-k must be greater than 0")
    );
}

#[tokio::test]
async fn test_cli_knowledge_card_retrieve_json_returns_active_card() {
    let (home, db) = CliHome::with_db();
    seed_ev(
        &db,
        "drawer_ev_active",
        "alpha evidence supports a reusable method",
    );
    seed_card_link(
        &db,
        "card_active",
        Promoted,
        "Alpha method should be reused.",
        "link_active",
        "drawer_ev_active",
    );

    let out = home.ok_embed_s(
        "alpha evidence",
        vec384(0.25),
        "knowledge-card retrieve 'alpha evidence' --format json --top-k 5",
    );
    let v: Value = serde_json::from_str(&out).expect("retrieve json");
    assert_json(
        &v[0],
        json!({"card.id": "card_active", "evidence_citations.0.evidence_drawer_id": "drawer_ev_active", "evidence_citations.0.role": "supporting", "evidence_citations.0.source_file": "tests://retrieval/drawer_ev_active.md"}),
    );
    assert!(v[0]["evidence_citations"][0]["score"].is_number());
}

#[tokio::test]
async fn test_card_retrieve_excludes_candidate_and_returns_canonical_citations() {
    let (tmp, db) = new_db();
    seed_ev(&db, "drawer_ev", "alpha evidence");
    seed_card_link(
        &db,
        "card_promoted",
        Promoted,
        "Promoted card.",
        "link_promoted",
        "drawer_ev",
    );
    seed_card_link(
        &db,
        "card_candidate",
        Candidate,
        "Candidate card.",
        "link_candidate",
        "drawer_ev",
    );

    let results = retrieve_knowledge_cards(&db, &StubEmbedder::d384(), req("alpha", tmp.path(), 5))
        .await
        .expect("cards");
    assert_eq!(
        (results.len(), results[0].card.id.as_str()),
        (1, "card_promoted")
    );

    let (tmp2, db2) = new_db();
    seed_ev(&db2, "drawer_ev_canon", "alpha canon evidence");
    seed_card_link(
        &db2,
        "card_canon",
        Canonical,
        "Canonical card retrieval works.",
        "link_canon",
        "drawer_ev_canon",
    );
    let canon = retrieve_knowledge_cards(
        &db2,
        &StubEmbedder::d384(),
        req("alpha canon", tmp2.path(), 3),
    )
    .await
    .expect("canon");
    assert_eq!((canon.len(), canon[0].card.id.as_str()), (1, "card_canon"));
    assert_eq!(
        canon[0].evidence_citations[0].evidence_drawer_id,
        "drawer_ev_canon"
    );
}

#[tokio::test]
async fn test_card_retrieve_has_no_db_side_effects_and_preserves_search_boundary() {
    let (tmp, db) = new_db();
    seed_ev(&db, "drawer_ev_side", "alpha evidence");
    seed_card_link(
        &db,
        "card_side",
        Promoted,
        "Side effect card.",
        "link_side",
        "drawer_ev_side",
    );
    let snap = || {
        (
            db.drawer_count().expect("d"),
            db.knowledge_card_count().expect("c"),
            table_count(&db, "knowledge_evidence_links"),
            table_count(&db, "knowledge_events"),
        )
    };
    let before = snap();

    let _ = retrieve_knowledge_cards(&db, &StubEmbedder::d384(), req("alpha", tmp.path(), 5))
        .await
        .expect("cards");
    assert_eq!(snap(), before);

    let search = search_with_options(
        &db,
        &StubEmbedder::d384(),
        "alpha",
        Some("mempal"),
        Some("retrieval"),
        SearchOptions::default(),
        5,
    )
    .await
    .expect("search");
    assert!(
        search.iter().any(|r| r.drawer_id == "drawer_ev_side")
            && search.iter().all(|r| r.drawer_id != "card_side")
    );
}
