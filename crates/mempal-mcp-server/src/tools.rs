use mempal_runtime::core::types::{NeighborChunk, SearchResult};
use mempal_runtime::doctor::{ADMIN_ACTIONS, CONTEXT_MODES, COWORK_ACTIONS};
use mempal_runtime::projects::{ProjectSummary, ResumePack, ResumeResolution};
use rmcp::schemars::{self, JsonSchema};
use serde::{Deserialize, Serialize};

fn string_enum_schema(values: &[&str], description: &str) -> schemars::Schema {
    schemars::json_schema!({ "type": "string", "enum": values, "description": description })
}

fn context_mode_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    string_enum_schema(CONTEXT_MODES, "Output mode: pack (default) or brief.")
}

fn cowork_action_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    string_enum_schema(
        COWORK_ACTIONS,
        "Cowork action: peek_partner, session_peek, or push.",
    )
}

fn admin_action_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
    string_enum_schema(
        ADMIN_ACTIONS,
        "Admin action: status (default), doctor, or delete.",
    )
}

// --- Search ---

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct SearchRequest {
    /// Natural-language query; pass the user's question verbatim.
    pub query: String,
    /// Exact wing filter; omit unless known from mempal_admin status.
    pub wing: Option<String>,
    /// Exact room filter within wing; omit unless known.
    pub room: Option<String>,
    /// Maximum results to return (default 10).
    #[schemars(with = "Option<i64>")]
    pub top_k: Option<usize>,
    /// Include prev/next chunks from the same source when top_k <= 10.
    pub with_neighbors: Option<bool>,
    /// Return the full unpruned response (default false).
    pub verbose: Option<bool>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct SearchResponse {
    pub results: Vec<SearchResultDto>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct SearchResultDto {
    pub drawer_id: String,
    pub content: String,
    pub wing: String,
    pub room: Option<String>,
    pub source_file: String,
    pub similarity: f32,
    pub route: RouteDecisionDto,
    /// Other wings sharing this room (tunnel cross-references).
    pub tunnel_hints: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub neighbors: Option<ChunkNeighborsDto>,
    /// 3-4 letter entity codes derived from AAAK analysis.
    pub entities: Vec<String>,
    /// Topic keywords derived from AAAK analysis. May be empty.
    pub topics: Vec<String>,
    /// Classification flags derived from AAAK analysis. Always non-empty.
    pub flags: Vec<String>,
    /// Emotion tags derived from AAAK analysis. Always non-empty.
    pub emotions: Vec<String>,
    /// Importance derived from AAAK flags, normalized to the existing 2-4 scale.
    #[schemars(with = "i64")]
    pub importance_stars: u8,
    pub memory_kind: String,
    pub domain: String,
    pub field: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub statement: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tier: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    pub anchor_kind: String,
    pub anchor_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_anchor_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ChunkNeighborsDto {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prev: Option<NeighborChunkDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<NeighborChunkDto>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct NeighborChunkDto {
    pub drawer_id: String,
    pub content: String,
    #[schemars(with = "i64")]
    pub chunk_index: u32,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct RouteDecisionDto {
    pub wing: Option<String>,
    pub room: Option<String>,
    pub confidence: f32,
    pub reason: String,
}

impl SearchResultDto {
    pub fn with_signals_from_result(v: SearchResult) -> Self {
        Self::from_result(v, true)
    }

    pub fn from_result(v: SearchResult, include_signals: bool) -> Self {
        let (entities, topics, flags, emotions, importance_stars) = if include_signals {
            let s = mempal_runtime::aaak::analyze(&v.content);
            (
                s.entities,
                s.topics,
                s.flags,
                s.emotions,
                s.importance_stars,
            )
        } else {
            (Vec::new(), Vec::new(), Vec::new(), Vec::new(), 0)
        };
        let to_chunk = |c: NeighborChunk| NeighborChunkDto {
            drawer_id: c.drawer_id,
            content: c.content,
            chunk_index: c.chunk_index,
        };
        Self {
            drawer_id: v.drawer_id,
            content: v.content,
            wing: v.wing,
            room: v.room,
            source_file: v.source_file,
            similarity: v.similarity,
            route: RouteDecisionDto {
                wing: v.route.wing,
                room: v.route.room,
                confidence: v.route.confidence,
                reason: v.route.reason,
            },
            tunnel_hints: v.tunnel_hints,
            neighbors: v.neighbors.map(|n| ChunkNeighborsDto {
                prev: n.prev.map(to_chunk),
                next: n.next.map(to_chunk),
            }),
            entities,
            topics,
            flags,
            emotions,
            importance_stars,
            memory_kind: v.memory_kind.as_str().into(),
            domain: v.domain.as_str().into(),
            field: v.field,
            statement: v.statement,
            tier: v.tier.map(|t| t.as_str().into()),
            status: v.status.map(|st| st.as_str().into()),
            anchor_kind: v.anchor_kind.as_str().into(),
            anchor_id: v.anchor_id,
            parent_anchor_id: v.parent_anchor_id,
            provenance: v.provenance.map(|p| p.as_str().into()),
        }
    }
}

// --- Context & Resume ---

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct ContextRequest {
    /// Task or question to assemble context for.
    pub query: String,
    #[serde(default)]
    #[schemars(schema_with = "context_mode_schema")]
    pub mode: Option<String>,
    /// Working directory used to resolve worktree/repo anchors.
    pub cwd: Option<String>,
    /// Include matching evidence drawers in mode=pack (default true).
    pub include_evidence: Option<bool>,
    /// Include active Phase-2 cards (pack: config; brief: true).
    pub include_cards: Option<bool>,
    /// Maximum total items across sections (default 12).
    #[schemars(with = "Option<i64>")]
    pub max_items: Option<usize>,
    /// Return the full unpruned response (default false).
    pub verbose: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct ResumeRequest {
    /// Fuzzy project name or path fragment; omit to list all projects.
    #[serde(default)]
    pub query: Option<String>,
    /// Recent evidence drawers to include (default 5).
    #[schemars(with = "Option<i64>")]
    pub evidence_limit: Option<usize>,
    /// In-flight candidate knowledge drawers to include (default 5).
    #[schemars(with = "Option<i64>")]
    pub candidate_limit: Option<usize>,
    /// Return the full unpruned response (default false).
    pub verbose: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, JsonSchema)]
pub struct ResumeResponse {
    /// One of `resolved`, `ambiguous`, `not_found`.
    pub resolution: String,
    pub query: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pack: Option<ResumePack>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub candidates: Vec<ProjectSummary>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub available: Vec<String>,
}

impl From<ResumeResolution> for ResumeResponse {
    fn from(resolution: ResumeResolution) -> Self {
        match resolution {
            ResumeResolution::Resolved(pack) => Self {
                resolution: "resolved".into(),
                query: pack.wing.clone(),
                pack: Some(*pack),
                ..Self::default()
            },
            ResumeResolution::Ambiguous { query, candidates } => Self {
                resolution: "ambiguous".into(),
                query,
                candidates,
                ..Self::default()
            },
            ResumeResolution::NotFound { query, available } => Self {
                resolution: "not_found".into(),
                query,
                available,
                ..Self::default()
            },
        }
    }
}

// --- Ingest ---

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct IngestRequest {
    /// Verbatim decision, rationale, or debugging finding to persist.
    pub content: String,
    /// Project wing name (or "agent-diary" for daily agent journals).
    pub wing: String,
    /// Optional topic room within wing; omit to leave unscoped.
    pub room: Option<String>,
    /// Provenance path or URI for citation.
    pub source: Option<String>,
    /// Importance 0-5 (default 0; use 3-5 for key decisions).
    pub importance: Option<i32>,
    /// Roll up into one UTC-day drawer (requires wing="agent-diary" and room).
    pub diary_rollup: Option<bool>,
    /// Preview drawer_id without writing (default false).
    pub dry_run: Option<bool>,
    /// Working directory used to derive worktree/repo anchor metadata.
    pub cwd: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct IngestResponse {
    pub drawer_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duplicate_warning: Option<DuplicateWarning>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lock_wait_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DuplicateWarning {
    pub similar_drawer_id: String,
    pub similarity: f32,
    pub preview: String,
}

// --- Cowork & Admin ---

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct CoworkToolRequest {
    #[schemars(schema_with = "cowork_action_schema")]
    pub action: String,
    /// Agent tool ("auto", "claude", or "codex"; concrete tool required for same-tool session_peek).
    #[serde(default)]
    pub tool: Option<String>,
    /// Target agent ("claude" or "codex") for push; omit to infer partner on Claude/Codex.
    #[serde(default)]
    pub target_tool: Option<String>,
    /// Project directory (normalized to git root; pass another project for cross-project/same-tool peek).
    #[serde(default)]
    pub cwd: Option<String>,
    /// Plain-text handoff note for action=push (max 8 KB).
    #[serde(default)]
    pub content: Option<String>,
    /// Max messages returned by peek actions (default 30).
    #[serde(default)]
    #[schemars(with = "Option<i64>")]
    pub limit: Option<usize>,
    /// RFC3339 timestamp cutoff for peek actions.
    #[serde(default)]
    pub since: Option<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct CoworkPushResponse {
    pub target_tool: String,
    pub inbox_path: String,
    pub pushed_at: String,
    #[schemars(with = "i64")]
    pub inbox_size_after: u64,
    pub message_id: String,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct AdminToolRequest {
    #[serde(default)]
    #[schemars(schema_with = "admin_action_schema")]
    pub action: Option<String>,
    /// Drawer ID to soft-delete when action=delete.
    #[serde(default)]
    pub drawer_id: Option<String>,
    /// Include full MEMORY_PROTOCOL and AAAK spec on status (default false).
    #[serde(default)]
    pub include_protocol: Option<bool>,
    /// Full unpruned status (default false).
    #[serde(default)]
    pub verbose: Option<bool>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct StatusResponse {
    pub schema_version: i32,
    pub normalize_version_current: i32,
    pub stale_drawer_count: i64,
    pub drawer_count: i64,
    pub taxonomy_count: i64,
    pub db_size_bytes: i64,
    pub diary_rollup_days: i32,
    pub scopes: Vec<ScopeCount>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aaak_spec: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_protocol: Option<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ScopeCount {
    pub wing: String,
    pub room: Option<String>,
    pub drawer_count: i64,
}

#[cfg(test)]
mod tests {
    use mempal_runtime::core::types::{
        AnchorKind, KnowledgeStatus, KnowledgeTier, MemoryDomain, MemoryKind, Provenance,
        RouteDecision, SearchResult,
    };
    use serde::Serialize;
    use serde_json::Value;

    use super::{
        ResumeResponse, RouteDecisionDto, SearchResponse, SearchResultDto, StatusResponse,
    };

    fn sample_result(content: &str) -> SearchResult {
        SearchResult {
            drawer_id: "drawer-1".to_string(),
            content: content.to_string(),
            wing: "mempal".to_string(),
            room: Some("signals".to_string()),
            source_file: "/tmp/signals.md".to_string(),
            memory_kind: MemoryKind::Knowledge,
            domain: MemoryDomain::Project,
            field: "bootstrap".to_string(),
            statement: Some("normalized statement".to_string()),
            tier: Some(KnowledgeTier::Shu),
            status: Some(KnowledgeStatus::Promoted),
            anchor_kind: AnchorKind::Repo,
            anchor_id: "repo://signals".to_string(),
            parent_anchor_id: None,
            provenance: None,
            similarity: 0.91,
            route: RouteDecision {
                wing: Some("mempal".to_string()),
                room: Some("signals".to_string()),
                confidence: 0.88,
                reason: "unit test".to_string(),
            },
            chunk_index: Some(0),
            neighbors: None,
            tunnel_hints: vec!["docs".to_string()],
        }
    }

    fn search_item_schema() -> Value {
        let schema = serde_json::to_value(rmcp::schemars::schema_for!(SearchResponse))
            .expect("serialize search response schema");
        let item_ref = schema
            .pointer("/properties/results/items/$ref")
            .and_then(Value::as_str)
            .expect("results item schema ref");
        schema
            .pointer(item_ref.strip_prefix('#').expect("local schema ref"))
            .expect("search result item schema")
            .clone()
    }

    fn assert_required_props_serialized<T: Serialize>(schema: &Value, dto: &T) {
        let required = schema["required"].as_array().expect("required properties");
        let json = serde_json::to_value(dto).expect("serialize dto");
        let object = json.as_object().expect("json object");
        for property in required {
            let name = property.as_str().expect("required property name");
            assert!(
                object.contains_key(name),
                "required property `{name}` missing from serialized payload: {json}"
            );
        }
    }

    #[test]
    fn test_with_signals_preserves_raw_content_and_citations() {
        let original = "We decided to use Arc<Mutex<>> for state because shared ownership mattered";
        let dto = SearchResultDto::with_signals_from_result(sample_result(original));

        assert_eq!(dto.content, original);
        assert!(!dto.content.starts_with("V1|"));
        assert!(!dto.content.contains('★'));
        assert_eq!(dto.drawer_id, "drawer-1");
        assert_eq!(dto.source_file, "/tmp/signals.md");
        assert_eq!(dto.tunnel_hints, vec!["docs".to_string()]);
        assert_eq!(dto.memory_kind, "knowledge");
        assert_eq!(dto.tier.as_deref(), Some("shu"));
        assert!(dto.flags.contains(&"DECISION".to_string()));
        assert!(dto.importance_stars >= 2);
        assert!(!dto.entities.is_empty());
    }

    #[test]
    fn test_with_signals_applies_empty_content_sentinels() {
        let dto = SearchResultDto::with_signals_from_result(sample_result(""));
        assert_eq!(dto.entities, vec!["UNK".to_string()]);
        assert_eq!(dto.flags, vec!["CORE".to_string()]);
        assert_eq!(dto.emotions, vec!["determ".to_string()]);
        assert!(dto.topics.is_empty());
        assert_eq!(dto.importance_stars, 2);
    }

    #[test]
    fn test_search_result_serializes_empty_tunnel_hints_and_schema_contract() {
        let mut result = sample_result("No tunnel hints here.");
        result.tunnel_hints.clear();
        let dto = SearchResultDto::with_signals_from_result(result);
        assert_eq!(
            serde_json::to_value(&dto).expect("serialize dto")["tunnel_hints"],
            serde_json::json!([])
        );

        let item_schema = search_item_schema();
        assert!(
            item_schema["required"]
                .as_array()
                .expect("required")
                .iter()
                .any(|p| p.as_str() == Some("tunnel_hints")),
            "search result schema must require tunnel_hints: {item_schema}"
        );

        let empty_dto = SearchResultDto {
            drawer_id: String::new(),
            content: String::new(),
            wing: String::new(),
            room: None,
            source_file: String::new(),
            similarity: 0.0,
            route: RouteDecisionDto {
                wing: None,
                room: None,
                confidence: 0.0,
                reason: String::new(),
            },
            tunnel_hints: Vec::new(),
            neighbors: None,
            entities: Vec::new(),
            topics: Vec::new(),
            flags: Vec::new(),
            emotions: Vec::new(),
            importance_stars: 0,
            memory_kind: String::new(),
            domain: String::new(),
            field: String::new(),
            statement: None,
            tier: None,
            status: None,
            anchor_kind: String::new(),
            anchor_id: String::new(),
            parent_anchor_id: None,
            provenance: None,
        };
        assert_required_props_serialized(&item_schema, &empty_dto);
    }

    #[test]
    fn test_from_result_lazy_aaak_and_provenance_serialization() {
        let mut res = sample_result("We decided to use Arc<Mutex<>> for shared state");
        res.provenance = Some(Provenance::Human);

        let lazy = SearchResultDto::from_result(res.clone(), false);
        assert!(lazy.entities.is_empty());
        assert!(lazy.topics.is_empty());
        assert!(lazy.flags.is_empty());
        assert!(lazy.emotions.is_empty());
        assert_eq!(lazy.importance_stars, 0);
        assert_eq!(lazy.provenance.as_deref(), Some("human"));
        let lazy_json = serde_json::to_value(&lazy).expect("serialize lazy dto");
        assert_eq!(lazy_json["provenance"], serde_json::json!("human"));

        let mut no_prov = res;
        no_prov.provenance = None;
        let full = SearchResultDto::from_result(no_prov, true);
        assert!(!full.entities.is_empty());
        assert!(full.flags.contains(&"DECISION".to_string()));
        assert!(full.importance_stars >= 2);
        let full_json = serde_json::to_value(&full).expect("serialize full dto");
        assert!(full_json.get("provenance").is_none());
    }

    #[test]
    fn test_resume_response_schema_contract() {
        let schema = serde_json::to_value(rmcp::schemars::schema_for!(ResumeResponse))
            .expect("serialize resume response schema");
        let required = schema["required"].as_array().expect("required properties");
        assert!(
            !required
                .iter()
                .any(|p| matches!(p.as_str(), Some("candidates" | "available"))),
            "resume schema must not require skip-when-empty fields: {schema}"
        );
        assert_required_props_serialized(
            &schema,
            &ResumeResponse {
                resolution: "resolved".to_string(),
                query: "mempal".to_string(),
                pack: None,
                candidates: Vec::new(),
                available: Vec::new(),
            },
        );
    }

    #[test]
    fn test_status_response_schema_avoids_unsigned_integer_formats() {
        let json = serde_json::to_string(&rmcp::schemars::schema_for!(StatusResponse))
            .expect("serialize schema");
        assert!(!json.contains("uint32"), "{json}");
        assert!(!json.contains("uint64"), "{json}");
    }
}
