#![warn(clippy::all)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::Serialize;
use thiserror::Error;

use crate::core::{
    anchor,
    db::{Database, DbError},
    slugs::{anchor_kind_slug, domain_slug, memory_kind_slug, status_slug, tier_slug},
    types::{
        AnchorKind, KnowledgeCard, KnowledgeCardFilter, KnowledgeEvidenceRole, KnowledgeStatus,
        KnowledgeTier, MemoryDomain, MemoryKind, RouteDecision, TriggerHints,
    },
};
use crate::embed::{EmbedError, Embedder};
use crate::search::{SearchError, SearchFilters, SearchOptions, search_with_vector_options};

pub type Result<T> = std::result::Result<T, ContextError>;

#[derive(Debug, Error)]
pub enum ContextError {
    #[error("failed to derive context anchors")]
    DeriveAnchor(#[from] anchor::AnchorError),
    #[error("failed to embed context query")]
    EmbedQuery(#[source] EmbedError),
    #[error("embedder returned no context query vector")]
    MissingQueryVector,
    #[error("failed to search context candidates")]
    Search(#[source] SearchError),
    #[error("failed to load context drawer metadata")]
    LoadDrawer(#[source] DbError),
    #[error("failed to load context card metadata")]
    LoadCard(#[source] DbError),
}

#[derive(Debug, Clone)]
pub struct ContextRequest {
    pub query: String,
    pub domain: MemoryDomain,
    pub field: String,
    pub cwd: PathBuf,
    pub include_evidence: bool,
    pub include_cards: bool,
    pub max_items: usize,
    pub dao_tian_limit: usize,
    pub include_distill_suggestions: bool,
}

pub const DISTILL_SIGNAL_MIN_EVIDENCE: i64 = 5;
pub const DISTILL_SIGNAL_MAX_SUGGESTIONS: usize = 3;
pub const DISTILL_SIGNAL_SAMPLE_LIMIT: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ContextAnchor {
    pub anchor_kind: AnchorKind,
    pub anchor_id: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ContextPack {
    pub query: String,
    pub domain: MemoryDomain,
    pub field: String,
    pub anchors: Vec<ContextAnchor>,
    pub sections: Vec<ContextSection>,
    pub distill_suggestions: Vec<DistillSuggestion>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DistillSuggestion {
    pub field: String,
    pub evidence_count: usize,
    pub sample_evidence_drawer_ids: Vec<String>,
    pub suggested_tier: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ContextSection {
    pub name: String,
    pub items: Vec<ContextItem>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ContextItem {
    pub drawer_id: String,
    pub source_file: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub card_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tier: Option<KnowledgeTier>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<KnowledgeStatus>,
    pub anchor_kind: AnchorKind,
    pub anchor_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_anchor_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trigger_hints: Option<TriggerHints>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub evidence_citations: Vec<ContextEvidenceCitation>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ContextEvidenceCitation {
    pub evidence_drawer_id: String,
    pub role: KnowledgeEvidenceRole,
    pub source_file: String,
}

#[derive(Debug, Clone)]
pub(crate) struct AnchorCandidate {
    pub(crate) anchor_kind: AnchorKind,
    pub(crate) anchor_id: String,
    pub(crate) domain: MemoryDomain,
}

pub(crate) fn derive_anchor_chain(
    cwd: &Path,
    domain: &MemoryDomain,
) -> std::result::Result<Vec<AnchorCandidate>, anchor::AnchorError> {
    let d = anchor::derive_anchor_from_cwd(Some(cwd))?;
    let repo = d
        .parent_anchor_id
        .unwrap_or_else(|| anchor::LEGACY_REPO_ANCHOR_ID.into());
    let mut seen = BTreeSet::new();
    let chain = [
        (AnchorKind::Worktree, d.anchor_id, domain.clone()),
        (AnchorKind::Repo, repo, domain.clone()),
        (
            AnchorKind::Repo,
            anchor::LEGACY_REPO_ANCHOR_ID.into(),
            domain.clone(),
        ),
        (
            AnchorKind::Global,
            "global://default".into(),
            MemoryDomain::Global,
        ),
    ];
    Ok(chain
        .into_iter()
        .filter(|(k, id, _)| seen.insert((anchor_kind_slug(k), id.clone())))
        .map(|(anchor_kind, anchor_id, domain)| AnchorCandidate {
            anchor_kind,
            anchor_id,
            domain,
        })
        .collect())
}

pub async fn assemble_context<E: Embedder + ?Sized>(
    db: &Database,
    embedder: &E,
    req: ContextRequest,
) -> Result<ContextPack> {
    let qvec = embedder
        .embed(&[req.query.as_str()])
        .await
        .map_err(ContextError::EmbedQuery)?
        .into_iter()
        .next()
        .ok_or(ContextError::MissingQueryVector)?;
    assemble_context_with_vector(db, req, &qvec)
}

struct Assembler<'a> {
    db: &'a Database,
    query: &'a str,
    field: Option<String>,
    qvec: &'a [f32],
    route: RouteDecision,
    seen: BTreeSet<String>,
    rem: usize,
}

impl<'a> Assembler<'a> {
    fn search_into(
        &mut self,
        anc: &AnchorCandidate,
        kind: MemoryKind,
        ts: Option<(&KnowledgeTier, &KnowledgeStatus)>,
        out: &mut Vec<ContextItem>,
        cap: &mut usize,
    ) -> Result<()> {
        if self.rem == 0 || *cap == 0 {
            return Ok(());
        }
        let filters = SearchFilters {
            memory_kind: Some(memory_kind_slug(&kind).into()),
            domain: Some(domain_slug(&anc.domain).into()),
            field: self.field.clone(),
            tier: ts.map(|(t, _)| tier_slug(t).into()),
            status: ts.map(|(_, s)| status_slug(s).into()),
            anchor_kind: Some(anchor_kind_slug(&anc.anchor_kind).into()),
        };
        let opts = SearchOptions {
            filters,
            with_neighbors: false,
        };
        let hits = search_with_vector_options(
            self.db,
            self.query,
            self.qvec,
            self.route.clone(),
            opts,
            *cap,
        )
        .map_err(ContextError::Search)?;
        for r in hits.into_iter().filter(|r| r.anchor_id == anc.anchor_id) {
            if self.rem == 0 || *cap == 0 {
                break;
            }
            if !self.seen.insert(r.drawer_id.clone()) {
                continue;
            }
            let trigger_hints = self
                .db
                .get_drawer(&r.drawer_id)
                .map_err(ContextError::LoadDrawer)?
                .and_then(|d| d.trigger_hints);
            let text = match r.memory_kind {
                MemoryKind::Knowledge => r
                    .statement
                    .as_deref()
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .unwrap_or(&r.content)
                    .into(),
                MemoryKind::Evidence => r.content,
            };
            out.push(ContextItem {
                drawer_id: r.drawer_id,
                source_file: r.source_file,
                text,
                tier: r.tier,
                status: r.status,
                anchor_kind: r.anchor_kind,
                anchor_id: r.anchor_id,
                parent_anchor_id: r.parent_anchor_id,
                trigger_hints,
                card_id: None,
                evidence_citations: Vec::new(),
            });
            self.rem -= 1;
            *cap -= 1;
        }
        Ok(())
    }

    fn cards_into(
        &mut self,
        anc: &AnchorCandidate,
        tier: &KnowledgeTier,
        st: &KnowledgeStatus,
        out: &mut Vec<ContextItem>,
        cap: &mut usize,
    ) -> Result<()> {
        if self.rem == 0 || *cap == 0 {
            return Ok(());
        }
        let filter = KnowledgeCardFilter {
            tier: Some(tier.clone()),
            status: Some(st.clone()),
            domain: Some(anc.domain.clone()),
            field: self.field.clone(),
            anchor_kind: Some(anc.anchor_kind.clone()),
            anchor_id: Some(anc.anchor_id.clone()),
        };
        for card in self
            .db
            .list_knowledge_cards(&filter)
            .map_err(ContextError::LoadCard)?
        {
            if self.rem == 0 || *cap == 0 {
                break;
            }
            if self.seen.insert(format!("card:{}", card.id)) {
                out.push(context_item_from_card(self.db, card)?);
                self.rem -= 1;
                *cap -= 1;
            }
        }
        Ok(())
    }
}

pub fn assemble_context_with_vector(
    db: &Database,
    req: ContextRequest,
    query_vector: &[f32],
) -> Result<ContextPack> {
    let anchors = derive_anchor_chain(&req.cwd, &req.domain)?;
    let f = req.field.trim();
    let mut asm = Assembler {
        db,
        query: &req.query,
        field: (!f.is_empty() && f != "*").then(|| f.into()),
        qvec: query_vector,
        seen: BTreeSet::new(),
        rem: req.max_items,
        route: RouteDecision {
            wing: None,
            room: None,
            confidence: 0.0,
            reason: "mind-model context assembly".into(),
        },
    };
    let active = [KnowledgeStatus::Canonical, KnowledgeStatus::Promoted];
    let mut sections = Vec::new();
    for tier in [
        KnowledgeTier::DaoTian,
        KnowledgeTier::DaoRen,
        KnowledgeTier::Shu,
        KnowledgeTier::Qi,
    ] {
        let mut cap = if tier == KnowledgeTier::DaoTian {
            req.dao_tian_limit.min(asm.rem)
        } else {
            asm.rem
        };
        if cap == 0 {
            continue;
        }
        let mut items = Vec::new();
        for anc in &anchors {
            for st in &active {
                asm.search_into(
                    anc,
                    MemoryKind::Knowledge,
                    Some((&tier, st)),
                    &mut items,
                    &mut cap,
                )?;
            }
        }
        if req.include_cards {
            for anc in &anchors {
                for st in &active {
                    asm.cards_into(anc, &tier, st, &mut items, &mut cap)?;
                }
            }
        }
        if !items.is_empty() {
            sections.push(ContextSection {
                name: tier_slug(&tier).into(),
                items,
            });
        }
    }
    if req.include_evidence && asm.rem > 0 {
        let (mut items, mut cap) = (Vec::new(), asm.rem);
        for anc in &anchors {
            asm.search_into(anc, MemoryKind::Evidence, None, &mut items, &mut cap)?;
        }
        if !items.is_empty() {
            sections.push(ContextSection {
                name: "evidence".into(),
                items,
            });
        }
    }

    let distill_suggestions = if req.include_distill_suggestions {
        detect_distill_suggestions(db)?
    } else {
        Vec::new()
    };
    let anchors = anchors
        .into_iter()
        .map(|a| ContextAnchor {
            anchor_kind: a.anchor_kind,
            anchor_id: a.anchor_id,
        })
        .collect();
    Ok(ContextPack {
        query: req.query,
        domain: req.domain,
        field: req.field,
        anchors,
        sections,
        distill_suggestions,
    })
}

fn detect_distill_suggestions(db: &Database) -> Result<Vec<DistillSuggestion>> {
    let mut q: Vec<(String, i64)> = db
        .distill_field_counts()
        .map_err(ContextError::LoadDrawer)?
        .into_iter()
        .filter(|(_, ev, prom)| *ev >= DISTILL_SIGNAL_MIN_EVIDENCE && *prom == 0)
        .map(|(f, ev, _)| (f, ev))
        .collect();
    q.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    q.truncate(DISTILL_SIGNAL_MAX_SUGGESTIONS);
    q.into_iter()
        .map(|(field, ev)| {
            let sample = db
                .sample_evidence_drawer_ids(&field, DISTILL_SIGNAL_SAMPLE_LIMIT)
                .map_err(ContextError::LoadDrawer)?;
            Ok(DistillSuggestion {
                field,
                evidence_count: ev as usize,
                sample_evidence_drawer_ids: sample,
                suggested_tier: "dao_ren".into(),
            })
        })
        .collect()
}

fn context_item_from_card(db: &Database, card: KnowledgeCard) -> Result<ContextItem> {
    let citations = db
        .knowledge_evidence_links(&card.id)
        .map_err(ContextError::LoadCard)?
        .into_iter()
        .map(|link| {
            let sf = db
                .get_drawer(&link.evidence_drawer_id)
                .map_err(ContextError::LoadDrawer)?
                .and_then(|d| d.source_file)
                .unwrap_or_else(|| format!("drawer://{}", link.evidence_drawer_id));
            Ok(ContextEvidenceCitation {
                evidence_drawer_id: link.evidence_drawer_id,
                role: link.role,
                source_file: sf,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(ContextItem {
        drawer_id: card.id.clone(),
        source_file: format!("knowledge-card://{}", card.id),
        text: card.statement,
        card_id: Some(card.id),
        tier: Some(card.tier),
        status: Some(card.status),
        anchor_kind: card.anchor_kind,
        anchor_id: card.anchor_id,
        parent_anchor_id: card.parent_anchor_id,
        trigger_hints: card.trigger_hints,
        evidence_citations: citations,
    })
}
