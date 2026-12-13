use serde::{Deserialize, Serialize};

use crate::core::db::{Database, DbError};
use crate::core::slugs::{
    anchor_kind_slug, domain_slug, evidence_role_slug, status_slug, tier_slug,
};
use crate::core::types::{
    Drawer, KnowledgeCard, KnowledgeCardEvent, KnowledgeCardFilter, KnowledgeEventType,
    KnowledgeEvidenceLink, KnowledgeEvidenceRole,
};
use crate::core::utils::{current_timestamp, hashed_id};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnowledgeCardBackfillReport {
    pub ready_count: usize,
    pub skipped_count: usize,
    pub already_exists_count: usize,
    pub candidates: Vec<KnowledgeCardBackfillCandidate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnowledgeCardBackfillCandidate {
    pub source_drawer_id: String,
    pub prospective_card_id: String,
    pub status: KnowledgeCardBackfillStatus,
    pub reasons: Vec<String>,
    pub statement: Option<String>,
    pub tier: Option<String>,
    pub knowledge_status: Option<String>,
    pub domain: String,
    pub field: String,
    pub anchor_kind: String,
    pub anchor_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KnowledgeCardBackfillStatus {
    Ready,
    Skipped,
    AlreadyExists,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnowledgeCardBackfillApplyOptions {
    pub execute: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnowledgeCardBackfillApplyResult {
    pub dry_run: bool,
    pub ready_count: usize,
    pub skipped_count: usize,
    pub already_exists_count: usize,
    pub created_count: usize,
    pub linked_count: usize,
    pub event_count: usize,
    pub link_errors: Vec<KnowledgeCardBackfillLinkError>,
    pub candidates: Vec<KnowledgeCardBackfillCandidate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnowledgeCardBackfillLinkError {
    pub card_id: String,
    pub evidence_drawer_id: String,
    pub role: String,
    pub error: String,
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
                    for (role, refs) in [
                        (KnowledgeEvidenceRole::Supporting, &d.supporting_refs),
                        (KnowledgeEvidenceRole::Verification, &d.verification_refs),
                        (
                            KnowledgeEvidenceRole::Counterexample,
                            &d.counterexample_refs,
                        ),
                        (KnowledgeEvidenceRole::Teaching, &d.teaching_refs),
                    ] {
                        let rs = evidence_role_slug(&role);
                        for eid in refs {
                            let link = KnowledgeEvidenceLink {
                                id: hashed_id(
                                    "link",
                                    16,
                                    &["knowledge-card-backfill-link-v1", cid, eid, rs],
                                ),
                                card_id: cid.clone(),
                                evidence_drawer_id: eid.clone(),
                                role: role.clone(),
                                note: Some(format!("backfilled from {}", d.id)),
                                created_at: current_timestamp(),
                            };
                            match db.insert_knowledge_evidence_link(&link) {
                                Ok(()) => res.linked_count += 1,
                                Err(e) => res.link_errors.push(KnowledgeCardBackfillLinkError {
                                    card_id: cid.clone(),
                                    evidence_drawer_id: eid.clone(),
                                    role: rs.into(),
                                    error: e.to_string(),
                                }),
                            }
                        }
                    }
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
        tier: d.tier.as_ref().map(tier_slug).map(str::to_string),
        knowledge_status: d.status.as_ref().map(status_slug).map(str::to_string),
        domain: domain_slug(&d.domain).into(),
        field: d.field.clone(),
        anchor_kind: anchor_kind_slug(&d.anchor_kind).into(),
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
