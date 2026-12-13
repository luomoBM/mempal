use super::types::{
    AnchorKind, KnowledgeEventType, KnowledgeEvidenceRole, KnowledgeStatus, KnowledgeTier,
    MemoryDomain, MemoryKind, Provenance, RuntimeAdoptionSignal, RuntimeAdoptionTrack,
};

macro_rules! enum_slugs {
    ($ty:ty, $slug:ident, $parse:ident, $label:literal, { $($v:ident => $s:literal),+ $(,)? }) => {
        pub(crate) fn $slug(value: &$ty) -> &'static str {
            match value { $(<$ty>::$v => $s),+ }
        }
        #[allow(dead_code)]
        pub(crate) fn $parse(value: &str) -> Result<$ty, String> {
            match value.trim() {
                $($s => Ok(<$ty>::$v),)+
                other => Err(format!("unsupported {}: {other}", $label)),
            }
        }
    };
}

enum_slugs!(MemoryKind, memory_kind_slug, parse_memory_kind, "memory_kind", {
    Evidence => "evidence", Knowledge => "knowledge",
});
enum_slugs!(MemoryDomain, domain_slug, parse_domain, "domain", {
    Project => "project", Agent => "agent", Skill => "skill", Global => "global",
});
enum_slugs!(AnchorKind, anchor_kind_slug, parse_anchor_kind, "anchor_kind", {
    Global => "global", Repo => "repo", Worktree => "worktree",
});
enum_slugs!(Provenance, provenance_slug, parse_provenance, "provenance", {
    Runtime => "runtime", Research => "research", Human => "human",
});
enum_slugs!(KnowledgeTier, tier_slug, parse_tier, "knowledge tier", {
    Qi => "qi", Shu => "shu", DaoRen => "dao_ren", DaoTian => "dao_tian",
});
enum_slugs!(KnowledgeStatus, status_slug, parse_status, "knowledge status", {
    Candidate => "candidate", Promoted => "promoted", Canonical => "canonical",
    Demoted => "demoted", Retired => "retired",
});
enum_slugs!(KnowledgeEvidenceRole, evidence_role_slug, parse_evidence_role, "evidence role", {
    Supporting => "supporting", Verification => "verification",
    Counterexample => "counterexample", Teaching => "teaching",
});
enum_slugs!(KnowledgeEventType, event_type_slug, parse_event_type, "event type", {
    Created => "created", Promoted => "promoted", Demoted => "demoted", Retired => "retired",
    Linked => "linked", Unlinked => "unlinked", Updated => "updated", PublishedAnchor => "published_anchor",
});
enum_slugs!(RuntimeAdoptionTrack, adoption_track_slug, parse_adoption_track, "adoption track", {
    RuntimeAdoption => "runtime_adoption", CardContext => "card_context",
    CardEmbedding => "card_embedding", Evaluator => "evaluator", ResearchAdapter => "research_adapter",
});
enum_slugs!(RuntimeAdoptionSignal, adoption_signal_slug, parse_adoption_signal, "adoption signal", {
    Used => "used", Accepted => "accepted", Rejected => "rejected", Miss => "miss",
    Rollback => "rollback", Contradiction => "contradiction", Neutral => "neutral",
});
