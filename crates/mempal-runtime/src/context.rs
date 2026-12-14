#![warn(clippy::all)]

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use serde::Serialize;
use thiserror::Error;

use crate::core::{
    anchor,
    db::{Database, DbError},
    types::{
        AnchorKind, KnowledgeCard, KnowledgeCardFilter, KnowledgeEvidenceRole, KnowledgeStatus,
        KnowledgeTier, MemoryDomain, MemoryKind, Provenance, RouteDecision, TriggerHints,
    },
};
use crate::dto;
use crate::embed::{EmbedError, Embedder};
use crate::search::{
    DEFAULT_PER_SOURCE_CAP, ScoredSearchHit, SearchError, SearchFilters, SearchOptions,
    SourceCapKey, collect_multi_chunk_manual_sources, search_with_vector_scored, should_cap_source,
    source_cap_key,
};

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

pub const DISTILL_SIGNAL_MIN_EVIDENCE: i64 = 5;
pub const DISTILL_SIGNAL_MAX_SUGGESTIONS: usize = 3;
pub const DISTILL_SIGNAL_SAMPLE_LIMIT: usize = 3;
const EVIDENCE_MIN_COSINE_SIM: f32 = 0.32;
const EVIDENCE_RELATIVE_DROP: f32 = 0.15;

fn effective_vector_similarity(qvec_norm: f32, vec_distance: f32) -> f32 {
    let normalized_dist = vec_distance / qvec_norm;
    (1.0 - 0.5 * normalized_dist * normalized_dist).clamp(-1.0, 1.0)
}

dto! {
    struct ContextRequest {
        query: String, domain: MemoryDomain, field: String, cwd: PathBuf,
        include_evidence: bool, include_cards: bool, max_items: usize,
        dao_tian_limit: usize, include_distill_suggestions: bool,
    }
    #[derive(PartialEq, Eq, Serialize)]
    struct ContextAnchor { anchor_kind: AnchorKind, anchor_id: String }
    #[derive(Serialize)]
    struct ContextPack {
        query: String, domain: MemoryDomain, field: String,
        anchors: Vec<ContextAnchor>, sections: Vec<ContextSection>,
        distill_suggestions: Vec<DistillSuggestion>,
    }
    #[derive(PartialEq, Eq, Serialize)]
    struct DistillSuggestion {
        field: String, evidence_count: usize,
        sample_evidence_drawer_ids: Vec<String>, suggested_tier: String,
    }
    #[derive(Serialize)]
    struct ContextSection { name: String, items: Vec<ContextItem> }
    #[derive(Serialize)]
    struct ContextItem {
        drawer_id: String, source_file: String, text: String,
        #[serde(skip_serializing_if = "Option::is_none")] card_id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")] tier: Option<KnowledgeTier>,
        #[serde(skip_serializing_if = "Option::is_none")] status: Option<KnowledgeStatus>,
        anchor_kind: AnchorKind, anchor_id: String,
        #[serde(skip_serializing_if = "Option::is_none")] parent_anchor_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")] provenance: Option<Provenance>,
        #[serde(skip_serializing_if = "Option::is_none")] trigger_hints: Option<TriggerHints>,
        #[serde(skip_serializing_if = "Vec::is_empty", default)] evidence_citations: Vec<ContextEvidenceCitation>,
    }
    #[derive(Serialize)]
    struct ContextEvidenceCitation {
        evidence_drawer_id: String, role: KnowledgeEvidenceRole, source_file: String,
    }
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
        .filter(|(k, id, _)| seen.insert((k.as_str(), id.clone())))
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

type SearchCacheKey = (
    &'static str,
    Option<&'static str>,
    Option<&'static str>,
    &'static str,
    &'static str,
);

struct Assembler<'a> {
    db: &'a Database,
    query: &'a str,
    field: Option<String>,
    qvec: &'a [f32],
    qvec_norm: f32,
    route: RouteDecision,
    seen: BTreeSet<String>,
    rem: usize,
    search_cache: HashMap<SearchCacheKey, Vec<ScoredSearchHit>>,
    ev_source_counts: HashMap<SourceCapKey, usize>,
}

impl<'a> Assembler<'a> {
    fn take_slot(&mut self, key: String, cap: &mut usize) -> bool {
        let ok = self.rem > 0 && *cap > 0 && self.seen.insert(key);
        if ok {
            self.rem -= 1;
            *cap -= 1;
        }
        ok
    }

    fn cached_search(
        &mut self,
        anc: &AnchorCandidate,
        kind: &MemoryKind,
        ts: Option<(&KnowledgeTier, &KnowledgeStatus)>,
        limit: usize,
    ) -> Result<Vec<ScoredSearchHit>> {
        let key: SearchCacheKey = (
            kind.as_str(),
            ts.map(|(t, _)| t.as_str()),
            ts.map(|(_, s)| s.as_str()),
            anc.domain.as_str(),
            anc.anchor_kind.as_str(),
        );
        if let Some(cached) = self.search_cache.get(&key) {
            return Ok(cached.clone());
        }
        let opts = SearchOptions {
            filters: SearchFilters {
                memory_kind: Some(kind.as_str().into()),
                domain: Some(anc.domain.as_str().into()),
                field: self.field.clone(),
                tier: ts.map(|(t, _)| t.as_str().into()),
                status: ts.map(|(_, s)| s.as_str().into()),
                anchor_kind: Some(anc.anchor_kind.as_str().into()),
            },
            ..Default::default()
        };
        let fetch_limit = if matches!(kind, MemoryKind::Evidence) {
            limit.saturating_mul(3).min(48).max(limit)
        } else {
            limit
        };
        let hits = search_with_vector_scored(
            self.db,
            self.query,
            self.qvec,
            self.route.clone(),
            opts,
            fetch_limit,
            false,
        )
        .map_err(ContextError::Search)?;
        self.search_cache.insert(key, hits.clone());
        Ok(hits)
    }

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
        let hits = self.cached_search(anc, &kind, ts, *cap)?;
        let is_evidence = matches!(kind, MemoryKind::Evidence);
        let anchor_hits: Vec<ScoredSearchHit> = hits
            .into_iter()
            .filter(|h| h.result.anchor_id == anc.anchor_id)
            .collect();
        let multi_chunk_manual = if is_evidence {
            collect_multi_chunk_manual_sources(&anchor_hits)
        } else {
            std::collections::HashSet::new()
        };
        let mut best_vec_sim: Option<f32> = None;
        for hit in anchor_hits {
            if self.rem == 0 || *cap == 0 {
                break;
            }
            if is_evidence {
                let sim = hit
                    .vec_distance
                    .filter(|_| self.qvec_norm > f32::EPSILON)
                    .map(|d| effective_vector_similarity(self.qvec_norm, d));
                if self.qvec_norm > f32::EPSILON && !hit.fts_matched {
                    let Some(s) = sim else {
                        continue;
                    };
                    if s < EVIDENCE_MIN_COSINE_SIM {
                        continue;
                    }
                    if best_vec_sim.is_some_and(|best| s < best - EVIDENCE_RELATIVE_DROP) {
                        continue;
                    }
                }
                let src_key = source_cap_key(&hit.result);
                let cap_source = should_cap_source(&hit, &src_key, &multi_chunk_manual);
                if cap_source
                    && self.ev_source_counts.get(&src_key).copied().unwrap_or(0)
                        >= DEFAULT_PER_SOURCE_CAP
                {
                    continue;
                }
                if !self.take_slot(hit.result.drawer_id.clone(), cap) {
                    continue;
                }
                if !hit.fts_matched {
                    if let Some(s) = sim {
                        best_vec_sim = Some(best_vec_sim.map_or(s, |b| b.max(s)));
                    }
                }
                if cap_source {
                    *self.ev_source_counts.entry(src_key).or_insert(0) += 1;
                }
            } else if !self.take_slot(hit.result.drawer_id.clone(), cap) {
                continue;
            }
            let r = hit.result;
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
                provenance: r.provenance,
                trigger_hints: hit.trigger_hints,
                card_id: None,
                evidence_citations: Vec::new(),
            });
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
            if self.take_slot(format!("card:{}", card.id), cap) {
                out.push(context_item_from_card(self.db, card)?);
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
    let qvec_norm = query_vector.iter().map(|x| x * x).sum::<f32>().sqrt();
    let mut asm = Assembler {
        db,
        query: &req.query,
        field: (!f.is_empty() && f != "*").then(|| f.into()),
        qvec: query_vector,
        qvec_norm,
        seen: BTreeSet::new(),
        rem: req.max_items,
        search_cache: HashMap::new(),
        ev_source_counts: HashMap::new(),
        route: RouteDecision {
            wing: None,
            room: None,
            confidence: 0.0,
            reason: "mind-model context assembly".into(),
        },
    };
    let active = [KnowledgeStatus::Canonical, KnowledgeStatus::Promoted];
    let mut sections = Vec::new();
    let mut push_sec = |name: &str, items: Vec<ContextItem>| {
        if !items.is_empty() {
            sections.push(ContextSection {
                name: name.into(),
                items,
            });
        }
    };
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
        push_sec(tier.as_str(), items);
    }
    if req.include_evidence && asm.rem > 0 {
        let (mut items, mut cap) = (Vec::new(), asm.rem);
        for anc in &anchors {
            asm.search_into(anc, MemoryKind::Evidence, None, &mut items, &mut cap)?;
        }
        push_sec("evidence", items);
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
    let evidence_citations = db
        .knowledge_evidence_links_with_source(&card.id)
        .map_err(ContextError::LoadCard)?
        .into_iter()
        .map(|(link, drawer_source_file)| ContextEvidenceCitation {
            source_file: drawer_source_file
                .unwrap_or_else(|| format!("drawer://{}", link.evidence_drawer_id)),
            evidence_drawer_id: link.evidence_drawer_id,
            role: link.role,
        })
        .collect();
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
        provenance: None,
        trigger_hints: card.trigger_hints,
        evidence_citations,
    })
}
