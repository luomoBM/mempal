mod common;

use std::fs;

use common::{CliHome, assert_json, assert_ok, start_embedding_stub, vec384};
use mempal::core::types::{
    KnowledgeCardFilter,
    KnowledgeEvidenceRole::{Supporting, Verification},
    KnowledgeStatus::Promoted,
    MemoryKind, RuntimeAdoptionFilter,
};
use serde_json::{Value, json};

fn run_embed_json(home: &CliHome, cmd: &str, fragment: &str) -> Value {
    let (endpoint, handle) = start_embedding_stub(1, 1, fragment, true, vec384(0.25));
    home.write_api_config(&endpoint);
    let out = home.run_s(cmd);
    handle.join().expect("join stub");
    assert_ok(&out);
    serde_json::from_slice(&out.stdout).expect("parse json")
}

#[test]
fn test_cli_self_evolution_replay_research_to_context_to_adoption() {
    let home = CliHome::new();
    let report = home.path().join("research-report.json");
    fs::write(
        &report,
        json!({
            "report_id": "research_p71_loop", "title": "Self-evolution loop replay",
            "sources": [{"id": "src_1", "url": "https://example.invalid/p71"}],
            "findings": [{"summary": "Research findings must enter memory as evidence before runtime adoption."}],
            "candidate_insights": [{"statement": "Research-backed tool guidance should be promoted only through evidence gates."}]
        })
        .to_string(),
    )
    .expect("write report");

    let ing = run_embed_json(
        &home,
        &format!(
            "phase3 research-ingest-plan '{}' --execute --format json",
            report.display()
        ),
        "Research findings must enter memory as evidence before runtime adoption.",
    );
    assert_json(
        &ing,
        json!({"valid": true, "writes": true, "created_count": 1}),
    );
    let ev_id = ing["evidence_drawers"][0]["drawer_id"]
        .as_str()
        .expect("ev id");

    let stmt = "Research-backed tool guidance should be promoted only through evidence gates.";
    let card = home.json_s(&format!(
        "knowledge-card create --id card_p71_loop --statement '{stmt}' --content 'P71 replay card distilled from research evidence.' --tier qi --status candidate --field general --anchor-kind repo --anchor-id repo://legacy --intent-tag research --workflow-bias evidence-gate --tool-need mempal --format json"
    ));
    assert_eq!(card["status"], "candidate");

    home.ok_s(&format!(
        "knowledge-card link card_p71_loop {ev_id} --role supporting"
    ));
    let prom = home.json_s(&format!(
        "knowledge-card promote card_p71_loop --status promoted --verification-ref {ev_id} --reason 'P71 replay verified the research-backed card.' --format json"
    ));
    assert_json(
        &prom,
        json!({"old_status": "candidate", "new_status": "promoted", "gate.allowed": true}),
    );

    let ctx = run_embed_json(
        &home,
        "context 'research-backed tool guidance' --include-cards --format json",
        "research-backed tool guidance",
    );
    let item = ctx["sections"]
        .as_array()
        .expect("s")
        .iter()
        .flat_map(|s| s["items"].as_array().expect("i"))
        .find(|i| i["card_id"] == "card_p71_loop")
        .expect("promoted card in context");
    assert_eq!(item["text"], stmt);
    assert!(
        item["evidence_citations"]
            .as_array()
            .expect("c")
            .iter()
            .any(|c| c["evidence_drawer_id"] == ev_id && c["role"] == "supporting")
    );

    let adopt = home.json_s(
        "phase3 adoption record-checked --track card_context --signal accepted --feature include_cards --query 'research-backed tool guidance' --card-id card_p71_loop --research-report-id research_p71_loop --note 'P71 replay context returned the promoted research-backed card.' --format json",
    );
    assert_json(
        &adopt,
        json!({"writes": true, "blocked": false, "record_quality.quality": "ready"}),
    );

    let db = home.db();
    assert_eq!(
        db.get_drawer(ev_id).expect("g").expect("e").memory_kind,
        MemoryKind::Evidence
    );
    assert_eq!(
        db.get_knowledge_card("card_p71_loop")
            .expect("g")
            .expect("e")
            .status,
        Promoted
    );
    let links = db.knowledge_evidence_links("card_p71_loop").expect("links");
    assert!(
        links
            .iter()
            .any(|l| l.evidence_drawer_id == ev_id && l.role == Supporting)
    );
    assert!(
        links
            .iter()
            .any(|l| l.evidence_drawer_id == ev_id && l.role == Verification)
    );
    assert_eq!(db.knowledge_events("card_p71_loop").expect("ev").len(), 1);
    let evs = db
        .list_runtime_adoption_events(&RuntimeAdoptionFilter::default(), 10)
        .expect("ad");
    assert_eq!((evs.len(), evs[0].feature.as_str()), (1, "include_cards"));
}

#[test]
fn test_cli_self_evolution_replay_invalid_research_no_artifacts() {
    let home = CliHome::new();
    let bad = home.path().join("bad-research-report.json");
    fs::write(&bad, "{}").expect("write");
    let rep = home.json_s(&format!(
        "phase3 research-ingest-plan '{}' --execute --format json",
        bad.display()
    ));
    assert_json(&rep, json!({"valid": false, "writes": false}));
    let db = home.db();
    assert!(db.top_drawers(10).expect("d").is_empty());
    assert!(
        db.list_knowledge_cards(&KnowledgeCardFilter::default())
            .expect("c")
            .is_empty()
    );
    assert!(
        db.list_runtime_adoption_events(&RuntimeAdoptionFilter::default(), 10)
            .expect("a")
            .is_empty()
    );
}
