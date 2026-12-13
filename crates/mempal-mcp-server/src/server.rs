use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use anyhow::Context;
use mempal_runtime::brief::brief_from_context;
use mempal_runtime::context::{ContextError, ContextPack, assemble_context_with_vector};
use mempal_runtime::core::{
    anchor::{self, DerivedAnchor},
    config::Config,
    db::Database,
    protocol::{MCP_INSTRUCTIONS, MEMORY_PROTOCOL},
    types::{BootstrapIdentityParts, Drawer, MemoryDomain, MemoryKind, RouteDecision, SourceType},
    utils::{
        build_bootstrap_drawer_id_from_parts_with_source_file, current_timestamp,
        source_file_or_synthetic,
    },
};
use mempal_runtime::cowork::{
    PeekError, PeekRequest as CoworkPeekRequest, PeekResponse as CoworkPeekResponse, Tool, inbox,
    peek, peek_partner,
};
use mempal_runtime::doctor::{
    ADMIN_ACTIONS, CONTEXT_MODES, COWORK_ACTIONS, REQUIRED_MCP_TOOLS, build_doctor_report,
};
use mempal_runtime::embed::{ConfiguredEmbedderFactory, EmbedderFactory};
use mempal_runtime::ingest::{
    IngestError,
    diary::{
        DIARY_ROLLUP_WING, DiaryRollupOptions, commit_prepared_diary_rollup,
        current_rollup_day_utc, diary_rollup_drawer_id, prepare_diary_rollup,
    },
    lock::acquire_source_lock,
    normalize::CURRENT_NORMALIZE_VERSION,
};
use mempal_runtime::projects::{list_projects, resume_project};
use mempal_runtime::search::{
    SearchFilters, SearchOptions, resolve_route, search_by_vector, search_with_vector_options,
};
use rmcp::{
    ErrorData, ServerHandler, ServiceExt,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{ServerCapabilities, ServerInfo},
    tool, tool_handler, tool_router,
};
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::output::{McpOut, compress_router};

#[path = "compact.rs"]
pub(crate) mod compact;

use super::tools::{
    AdminToolRequest, BriefMcpResponse, ContextRequest, CoworkPushResponse, CoworkToolRequest,
    DeleteResponse, DoctorMcpDto, DoctorResponse, DoctorToolDto, DuplicateWarning, IngestRequest,
    IngestResponse, PeekPartnerResponse, ProjectsResponse, ResumeRequest, ResumeResponse,
    ScopeCount, SearchRequest, SearchResponse, SearchResultDto, SessionPeekResponse,
    StatusResponse,
};

struct PreInitTolerantTransport<T> {
    inner: T,
    initialized: bool,
}

impl<T> PreInitTolerantTransport<T> {
    fn new(inner: T) -> Self {
        Self {
            inner,
            initialized: false,
        }
    }
}

impl<T> rmcp::transport::Transport<rmcp::RoleServer> for PreInitTolerantTransport<T>
where
    T: rmcp::transport::Transport<rmcp::RoleServer>,
{
    type Error = T::Error;

    fn send(
        &mut self,
        item: rmcp::model::ServerJsonRpcMessage,
    ) -> impl std::future::Future<Output = Result<(), Self::Error>> + Send + 'static {
        self.inner.send(item)
    }

    async fn receive(&mut self) -> Option<rmcp::model::ClientJsonRpcMessage> {
        loop {
            let msg = self.inner.receive().await?;
            if !self.initialized
                && let rmcp::model::ClientJsonRpcMessage::Request(req) = &msg
            {
                match &req.request {
                    rmcp::model::ClientRequest::InitializeRequest(_) => {
                        self.initialized = true;
                        return Some(msg);
                    }
                    rmcp::model::ClientRequest::PingRequest(_) => return Some(msg),
                    _ => {
                        let err = ErrorData::new(
                            rmcp::model::ErrorCode::METHOD_NOT_FOUND,
                            "Method not found",
                            None,
                        );
                        let _ = self
                            .inner
                            .send(rmcp::model::ServerJsonRpcMessage::error(
                                err,
                                req.id.clone(),
                            ))
                            .await;
                        continue;
                    }
                }
            }
            return Some(msg);
        }
    }

    fn close(&mut self) -> impl std::future::Future<Output = Result<(), Self::Error>> + Send {
        self.inner.close()
    }
}

#[derive(Clone)]
pub struct MempalMcpServer {
    db_path: PathBuf,
    config: Config,
    embedder_factory: Arc<dyn EmbedderFactory>,
    tool_router: ToolRouter<Self>,
    /// Captured via `initialize` override so `auto` peek/push can infer the partner
    /// from the calling MCP client's self-reported name.
    client_name: Arc<Mutex<Option<String>>>,
}

impl MempalMcpServer {
    pub fn new(db_path: PathBuf, config: Config) -> Self {
        let factory = Arc::new(ConfiguredEmbedderFactory::new(config.clone()));
        Self::new_with_config_and_factory(db_path, config, factory)
    }

    pub fn new_with_factory(db_path: PathBuf, embedder_factory: Arc<dyn EmbedderFactory>) -> Self {
        Self::new_with_config_and_factory(db_path, Config::default(), embedder_factory)
    }

    pub fn new_with_config_and_factory(
        db_path: PathBuf,
        config: Config,
        embedder_factory: Arc<dyn EmbedderFactory>,
    ) -> Self {
        Self {
            db_path,
            config,
            embedder_factory,
            tool_router: compress_router(Self::tool_router()),
            client_name: Arc::new(Mutex::new(None)),
        }
    }

    pub async fn serve_stdio(
        self,
    ) -> anyhow::Result<rmcp::service::RunningService<rmcp::RoleServer, Self>> {
        let (stdin, stdout) = rmcp::transport::stdio();
        self.serve_async_rw(stdin, stdout).await
    }

    pub async fn serve_async_rw<R, W>(
        self,
        read: R,
        write: W,
    ) -> anyhow::Result<rmcp::service::RunningService<rmcp::RoleServer, Self>>
    where
        R: tokio::io::AsyncRead + Send + Unpin + 'static,
        W: tokio::io::AsyncWrite + Send + Unpin + 'static,
    {
        let transport = PreInitTolerantTransport::new(
            rmcp::transport::async_rw::AsyncRwTransport::new_server(read, write),
        );
        self.serve(transport)
            .await
            .context("failed to initialize MCP stdio transport")
    }

    fn open_db(&self) -> Result<Database, ErrorData> {
        Database::open(&self.db_path)
            .map_err(|e| ErrorData::internal_error(format!("failed to open database: {e}"), None))
    }

    async fn embed_one(&self, text: &str) -> Result<Vec<f32>, ErrorData> {
        let embedder = self.embedder_factory.build().await.map_err(|e| {
            ErrorData::internal_error(format!("failed to build embedder: {e}"), None)
        })?;
        embedder
            .embed(&[text])
            .await
            .map_err(|e| ErrorData::internal_error(format!("embedding failed: {e}"), None))?
            .into_iter()
            .next()
            .ok_or_else(|| ErrorData::internal_error("embedder returned no vector", None))
    }

    pub async fn ingest_json_for_test(&self, value: Value) -> Result<IngestResponse, ErrorData> {
        self.mempal_ingest(parse_params(value)?).await.map(|r| r.0)
    }

    pub async fn search_json_for_test(&self, value: Value) -> Result<SearchResponse, ErrorData> {
        self.mempal_search(parse_params(value)?).await.map(|r| r.0)
    }

    pub async fn context_json_for_test(&self, value: Value) -> Result<ContextPack, ErrorData> {
        self.mempal_context_pack(parse_params(value)?)
            .await
            .map(|r| r.0)
    }

    pub async fn status_json_for_test(&self) -> Result<StatusResponse, ErrorData> {
        self.mempal_status(false).await.map(|r| r.0)
    }
}

fn parse_params<T: DeserializeOwned>(value: Value) -> Result<Parameters<T>, ErrorData> {
    serde_json::from_value(value)
        .map(Parameters)
        .map_err(|e| ErrorData::invalid_params(e.to_string(), None))
}

fn trim_to_option(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|v| !v.is_empty())
}

fn resolve_peek_cwd(cwd: Option<String>) -> Result<PathBuf, ErrorData> {
    match cwd.map(|c| c.trim().to_string()).filter(|c| !c.is_empty()) {
        Some(explicit) => Ok(PathBuf::from(explicit)),
        None => std::env::current_dir()
            .map_err(|e| ErrorData::internal_error(format!("cwd unavailable: {e}"), None)),
    }
}

fn resolve_context_cwd(cwd: Option<&str>) -> Result<PathBuf, ErrorData> {
    match cwd {
        Some(value) if !value.trim().is_empty() => Ok(PathBuf::from(value)),
        Some(_) => Err(ErrorData::invalid_params(
            "cwd must not be empty when provided",
            None,
        )),
        None => std::env::current_dir().map_err(|e| {
            ErrorData::internal_error(format!("failed to read current directory: {e}"), None)
        }),
    }
}

fn parse_session_peek_tool(raw: &str) -> Result<Tool, ErrorData> {
    let tool = raw.trim();
    if tool.eq_ignore_ascii_case("auto") {
        return Err(ErrorData::invalid_params(
            "session_peek requires a concrete tool value of claude or codex; use mempal_cowork action=peek_partner with tool=auto for partner inference",
            None,
        ));
    }
    Tool::from_target_str(tool).ok_or_else(|| {
        ErrorData::invalid_params(
            format!("unsupported tool `{raw}`: expected claude or codex"),
            None,
        )
    })
}

fn derive_evidence_anchor(cwd: Option<&str>) -> Result<DerivedAnchor, ErrorData> {
    let derived = match trim_to_option(cwd) {
        Some(cwd) => anchor::derive_anchor_from_cwd(Some(Path::new(cwd)))
            .map_err(|e| ErrorData::invalid_params(e.to_string(), None))?,
        None => {
            let defaults = anchor::bootstrap_defaults(&SourceType::Manual);
            DerivedAnchor {
                anchor_kind: defaults.anchor_kind,
                anchor_id: defaults.anchor_id,
                parent_anchor_id: defaults.parent_anchor_id,
            }
        }
    };
    anchor::validate_anchor_domain(&MemoryDomain::Project, &derived.anchor_kind)
        .map_err(|msg| ErrorData::invalid_params(msg.to_string(), None))?;
    Ok(derived)
}

fn unknown_action_error(tool: &str, action: &str, valid_actions: &[&str]) -> ErrorData {
    ErrorData::invalid_params(
        format!(
            "{tool}: unknown action `{action}`; valid actions: {}",
            valid_actions.join(", ")
        ),
        None,
    )
}

fn require_action_fields(
    tool: &str,
    action: &str,
    fields: &[(&str, bool)],
) -> Result<(), ErrorData> {
    let missing: Vec<&str> = fields
        .iter()
        .filter_map(|&(name, present)| (!present).then_some(name))
        .collect();
    if missing.is_empty() {
        Ok(())
    } else {
        Err(ErrorData::invalid_params(
            format!("{tool} action={action} requires: {}", missing.join(", ")),
            None,
        ))
    }
}

fn run_peek(
    tool: Tool,
    limit: Option<usize>,
    since: Option<String>,
    cwd: PathBuf,
    caller_tool: Option<Tool>,
) -> Result<CoworkPeekResponse, ErrorData> {
    peek_partner(CoworkPeekRequest {
        tool,
        limit: limit.unwrap_or(30),
        since,
        cwd,
        caller_tool,
        home_override: None,
    })
    .map_err(|e| match e {
        PeekError::CannotInferPartner | PeekError::SelfPeek => {
            ErrorData::invalid_params(e.to_string(), None)
        }
        PeekError::Io(_) | PeekError::Parse(_) => ErrorData::internal_error(e.to_string(), None),
    })
}

fn checked_int<T: TryFrom<U>, U>(value: U, field: &str) -> Result<T, ErrorData> {
    T::try_from(value).map_err(|_| ErrorData::internal_error(format!("{field} does not fit"), None))
}

#[tool_router(router = tool_router)]
impl MempalMcpServer {
    #[tool(
        name = "mempal_search",
        description = "Read-only. Vector + FTS search over persistent project memory; prefer over grepping or guessing for past decisions, rationale, and bug history. Every hit carries drawer_id and source_file for citation plus AAAK signals. Compact by default; set verbose=true for full fields."
    )]
    async fn mempal_search(
        &self,
        Parameters(request): Parameters<SearchRequest>,
    ) -> Result<McpOut<SearchResponse>, ErrorData> {
        let query_vector = self.embed_one(&request.query).await?;
        let db = self.open_db()?;
        let route = resolve_route(
            &db,
            &request.query,
            request.wing.as_deref(),
            request.room.as_deref(),
        )
        .map_err(|e| ErrorData::internal_error(format!("routing failed: {e}"), None))?;
        let results = search_with_vector_options(
            &db,
            &request.query,
            &query_vector,
            route,
            SearchOptions {
                filters: SearchFilters::default(),
                with_neighbors: request.with_neighbors.unwrap_or(false),
            },
            request.top_k.unwrap_or(10),
        )
        .map_err(|e| ErrorData::internal_error(format!("search failed: {e}"), None))?;

        Ok(McpOut::rendered(
            SearchResponse {
                results: results
                    .into_iter()
                    .map(SearchResultDto::with_signals_from_result)
                    .collect(),
            },
            compact::PayloadShape::Search,
            request.verbose,
        ))
    }

    #[tool(
        name = "mempal_context",
        description = "Read-only. Assemble mind-model context across all fields (mode=pack, default: dao_tian -> dao_ren -> shu -> qi + evidence with citations and trigger_hints bias) or a citation-first cognitive brief (mode=brief: summary, key facts, evidence, cards, uncertainty, next actions). Never executes skills or writes."
    )]
    async fn mempal_context(
        &self,
        Parameters(request): Parameters<ContextRequest>,
    ) -> Result<McpOut<Value>, ErrorData> {
        let mode = trim_to_option(request.mode.as_deref()).unwrap_or("pack");
        match mode {
            "pack" => self
                .mempal_context_pack(Parameters(request))
                .await?
                .into_value(),
            "brief" => {
                let verbose = request.verbose;
                let include_cards = request.include_cards.unwrap_or(true);
                let pack = self
                    .assemble_mcp_context(request, true, include_cards)
                    .await?;
                McpOut::rendered(
                    BriefMcpResponse::from(brief_from_context(pack)),
                    compact::PayloadShape::Brief,
                    verbose,
                )
                .into_value()
            }
            other => Err(ErrorData::invalid_params(
                format!(
                    "mempal_context: unknown mode `{other}`; valid modes: {}",
                    CONTEXT_MODES.join(", ")
                ),
                None,
            )),
        }
    }

    #[tool(
        name = "mempal_resume",
        description = "Read-only. List known projects when query is omitted, or fuzzy-resolve query against wing names and worktree basenames to return worktree path, recent decisions, in-flight candidates, and next step."
    )]
    async fn mempal_resume(
        &self,
        Parameters(request): Parameters<ResumeRequest>,
    ) -> Result<McpOut<Value>, ErrorData> {
        let db = self.open_db()?;
        match trim_to_option(request.query.as_deref()) {
            None => {
                let projects = list_projects(&db).map_err(db_error)?;
                McpOut::rendered(
                    ProjectsResponse { projects },
                    compact::PayloadShape::Generic,
                    request.verbose,
                )
                .into_value()
            }
            Some(query) => {
                let resolution = resume_project(
                    &db,
                    query,
                    request.evidence_limit.unwrap_or(5),
                    request.candidate_limit.unwrap_or(5),
                )
                .map_err(db_error)?;
                McpOut::rendered(
                    ResumeResponse::from(resolution),
                    compact::PayloadShape::Generic,
                    request.verbose,
                )
                .into_value()
            }
        }
    }

    #[tool(
        name = "mempal_ingest",
        description = "Mutating (dry_run=true is read-only). Persist a decision, bug fix, or finding as a raw EVIDENCE drawer (or UTC-day agent-diary rollup when diary_rollup=true). Offline knowledge distillation runs via the mempal CLI (mempal knowledge distill)."
    )]
    async fn mempal_ingest(
        &self,
        Parameters(request): Parameters<IngestRequest>,
    ) -> Result<McpOut<IngestResponse>, ErrorData> {
        let room = request.room.as_deref();
        let derived_anchor = derive_evidence_anchor(request.cwd.as_deref())?;

        if request.diary_rollup.unwrap_or(false) {
            if request.wing != DIARY_ROLLUP_WING {
                return Err(ingest_error(IngestError::DiaryRollupWrongWing {
                    wing: request.wing,
                }));
            }
            let room = room
                .filter(|r| !r.trim().is_empty())
                .ok_or_else(|| ingest_error(IngestError::DiaryRollupMissingRoom))?;
            let day = current_rollup_day_utc();
            let drawer_id = diary_rollup_drawer_id(room, &day);
            if request.dry_run.unwrap_or(false) {
                return Ok(McpOut::plain(IngestResponse {
                    drawer_id,
                    duplicate_warning: None,
                    lock_wait_ms: None,
                }));
            }
            let prepared = {
                let db = self.open_db()?;
                prepare_diary_rollup(
                    &db,
                    &request.content,
                    DIARY_ROLLUP_WING,
                    DiaryRollupOptions {
                        room: Some(room),
                        day: Some(&day),
                        dry_run: false,
                        importance: request.importance.unwrap_or(0),
                    },
                )
                .map_err(ingest_error)?
            };
            let vector = self.embed_one(&prepared.content).await?;
            let db = self.open_db()?;
            let outcome =
                commit_prepared_diary_rollup(&db, prepared, &vector).map_err(ingest_error)?;
            return Ok(McpOut::plain(IngestResponse {
                drawer_id: outcome.drawer_id,
                duplicate_warning: None,
                lock_wait_ms: outcome.stats.lock_wait_ms,
            }));
        }

        let provenance = anchor::bootstrap_provenance(&SourceType::Manual);
        let drawer_id = build_bootstrap_drawer_id_from_parts_with_source_file(
            &request.wing,
            room,
            &request.content,
            BootstrapIdentityParts {
                memory_kind: &MemoryKind::Evidence,
                domain: &MemoryDomain::Project,
                field: anchor::DEFAULT_FIELD,
                anchor_kind: &derived_anchor.anchor_kind,
                anchor_id: &derived_anchor.anchor_id,
                parent_anchor_id: derived_anchor.parent_anchor_id.as_deref(),
                provenance: Some(&provenance),
                statement: None,
                tier: None,
                status: None,
                supporting_refs: &[],
                counterexample_refs: &[],
                teaching_refs: &[],
                verification_refs: &[],
                scope_constraints: None,
                trigger_hints: None,
            },
            request.source.as_deref(),
        );

        if request.dry_run.unwrap_or(false) {
            return Ok(McpOut::plain(IngestResponse {
                drawer_id,
                duplicate_warning: None,
                lock_wait_ms: None,
            }));
        }

        let vector = self.embed_one(&request.content).await?;
        let db = self.open_db()?;
        let mempal_home = db
            .path()
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        let lock_guard = acquire_source_lock(&mempal_home, &drawer_id, Duration::from_secs(5))
            .map_err(|e| ErrorData::internal_error(format!("ingest lock: {e}"), None))?;
        let lock_wait_ms = Some(lock_guard.wait_duration().as_millis() as u64);
        let duplicate_warning = check_semantic_duplicate(&db, &vector);

        if !db.drawer_exists(&drawer_id).map_err(db_error)? {
            let source_file = source_file_or_synthetic(&drawer_id, request.source.as_deref());
            let mut drawer = Drawer::new_bootstrap_evidence(
                mempal_runtime::core::types::BootstrapEvidenceArgs {
                    id: drawer_id.clone(),
                    content: request.content,
                    wing: request.wing,
                    room: request.room,
                    source_file: Some(source_file),
                    source_type: SourceType::Manual,
                    added_at: current_timestamp(),
                    chunk_index: Some(0),
                    importance: request.importance.unwrap_or(0),
                },
            );
            drawer.normalize_version = CURRENT_NORMALIZE_VERSION;
            drawer.anchor_kind = derived_anchor.anchor_kind;
            drawer.anchor_id = derived_anchor.anchor_id;
            drawer.parent_anchor_id = derived_anchor.parent_anchor_id;
            drawer.provenance = Some(provenance);
            if db.insert_drawer(&drawer).map_err(db_error)? {
                db.insert_vector(&drawer_id, &vector).map_err(db_error)?;
            }
        }
        drop(lock_guard);

        Ok(McpOut::plain(IngestResponse {
            drawer_id,
            duplicate_warning,
            lock_wait_ms,
        }))
    }

    #[tool(
        name = "mempal_cowork",
        description = "Cross-agent pair cowork. Read-only: peek_partner (live partner transcript, tool=auto|claude|codex) and session_peek (same-tool or cross-project transcript, concrete tool + cwd). Mutating: push (queue a <=8 KB handoff note to claude or codex inbox with receipt message_id)."
    )]
    async fn mempal_cowork(
        &self,
        Parameters(request): Parameters<CoworkToolRequest>,
    ) -> Result<McpOut<Value>, ErrorData> {
        let action = trim_to_option(Some(request.action.as_str()))
            .ok_or_else(|| unknown_action_error("mempal_cowork", "", COWORK_ACTIONS))?;
        match action {
            "push" => {
                require_action_fields(
                    "mempal_cowork",
                    action,
                    &[
                        ("content", request.content.is_some()),
                        ("cwd", request.cwd.is_some()),
                    ],
                )?;
                self.mempal_cowork_push(
                    request.content.unwrap_or_default(),
                    request.target_tool,
                    request.cwd.unwrap_or_default(),
                )?
                .into_value()
            }
            "peek_partner" => {
                require_action_fields(
                    "mempal_cowork",
                    action,
                    &[("tool", request.tool.is_some())],
                )?;
                self.mempal_peek_partner(
                    request.tool.unwrap_or_default(),
                    request.limit,
                    request.since,
                    request.cwd,
                )?
                .into_value()
            }
            "session_peek" => {
                require_action_fields(
                    "mempal_cowork",
                    action,
                    &[
                        ("tool", request.tool.is_some()),
                        ("cwd", request.cwd.is_some()),
                    ],
                )?;
                self.mempal_session_peek(
                    request.tool.unwrap_or_default(),
                    request.limit,
                    request.since,
                    request.cwd.unwrap_or_default(),
                )?
                .into_value()
            }
            other => Err(unknown_action_error("mempal_cowork", other, COWORK_ACTIONS)),
        }
    }

    #[tool(
        name = "mempal_admin",
        description = "Lightweight Palace diagnostics and soft-delete. Read-only: status (default when action is omitted; schema, drawer counts, and scopes; set include_protocol=true for full MEMORY_PROTOCOL and AAAK spec) and doctor (binary/schema/MCP surface check). Mutating: delete (soft-delete drawer_id)."
    )]
    async fn mempal_admin(
        &self,
        Parameters(request): Parameters<AdminToolRequest>,
    ) -> Result<McpOut<Value>, ErrorData> {
        let action = trim_to_option(request.action.as_deref()).unwrap_or("status");
        match action {
            "status" => self
                .mempal_status(request.include_protocol.unwrap_or(false))
                .await?
                .into_value(),
            "doctor" => self.mempal_doctor().into_value(),
            "delete" => {
                require_action_fields(
                    "mempal_admin",
                    action,
                    &[("drawer_id", request.drawer_id.is_some())],
                )?;
                self.mempal_delete(request.drawer_id.unwrap_or_default())?
                    .into_value()
            }
            other => Err(unknown_action_error("mempal_admin", other, ADMIN_ACTIONS)),
        }
    }

    async fn mempal_context_pack(
        &self,
        Parameters(request): Parameters<ContextRequest>,
    ) -> Result<McpOut<ContextPack>, ErrorData> {
        let verbose = request.verbose;
        let include_evidence = request.include_evidence.unwrap_or(true);
        let include_cards = request
            .include_cards
            .unwrap_or(self.config.context.include_cards_default);
        let pack = self
            .assemble_mcp_context(request, include_evidence, include_cards)
            .await?;
        Ok(McpOut::rendered(
            pack,
            compact::PayloadShape::Generic,
            verbose,
        ))
    }

    async fn assemble_mcp_context(
        &self,
        request: ContextRequest,
        include_evidence: bool,
        include_cards: bool,
    ) -> Result<ContextPack, ErrorData> {
        let max_items = request.max_items.unwrap_or(12);
        if max_items == 0 {
            return Err(ErrorData::invalid_params(
                "max_items must be greater than 0",
                None,
            ));
        }
        let cwd = resolve_context_cwd(request.cwd.as_deref())?;
        let query_vector = self.embed_one(&request.query).await?;
        let db = self.open_db()?;
        assemble_context_with_vector(
            &db,
            mempal_runtime::context::ContextRequest {
                query: request.query,
                domain: MemoryDomain::Project,
                field: "*".to_string(),
                cwd,
                include_evidence,
                include_cards,
                max_items,
                dao_tian_limit: 1,
                include_distill_suggestions: false,
            },
            &query_vector,
        )
        .map_err(context_error)
    }

    async fn mempal_status(
        &self,
        include_protocol: bool,
    ) -> Result<McpOut<StatusResponse>, ErrorData> {
        let db = self.open_db()?;
        let scopes = db
            .scope_counts()
            .map_err(db_error)?
            .into_iter()
            .map(|(wing, room, drawer_count)| ScopeCount {
                wing,
                room,
                drawer_count,
            })
            .collect();
        let (aaak_spec, memory_protocol) = if include_protocol {
            (
                Some(mempal_runtime::aaak::generate_spec()),
                Some(MEMORY_PROTOCOL.to_string()),
            )
        } else {
            (None, None)
        };

        Ok(McpOut::plain(StatusResponse {
            schema_version: checked_int(db.schema_version().map_err(db_error)?, "schema_version")?,
            normalize_version_current: checked_int(
                CURRENT_NORMALIZE_VERSION,
                "normalize_version_current",
            )?,
            stale_drawer_count: checked_int(
                db.stale_drawer_count(CURRENT_NORMALIZE_VERSION)
                    .map_err(db_error)?,
                "stale_drawer_count",
            )?,
            drawer_count: db.drawer_count().map_err(db_error)?,
            taxonomy_count: db.taxonomy_count().map_err(db_error)?,
            db_size_bytes: checked_int(
                db.database_size_bytes().map_err(db_error)?,
                "db_size_bytes",
            )?,
            diary_rollup_days: checked_int(
                db.diary_rollup_days().map_err(db_error)?,
                "diary_rollup_days",
            )?,
            scopes,
            aaak_spec,
            memory_protocol,
        }))
    }

    fn mempal_doctor(&self) -> McpOut<DoctorResponse> {
        let advertised_tools = self.tool_router.list_all();
        let to_strings = |items: &[&str]| items.iter().map(|s| (*s).to_string()).collect();
        let mcp = DoctorMcpDto {
            required_tools: REQUIRED_MCP_TOOLS
                .iter()
                .map(|name| DoctorToolDto {
                    name: (*name).to_string(),
                    advertised: advertised_tools.iter().any(|t| t.name == *name),
                })
                .collect(),
            context_modes: to_strings(CONTEXT_MODES),
            cowork_actions: to_strings(COWORK_ACTIONS),
            admin_actions: to_strings(ADMIN_ACTIONS),
        };
        McpOut::plain(DoctorResponse::from_report(
            build_doctor_report(&self.db_path),
            mcp,
        ))
    }

    fn mempal_delete(&self, drawer_id: String) -> Result<McpOut<DeleteResponse>, ErrorData> {
        let db = self.open_db()?;
        let deleted = db.soft_delete_drawer(&drawer_id).map_err(db_error)?;
        let message = if deleted {
            format!("drawer {drawer_id} soft-deleted")
        } else {
            format!("drawer {drawer_id} not found or already deleted")
        };
        Ok(McpOut::plain(DeleteResponse {
            drawer_id,
            deleted,
            message,
        }))
    }

    fn mempal_peek_partner(
        &self,
        raw_tool: String,
        limit: Option<usize>,
        since: Option<String>,
        cwd: Option<String>,
    ) -> Result<McpOut<PeekPartnerResponse>, ErrorData> {
        let tool = Tool::from_str_ci(&raw_tool).ok_or_else(|| {
            ErrorData::invalid_params(
                format!("unknown tool `{raw_tool}`: expected claude|codex|auto"),
                None,
            )
        })?;
        let caller_tool = self
            .client_name
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .and_then(|n| Tool::from_str_ci(&n));
        let resp = run_peek(tool, limit, since, resolve_peek_cwd(cwd)?, caller_tool)?;
        Ok(McpOut::plain(PeekPartnerResponse {
            partner_tool: resp.partner_tool.as_str().to_string(),
            session_path: resp.session_path,
            session_mtime: resp.session_mtime,
            partner_active: resp.partner_active,
            messages: resp.messages,
            truncated: resp.truncated,
        }))
    }

    fn mempal_session_peek(
        &self,
        raw_tool: String,
        limit: Option<usize>,
        since: Option<String>,
        raw_cwd: String,
    ) -> Result<McpOut<SessionPeekResponse>, ErrorData> {
        let tool = parse_session_peek_tool(&raw_tool)?;
        let cwd = trim_to_option(Some(&raw_cwd))
            .map(PathBuf::from)
            .ok_or_else(|| ErrorData::invalid_params("cwd is required", None))?;
        // Explicit session peek is not partner peek: ignore MCP ClientInfo.
        let resp = run_peek(tool, limit, since, cwd, None)?;
        Ok(McpOut::plain(SessionPeekResponse {
            tool: resp.partner_tool.as_str().to_string(),
            session_path: resp.session_path,
            session_mtime: resp.session_mtime,
            active: resp.partner_active,
            messages: resp.messages,
            truncated: resp.truncated,
        }))
    }

    fn mempal_cowork_push(
        &self,
        content: String,
        target_tool: Option<String>,
        cwd: String,
    ) -> Result<McpOut<CoworkPushResponse>, ErrorData> {
        let caller_name = self.client_name.lock().ok().and_then(|g| g.clone());
        let caller_tool = caller_name.as_deref().and_then(Tool::from_target_str);
        let target = match trim_to_option(target_tool.as_deref()) {
            Some(name) => Tool::from_target_str(name).ok_or_else(|| {
                ErrorData::invalid_params(
                    format!("unknown target_tool `{name}`: expected claude|codex"),
                    None,
                )
            })?,
            None => caller_tool.and_then(Tool::partner).ok_or_else(|| {
                ErrorData::invalid_params(
                    "cannot infer partner from MCP client info; pass explicit target_tool (\"claude\" or \"codex\")",
                    None,
                )
            })?,
        };
        let pushed_at = peek::format_rfc3339(SystemTime::now());
        let outcome = inbox::push_from_client_with_receipt(
            &inbox::mempal_home(),
            caller_tool,
            caller_name.as_deref().unwrap_or(""),
            target,
            Path::new(&cwd),
            content,
            pushed_at.clone(),
        )
        .map_err(|e| match e {
            inbox::InboxError::SelfPush(_)
            | inbox::InboxError::InvalidTarget(_)
            | inbox::InboxError::MessageTooLarge(_)
            | inbox::InboxError::InvalidCwd(_)
            | inbox::InboxError::InboxFull { .. } => ErrorData::invalid_params(e.to_string(), None),
            _ => ErrorData::internal_error(e.to_string(), None),
        })?;

        Ok(McpOut::plain(CoworkPushResponse {
            target_tool: target.dir_name().to_string(),
            inbox_path: outcome.inbox_path.to_string_lossy().to_string(),
            pushed_at,
            inbox_size_after: outcome.inbox_size_after,
            message_id: outcome.message_id,
        }))
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for MempalMcpServer {
    fn get_info(&self) -> ServerInfo {
        ServerInfo::new(ServerCapabilities::builder().enable_tools().build())
            .with_instructions(MCP_INSTRUCTIONS)
    }

    fn initialize(
        &self,
        request: rmcp::model::InitializeRequestParams,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> impl std::future::Future<Output = Result<rmcp::model::InitializeResult, ErrorData>> + Send + '_
    {
        if let Ok(mut guard) = self.client_name.lock() {
            *guard = Some(request.client_info.name.clone());
        }
        if context.peer.peer_info().is_none() {
            context.peer.set_peer_info(request);
        }
        std::future::ready(Ok(self.get_info()))
    }
}

fn db_error(error: impl std::fmt::Display) -> ErrorData {
    ErrorData::internal_error(format!("{error}"), None)
}

fn ingest_error(error: IngestError) -> ErrorData {
    match error {
        IngestError::DiaryRollupWrongWing { .. }
        | IngestError::DiaryRollupMissingRoom
        | IngestError::DailyRollupFull { .. } => ErrorData::invalid_params(error.to_string(), None),
        _ => ErrorData::internal_error(error.to_string(), None),
    }
}

fn context_error(error: ContextError) -> ErrorData {
    match error {
        ContextError::DeriveAnchor(_) => ErrorData::invalid_params(error.to_string(), None),
        ContextError::EmbedQuery(_)
        | ContextError::MissingQueryVector
        | ContextError::Search(_)
        | ContextError::LoadDrawer(_)
        | ContextError::LoadCard(_) => {
            ErrorData::internal_error(format!("context assembly failed: {error}"), None)
        }
    }
}

const DEDUP_THRESHOLD: f32 = 0.85;

fn check_semantic_duplicate(db: &Database, vector: &[f32]) -> Option<DuplicateWarning> {
    let route = RouteDecision {
        wing: None,
        room: None,
        confidence: 0.0,
        reason: "dedup check".to_string(),
    };
    let results = search_by_vector(db, vector, route, 1).ok()?;
    let top = results.first()?;
    (top.similarity >= DEDUP_THRESHOLD).then(|| DuplicateWarning {
        similar_drawer_id: top.drawer_id.clone(),
        similarity: top.similarity,
        preview: top.content.chars().take(100).collect(),
    })
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::{SystemTime, UNIX_EPOCH};

    use async_trait::async_trait;
    use mempal_runtime::core::types::{
        AnchorKind, BootstrapEvidenceArgs, KnowledgeCard, KnowledgeEvidenceLink,
        KnowledgeEvidenceRole, KnowledgeStatus, KnowledgeTier, TriggerHints,
    };
    use mempal_runtime::embed::Embedder;
    use serde::Serialize;
    use serde_json::json;
    use tempfile::TempDir;
    use tokio::sync::Mutex as TokioMutex;

    use super::*;

    #[derive(Clone)]
    struct StubEmbedderFactory {
        vector: Vec<f32>,
    }

    struct StubEmbedder {
        vector: Vec<f32>,
    }

    #[async_trait]
    impl EmbedderFactory for StubEmbedderFactory {
        async fn build(&self) -> mempal_runtime::embed::Result<Box<dyn Embedder>> {
            Ok(Box::new(StubEmbedder {
                vector: self.vector.clone(),
            }))
        }
    }

    #[async_trait]
    impl Embedder for StubEmbedder {
        async fn embed(&self, texts: &[&str]) -> mempal_runtime::embed::Result<Vec<Vec<f32>>> {
            Ok(texts.iter().map(|_| self.vector.clone()).collect())
        }
        fn dimensions(&self) -> usize {
            self.vector.len()
        }
        fn name(&self) -> &str {
            "stub"
        }
    }

    fn setup_server() -> (TempDir, PathBuf, MempalMcpServer) {
        setup_server_with_config(Config::default())
    }

    fn setup_server_with_config(config: Config) -> (TempDir, PathBuf, MempalMcpServer) {
        let tempdir = tempfile::tempdir().expect("tempdir");
        let db_path = tempdir.path().join("palace.db");
        let server = MempalMcpServer::new_with_config_and_factory(
            db_path.clone(),
            config,
            Arc::new(StubEmbedderFactory {
                vector: vec![0.1, 0.2, 0.3],
            }),
        );
        (tempdir, db_path, server)
    }

    fn set_client(server: &MempalMcpServer, name: &str) {
        *server.client_name.lock().expect("client_name lock") = Some(name.to_string());
    }

    fn insert_drawer_in_field(
        db_path: &Path,
        id: &str,
        content: &str,
        room: Option<&str>,
        source_file: &str,
        field: &str,
    ) {
        let db = Database::open(db_path).expect("open db");
        let mut drawer = Drawer::new_bootstrap_evidence(BootstrapEvidenceArgs {
            id: id.to_string(),
            content: content.to_string(),
            wing: "mempal".to_string(),
            room: room.map(str::to_string),
            source_file: Some(source_file.to_string()),
            source_type: SourceType::Manual,
            added_at: "1713000000".to_string(),
            chunk_index: Some(0),
            importance: 3,
        });
        drawer.field = field.to_string();
        db.insert_drawer(&drawer).expect("insert drawer");
        db.insert_vector(id, &[0.1, 0.2, 0.3])
            .expect("insert vector");
    }

    fn insert_drawer(
        db_path: &Path,
        id: &str,
        content: &str,
        room: Option<&str>,
        source_file: &str,
    ) {
        insert_drawer_in_field(
            db_path,
            id,
            content,
            room,
            source_file,
            anchor::DEFAULT_FIELD,
        );
    }

    fn insert_knowledge_drawer(
        db_path: &Path,
        id: &str,
        tier: KnowledgeTier,
        status: KnowledgeStatus,
        statement: &str,
        content: &str,
        field: &str,
    ) {
        let db = Database::open(db_path).expect("open db");
        let drawer = Drawer {
            id: id.to_string(),
            content: content.to_string(),
            wing: "mempal".to_string(),
            room: Some("context".to_string()),
            source_file: Some(format!("knowledge://project/context/{id}")),
            source_type: SourceType::Manual,
            added_at: "1713000000".to_string(),
            chunk_index: Some(0),
            normalize_version: 1,
            importance: 3,
            memory_kind: MemoryKind::Knowledge,
            domain: MemoryDomain::Project,
            field: field.to_string(),
            anchor_kind: AnchorKind::Repo,
            anchor_id: anchor::LEGACY_REPO_ANCHOR_ID.to_string(),
            parent_anchor_id: None,
            provenance: None,
            statement: Some(statement.to_string()),
            tier: Some(tier),
            status: Some(status),
            supporting_refs: vec!["drawer_supporting_ev".to_string()],
            counterexample_refs: Vec::new(),
            teaching_refs: Vec::new(),
            verification_refs: Vec::new(),
            scope_constraints: None,
            trigger_hints: None,
        };
        db.insert_drawer(&drawer).expect("insert knowledge drawer");
        db.insert_vector(id, &[0.1, 0.2, 0.3])
            .expect("insert vector");
    }

    fn seed_card_fixture(db_path: &Path, card_id: &str, ev_id: &str, ev_source: &str) {
        insert_drawer(
            db_path,
            ev_id,
            "card context evidence",
            Some("context"),
            ev_source,
        );
        let db = Database::open(db_path).expect("open db");
        db.insert_knowledge_card(&KnowledgeCard {
            id: card_id.to_string(),
            statement: format!("Statement for {card_id}."),
            content: format!("Content for {card_id}."),
            tier: KnowledgeTier::Shu,
            status: KnowledgeStatus::Promoted,
            domain: MemoryDomain::Project,
            field: "general".to_string(),
            anchor_kind: AnchorKind::Repo,
            anchor_id: anchor::LEGACY_REPO_ANCHOR_ID.to_string(),
            parent_anchor_id: None,
            scope_constraints: Some("Only for MCP read tests.".to_string()),
            trigger_hints: Some(TriggerHints {
                intent_tags: vec!["memory".to_string()],
                workflow_bias: vec!["inspect-first".to_string()],
                tool_needs: vec!["mcp".to_string()],
            }),
            created_at: "1713000000".to_string(),
            updated_at: "1713000000".to_string(),
        })
        .expect("insert knowledge card");
        db.insert_knowledge_evidence_link(&KnowledgeEvidenceLink {
            id: format!("link_{card_id}"),
            card_id: card_id.to_string(),
            evidence_drawer_id: ev_id.to_string(),
            role: KnowledgeEvidenceRole::Supporting,
            note: None,
            created_at: "1713000000".to_string(),
        })
        .expect("insert card link");
    }

    type DbSnapshot = (u32, i64, i64, i64, Vec<(String, Option<String>, i64)>);

    fn db_snapshot(db_path: &Path) -> DbSnapshot {
        let db = Database::open(db_path).expect("open db");
        (
            db.schema_version().expect("schema"),
            db.drawer_count().expect("drawers"),
            db.triple_count().expect("triples"),
            db.taxonomy_count().expect("taxonomy"),
            db.scope_counts().expect("scopes"),
        )
    }

    async fn call_context(server: &MempalMcpServer, value: Value) -> Result<Value, ErrorData> {
        server
            .mempal_context(parse_params(value)?)
            .await
            .map(|r| r.0)
    }

    async fn call_cowork(server: &MempalMcpServer, value: Value) -> Result<Value, ErrorData> {
        server
            .mempal_cowork(parse_params(value)?)
            .await
            .map(|r| r.0)
    }

    async fn call_admin(server: &MempalMcpServer, value: Value) -> Result<Value, ErrorData> {
        server.mempal_admin(parse_params(value)?).await.map(|r| r.0)
    }

    fn only_text<T: Serialize>(out: McpOut<T>) -> String {
        use rmcp::handler::server::tool::IntoCallToolResult;
        let result = Ok::<_, ErrorData>(out)
            .into_call_tool_result()
            .expect("result converts to CallToolResult");
        assert_eq!(result.content.len(), 1, "exactly one content block");
        assert!(
            result.structured_content.is_none(),
            "structured_content must be absent"
        );
        result.content[0]
            .raw
            .as_text()
            .expect("content block is text")
            .text
            .clone()
    }

    fn wire_json<T: Serialize>(out: McpOut<T>) -> Value {
        serde_json::from_str(&only_text(out)).expect("valid wire json")
    }

    fn assert_wire_matches_dto<T: Serialize>(out: McpOut<T>) -> Value {
        let expected: Value =
            serde_json::from_str(&serde_json::to_string(&out.0).expect("dto json"))
                .expect("dto value");
        let parsed = wire_json(out);
        assert_eq!(parsed, expected);
        parsed
    }

    // ---- Search, Context, Brief & Ingest ----

    #[tokio::test]
    async fn test_mempal_search_signals_filters_and_read_only() {
        let (_tempdir, db_path, server) = setup_server();
        insert_drawer(
            &db_path,
            "drawer-1",
            "We decided to use Arc<Mutex<>> for state because shared ownership mattered",
            Some("signals"),
            "/tmp/decision.md",
        );
        insert_drawer(
            &db_path,
            "drawer-2",
            "上海决定采用共享内存同步机制解决状态漂移问题",
            Some("signals"),
            "/tmp/cjk.md",
        );

        let before = db_snapshot(&db_path);
        let resp = server
            .search_json_for_test(json!({"query": "state", "top_k": 2}))
            .await
            .expect("search");
        assert_eq!(resp.results.len(), 2);
        let d1 = resp
            .results
            .iter()
            .find(|r| r.drawer_id == "drawer-1")
            .expect("drawer-1");
        assert_eq!(
            d1.content,
            "We decided to use Arc<Mutex<>> for state because shared ownership mattered"
        );
        assert_eq!(d1.source_file, "/tmp/decision.md");
        assert!(d1.flags.contains(&"DECISION".to_string()));
        assert!(!d1.entities.is_empty() && !d1.emotions.is_empty() && d1.importance_stars >= 2);
        let d2 = resp
            .results
            .iter()
            .find(|r| r.drawer_id == "drawer-2")
            .expect("drawer-2");
        assert_ne!(d2.entities, vec!["UNK".to_string()]);

        let empty = server
            .search_json_for_test(json!({"query": "state", "wing": "other-wing", "top_k": 5}))
            .await
            .expect("filtered search");
        assert!(empty.results.is_empty());

        let with_nulls = server
            .search_json_for_test(json!({"query": "state", "wing": null, "room": null}))
            .await
            .expect("explicit nulls accepted");
        assert_eq!(with_nulls.results.len(), 2);

        for _ in 0..3 {
            let r = server
                .search_json_for_test(json!({"query": "state", "top_k": 5}))
                .await
                .expect("repeat search");
            assert!(!r.results.is_empty());
        }
        assert_eq!(db_snapshot(&db_path), before);

        for bad in [
            json!({"wing": "mempal"}),
            json!({"query": "state", "top_k": "many"}),
            json!({"query": "state", "verbose": "yes"}),
        ] {
            let err = server
                .search_json_for_test(bad)
                .await
                .expect_err("invalid search must fail");
            assert_eq!(err.code, rmcp::model::ErrorCode::INVALID_PARAMS);
        }
    }

    #[tokio::test]
    async fn test_mcp_context_tier_order_defaults_evidence_and_read_only() {
        let (_tempdir, db_path, server) = setup_server();
        for (id, tier, status, stmt, body) in [
            (
                "drawer_qi",
                KnowledgeTier::Qi,
                KnowledgeStatus::Promoted,
                "Use cargo test.",
                "debug failing build qi",
            ),
            (
                "drawer_shu",
                KnowledgeTier::Shu,
                KnowledgeStatus::Promoted,
                "Reproduce before patching.",
                "debug failing build shu",
            ),
            (
                "drawer_dao_ren",
                KnowledgeTier::DaoRen,
                KnowledgeStatus::Promoted,
                "Software changes need executable feedback.",
                "debug failing build dao ren",
            ),
            (
                "drawer_dao_tian",
                KnowledgeTier::DaoTian,
                KnowledgeStatus::Canonical,
                "Evidence precedes assertion.",
                "debug failing build dao tian",
            ),
        ] {
            insert_knowledge_drawer(&db_path, id, tier, status, stmt, body, "general");
        }

        let before = db_snapshot(&db_path);
        let resp = server
            .context_json_for_test(json!({"query": "debug failing build"}))
            .await
            .expect("context");
        assert_eq!(resp.domain, MemoryDomain::Project);
        assert_eq!(resp.field, "*");
        assert!(resp.distill_suggestions.is_empty());
        assert!(!resp.anchors.is_empty());
        let names: Vec<&str> = resp.sections.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["dao_tian", "dao_ren", "shu", "qi"]);
        for section in &resp.sections {
            assert_eq!(section.items.len(), 1);
            assert!(
                !section.items[0].drawer_id.is_empty() && !section.items[0].source_file.is_empty()
            );
        }

        insert_drawer(
            &db_path,
            "drawer_evidence",
            "debug failing build evidence",
            Some("context"),
            "/tmp/evidence.md",
        );
        let with_ev = server
            .context_json_for_test(
                json!({"query": "debug failing build", "include_evidence": true}),
            )
            .await
            .expect("with evidence");
        assert_eq!(
            with_ev.sections.last().map(|s| s.name.as_str()),
            Some("evidence")
        );
        assert_eq!(
            with_ev.sections.last().expect("ev").items[0].drawer_id,
            "drawer_evidence"
        );

        let no_ev = call_context(
            &server,
            json!({"query": "debug failing build", "include_evidence": false}),
        )
        .await
        .expect("include_evidence=false");
        assert!(
            no_ev["sections"]
                .as_array()
                .expect("sections")
                .iter()
                .all(|s| s["name"] != "evidence")
        );

        let snapshot_after_ev = db_snapshot(&db_path);
        for _ in 0..3 {
            assert!(
                !server
                    .context_json_for_test(json!({"query": "debug"}))
                    .await
                    .expect("repeat context")
                    .sections
                    .is_empty()
            );
        }
        assert_eq!(db_snapshot(&db_path), snapshot_after_ev);
        assert_ne!(before.1, snapshot_after_ev.1);

        for mode in [None, Some("brief")] {
            let mut payload = json!({"query": "debug", "max_items": 0});
            if let Some(m) = mode {
                payload["mode"] = json!(m);
            }
            let err = call_context(&server, payload)
                .await
                .expect_err("max_items=0 rejected");
            assert!(err.to_string().contains("max_items"));
        }
    }

    #[tokio::test]
    async fn test_mcp_context_and_brief_include_cards_and_config_default() {
        let mut config = Config::default();
        config.context.include_cards_default = true;
        let (_tempdir, db_path, server) = setup_server_with_config(config);
        seed_card_fixture(
            &db_path,
            "card_context",
            "drawer_card_evidence",
            "/tmp/card-evidence.md",
        );

        for payload in [
            json!({"query": "card context", "include_cards": true}),
            json!({"query": "card context"}),
        ] {
            let resp = server
                .context_json_for_test(payload)
                .await
                .expect("context");
            let card = resp
                .sections
                .iter()
                .flat_map(|s| s.items.iter())
                .find(|item| item.card_id.as_deref() == Some("card_context"))
                .expect("card context item");
            assert_eq!(card.drawer_id, "card_context");
            assert_eq!(card.source_file, "knowledge-card://card_context");
            assert_eq!(card.evidence_citations.len(), 1);
            assert_eq!(
                card.evidence_citations[0].evidence_drawer_id,
                "drawer_card_evidence"
            );
            assert_eq!(
                card.evidence_citations[0].role,
                KnowledgeEvidenceRole::Supporting
            );
            assert_eq!(
                card.evidence_citations[0].source_file,
                "/tmp/card-evidence.md"
            );
        }

        let (_td2, db2, server2) = setup_server();
        seed_card_fixture(
            &db2,
            "card_brief_toggle",
            "drawer_brief_ev",
            "/tmp/brief-card-ev.md",
        );
        for (payload, expect_present) in [
            (json!({"query": "card context", "mode": "brief"}), true),
            (
                json!({"query": "card context", "mode": "brief", "include_cards": true}),
                true,
            ),
            (
                json!({"query": "card context", "mode": "brief", "include_cards": false}),
                false,
            ),
        ] {
            let brief = call_context(&server2, payload).await.expect("brief");
            let has_card = brief["cards"]
                .as_array()
                .expect("cards array")
                .iter()
                .any(|c| c["card_id"].as_str() == Some("card_brief_toggle"));
            assert_eq!(has_card, expect_present, "brief={brief}");
        }
    }

    #[tokio::test]
    async fn test_mcp_context_matches_all_fields_and_defaults_evidence() {
        let (tempdir, db_path, server) = setup_server();
        let cwd = tempdir.path().to_string_lossy().into_owned();
        insert_knowledge_drawer(
            &db_path,
            "drawer_se_rule",
            KnowledgeTier::DaoRen,
            KnowledgeStatus::Promoted,
            "Keep MCP tool schemas under 6500 chars.",
            "mcp tool schema governance rule",
            "software-engineering",
        );
        for idx in 0..5 {
            insert_drawer_in_field(
                &db_path,
                &format!("drawer_dbg_ev_{idx}"),
                &format!("mcp tool schema debugging evidence {idx}"),
                Some("mcp"),
                &format!("/tmp/dbg-{idx}.md"),
                "debugging",
            );
        }

        let pack = call_context(
            &server,
            json!({"query": "mcp tool schema", "cwd": cwd, "verbose": true}),
        )
        .await
        .expect("mode=pack");
        let all_ids: Vec<&str> = pack["sections"]
            .as_array()
            .expect("sections")
            .iter()
            .flat_map(|s| s["items"].as_array().into_iter().flatten())
            .filter_map(|item| item["drawer_id"].as_str())
            .collect();
        assert!(all_ids.contains(&"drawer_se_rule"));
        assert!(all_ids.iter().any(|id| id.starts_with("drawer_dbg_ev_")));
        assert_eq!(
            pack["distill_suggestions"].as_array().map(Vec::len),
            Some(0)
        );

        let brief = call_context(
            &server,
            json!({"query": "mcp tool schema", "mode": "brief", "cwd": cwd, "verbose": true}),
        )
        .await
        .expect("mode=brief");
        assert!(
            brief["summary"]["key_fact_count"].as_u64().unwrap_or(0)
                + brief["summary"]["evidence_count"].as_u64().unwrap_or(0)
                > 0
        );
        let fact_ids: Vec<&str> = brief["key_facts"]
            .as_array()
            .expect("key_facts")
            .iter()
            .filter_map(|f| f["citation"]["drawer_id"].as_str())
            .collect();
        assert!(fact_ids.contains(&"drawer_se_rule"));

        // Explicit include_evidence=false on an evidence-only DB returns empty sections.
        let (_td2, db2, server2) = setup_server();
        insert_drawer(
            &db2,
            "drawer_only_ev",
            "cold-start evidence decision",
            Some("mcp"),
            "/tmp/ev.md",
        );
        let empty_pack = call_context(
            &server2,
            json!({"query": "cold-start evidence", "include_evidence": false}),
        )
        .await
        .expect("include_evidence=false");
        assert_eq!(empty_pack["sections"], json!([]));
    }

    #[tokio::test]
    async fn test_mcp_ingest_evidence_only_and_exposes_lock_wait() {
        let (_tempdir, db_path, server) = setup_server();
        let resp = server
            .ingest_json_for_test(json!({
                "content": "Decided to prune offline governance tools from MCP.",
                "wing": "mempal",
                "room": "mcp",
                "status": "active",
                "memory_kind": "knowledge",
                "statement": "ignored",
                "tier": "dao_ren"
            }))
            .await
            .expect("stray governance fields ignored and stored as evidence");
        assert!(resp.lock_wait_ms.is_some());
        assert!(
            serde_json::to_value(&resp)
                .expect("json")
                .get("lock_wait_ms")
                .is_some()
        );

        let db = Database::open(&db_path).expect("open db");
        let drawer = db
            .get_drawer(&resp.drawer_id)
            .expect("load")
            .expect("exists");
        assert_eq!(drawer.memory_kind, MemoryKind::Evidence);
        assert_eq!(drawer.domain, MemoryDomain::Project);
        assert_eq!(drawer.field, "general");
        assert_eq!(drawer.statement, None);
        assert_eq!(drawer.tier, None);
        assert_eq!(drawer.status, None);
    }

    // ---- Cowork (peek_partner, session_peek, push) ----

    static COWORK_HOME_LOCK: TokioMutex<()> = TokioMutex::const_new(());

    struct HomeEnvRestore {
        old_home: Option<OsString>,
    }

    impl Drop for HomeEnvRestore {
        fn drop(&mut self) {
            unsafe {
                match &self.old_home {
                    Some(home) => std::env::set_var("HOME", home),
                    None => std::env::remove_var("HOME"),
                }
            }
        }
    }

    struct CoworkHomeGuard {
        // Declared before `_lock` so `HOME` is restored while the mutex is still held.
        _home: HomeEnvRestore,
        _lock: tokio::sync::MutexGuard<'static, ()>,
    }

    async fn setup_cowork_home(tempdir: &TempDir) -> (PathBuf, PathBuf, CoworkHomeGuard) {
        let lock = COWORK_HOME_LOCK.lock().await;
        let home = tempdir.path().to_path_buf();
        let mempal_home = home.join(".mempal");
        let repo = home.join("proj");
        fs::create_dir_all(repo.join(".git")).expect("create fake git dir");
        let old_home = std::env::var_os("HOME");
        unsafe {
            std::env::set_var("HOME", &home);
        }
        (
            mempal_home,
            repo,
            CoworkHomeGuard {
                _home: HomeEnvRestore { old_home },
                _lock: lock,
            },
        )
    }

    fn write_codex_session_for_cwd(home: &Path, cwd: &Path) -> PathBuf {
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let (year, month, day) = peek::days_to_ymd(now_secs.div_euclid(86400));
        let dir = home.join(format!(".codex/sessions/{year:04}/{month:02}/{day:02}"));
        fs::create_dir_all(&dir).expect("create fake codex session dir");
        let stamp = format!("{year:04}-{month:02}-{day:02}T12:00:00Z");
        let path = dir.join(format!(
            "rollout-{year:04}-{month:02}-{day:02}T12-00-00-p112.jsonl"
        ));
        fs::write(
            &path,
            format!(
                concat!(
                    "{{\"timestamp\":\"{0}\",\"type\":\"session_meta\",\"payload\":{{\"id\":\"p112\",\"timestamp\":\"{0}\",\"cwd\":\"{1}\",\"originator\":\"codex-tui\"}}}}\n",
                    "{{\"timestamp\":\"{0}\",\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":\"P112 user msg\"}}]}}}}\n",
                    "{{\"timestamp\":\"{0}\",\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{{\"type\":\"output_text\",\"text\":\"P112 assistant reply\"}}]}}}}\n",
                ),
                stamp,
                cwd.to_string_lossy()
            ),
        )
        .expect("write fake codex session");
        path
    }

    #[test]
    fn test_resolve_peek_cwd_honors_explicit_and_falls_back() {
        assert_eq!(
            resolve_peek_cwd(Some("/tmp/some-project".to_string())).expect("explicit"),
            PathBuf::from("/tmp/some-project")
        );
        let current = std::env::current_dir().expect("current dir");
        assert_eq!(
            resolve_peek_cwd(Some("   ".to_string())).expect("blank"),
            current
        );
        assert_eq!(resolve_peek_cwd(None).expect("omitted"), current);
    }

    #[tokio::test]
    async fn test_mcp_session_peek_and_partner_peek_behaviors() {
        let (tempdir, db_path, server) = setup_server();
        let (mempal_home, _repo, _guard) = setup_cowork_home(&tempdir).await;
        let cwd = tempdir.path().join("agentsview");
        fs::create_dir_all(&cwd).expect("create project cwd");
        let session_path = write_codex_session_for_cwd(tempdir.path(), &cwd);
        set_client(&server, "codex-mcp-client");
        assert!(!db_path.exists() && !mempal_home.exists());

        // Same-tool explicit session_peek succeeds, exposes tool/active (not partner_*), and has no side effects.
        let session = call_cowork(
            &server,
            json!({"action": "session_peek", "tool": "codex", "limit": 5, "cwd": cwd}),
        )
        .await
        .expect("session_peek");
        assert_eq!(session["tool"], "codex");
        assert!(session.get("partner_tool").is_none());
        assert!(session.get("active").is_some() && session.get("partner_active").is_none());
        assert_eq!(
            session["session_path"].as_str(),
            Some(session_path.to_string_lossy().as_ref())
        );
        assert!(session["session_mtime"].is_string());
        let msgs = session["messages"].as_array().expect("messages");
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0]["text"], "P112 user msg");
        assert_eq!(msgs[1]["text"], "P112 assistant reply");
        assert!(!db_path.exists() && !mempal_home.exists());

        // Partner peek still rejects self-peek.
        let self_err = call_cowork(&server, json!({"action": "peek_partner", "tool": "codex"}))
            .await
            .expect_err("self-peek rejected");
        assert!(
            self_err
                .to_string()
                .contains("cannot peek your own session")
        );

        // Validation errors on session_peek.
        for (payload, expected_sub) in [
            (
                json!({"action": "session_peek", "tool": "auto", "cwd": "/tmp/a"}),
                "concrete",
            ),
            (
                json!({"action": "session_peek", "tool": "other-agent", "cwd": "/tmp/a"}),
                "other-agent",
            ),
            (json!({"action": "session_peek", "tool": "codex"}), "cwd"),
            (
                json!({"action": "session_peek", "tool": "codex", "cwd": "   "}),
                "cwd",
            ),
        ] {
            let err = call_cowork(&server, payload)
                .await
                .expect_err("invalid session_peek rejected");
            assert!(
                err.to_string().contains(expected_sub),
                "expected `{expected_sub}` in `{err}`"
            );
        }
    }

    #[tokio::test]
    async fn test_mcp_cowork_push_receipts_inference_and_guards() {
        let (tempdir, db_path, server) = setup_server();
        let (mempal_home, repo, _guard) = setup_cowork_home(&tempdir).await;
        let cwd = repo.to_string_lossy().into_owned();

        // No client_name -> auto target rejected.
        let no_client_err = call_cowork(
            &server,
            json!({"action": "push", "cwd": cwd, "content": "hello"}),
        )
        .await
        .expect_err("auto push without client_name rejected");
        assert!(no_client_err.to_string().contains("cannot infer"));

        // Schema pin: message_id required on CoworkPushResponse.
        let push_schema =
            serde_json::to_value(rmcp::schemars::schema_for!(CoworkPushResponse)).unwrap();
        assert!(
            push_schema["required"]
                .as_array()
                .expect("required")
                .iter()
                .any(|p| p.as_str() == Some("message_id"))
        );

        // Claude auto-infers Codex + explicit target override + partner/session peeks + no palace.db.
        set_client(&server, "claude-code");
        let pushed = call_cowork(
            &server,
            json!({"action": "push", "cwd": cwd, "content": "from claude to partner"}),
        )
        .await
        .expect("auto push");
        let msg_id = pushed["message_id"].as_str().expect("message_id");
        assert!(msg_id.starts_with("msg_"));
        assert_eq!(pushed["target_tool"], "codex");
        assert!(pushed["inbox_size_after"].as_u64().unwrap_or(0) > 0);
        let states = mempal_runtime::cowork::receipts::message_states(&mempal_home, &repo).unwrap();
        assert_eq!(states.len(), 1);
        assert_eq!(states[0].message_id.as_deref(), Some(msg_id));
        assert_eq!(states[0].status, "pending");
        let drained = inbox::drain(&mempal_home, Tool::Codex, &repo).unwrap();
        assert_eq!(drained.len(), 1);
        assert_eq!(drained[0].content, "from claude to partner");
        assert_eq!(drained[0].from, "claude");

        // Explicit target_tool overrides inference.
        let explicit = call_cowork(
            &server,
            json!({"action": "push", "target_tool": "codex", "cwd": cwd, "content": "explicit target"}),
        )
        .await
        .expect("explicit push");
        assert_eq!(explicit["target_tool"], "codex");
        assert_eq!(
            inbox::drain(&mempal_home, Tool::Codex, &repo)
                .unwrap()
                .len(),
            1
        );

        // Peek partner + session peek succeed without opening palace.db.
        let partner = call_cowork(
            &server,
            json!({"action": "peek_partner", "tool": "auto", "cwd": cwd}),
        )
        .await
        .expect("peek_partner");
        assert_eq!(partner["partner_tool"], "codex");
        let session = call_cowork(
            &server,
            json!({"action": "session_peek", "tool": "codex", "cwd": cwd}),
        )
        .await
        .expect("session_peek");
        assert_eq!(session["tool"], "codex");
        assert!(!db_path.exists(), "cowork must not open palace.db");

        // Non-pair MCP client (Antigravity): explicit target works, omitted target rejected.
        set_client(&server, "antigravity");
        let ag_push = call_cowork(
            &server,
            json!({"action": "push", "target_tool": "claude", "cwd": cwd, "content": "handoff from antigravity"}),
        )
        .await
        .expect("antigravity explicit push");
        let ag_id = ag_push["message_id"].as_str().expect("message_id");
        assert_eq!(ag_push["target_tool"], "claude");
        let claude_msgs = inbox::drain(&mempal_home, Tool::Claude, &repo).unwrap();
        assert_eq!(claude_msgs.len(), 1);
        assert_eq!(claude_msgs[0].from, "antigravity");
        assert_eq!(claude_msgs[0].message_id.as_deref(), Some(ag_id));
        let ag_err = call_cowork(
            &server,
            json!({"action": "push", "cwd": cwd, "content": "missing target"}),
        )
        .await
        .expect_err("unknown client without target_tool rejected");
        assert_eq!(ag_err.code, rmcp::model::ErrorCode::INVALID_PARAMS);
        assert!(ag_err.message.contains("target_tool"));

        // Self-push (exact & padded) and explicit "auto" target rejected without writing inbox.
        for (client, target, expect_sub) in [
            ("codex", "codex", "self"),
            ("claude-code", "claude", "cannot push to self"),
            (" claude-code ", "claude", "cannot push to self"),
            ("claude-code", "auto", "expected claude|codex"),
            ("claude-code", "AUTO", "expected claude|codex"),
            ("claude-code", "Auto", "expected claude|codex"),
        ] {
            set_client(&server, client);
            let err = call_cowork(
                &server,
                json!({"action": "push", "target_tool": target, "cwd": cwd, "content": "blocked"}),
            )
            .await
            .expect_err("blocked push");
            assert_eq!(err.code, rmcp::model::ErrorCode::INVALID_PARAMS);
            assert!(
                err.message.contains(expect_sub),
                "client={client} target={target}: got {}",
                err.message
            );
        }
        assert!(
            inbox::drain(&mempal_home, Tool::Claude, &repo)
                .unwrap()
                .is_empty()
        );
        assert!(!mempal_home.join("cowork-inbox").join("auto").exists());

        // Removed bus action rejected with exact valid actions list.
        let bus_err = call_cowork(&server, json!({"action": "register", "cwd": cwd}))
            .await
            .expect_err("removed bus action rejected");
        assert_eq!(bus_err.code, rmcp::model::ErrorCode::INVALID_PARAMS);
        assert_eq!(
            bus_err
                .message
                .split_once("valid actions: ")
                .map(|(_, v)| v),
            Some("peek_partner, session_peek, push")
        );
    }

    // ---- Admin, Dispatch Errors & Pre-Initialize Transport ----

    #[tokio::test]
    async fn test_admin_actions_status_doctor_delete_and_dispatch_errors() {
        let (_tempdir, db_path, server) = setup_server();
        insert_drawer(
            &db_path,
            "drawer_admin_del",
            "drawer to soft-delete via mempal_admin",
            Some("ops"),
            "/tmp/ops.md",
        );

        // Default status is slim (< 4096 chars, omits protocol & aaak_spec).
        let default_wire = only_text(
            server
                .mempal_admin(Parameters(AdminToolRequest::default()))
                .await
                .expect("default status"),
        );
        assert!(default_wire.len() < 4096, "len={}", default_wire.len());
        let default_json: Value = serde_json::from_str(&default_wire).expect("json");
        let explicit_status = server.status_json_for_test().await.expect("status");
        assert_eq!(
            default_json["drawer_count"].as_i64(),
            Some(explicit_status.drawer_count)
        );
        assert!(explicit_status.memory_protocol.is_none() && explicit_status.aaak_spec.is_none());
        assert!(default_json.get("memory_protocol").is_none());
        assert!(default_json.get("aaak_spec").is_none());

        // Opt-in include_protocol=true returns full MEMORY_PROTOCOL & aaak_spec.
        let opt_in = call_admin(&server, json!({"include_protocol": true}))
            .await
            .expect("opt-in status");
        assert_eq!(opt_in["memory_protocol"].as_str(), Some(MEMORY_PROTOCOL));
        assert_eq!(
            opt_in["aaak_spec"].as_str(),
            Some(mempal_runtime::aaak::generate_spec().as_str())
        );

        // Doctor reports exactly the 6 advertised tools & live action enums, no pruned keys.
        let doctor = call_admin(&server, json!({"action": "doctor"}))
            .await
            .expect("doctor");
        let mcp = doctor["mcp"].as_object().expect("mcp");
        let req_tools = mcp["required_tools"].as_array().expect("required_tools");
        assert_eq!(req_tools.len(), 6);
        for name in REQUIRED_MCP_TOOLS {
            assert!(
                req_tools
                    .iter()
                    .any(|t| t["name"] == *name && t["advertised"] == true)
            );
        }
        assert_eq!(
            mcp["cowork_actions"],
            json!(["peek_partner", "session_peek", "push"])
        );
        assert_eq!(mcp["admin_actions"], json!(["status", "doctor", "delete"]));
        for pruned in [
            "knowledge_actions",
            "graph_actions",
            "phase3_actions",
            "cowork_bus_actions",
        ] {
            assert!(!mcp.contains_key(pruned));
        }

        // Delete soft-deletes drawer.
        let deleted = call_admin(
            &server,
            json!({"action": "delete", "drawer_id": "drawer_admin_del"}),
        )
        .await
        .expect("delete");
        assert_eq!(deleted["deleted"], true);

        // Removed admin taxonomy action & unknown actions list valid actions.
        let tax_err = call_admin(&server, json!({"action": "taxonomy_list"}))
            .await
            .expect_err("removed taxonomy rejected");
        assert_eq!(tax_err.code, rmcp::model::ErrorCode::INVALID_PARAMS);
        assert_eq!(
            tax_err
                .message
                .split_once("valid actions: ")
                .map(|(_, v)| v),
            Some("status, doctor, delete")
        );

        let ctx_err = call_context(&server, json!({"query": "q", "mode": "bogus"}))
            .await
            .expect_err("unknown mode rejected");
        assert_eq!(ctx_err.code, rmcp::model::ErrorCode::INVALID_PARAMS);
        assert!(ctx_err.message.contains("pack, brief"));

        // Missing required fields report exact action requirements.
        for (res, expected) in [
            (
                call_cowork(&server, json!({"action": "push"})).await,
                "mempal_cowork action=push requires: content, cwd",
            ),
            (
                call_cowork(&server, json!({"action": "session_peek"})).await,
                "mempal_cowork action=session_peek requires: tool, cwd",
            ),
            (
                call_admin(&server, json!({"action": "delete"})).await,
                "mempal_admin action=delete requires: drawer_id",
            ),
        ] {
            let err = res.expect_err("missing required fields rejected");
            assert_eq!(err.code, rmcp::model::ErrorCode::INVALID_PARAMS);
            assert_eq!(err.message, expected);
        }
    }

    #[tokio::test]
    async fn test_serve_tolerates_pre_initialize_discover_probe() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let (_tempdir, _db_path, server) = setup_server();
        let (mut client_stream, server_stream) = tokio::io::duplex(64 * 1024);
        let (server_read, server_write) = tokio::io::split(server_stream);
        let serve_handle = tokio::spawn(async move {
            let service = server
                .serve_async_rw(server_read, server_write)
                .await
                .expect("server should initialize after pre-init probe");
            let _ = service.waiting().await;
        });

        let (client_read, mut client_write) = tokio::io::split(&mut client_stream);
        let mut reader = BufReader::new(client_read);
        let mut line = String::new();

        client_write
            .write_all(
                b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"server/discover\",\"params\":{}}\n",
            )
            .await
            .unwrap();
        client_write.flush().await.unwrap();
        reader.read_line(&mut line).await.unwrap();
        let discover: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(discover["id"], 1);
        assert_eq!(discover["error"]["code"], -32601);

        line.clear();
        client_write
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2024-11-05\",\"capabilities\":{},\"clientInfo\":{\"name\":\"antigravity-test\",\"version\":\"1.0\"}}}\n")
            .await
            .unwrap();
        client_write.flush().await.unwrap();
        reader.read_line(&mut line).await.unwrap();
        let init: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(init["id"], 2);
        assert_eq!(init["result"]["protocolVersion"], "2024-11-05");

        client_write
            .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n")
            .await
            .unwrap();
        client_write.flush().await.unwrap();
        drop((client_write, reader));
        drop(client_stream);
        serve_handle.await.unwrap();
    }

    // ---- P118-P122: Framing, Surface Budget, Schema Compression & Compact Payloads ----

    const SURFACE_BUDGET_CHARS: usize = 6_500;
    const TOOL_DESCRIPTION_MAX_CHARS: usize = 350;
    const PARAM_DESCRIPTION_MAX_CHARS: usize = 100;

    fn assert_param_descriptions_within_limit(tool_name: &str, schema: &Value) {
        let Some(map) = schema.as_object() else {
            return;
        };
        if let Some(Value::Object(props)) = map.get("properties") {
            for (prop_name, prop_schema) in props {
                if let Some(desc) = prop_schema.get("description").and_then(Value::as_str) {
                    assert!(
                        desc.chars().count() <= PARAM_DESCRIPTION_MAX_CHARS
                            && desc.len() <= PARAM_DESCRIPTION_MAX_CHARS,
                        "tool {tool_name} param {prop_name} description exceeds limit: {desc}"
                    );
                }
                assert_param_descriptions_within_limit(tool_name, prop_schema);
            }
        }
        for defs_key in ["$defs", "definitions"] {
            if let Some(Value::Object(defs)) = map.get(defs_key) {
                for def_schema in defs.values() {
                    assert_param_descriptions_within_limit(tool_name, def_schema);
                }
            }
        }
    }

    fn collect_required_and_enums(
        value: &Value,
        required: &mut Vec<Vec<String>>,
        enums: &mut Vec<Vec<String>>,
    ) {
        match value {
            Value::Object(map) => {
                if let Some(Value::Array(items)) = map.get("required") {
                    let mut names: Vec<String> = items
                        .iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect();
                    names.sort();
                    required.push(names);
                }
                if let Some(Value::Array(items)) = map.get("enum") {
                    let mut names: Vec<String> = items.iter().map(Value::to_string).collect();
                    names.sort();
                    enums.push(names);
                }
                if let Some(constant) = map.get("const") {
                    enums.push(vec![constant.to_string()]);
                }
                for child in map.values() {
                    collect_required_and_enums(child, required, enums);
                }
            }
            Value::Array(items) => {
                for item in items {
                    collect_required_and_enums(item, required, enums);
                }
            }
            _ => {}
        }
    }

    #[test]
    fn test_mcp_surface_budget_schemas_enums_and_instructions() {
        let (_tempdir, _db_path, server) = setup_server();
        let info = server.get_info();
        let instructions = info.instructions.as_deref().expect("instructions");
        assert_eq!(instructions, MCP_INSTRUCTIONS);
        assert!(instructions.len() <= 2000);

        let tools = server.tool_router.list_all();
        let total = serde_json::to_string(&tools).expect("tools json").len();
        assert!(
            total <= SURFACE_BUDGET_CHARS,
            "tools/list is {total} chars, budget {SURFACE_BUDGET_CHARS}"
        );

        let expected_props: &[(&str, &[&str])] = &[
            (
                "mempal_search",
                &[
                    "query",
                    "room",
                    "top_k",
                    "verbose",
                    "wing",
                    "with_neighbors",
                ],
            ),
            (
                "mempal_context",
                &[
                    "cwd",
                    "include_cards",
                    "include_evidence",
                    "max_items",
                    "mode",
                    "query",
                    "verbose",
                ],
            ),
            (
                "mempal_resume",
                &["candidate_limit", "evidence_limit", "query", "verbose"],
            ),
            (
                "mempal_ingest",
                &[
                    "content",
                    "cwd",
                    "diary_rollup",
                    "dry_run",
                    "importance",
                    "room",
                    "source",
                    "wing",
                ],
            ),
            (
                "mempal_cowork",
                &[
                    "action",
                    "content",
                    "cwd",
                    "limit",
                    "since",
                    "target_tool",
                    "tool",
                ],
            ),
            ("mempal_admin", &["action", "drawer_id", "include_protocol"]),
        ];
        assert_eq!(tools.len(), expected_props.len());

        for tool in &tools {
            assert!(
                tool.output_schema.is_none(),
                "{} has outputSchema",
                tool.name
            );
            let desc = tool.description.as_deref().unwrap_or_default();
            assert!(
                desc.chars().count() <= TOOL_DESCRIPTION_MAX_CHARS
                    && desc.len() <= TOOL_DESCRIPTION_MAX_CHARS
            );
            let schema_str = serde_json::to_string(&tool.input_schema).expect("schema");
            assert!(
                !schema_str.contains("\"uint"),
                "{} has uint format",
                tool.name
            );
            assert_param_descriptions_within_limit(
                &tool.name,
                &Value::Object((*tool.input_schema).clone()),
            );
        }

        for (tool_name, expected) in expected_props {
            let tool = tools
                .iter()
                .find(|t| t.name == *tool_name)
                .unwrap_or_else(|| panic!("missing {tool_name}"));
            let mut actual: Vec<&str> = tool
                .input_schema
                .get("properties")
                .and_then(Value::as_object)
                .expect("properties")
                .keys()
                .map(String::as_str)
                .collect();
            actual.sort_unstable();
            assert_eq!(
                actual.as_slice(),
                *expected,
                "props mismatch on {tool_name}"
            );
        }

        // Removed legacy/offline tools must never be advertised.
        for removed in [
            "mempal_knowledge",
            "mempal_graph",
            "mempal_phase3",
            "mempal_brief",
            "mempal_projects",
            "mempal_kg",
            "mempal_tunnels",
            "mempal_fact_check",
            "mempal_cowork_bus",
            "mempal_taxonomy",
            "mempal_field_taxonomy",
            "mempal_delete",
        ] {
            assert!(!tools.iter().any(|t| t.name == removed));
        }

        // Tool description & schema contract pins.
        let find_tool = |name: &str| tools.iter().find(|t| t.name == name).expect(name);
        let ctx_desc = find_tool("mempal_context")
            .description
            .as_deref()
            .unwrap_or("");
        assert!(
            ctx_desc.contains("dao_tian -> dao_ren -> shu -> qi")
                && ctx_desc.contains("mode=brief")
        );
        let ingest_desc = find_tool("mempal_ingest")
            .description
            .as_deref()
            .unwrap_or("");
        assert!(
            ingest_desc.contains("EVIDENCE drawer")
                && ingest_desc.contains("mempal knowledge distill")
        );
        let cowork_tool = find_tool("mempal_cowork");
        let cowork_desc = cowork_tool.description.as_deref().unwrap_or("");
        assert!(!cowork_desc.contains("register") && !cowork_desc.contains("drain"));
        let cowork_schema = serde_json::to_string(&cowork_tool.input_schema).unwrap();
        assert!(cowork_schema.contains("another project") && cowork_schema.contains("same-tool"));
        let admin_desc = find_tool("mempal_admin")
            .description
            .as_deref()
            .unwrap_or("");
        assert!(admin_desc.contains("doctor") && !admin_desc.contains("field_taxonomy"));

        // Action & mode enums + required flags.
        for (tool_name, prop_name, expected_values, is_required) in [
            ("mempal_context", "mode", CONTEXT_MODES, false),
            ("mempal_cowork", "action", COWORK_ACTIONS, true),
            ("mempal_admin", "action", ADMIN_ACTIONS, false),
        ] {
            let schema = Value::Object((*find_tool(tool_name).input_schema).clone());
            let values: Vec<&str> = schema["properties"][prop_name]["enum"]
                .as_array()
                .expect("enum")
                .iter()
                .filter_map(Value::as_str)
                .collect();
            assert_eq!(values.as_slice(), expected_values);
            let req = schema["required"]
                .as_array()
                .is_some_and(|r| r.iter().any(|v| v.as_str() == Some(prop_name)));
            assert_eq!(req, is_required);
        }

        // Schema compression preserves required & enums across all tools.
        let raw_router = MempalMcpServer::tool_router();
        let compressed = compress_router(MempalMcpServer::tool_router());
        assert_eq!(raw_router.map.len(), compressed.map.len());
        for (name, raw_route) in &raw_router.map {
            let cmp_route = compressed.map.get(name).expect("compressed tool");
            let raw_s = Value::Object((*raw_route.attr.input_schema).clone());
            let cmp_s = Value::Object((*cmp_route.attr.input_schema).clone());
            let (mut rr, mut re) = (Vec::new(), Vec::new());
            let (mut nr, mut ne) = (Vec::new(), Vec::new());
            collect_required_and_enums(&raw_s, &mut rr, &mut re);
            collect_required_and_enums(&cmp_s, &mut nr, &mut ne);
            rr.sort();
            nr.sort();
            re.sort();
            ne.sort();
            assert_eq!(rr, nr, "required drifted for {name}");
            assert_eq!(re, ne, "enums drifted for {name}");
            assert_eq!(raw_s.get("required"), cmp_s.get("required"));
        }
    }

    fn seed_five_hit_fixture(db_path: &Path) {
        for (id, content, source) in [
            (
                "drawer-c1",
                "Decision on cowork bus delivery receipts: every send or broadcast appends an immutable event to events.jsonl and returns its event id as message_id so senders can poll pending, drained, acked, or failed states without touching palace.db.",
                "/repo/notes/receipts.md",
            ),
            (
                "drawer-c2",
                "Decision on concurrent ingest safety: acquire a per-source advisory flock before checking existing hashes and inserting drawers or vectors, recording lock_wait_ms in IngestResponse so multi-agent races become observable instead of corrupting sqlite-vec.",
                "/repo/notes/locks.md",
            ),
            (
                "drawer-c3",
                "Decision on knowledge promotion governance: candidate drawers and Phase-2 cards must pass deterministic role-separated evidence gates plus explicit human review; automated evaluators remain strictly advisory and never mutate lifecycle status.",
                "/repo/notes/gates.md",
            ),
            (
                "drawer-c4",
                "Decision on verbatim storage and citations: store raw chunk text rather than lossy summaries, derive AAAK structural signals at read time, and preserve drawer_id plus source_file on every hit so answers carry verifiable provenance.",
                "/repo/notes/citations.md",
            ),
            (
                "drawer-c5",
                "Decision on runtime context assembly: order mind-model guidance as dao_tian, dao_ren, shu, qi from worktree outward to repo and global anchors, capping dao_tian to one universal principle by default while treating trigger_hints as bias only.",
                "/repo/notes/context.md",
            ),
        ] {
            insert_drawer(db_path, id, content, None, source);
        }
    }

    fn has_nested_null_or_empty(value: &Value, is_top_level: bool) -> bool {
        match value {
            Value::Object(map) => map.iter().any(|(k, child)| {
                let empty = matches!(child, Value::Null)
                    || matches!(child, Value::Array(a) if a.is_empty())
                    || matches!(child, Value::Object(o) if o.is_empty());
                (!is_top_level && !matches!(k.as_str(), "drawer_id" | "source_file") && empty)
                    || has_nested_null_or_empty(child, false)
            }),
            Value::Array(items) => items.iter().any(|i| has_nested_null_or_empty(i, false)),
            _ => false,
        }
    }

    #[tokio::test]
    async fn test_single_text_framing_and_compact_vs_verbose_payloads() {
        let (_tempdir, db_path, server) = setup_server();
        seed_five_hit_fixture(&db_path);

        // Single text block without structuredContent across read & admin tools.
        assert_wire_matches_dto(
            server
                .mempal_search(Parameters(SearchRequest {
                    query: "delivery receipts".to_string(),
                    top_k: Some(2),
                    verbose: Some(true),
                    ..SearchRequest::default()
                }))
                .await
                .expect("verbose search"),
        );
        assert_wire_matches_dto(server.mempal_status(false).await.expect("status"));
        assert_wire_matches_dto(server.mempal_doctor());

        // Compact 5-hit search <= 60% of verbose, drops topics, hoists route, keeps citations.
        let compact_s = server
            .mempal_search(Parameters(SearchRequest {
                query: "cowork bus delivery receipts".to_string(),
                top_k: Some(5),
                verbose: Some(false),
                ..SearchRequest::default()
            }))
            .await
            .expect("compact search");
        let verbose_s = server
            .mempal_search(Parameters(SearchRequest {
                query: "cowork bus delivery receipts".to_string(),
                top_k: Some(5),
                verbose: Some(true),
                ..SearchRequest::default()
            }))
            .await
            .expect("verbose search");
        assert_eq!(compact_s.0.results.len(), 5);
        let compact_text = only_text(compact_s);
        let verbose_text = only_text(verbose_s);
        assert!(
            compact_text.len() * 100 <= verbose_text.len() * 60,
            "compact={} verbose={}",
            compact_text.len(),
            verbose_text.len()
        );
        let parsed_s: Value = serde_json::from_str(&compact_text).unwrap();
        assert!(parsed_s.get("route").and_then(Value::as_object).is_some());
        for hit in parsed_s["results"].as_array().expect("results") {
            assert!(hit.get("topics").is_none() && hit.get("route").is_none());
            assert!(hit.get("room").is_none());
            assert!(hit["drawer_id"].as_str().is_some_and(|s| !s.is_empty()));
            assert!(hit["source_file"].as_str().is_some_and(|s| !s.is_empty()));
        }
        let parsed_v: Value = serde_json::from_str(&verbose_text).unwrap();
        for hit in parsed_v["results"].as_array().expect("results") {
            for sig in [
                "entities",
                "topics",
                "flags",
                "emotions",
                "importance_stars",
                "tunnel_hints",
            ] {
                assert!(hit.get(sig).is_some(), "verbose hit missing {sig}");
            }
        }

        // Brief compact vs verbose: summary counts + card_id: null contract!
        let brief_c = wire_json(
            server
                .mempal_context(Parameters(ContextRequest {
                    query: "delivery receipts".to_string(),
                    mode: Some("brief".to_string()),
                    ..ContextRequest::default()
                }))
                .await
                .expect("compact brief"),
        );
        let brief_v = assert_wire_matches_dto(
            server
                .mempal_context(Parameters(ContextRequest {
                    query: "delivery receipts".to_string(),
                    mode: Some("brief".to_string()),
                    verbose: Some(true),
                    ..ContextRequest::default()
                }))
                .await
                .expect("verbose brief"),
        );
        assert!(brief_c["summary"]["narrative"].is_string());
        for item in brief_c["evidence"].as_array().expect("compact evidence") {
            let c = &item["citation"];
            assert!(c.get("drawer_id").is_some() && c.get("source_file").is_some());
            assert!(
                c.get("card_id").is_none(),
                "compact must prune null card_id"
            );
        }
        for item in brief_v["evidence"].as_array().expect("verbose evidence") {
            assert_eq!(item["citation"].get("card_id"), Some(&Value::Null));
        }
        for key in [
            "key_fact_count",
            "evidence_count",
            "card_count",
            "unresolved_count",
            "uncertainty_count",
        ] {
            assert!(brief_c["summary"].get(key).is_none());
            assert!(brief_v["summary"].get(key).is_some());
        }

        // Context & Resume compact vs verbose + project listing when query omitted.
        insert_knowledge_drawer(
            &db_path,
            "drawer_shu_ctx",
            KnowledgeTier::Shu,
            KnowledgeStatus::Promoted,
            "Verify before asserting.",
            "verify context compact body",
            "general",
        );
        let ctx_c = wire_json(
            server
                .mempal_context(Parameters(ContextRequest {
                    query: "verify".to_string(),
                    ..ContextRequest::default()
                }))
                .await
                .expect("compact ctx"),
        );
        assert!(!has_nested_null_or_empty(&ctx_c, true));
        assert_wire_matches_dto(
            server
                .mempal_context(Parameters(ContextRequest {
                    query: "verify".to_string(),
                    verbose: Some(true),
                    ..ContextRequest::default()
                }))
                .await
                .expect("verbose ctx"),
        );

        let res_c = wire_json(
            server
                .mempal_resume(Parameters(ResumeRequest {
                    query: Some("mempal".to_string()),
                    ..ResumeRequest::default()
                }))
                .await
                .expect("compact resume"),
        );
        assert!(!has_nested_null_or_empty(&res_c, true));
        assert_wire_matches_dto(
            server
                .mempal_resume(Parameters(ResumeRequest {
                    query: Some("mempal".to_string()),
                    verbose: Some(true),
                    ..ResumeRequest::default()
                }))
                .await
                .expect("verbose resume"),
        );

        let proj_c = wire_json(
            server
                .mempal_resume(Parameters(ResumeRequest::default()))
                .await
                .expect("compact projects"),
        );
        let proj_v = wire_json(
            server
                .mempal_resume(Parameters(ResumeRequest {
                    verbose: Some(true),
                    ..ResumeRequest::default()
                }))
                .await
                .expect("verbose projects"),
        );
        assert!(!proj_c["projects"].as_array().expect("projects").is_empty());
        assert!(proj_c["projects"][0].get("path").is_none());
        assert_eq!(proj_v["projects"][0].get("path"), Some(&Value::Null));

        // Empty search keeps top-level results: [].
        let (_td_empty, _db_empty, empty_srv) = setup_server();
        let empty_s = wire_json(
            empty_srv
                .mempal_search(Parameters(SearchRequest {
                    query: "nothing stored".to_string(),
                    ..SearchRequest::default()
                }))
                .await
                .expect("empty search"),
        );
        assert_eq!(empty_s.get("results"), Some(&json!([])));
    }

    #[test]
    fn test_read_tool_requests_accept_verbose_flag() {
        fn check<T: DeserializeOwned>(get_verbose: fn(&T) -> Option<bool>) {
            let v: T = serde_json::from_value(json!({"query": "q", "verbose": true})).unwrap();
            let d: T = serde_json::from_value(json!({"query": "q"})).unwrap();
            assert_eq!(get_verbose(&v), Some(true));
            assert!(!get_verbose(&d).unwrap_or(false));
        }
        check::<SearchRequest>(|r| r.verbose);
        check::<ContextRequest>(|r| r.verbose);
        check::<ResumeRequest>(|r| r.verbose);
    }
}
