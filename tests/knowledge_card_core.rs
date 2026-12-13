mod common;

use common::{evidence_drawer, evidence_link, knowledge_card, knowledge_drawer, new_db, svec};
use mempal::core::types::{
    AnchorKind::{Global as GKind, Worktree},
    KnowledgeCard, KnowledgeCardEvent, KnowledgeCardFilter, KnowledgeEventType,
    KnowledgeEvidenceRole::{Supporting, Verification},
    KnowledgeStatus::{Candidate, Canonical, Demoted, Promoted},
    KnowledgeTier::{DaoRen, DaoTian, Shu},
    MemoryDomain::{Global as GDom, Project},
    TriggerHints,
};
use serde_json::json;

fn rich_card(id: &str) -> KnowledgeCard {
    KnowledgeCard {
        anchor_id: "repo://mempal".into(),
        scope_constraints: Some("Only applies to Rust code.".into()),
        trigger_hints: Some(TriggerHints {
            intent_tags: svec(&["debugging"]),
            workflow_bias: svec(&["test-first"]),
            tool_needs: svec(&["cargo"]),
        }),
        ..knowledge_card(
            id,
            Shu,
            Promoted,
            "debugging",
            &format!("Statement for {id}."),
        )
    }
}

fn card_event(id: &str, card_id: &str, event_type: KnowledgeEventType) -> KnowledgeCardEvent {
    KnowledgeCardEvent {
        id: id.into(),
        card_id: card_id.into(),
        event_type,
        from_status: Some(Candidate),
        to_status: Some(Promoted),
        reason: "validated by evidence".into(),
        actor: Some("codex".into()),
        metadata: Some(json!({"verification_refs": ["drawer_ev_linkable"], "score": 1})),
        created_at: "1710000000".into(),
    }
}

#[test]
fn test_knowledge_card_crud_and_filters() {
    let (_tmp, db) = new_db();
    let mut c = rich_card("card_roundtrip");
    db.insert_knowledge_card(&c).expect("insert");
    let loaded = db
        .get_knowledge_card("card_roundtrip")
        .expect("g")
        .expect("e");
    assert_eq!(loaded, c);
    assert_eq!(
        loaded.trigger_hints.expect("hints").tool_needs,
        vec!["cargo"]
    );

    c.statement = "Updated statement.".into();
    c.content = "Updated content.".into();
    c.status = Demoted;
    c.scope_constraints = Some("Updated constraints.".into());
    c.trigger_hints = None;
    c.created_at = "9999999999".into();
    c.updated_at = "1710009999".into();
    assert!(db.update_knowledge_card(&c).expect("update"));
    let u = db
        .get_knowledge_card("card_roundtrip")
        .expect("g")
        .expect("e");
    assert_eq!(
        (u.id.as_str(), u.created_at.as_str(), u.updated_at.as_str()),
        ("card_roundtrip", "1710000000", "1710009999")
    );
    assert_eq!(
        (u.statement.as_str(), u.status, u.trigger_hints),
        ("Updated statement.", Demoted, None)
    );

    let (_t2, db2) = new_db();
    let rust = KnowledgeCard {
        tier: DaoRen,
        field: "software-engineering".into(),
        anchor_kind: Worktree,
        anchor_id: "worktree:///tmp/mempal".into(),
        ..rich_card("card_rust")
    };
    let global = KnowledgeCard {
        tier: DaoTian,
        status: Canonical,
        domain: GDom,
        field: "epistemics".into(),
        anchor_kind: GKind,
        anchor_id: "global://all".into(),
        ..rich_card("card_global")
    };
    db2.insert_knowledge_card(&rust).expect("rust");
    db2.insert_knowledge_card(&global).expect("global");

    let f_tier = KnowledgeCardFilter {
        tier: Some(DaoTian),
        ..Default::default()
    };
    assert_eq!(
        db2.list_knowledge_cards(&f_tier).expect("tier"),
        vec![global]
    );
    let f_multi = KnowledgeCardFilter {
        domain: Some(Project),
        field: Some("software-engineering".into()),
        anchor_kind: Some(Worktree),
        anchor_id: Some("worktree:///tmp/mempal".into()),
        ..Default::default()
    };
    assert_eq!(
        db2.list_knowledge_cards(&f_multi).expect("field"),
        vec![rust]
    );
}

#[test]
fn test_knowledge_links_and_events_validation_and_scoping() {
    let (_tmp, db) = new_db();
    for id in ["card_a", "card_b"] {
        db.insert_knowledge_card(&rich_card(id)).expect("card");
    }
    db.insert_drawer(&evidence_drawer("drawer_ev_a", "Evidence body.", "phase2"))
        .expect("ev a");
    db.insert_drawer(&evidence_drawer("drawer_ev_b", "Evidence body.", "phase2"))
        .expect("ev b");
    db.insert_drawer(&knowledge_drawer(
        "drawer_kn",
        "phase2",
        Shu,
        Promoted,
        "stmt",
        "body",
    ))
    .expect("kn");

    db.insert_knowledge_evidence_link(&evidence_link(
        "link_a",
        "card_a",
        "drawer_ev_a",
        Supporting,
    ))
    .expect("la");
    db.insert_knowledge_evidence_link(&evidence_link(
        "link_b",
        "card_b",
        "drawer_ev_b",
        Verification,
    ))
    .expect("lb");
    let e1 = db
        .insert_knowledge_evidence_link(&evidence_link("l_kn", "card_a", "drawer_kn", Supporting))
        .expect_err("kn");
    assert!(e1.to_string().contains("must be an evidence drawer"));
    let e2 = db
        .insert_knowledge_evidence_link(&evidence_link(
            "l_miss",
            "card_a",
            "drawer_missing",
            Supporting,
        ))
        .expect_err("miss");
    assert!(e2.to_string().contains("does not exist"));

    let links = db.knowledge_evidence_links("card_a").expect("links");
    assert_eq!(
        (links.len(), links[0].id.as_str(), &links[0].role),
        (1, "link_a", &Supporting)
    );

    db.append_knowledge_event(&card_event(
        "event_a",
        "card_a",
        KnowledgeEventType::Created,
    ))
    .expect("ea");
    db.append_knowledge_event(&card_event(
        "event_b",
        "card_b",
        KnowledgeEventType::Created,
    ))
    .expect("eb");
    let evs = db.knowledge_events("card_a").expect("evs");
    assert_eq!(
        (evs.len(), evs[0].id.as_str(), &evs[0].event_type),
        (1, "event_a", &KnowledgeEventType::Created)
    );
    assert_eq!(evs[0].metadata.as_ref().expect("meta")["score"], 1);
}
