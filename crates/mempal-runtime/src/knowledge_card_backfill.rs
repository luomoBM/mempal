use serde::{Deserialize, Serialize};

use crate::core::db::{Database, DbError};
use crate::core::types::{
    Drawer, KnowledgeCard, KnowledgeCardEvent, KnowledgeCardFilter, KnowledgeEventType,
    KnowledgeEvidenceLink, KnowledgeEvidenceRole,
};
use crate::core::utils::{current_timestamp, hashed_id};
use crate::dto;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KnowledgeCardBackfillStatus {
    Ready,
    Skipped,
    AlreadyExists,
}

dto! {
    #[derive(PartialEq, Eq, Serialize, Deserialize)]
    struct KnowledgeCardBackfillReport {
        ready_count: usize, skipped_count: usize, already_exists_count: usize,
        candidates: Vec<KnowledgeCardBackfillCandidate>,
    }
    #[derive(PartialEq, Eq, Serialize, Deserialize)]
    struct KnowledgeCardBackfillCandidate {
        source_drawer_id: String, prospective_card_id: String,
        status: KnowledgeCardBackfillStatus, reasons: Vec<String>,
        statement: Option<String>, tier: Option<String>, knowledge_status: Option<String>,
        domain: String, field: String, anchor_kind: String, anchor_id: String,
    }
    #[derive(PartialEq, Eq, Serialize, Deserialize)]
    struct KnowledgeCardBackfillApplyOptions { execute: bool }
    #[derive(Default, PartialEq, Eq, Serialize, Deserialize)]
    struct KnowledgeCardBackfillApplyResult {
        dry_run: bool, ready_count: usize, skipped_count: usize, already_exists_count: usize,
        created_count: usize, linked_count: usize, event_count: usize,
        link_errors: Vec<KnowledgeCardBackfillLinkError>,
        candidates: Vec<KnowledgeCardBackfillCandidate>,
    }
    #[derive(PartialEq, Eq, Serialize, Deserialize)]
    struct KnowledgeCardBackfillLinkError {
        card_id: String, evidence_drawer_id: String, role: String, error: String,
    }
}

pub fn build_backfill_report(
    db: &Database,
    filter: &KnowledgeCardFilter,
) -> Result<KnowledgeCardBackfillReport, DbError> {
    let r = apply_backfill(
        db,
        filter,
        KnowledgeCardBackfillApplyOptions { execute: false },
    )?;
    Ok(KnowledgeCardBackfillReport {
        ready_count: r.ready_count,
        skipped_count: r.skipped_count,
        already_exists_count: r.already_exists_count,
        candidates: r.candidates,
    })
}

pub fn apply_backfill(
    db: &Database,
    filter: &KnowledgeCardFilter,
    opts: KnowledgeCardBackfillApplyOptions,
) -> Result<KnowledgeCardBackfillApplyResult, DbError> {
    let mut res = KnowledgeCardBackfillApplyResult {
        dry_run: !opts.execute,
        ..Default::default()
    };
    for d in db.list_knowledge_drawers_for_card_backfill(filter)? {
        let cand = classify_drawer(db, &d)?;
        match cand.status {
            KnowledgeCardBackfillStatus::Ready => {
                res.ready_count += 1;
                if opts.execute {
                    let cid = &cand.prospective_card_id;
                    create_card_and_event(db, &d, cid)?;
                    res.created_count += 1;
                    res.event_count += 1;
                    link_drawer_evidence(db, &d, cid, &mut res);
                }
            }
            KnowledgeCardBackfillStatus::Skipped => res.skipped_count += 1,
            KnowledgeCardBackfillStatus::AlreadyExists => res.already_exists_count += 1,
        }
        res.candidates.push(cand);
    }
    Ok(res)
}

pub fn prospective_card_id(source_drawer_id: &str) -> String {
    hashed_id(
        "card",
        16,
        &["knowledge-card-backfill-v1", source_drawer_id],
    )
}

fn link_drawer_evidence(
    db: &Database,
    d: &Drawer,
    cid: &str,
    res: &mut KnowledgeCardBackfillApplyResult,
) {
    for (role, refs) in [
        (KnowledgeEvidenceRole::Supporting, &d.supporting_refs),
        (KnowledgeEvidenceRole::Verification, &d.verification_refs),
        (
            KnowledgeEvidenceRole::Counterexample,
            &d.counterexample_refs,
        ),
        (KnowledgeEvidenceRole::Teaching, &d.teaching_refs),
    ] {
        let rs = role.as_str();
        for eid in refs {
            let link = KnowledgeEvidenceLink {
                id: hashed_id(
                    "link",
                    16,
                    &["knowledge-card-backfill-link-v1", cid, eid, rs],
                ),
                card_id: cid.into(),
                evidence_drawer_id: eid.clone(),
                role: role.clone(),
                note: Some(format!("backfilled from {}", d.id)),
                created_at: current_timestamp(),
            };
            match db.insert_knowledge_evidence_link(&link) {
                Ok(()) => res.linked_count += 1,
                Err(e) => res.link_errors.push(KnowledgeCardBackfillLinkError {
                    card_id: cid.into(),
                    evidence_drawer_id: eid.clone(),
                    role: rs.into(),
                    error: e.to_string(),
                }),
            }
        }
    }
}

fn classify_drawer(db: &Database, d: &Drawer) -> Result<KnowledgeCardBackfillCandidate, DbError> {
    let cid = prospective_card_id(&d.id);
    let reasons: Vec<String> = [
        (
            d.statement.as_deref().is_none_or(|v| v.trim().is_empty()),
            "missing statement",
        ),
        (d.tier.is_none(), "missing tier"),
        (d.status.is_none(), "missing status"),
        (d.field.trim().is_empty(), "missing field"),
        (d.anchor_id.trim().is_empty(), "missing anchor_id"),
    ]
    .into_iter()
    .filter(|(miss, _)| *miss)
    .map(|(_, msg)| msg.into())
    .collect();
    let status = if !reasons.is_empty() {
        KnowledgeCardBackfillStatus::Skipped
    } else if db.get_knowledge_card(&cid)?.is_some() {
        KnowledgeCardBackfillStatus::AlreadyExists
    } else {
        KnowledgeCardBackfillStatus::Ready
    };
    Ok(KnowledgeCardBackfillCandidate {
        source_drawer_id: d.id.clone(),
        prospective_card_id: cid,
        status,
        reasons,
        statement: d.statement.clone(),
        tier: d.tier.as_ref().map(|t| t.as_str().into()),
        knowledge_status: d.status.as_ref().map(|s| s.as_str().into()),
        domain: d.domain.as_str().into(),
        field: d.field.clone(),
        anchor_kind: d.anchor_kind.as_str().into(),
        anchor_id: d.anchor_id.clone(),
    })
}

fn create_card_and_event(db: &Database, d: &Drawer, cid: &str) -> Result<(), DbError> {
    let now = current_timestamp();
    let card = KnowledgeCard {
        id: cid.into(),
        statement: d.statement.clone().unwrap_or_default(),
        content: d.content.clone(),
        tier: d.tier.clone().expect("ready candidate must have tier"),
        status: d.status.clone().expect("ready candidate must have status"),
        domain: d.domain.clone(),
        field: d.field.clone(),
        anchor_kind: d.anchor_kind.clone(),
        anchor_id: d.anchor_id.clone(),
        parent_anchor_id: d.parent_anchor_id.clone(),
        scope_constraints: d.scope_constraints.clone(),
        trigger_hints: d.trigger_hints.clone(),
        created_at: now.clone(),
        updated_at: now.clone(),
    };
    let event = KnowledgeCardEvent {
        id: hashed_id(
            "event",
            16,
            &["knowledge-card-backfill-created-event-v1", cid],
        ),
        card_id: cid.into(),
        event_type: KnowledgeEventType::Created,
        from_status: None,
        to_status: d.status.clone(),
        reason: format!("backfilled from Stage-1 knowledge drawer {}", d.id),
        actor: Some("mempal".into()),
        metadata: Some(
            serde_json::json!({ "source_drawer_id": d.id, "source_file": d.source_file }),
        ),
        created_at: now,
    };
    db.with_immediate_transaction(|db| {
        db.insert_knowledge_card(&card)?;
        db.append_knowledge_event(&event)
    })
}
