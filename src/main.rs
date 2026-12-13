#![forbid(unsafe_code)]

#[cfg(feature = "rest")]
use std::sync::Arc;
use std::{
    collections::BTreeSet,
    env,
    fmt::Write as _,
    fs::{self, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Command as ProcessCommand,
    str::FromStr,
};

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand};
#[cfg(feature = "rest")]
use mempal::api::{ApiState, DEFAULT_REST_ADDR, serve as serve_rest_api};
use mempal::{
    aaak::{AaakCodec, AaakMeta},
    adoption_analytics::build_runtime_adoption_analytics,
    brief::{BriefRequest, CognitiveBrief, assemble_brief},
    context::{ContextPack, ContextRequest, assemble_context},
    core::{
        anchor,
        config::Config,
        db::{CURRENT_SCHEMA_VERSION, Database, DbError},
        phase3::{
            self, CardContextDefaultProposalReport, EvaluatorAdviceInput,
            RuntimeAdoptionCaptureInput, RuntimeAdoptionCaptureReport,
            RuntimeAdoptionCheckedRecordReport, RuntimeAdoptionRecordPlanInput,
            RuntimeAdoptionRecordQualityReport, RuntimeAdoptionReviewFilters,
        },
        protocol::{DEFAULT_IDENTITY_HINT, MEMORY_PROTOCOL},
        types::{
            AnchorKind, BootstrapEvidenceArgs, Drawer, ExplicitTunnel, KnowledgeCard,
            KnowledgeCardEvent, KnowledgeCardFilter, KnowledgeEventType, KnowledgeEvidenceLink,
            KnowledgeEvidenceRole, KnowledgeStatus, KnowledgeTier, MemoryDomain, MemoryKind,
            RuntimeAdoptionEvent, RuntimeAdoptionFilter, RuntimeAdoptionSignal,
            RuntimeAdoptionTrack, SearchResult, SourceType, TaxonomyEntry, TriggerHints, Triple,
            TunnelEndpoint,
        },
        utils::{build_triple_id, current_timestamp, format_tunnel_endpoint},
    },
    cowork::{
        Tool,
        bus::{
            self, CoworkCaptureRequest, CreateSessionRequest, DeliveryReport, HandoffFilters,
            RegisterAgentRequest, SendOperation, SendRequest,
        },
        inbox,
        peek::{self, PeekRequest, Tool as PeekTool},
        receipts::{self, DrainMeta},
    },
    doctor::build_doctor_report,
    embed::{ConfiguredEmbedderFactory, Embedder, EmbedderFactory},
    field_taxonomy::field_taxonomy,
    ingest::{
        IngestOptions, IngestStats, ingest_dir_with_options, ingest_file_with_options,
        normalize::CURRENT_NORMALIZE_VERSION,
        reindex::{ReindexMode, ReindexOptions, reindex_sources},
    },
    knowledge_anchor::{PublishAnchorRequest, publish_anchor},
    knowledge_card_backfill::{
        KnowledgeCardBackfillApplyOptions, KnowledgeCardBackfillCandidate, apply_backfill,
        build_backfill_report,
    },
    knowledge_card_lifecycle::{
        DemoteCardRequest, PromoteCardRequest, demote_card, evaluate_card_gate_by_id, promote_card,
    },
    knowledge_card_retrieval::{KnowledgeCardRetrievalRequest, retrieve_knowledge_cards},
    knowledge_distill::{DistillPlan, DistillRequest, commit_distill, prepare_distill},
    knowledge_gate::{GateEvidenceCounts, GateRequirements, evaluate_gate_by_id, promotion_policy},
    knowledge_lifecycle::{DemoteRequest, PromoteRequest, demote_knowledge, promote_knowledge},
    longmemeval::{self, BenchMode, LongMemEvalArgs, LongMemEvalGranularity, default_top_k},
    mcp::MempalMcpServer,
    path_filter::{ProjectPathFilterOptions, project_walk},
    projects::{ResumeResolution, list_projects, resume_project},
    search::{SearchFilters, SearchOptions, search_with_options},
};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const CARD_FMT_ERR: &str = "unsupported knowledge-card format";
const UNKNOWN_FMT_ERR: &str = "unknown format";

// Generates `#[derive(Args)]` structs with compact group shorthands while emitting exact clap attributes & arg IDs.
macro_rules! cli_args_fields {
    ($name:ident { $($acc:tt)* } ) => { #[derive(Args)] struct $name { $($acc)* } };
    ($name:ident { $($acc:tt)* } fmt, $($rest:tt)*) => {
        cli_args_fields!($name { $($acc)* #[arg(long, default_value = "plain")] format: String, } $($rest)*);
    };
    ($name:ident { $($acc:tt)* } def [$($f:ident = $v:literal),+ $(,)?], $($rest:tt)*) => {
        cli_args_fields!($name { $($acc)* $(#[arg(long, default_value = $v)] $f: String,)+ } $($rest)*);
    };
    ($name:ident { $($acc:tt)* } opt [$($f:ident),+ $(,)?], $($rest:tt)*) => {
        cli_args_fields!($name { $($acc)* $(#[arg(long)] $f: Option<String>,)+ } $($rest)*);
    };
    ($name:ident { $($acc:tt)* } req [$($f:ident),+ $(,)?], $($rest:tt)*) => {
        cli_args_fields!($name { $($acc)* $(#[arg(long)] $f: String,)+ } $($rest)*);
    };
    ($name:ident { $($acc:tt)* } flag [$($f:ident),+ $(,)?], $($rest:tt)*) => {
        cli_args_fields!($name { $($acc)* $(#[arg(long)] $f: bool,)+ } $($rest)*);
    };
    ($name:ident { $($acc:tt)* } flat $f:ident : $t:ty, $($rest:tt)*) => {
        cli_args_fields!($name { $($acc)* #[command(flatten)] $f: $t, } $($rest)*);
    };
    ($name:ident { $($acc:tt)* } $(#[$m:meta])* $f:ident : $t:ty, $($rest:tt)*) => {
        cli_args_fields!($name { $($acc)* $(#[$m])* $f: $t, } $($rest)*);
    };
}

macro_rules! cli_args {
    ($($name:ident { $($body:tt)* })+) => { $(cli_args_fields!($name {} $($body)*);)+ };
}

macro_rules! cli_subcommands {
    ($(
        $(#[$em:meta])* enum $ename:ident {
            $($(#[$vm:meta])* $vname:ident $(($vt:ty))? $({ $($(#[$fm:meta])* $fn:ident : $ft:ty),* $(,)? })?),* $(,)?
        }
    )+) => {$(
        #[derive(Subcommand)] $(#[$em])*
        enum $ename { $($(#[$vm])* $vname $(($vt))? $({ $($(#[$fm])* $fn: $ft,)* })?,)* }
    )+};
}

#[derive(Parser)]
#[command(name = "mempal", about = "Project memory for coding agents")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

cli_args! {
    FmtArg { fmt, }
    CwdFmtArgs { #[arg(long)] cwd: PathBuf, fmt, }
    CandFmtArgs { candidate: String, fmt, }
    CardIdFmtArgs { card_id: String, fmt, }
    CoworkAgentArgs { req [agent_id], #[arg(long)] cwd: PathBuf, }
    CoworkSessionArgs { #[arg(long)] cwd: PathBuf, req [session_id], }
    CoworkMsgArgs { req [from, message], #[arg(long)] cwd: PathBuf, opt [thread_id, channel], }
    CoworkScopeArgs { flat cf: CwdFmtArgs, opt [thread_id, channel, session_id], }
    IgnoreArgs { #[arg(long = "ignore-file")] ignore_files: Vec<PathBuf>, flag [no_gitignore, no_mempalignore], }
    TriggerHintArgs {
        #[arg(long = "intent-tag")] intent_tags: Vec<String>,
        #[arg(long = "workflow-bias")] workflow_bias: Vec<String>,
        #[arg(long = "tool-need")] tool_needs: Vec<String>,
    }
    ScopeQueryArgs {
        query: String, def [field = "general", domain = "project"], #[arg(long)] cwd: Option<PathBuf>, fmt,
        #[arg(long, default_value_t = 12)] max_items: usize, #[arg(long, default_value_t = 1)] dao_tian_limit: usize,
    }
    InitArgs { dir: PathBuf, flag [dry_run], flat ignore: IgnoreArgs, }
    IngestArgs { dir: PathBuf, req [wing], opt [room, format], flag [dry_run, no_strip_noise, diary_rollup], flat ignore: IgnoreArgs, }
    SearchArgs { query: String, opt [wing, room, memory_kind, domain, field, tier, status, anchor_kind], #[arg(long, default_value_t = 10)] top_k: usize, flag [json, with_neighbors], }
    ContextArgs { flat scope: ScopeQueryArgs, flag [include_evidence, include_cards, no_distill_suggestions], #[arg(long, conflicts_with = "include_cards")] no_include_cards: bool, }
    ResumeArgs { query: String, #[arg(long, default_value_t = 5)] evidence_limit: usize, #[arg(long, default_value_t = 5)] candidate_limit: usize, fmt, }
    ReindexArgs { flag [stale, force, dry_run], }
    FactCheckArgs { path: Option<PathBuf>, opt [wing, room, now], }
    KgAddArgs { subject: String, predicate: String, object: String, opt [source_drawer], }
    KgQueryArgs { opt [subject, predicate, object], flag [all], }
    CoworkDrainArgs { req [target], #[arg(long, conflicts_with = "cwd_source")] cwd: Option<PathBuf>, #[arg(long, conflicts_with = "cwd")] cwd_source: Option<String>, fmt, opt [hook_runtime], }
    CoworkRegisterArgs { flat agent: CoworkAgentArgs, req [tool], def [transport = "inbox"], opt [tmux_target], }
    CoworkSendArgs { req [to], flat msg: CoworkMsgArgs, }
    CoworkBroadcastArgs { #[arg(long = "to", required = true)] to: Vec<String>, flat msg: CoworkMsgArgs, }
    CoworkChannelSetArgs { req [channel], #[arg(long = "agent", required = true)] agent: Vec<String>, #[arg(long)] cwd: PathBuf, }
    CoworkChannelSendArgs { req [from, channel, message], #[arg(long)] cwd: PathBuf, opt [thread_id], }
    CoworkPeekArgs { req [tool], flat cf: CwdFmtArgs, #[arg(long, default_value_t = 30)] limit: usize, opt [since], }
    CoworkDoctorArgs { flat cf: CwdFmtArgs, opt [now], flag [probe_tmux], }
    CoworkSessionCreateArgs { flat s: CoworkSessionArgs, req [title], opt [goal, thread_id], #[arg(long = "agent", required = true)] agent: Vec<String>, #[arg(long = "channel")] channel: Vec<String>, }
    CoworkSessionCloseArgs { flat s: CoworkSessionArgs, flag [capture, execute], fmt, }
    CoworkHandoffArgs { flat scope: CoworkScopeArgs, #[arg(long)] limit: Option<usize>, }
    CoworkCaptureArgs { flat scope: CoworkScopeArgs, def [summary_source = "handoff", wing = "cowork-capture"], opt [room, note], flag [execute], }
    KnowledgeDistillArgs {
        req [statement, content, tier], #[arg(long = "supporting-ref", required = true)] supporting_refs: Vec<String>,
        def [wing = "mempal", room = "knowledge", domain = "project", field = "general"],
        #[arg(long)] cwd: Option<PathBuf>, opt [scope_constraints],
        #[arg(long = "counterexample-ref")] counterexample_refs: Vec<String>,
        #[arg(long = "teaching-ref")] teaching_refs: Vec<String>,
        flat hints: TriggerHintArgs, #[arg(long, default_value_t = 2)] importance: i32, flag [dry_run],
    }
    KnowledgePromoteArgs { drawer_id: String, req [status, reason], #[arg(long = "verification-ref", required = true)] verification_refs: Vec<String>, opt [reviewer], }
    KnowledgeDemoteArgs { drawer_id: String, req [status, reason, reason_type], #[arg(long = "evidence-ref", required = true)] evidence_refs: Vec<String>, }
    KnowledgeGateArgs { drawer_id: String, opt [target_status, reviewer], flag [allow_counterexamples], fmt, }
    PublishAnchorArgs { drawer_id: String, req [to, reason], opt [target_anchor_id, reviewer], #[arg(long)] cwd: Option<PathBuf>, }
    CardFilterArgs { opt [tier, status, domain, field, anchor_kind, anchor_id], fmt, }
    CardCreateArgs {
        opt [id, parent_anchor_id, scope_constraints], req [statement, content, tier, status, anchor_id],
        def [domain = "project", field = "general", anchor_kind = "repo"], flat hints: TriggerHintArgs, fmt,
    }
    CardRetrieveArgs { query: String, def [domain = "project", field = "general"], #[arg(long)] cwd: Option<PathBuf>, #[arg(long, default_value_t = 5)] top_k: usize, #[arg(long, default_value_t = 20)] evidence_top_k: usize, fmt, }
    CardLinkArgs { card_id: String, evidence_drawer_id: String, req [role], opt [note, id], }
    CardEventArgs { card_id: String, #[arg(long = "type")] event_type: String, req [reason], opt [from_status, to_status, actor, id, metadata_json], }
    CardGateArgs { card_id: String, opt [target_status, reviewer], #[arg(long, default_value_t = false)] allow_counterexamples: bool, fmt, }
    CardPromoteArgs { card_id: String, req [status, reason], #[arg(long = "verification-ref")] verification_refs: Vec<String>, opt [reviewer], #[arg(long, default_value_t = false)] allow_counterexamples: bool, #[arg(long, default_value_t = true)] enforce_gate: bool, fmt, }
    CardDemoteArgs { card_id: String, req [status, reason, reason_type], #[arg(long = "evidence-ref")] evidence_refs: Vec<String>, fmt, }
    CardBackfillApplyArgs { flat filter: CardFilterArgs, flag [execute], }
    DefaultProposalArgs { candidate: String, #[arg(long = "rollback-criterion")] rollback_criteria: Vec<String>, fmt, }
    DefaultControlArgs { candidate: String, #[arg(long, conflicts_with = "disable")] enable: bool, #[arg(long, conflicts_with = "enable")] disable: bool, #[arg(long = "rollback-criterion")] rollback_criteria: Vec<String>, fmt, }
    RollbackControlArgs { candidate: String, flag [execute], fmt, }
    ResearchPlanArgs { path: PathBuf, fmt, }
    ResearchIngestArgs { path: PathBuf, flag [execute], fmt, }
    AdoptionMetaArgs { opt [query, note, id, context_hash, card_id, evaluator_id, research_report_id, metadata_json], fmt, }
    AdoptionTrackArgs { req [track, signal, feature], flat meta: AdoptionMetaArgs, }
    AdoptionRecordCheckedArgs { flat rec: AdoptionTrackArgs, flag [allow_warnings], }
    AdoptionCapBaseArgs { req [surface], flat meta: AdoptionMetaArgs, flag [execute, allow_warnings], }
    AdoptionCaptureArgs { flat base: AdoptionCapBaseArgs, req [outcome], }
    AdoptionWrapArgs { flat base: AdoptionCapBaseArgs, def [outcome = "auto"], #[arg(last = true, required = true)] command: Vec<String>, }
    AdoptionFilterArgs { opt [track, feature], fmt, }
    AdoptionReviewArgs { flat filter: AdoptionFilterArgs, opt [signal], #[arg(long, default_value_t = 10_000)] limit: usize, }
    AdoptionListArgs { flat filter: AdoptionFilterArgs, #[arg(long, default_value_t = 50)] limit: usize, }
    EvaluatorAdviseArgs {
        opt [evaluator_id, note], req [subject_kind, subject_id, proposed_action],
        #[arg(long = "evidence-ref")] evidence_refs: Vec<String>, #[arg(long = "counterexample-ref")] counterexample_refs: Vec<String>,
        #[arg(long = "risk-note")] risk_notes: Vec<String>, fmt,
    }
    LongMemEvalCliArgs {
        data_file: PathBuf, #[arg(long, value_enum, default_value_t = BenchMode::Raw)] mode: BenchMode,
        #[arg(long, value_enum, default_value_t = LongMemEvalGranularity::Session)] granularity: LongMemEvalGranularity,
        #[arg(long, default_value_t = 0)] limit: usize, #[arg(long, default_value_t = 0)] skip: usize,
        #[arg(long, default_value_t = default_top_k())] top_k: usize, #[arg(long)] out: Option<PathBuf>,
    }
}

cli_subcommands! {
    #[allow(clippy::large_enum_variant)]
    enum Commands {
        Doctor(FmtArg), Init(InitArgs), Ingest(IngestArgs), Search(SearchArgs),
        Context(ContextArgs), Brief(ScopeQueryArgs), Projects(FmtArg), Resume(ResumeArgs),
        WakeUp { #[arg(long)] format: Option<String> }, Compress { text: String },
        Bench { #[command(subcommand)] command: BenchCommands },
        Delete { drawer_id: String }, Purge { #[arg(long)] before: Option<String> },
        Reindex(ReindexArgs),
        Kg { #[command(subcommand)] command: KgCommands },
        Knowledge { #[command(subcommand)] command: KnowledgeCommands },
        KnowledgeCard { #[command(subcommand)] command: KnowledgeCardCommands },
        Phase3 { #[command(subcommand)] command: Phase3Commands },
        Tunnels { #[command(subcommand)] command: Option<TunnelCommands> },
        Taxonomy { #[command(subcommand)] command: TaxonomyCommands },
        FieldTaxonomy(FmtArg), Serve { #[arg(long)] mcp: bool }, Status, FactCheck(FactCheckArgs),
        CoworkDrain(CoworkDrainArgs), CoworkStatus { #[arg(long)] cwd: PathBuf },
        CoworkReceipts { #[command(flatten)] cf: CwdFmtArgs, #[arg(long)] limit: Option<usize> },
        CoworkRunbook(FmtArg), CoworkInstallHooks { #[arg(long, default_value_t = false)] global_codex: bool },
        CoworkRegister(CoworkRegisterArgs), CoworkSend(CoworkSendArgs), CoworkBroadcast(CoworkBroadcastArgs),
        CoworkAgentDrain { #[command(flatten)] agent: CoworkAgentArgs, #[arg(long, default_value = "plain")] format: String },
        CoworkAgents { #[arg(long)] cwd: PathBuf, #[arg(long)] now: Option<String> },
        CoworkEvents { #[command(flatten)] cf: CwdFmtArgs, #[arg(long)] limit: Option<usize> },
        CoworkAck { #[command(flatten)] agent: CoworkAgentArgs, #[arg(long)] message_id: String },
        CoworkDeliveries { #[command(flatten)] cf: CwdFmtArgs, #[arg(long)] agent_id: Option<String> },
        CoworkHeartbeat { #[command(flatten)] agent: CoworkAgentArgs, #[arg(long)] seen_at: Option<String> },
        CoworkChannelSet(CoworkChannelSetArgs), CoworkChannels(CwdFmtArgs), CoworkChannelSend(CoworkChannelSendArgs),
        CoworkTmuxPeek { #[command(flatten)] agent: CoworkAgentArgs, #[arg(long, default_value_t = 80)] lines: usize },
        CoworkPeek(CoworkPeekArgs), CoworkDoctor(CoworkDoctorArgs),
        CoworkSessionCreate(CoworkSessionCreateArgs), CoworkSessions(CwdFmtArgs),
        CoworkSessionStatus { #[command(flatten)] s: CoworkSessionArgs, #[arg(long)] status: String },
        CoworkSessionClose(CoworkSessionCloseArgs), CoworkHandoff(CoworkHandoffArgs), CoworkCapture(CoworkCaptureArgs),
        MaintenanceRunbook(FmtArg), Maintenance { #[command(subcommand)] command: MaintenanceCommands },
        ReleaseReadiness(FmtArg),
    }
    enum MaintenanceCommands { GuidedRun(FmtArg) }
    enum TaxonomyCommands { List, Edit { wing: String, room: String, #[arg(long)] keywords: String } }
    enum KgCommands {
        Add(KgAddArgs), Query(KgQueryArgs),
        Invalidate { triple_id: String, #[arg(long, value_name = "UNIX_SECS")] valid_to: Option<String> },
        Timeline { entity: String }, Stats, List,
    }
    #[allow(clippy::large_enum_variant)]
    enum KnowledgeCommands {
        Distill(KnowledgeDistillArgs), Promote(KnowledgePromoteArgs), Demote(KnowledgeDemoteArgs),
        Gate(KnowledgeGateArgs), Policy(FmtArg), PublishAnchor(PublishAnchorArgs),
    }
    #[allow(clippy::large_enum_variant)]
    enum KnowledgeCardCommands {
        Create(CardCreateArgs), Get(CardIdFmtArgs), List(CardFilterArgs), Retrieve(CardRetrieveArgs),
        Link(CardLinkArgs), Event(CardEventArgs), Events(CardIdFmtArgs), Gate(CardGateArgs),
        Promote(CardPromoteArgs), Demote(CardDemoteArgs),
        BackfillPlan(CardFilterArgs), BackfillApply(CardBackfillApplyArgs),
    }
    #[allow(clippy::large_enum_variant)]
    enum Phase3Commands {
        Adoption { #[command(subcommand)] command: Phase3AdoptionCommands },
        Evaluator { #[command(subcommand)] command: Phase3EvaluatorCommands },
        DefaultProposal(DefaultProposalArgs), DefaultControl(DefaultControlArgs),
        RollbackControl(RollbackControlArgs), Gate(CandFmtArgs), Readiness(CandFmtArgs),
        ResearchValidatePlan(ResearchPlanArgs), ResearchIngestPlan(ResearchIngestArgs),
    }
    enum Phase3EvaluatorCommands { Advise(EvaluatorAdviseArgs) }
    #[allow(clippy::large_enum_variant)]
    enum Phase3AdoptionCommands {
        Guidance(FmtArg), InstrumentationPolicy(FmtArg), PrepareRecord(AdoptionTrackArgs),
        Capture(AdoptionCaptureArgs), Wrap(AdoptionWrapArgs), CheckRecord(AdoptionTrackArgs),
        RecordChecked(AdoptionRecordCheckedArgs), Review(AdoptionReviewArgs),
        Analytics(FmtArg), Record(AdoptionTrackArgs), List(AdoptionListArgs), Stats(AdoptionFilterArgs),
    }
    enum TunnelCommands {
        Add { #[arg(long)] left: String, #[arg(long)] right: String, #[arg(long)] label: String },
        List { #[arg(long)] wing: Option<String>, #[arg(long, default_value = "all")] kind: String },
        Delete { tunnel_id: String },
        Follow { #[arg(long)] from: String, #[arg(long, default_value_t = 1)] hops: u8 },
    }
    enum BenchCommands { #[command(name = "longmemeval")] LongMemEval(LongMemEvalCliArgs) }
}

impl IgnoreArgs {
    fn into_options(self) -> ProjectPathFilterOptions {
        ProjectPathFilterOptions {
            respect_gitignore: !self.no_gitignore,
            respect_mempalignore: !self.no_mempalignore,
            custom_ignore_files: self.ignore_files,
        }
    }
}

impl TriggerHintArgs {
    fn into_hints(self) -> Option<TriggerHints> {
        let norm = |vs: Vec<String>| -> Vec<String> {
            vs.into_iter()
                .filter_map(|v| (!v.trim().is_empty()).then(|| v.trim().into()))
                .collect()
        };
        let (intent_tags, workflow_bias, tool_needs) = (
            norm(self.intent_tags),
            norm(self.workflow_bias),
            norm(self.tool_needs),
        );
        (!intent_tags.is_empty() || !workflow_bias.is_empty() || !tool_needs.is_empty()).then_some(
            TriggerHints {
                intent_tags,
                workflow_bias,
                tool_needs,
            },
        )
    }
}

impl CardFilterArgs {
    fn into_filter(self) -> Result<(KnowledgeCardFilter, String)> {
        Ok((
            KnowledgeCardFilter {
                tier: parse_opt("knowledge tier", self.tier.as_deref())?,
                status: parse_opt("knowledge status", self.status.as_deref())?,
                domain: parse_opt("domain", self.domain.as_deref())?,
                field: self.field,
                anchor_kind: parse_opt("anchor kind", self.anchor_kind.as_deref())?,
                anchor_id: self.anchor_id,
            },
            self.format,
        ))
    }
}

impl AdoptionTrackArgs {
    fn into_plan_input(
        self,
    ) -> Result<(
        RuntimeAdoptionTrack,
        RuntimeAdoptionSignal,
        RuntimeAdoptionRecordPlanInput,
        String,
    )> {
        let track: RuntimeAdoptionTrack = parse_enum("runtime adoption track", &self.track)?;
        let signal: RuntimeAdoptionSignal = parse_enum("runtime adoption signal", &self.signal)?;
        let m = self.meta;
        let input = RuntimeAdoptionRecordPlanInput {
            id: m.id,
            track: track.as_str().into(),
            signal: signal.as_str().into(),
            feature: self.feature,
            query: m.query,
            context_hash: m.context_hash,
            card_id: m.card_id,
            evaluator_id: m.evaluator_id,
            research_report_id: m.research_report_id,
            note: m.note,
            metadata: parse_meta_json(m.metadata_json.as_deref())?,
        };
        Ok((track, signal, input, m.format))
    }
}

// --- Output & Parsing Helpers ---

fn check_fmt(format: &str, label: &str) -> Result<()> {
    if !matches!(format, "plain" | "json") {
        bail!("unsupported {label} format: {format}");
    }
    Ok(())
}

fn check_u(format: &str) -> Result<()> {
    if !matches!(format, "plain" | "json") {
        bail!("{UNKNOWN_FMT_ERR}: {format}");
    }
    Ok(())
}

fn emit_raw<T: Serialize + ?Sized>(
    v: &T,
    fmt: &str,
    err: &str,
    plain: impl FnOnce(&T),
) -> Result<()> {
    match fmt {
        "plain" => plain(v),
        "json" => println!("{}", serde_json::to_string_pretty(v)?),
        other => bail!("{err}: {other}"),
    }
    Ok(())
}

fn emit<T: Serialize + ?Sized>(
    v: &T,
    fmt: &str,
    label: &str,
    plain: impl FnOnce(&T),
) -> Result<()> {
    emit_raw(v, fmt, &format!("unsupported {label} format"), plain)
}

fn emit_u<T: Serialize + ?Sized>(v: &T, fmt: &str, plain: impl FnOnce(&T)) -> Result<()> {
    emit_raw(v, fmt, UNKNOWN_FMT_ERR, plain)
}

fn emit_str<T: Serialize + ?Sized>(
    v: &T,
    fmt: &str,
    plain: impl FnOnce(&T) -> String,
) -> Result<()> {
    emit_u(v, fmt, |x| print!("{}", plain(x)))
}

fn emit_card<T: Serialize + ?Sized>(v: &T, fmt: &str, plain: impl FnOnce(&T)) -> Result<()> {
    emit_raw(v, fmt, CARD_FMT_ERR, plain)
}

fn json_path<'a>(mut v: &'a Value, path: &str) -> Option<&'a Value> {
    for seg in path.split('.') {
        v = v.get(seg)?;
    }
    Some(v)
}

fn scalar_str(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn join_arr(root: &Value, path: &str, sep: &str) -> String {
    json_path(root, path)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(sep)
        })
        .unwrap_or_default()
}

fn kv_one(root: &Value, tok: &str) -> Option<String> {
    if let Some(lit) = tok.strip_prefix('!') {
        Some(lit.into())
    } else if let Some((k, p)) = tok.split_once("?!") {
        json_path(root, p)
            .and_then(scalar_str)
            .filter(|s| !s.is_empty())
            .map(|s| format!("{k}={s}"))
    } else if let Some((k, p)) = tok.split_once('?') {
        json_path(root, p)
            .and_then(scalar_str)
            .map(|s| format!("{k}={s}"))
    } else if let Some((k, p)) = tok.split_once('#') {
        let n = json_path(root, p)
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        Some(format!("{k}={n}"))
    } else if let Some((k, p)) = tok.split_once(',') {
        Some(format!("{k}={}", join_arr(root, p, ",")))
    } else if let Some((k, p)) = tok.split_once(';') {
        Some(format!("{k}={}", join_arr(root, p, " ")))
    } else if let Some((lhs, p)) = tok.split_once(':') {
        let (k, def) = lhs
            .split_once('=')
            .map_or((lhs, None), |(k, d)| (k, Some(d)));
        json_path(root, p)
            .and_then(scalar_str)
            .or_else(|| def.map(str::to_string))
            .map(|s| format!("{k}={s}"))
    } else {
        json_path(root, tok)
            .and_then(scalar_str)
            .map(|s| format!("{tok}={s}"))
    }
}

fn print_kv(root: &Value, spec: &str) {
    for tok in spec.split_whitespace() {
        if let Some(rest) = tok.strip_prefix('^') {
            let line = rest
                .split('|')
                .filter_map(|p| kv_one(root, p))
                .collect::<Vec<_>>()
                .join(" ");
            println!("{line}");
        } else if let Some((p, body)) = tok
            .split_once('[')
            .and_then(|(p, b)| Some((p, b.strip_suffix(']')?)))
        {
            for item in json_path(root, p)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                print_kv(item, body);
            }
        } else if let Some((k, p)) = tok.split_once('@') {
            for s in json_path(root, p)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                println!("{k}={s}");
            }
        } else if let Some(line) = kv_one(root, tok) {
            println!("{line}");
        }
    }
}

fn emit_kv<T: Serialize>(v: &T, fmt: &str, label: &str, spec: &str) -> Result<()> {
    emit(v, fmt, label, |val| {
        if let Ok(jv) = serde_json::to_value(val) {
            print_kv(&jv, spec);
        }
    })
}

fn emit_kv_then<T: Serialize>(
    v: &T,
    fmt: &str,
    label: &str,
    spec: &str,
    extra: impl FnOnce(&T, &Value),
) -> Result<()> {
    emit(v, fmt, label, |val| {
        if let Ok(jv) = serde_json::to_value(val) {
            print_kv(&jv, spec);
            extra(val, &jv);
        }
    })
}

fn emit_adopt<T: Serialize + ?Sized>(v: &T, fmt: &str, plain: impl FnOnce(&T)) -> Result<()> {
    emit(v, fmt, "phase3 adoption", plain)
}

fn emit_adopt_kv<T: Serialize>(v: &T, fmt: &str, spec: &str) -> Result<()> {
    emit_kv(v, fmt, "phase3 adoption", spec)
}

fn parse_enum<T: FromStr>(kind: &str, value: &str) -> Result<T> {
    value
        .parse()
        .map_err(|_| anyhow::anyhow!("unsupported {kind}: {value}"))
}

fn parse_opt<T: FromStr>(kind: &str, value: Option<&str>) -> Result<Option<T>> {
    value.map(|v| parse_enum(kind, v)).transpose()
}

fn parse_meta_json(raw: Option<&str>) -> Result<Option<Value>> {
    raw.map(serde_json::from_str)
        .transpose()
        .context("failed to parse --metadata-json")
}

fn open_config_and_db() -> Result<(Config, Database)> {
    let config = Config::load()?;
    let db = Database::open(&expand_home(&config.db_path))?;
    Ok((config, db))
}

#[tokio::main]
async fn main() {
    if let Err(error) = run().await {
        eprintln!("error: {error}");
        for cause in error.chain().skip(1) {
            eprintln!("  caused by: {cause}");
        }
        std::process::exit(1);
    }
}

async fn run() -> Result<()> {
    let h = inbox::mempal_home;
    match Cli::parse().command {
        // Commands that must degrade gracefully without palace.db or config.
        Commands::Doctor(FmtArg { format }) => doctor_command(&format),
        Commands::ReleaseReadiness(FmtArg { format }) => release_readiness_command(&format),
        Commands::Maintenance {
            command: MaintenanceCommands::GuidedRun(FmtArg { format }),
        } => maintenance_guided_run_command(&format),
        Commands::CoworkRunbook(FmtArg { format }) => static_runbook(
            "Multi-Agent Cowork Runbook",
            include_str!("../docs/COWORK-RUNBOOK.md"),
            &format,
        ),
        Commands::MaintenanceRunbook(FmtArg { format }) => static_runbook(
            "Maintenance Runbook",
            include_str!("../docs/MAINTENANCE-RUNBOOK.md"),
            &format,
        ),
        Commands::CoworkInstallHooks { global_codex } => cowork_install_hooks_command(global_codex),
        Commands::CoworkDrain(a) => cowork_drain_command(a),
        Commands::CoworkStatus { cwd } => cowork_status_command(&cwd),
        Commands::CoworkReceipts { cf, limit } => {
            cowork_receipts_command(&cf.cwd, limit, &cf.format)
        }
        Commands::CoworkRegister(a) => cowork_register_command(a),
        Commands::CoworkSend(a) => cowork_send_command(a.msg, vec![a.to], SendOperation::Send),
        Commands::CoworkBroadcast(a) => cowork_send_command(a.msg, a.to, SendOperation::Broadcast),
        Commands::CoworkAgentDrain { agent, format } => cowork_agent_drain_command(&agent, &format),
        Commands::CoworkAgents { cwd, now } => cowork_agents_command(&cwd, now.as_deref()),
        Commands::CoworkEvents { cf, limit } => emit_str(
            bus::list_events(&h(), &cf.cwd, limit)?.as_slice(),
            &cf.format,
            bus::format_events_plain,
        ),
        Commands::CoworkAck { agent, message_id } => {
            let s = bus::ack_delivery(&h(), &agent.cwd, &agent.agent_id, &message_id)?;
            println!(
                "acked message_id={} agent_id={} status={}",
                s.message_id, s.target_agent_id, s.status
            );
            Ok(())
        }
        Commands::CoworkDeliveries { cf, agent_id } => emit_str(
            bus::list_delivery_statuses(&h(), &cf.cwd, agent_id.as_deref())?.as_slice(),
            &cf.format,
            bus::format_delivery_statuses_plain,
        ),
        Commands::CoworkHeartbeat { agent, seen_at } => {
            let r = bus::heartbeat_agent(&h(), &agent.cwd, &agent.agent_id, seen_at.as_deref())?;
            println!(
                "heartbeat agent_id={} last_seen_at={}",
                r.agent_id,
                r.last_seen_at.unwrap_or_default()
            );
            Ok(())
        }
        Commands::CoworkChannelSet(a) => {
            let r = bus::set_channel(&h(), &a.cwd, &a.channel, a.agent)?;
            println!("channel {} agents={}", r.channel, r.agents.join(","));
            Ok(())
        }
        Commands::CoworkChannels(cf) => {
            check_u(&cf.format)?;
            emit_u(&bus::list_channels(&h(), &cf.cwd)?, &cf.format, |cs| {
                if cs.is_empty() {
                    println!("no channels registered");
                }
                for r in cs {
                    println!(
                        "channel {} agents={} updated_at={}",
                        r.channel,
                        r.agents.join(","),
                        r.updated_at
                    );
                }
            })
        }
        Commands::CoworkChannelSend(a) => {
            let d = bus::send_channel(&h(), &a.cwd, a.from, a.channel, a.message, a.thread_id)?;
            print_delivery_report(d.delivered);
            Ok(())
        }
        Commands::CoworkTmuxPeek { agent, lines } => {
            print!(
                "{}",
                bus::tmux_peek_agent(&h(), &agent.cwd, &agent.agent_id, lines)?.content
            );
            Ok(())
        }
        Commands::CoworkPeek(a) => cowork_peek_command(a),
        Commands::CoworkDoctor(a) => emit_str(
            &bus::doctor(&h(), &a.cf.cwd, a.now.as_deref(), a.probe_tmux)?,
            &a.cf.format,
            bus::format_doctor_plain,
        ),
        Commands::CoworkSessionCreate(a) => {
            let req = CreateSessionRequest {
                session_id: a.s.session_id,
                title: a.title,
                goal: a.goal,
                agents: a.agent,
                channels: a.channel,
                thread_id: a.thread_id,
            };
            let s = bus::create_session(&h(), &a.s.cwd, req)?;
            println!(
                "session {} status={} agents={}",
                s.session_id,
                s.status,
                s.agents.join(",")
            );
            Ok(())
        }
        Commands::CoworkSessions(cf) => emit_str(
            bus::list_sessions(&h(), &cf.cwd)?.as_slice(),
            &cf.format,
            bus::format_sessions_plain,
        ),
        Commands::CoworkSessionStatus { s, status } => {
            let sess = bus::update_session_status(&h(), &s.cwd, &s.session_id, &status)?;
            println!("session {} status={}", sess.session_id, sess.status);
            Ok(())
        }
        Commands::CoworkSessionClose(a) => cowork_session_close_command(a),
        Commands::CoworkHandoff(a) => {
            let f = HandoffFilters {
                thread_id: a.scope.thread_id,
                channel: a.scope.channel,
                session_id: a.scope.session_id,
                limit: a.limit,
            };
            emit_str(
                &bus::build_handoff_summary(&h(), &a.scope.cf.cwd, f)?,
                &a.scope.cf.format,
                bus::format_handoff_plain,
            )
        }
        Commands::CoworkCapture(a) => cowork_capture_command(a),
        cmd => run_db_command(cmd).await,
    }
}

async fn run_db_command(cmd: Commands) -> Result<()> {
    let (config, db) = open_config_and_db()?;
    match cmd {
        Commands::Init(a) => init_command(&db, &a.dir, a.dry_run, a.ignore.into_options()),
        Commands::Ingest(a) => ingest_command(&db, &config, a).await,
        Commands::Search(a) => search_command(&db, &config, a).await,
        Commands::Context(a) => context_command(&db, &config, a).await,
        Commands::Brief(a) => brief_command(&db, &config, a).await,
        Commands::Projects(FmtArg { format }) => projects_command(&db, &format),
        Commands::Resume(a) => resume_command(&db, a),
        Commands::Delete { drawer_id } => delete_command(&db, &drawer_id),
        Commands::Purge { before } => purge_command(&db, before.as_deref()),
        Commands::WakeUp { format } => wake_up_command(&db, format.as_deref()),
        Commands::Compress { text } => {
            let meta = AaakMeta {
                wing: "manual".into(),
                room: "compress".into(),
                date: current_timestamp(),
                source: "cli".into(),
            };
            println!("{}", AaakCodec::default().encode(&text, &meta).document);
            Ok(())
        }
        Commands::Bench {
            command: BenchCommands::LongMemEval(a),
        } => {
            let args = LongMemEvalArgs {
                data_file: a.data_file,
                mode: a.mode,
                granularity: a.granularity,
                limit: a.limit,
                skip: a.skip,
                top_k: a.top_k,
                out: a.out,
            };
            longmemeval::run_longmemeval_command(&config, args).await
        }
        Commands::Reindex(a) => reindex_command(&db, &config, a).await,
        Commands::Kg { command } => kg_command(&db, command),
        Commands::Knowledge { command } => knowledge_command(&db, &config, command).await,
        Commands::KnowledgeCard { command } => knowledge_card_command(&db, &config, command).await,
        Commands::Phase3 { command } => phase3_command(&db, &config, command).await,
        Commands::Tunnels { command } => tunnels_command(&db, command),
        Commands::Taxonomy { command } => taxonomy_command(&db, command),
        Commands::FieldTaxonomy(FmtArg { format }) => {
            emit(&field_taxonomy(), &format, "field taxonomy", |es| {
                for e in es {
                    println!(
                        "- {} domains={} examples={} :: {}",
                        e.field,
                        e.domains.join(","),
                        e.examples.join("; "),
                        e.description
                    );
                }
            })
        }
        Commands::Serve { mcp } => serve_command(&config, mcp).await,
        Commands::Status => status_command(&db),
        Commands::FactCheck(a) => fact_check_command(&db, a),
        _ => unreachable!(),
    }
}

// --- Ops: doctor, maintenance, release-readiness ---

fn doctor_command(format: &str) -> Result<()> {
    check_fmt(format, "doctor")?;
    let (cfg, cfg_err) =
        Config::load().map_or_else(|e| (Config::default(), Some(e.to_string())), |c| (c, None));
    let mut rep = build_doctor_report(&expand_home(&cfg.db_path));
    if let Some(e) = cfg_err {
        rep.warnings
            .push(format!("config could not be loaded; using defaults: {e}"));
    }
    emit(&rep, format, "doctor", |r| {
        println!("mempal doctor");
        if let Ok(jv) = serde_json::to_value(r) {
            print_kv(
                &jv,
                "current_version supported_schema_version db_path:db.path db_exists:db.exists \
                 db_schema_version=unknown:db.schema_version db_compatible:db.compatible \
                 db_error?db.error current_exe=unknown:install.current_exe \
                 path_mempal=not_found:install.path_mempal \
                 path_matches_current_exe=unknown:install.path_matches_current_exe \
                 warning@warnings recommendation@recommendations",
            );
        }
    })
}

const MAINTENANCE_STEPS: &str = "\
research|Validate external research output before any ingest.|mempal phase3 research-validate-plan report.json --format json|0
research|Preview evidence drawers and candidate distill suggestions.|mempal phase3 research-ingest-plan report.json --format json|0
research|Explicitly ingest validated research findings as evidence only.|mempal phase3 research-ingest-plan report.json --execute --format json|1
knowledge|Create candidate knowledge from explicit evidence refs.|mempal knowledge distill --statement ... --content ... --tier dao_ren --supporting-ref drawer_...|1
cards|Check card lifecycle readiness before promotion.|mempal knowledge-card gate card_... --format json|0
runtime|Assemble card-aware context explicitly before changing defaults.|mempal context \"current task\" --include-cards --format plain|0
runtime|Review runtime adoption evidence by track and feature.|mempal phase3 adoption review --format json|0
runtime|Inspect rollback evidence before keeping card context enabled.|mempal phase3 rollback-control card-context --format json|0
cowork|Diagnose concrete agent bus state for the current project.|mempal cowork-doctor --cwd \"$PWD\" --format plain|0
cowork|Build a deterministic handoff summary before session close.|mempal cowork-handoff --cwd \"$PWD\" --format plain|0
cowork|Explicitly lift a handoff summary into evidence memory when needed.|mempal cowork-capture --cwd \"$PWD\" --summary-source handoff --execute --format json|1";

fn maintenance_guided_run_command(format: &str) -> Result<()> {
    check_fmt(format, "maintenance guided-run")?;
    let db_path = expand_home(&Config::load().unwrap_or_default().db_path);
    let ro = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY;
    let conn = db_path
        .exists()
        .then(|| rusqlite::Connection::open_with_flags(&db_path, ro).ok())
        .flatten();
    let count = |t: &str| {
        let q = |c: &rusqlite::Connection| {
            c.query_row(&format!("SELECT COUNT(*) FROM {t}"), [], |r| {
                r.get::<_, i64>(0)
            })
            .ok()
        };
        conn.as_ref()
            .and_then(q)
            .and_then(|n| u64::try_from(n).ok())
            .unwrap_or(0)
    };
    let steps: Vec<_> = MAINTENANCE_STEPS
        .lines()
        .enumerate()
        .filter_map(|(i, l)| {
            let mut p = l.split('|');
            Some((i + 1, p.next()?, p.next()?, p.next()?, p.next()? == "1"))
        })
        .collect();
    let jsteps: Vec<Value> = steps
        .iter()
        .map(|&(order, phase, purpose, command, writes)| json!({ "order": order, "phase": phase, "purpose": purpose, "command": command, "writes": writes }))
        .collect();
    let rep = json!({
        "writes": false, "drawer_count": count("drawers"),
        "runtime_adoption_event_count": count("runtime_adoption_events"),
        "card_count": count("knowledge_cards"), "steps": jsteps,
    });
    emit(&rep, format, "maintenance guided-run", |jv| {
        println!("Guided Maintenance Run");
        print_kv(
            jv,
            "writes drawer_count runtime_adoption_event_count card_count",
        );
        for &(order, phase, purpose, command, writes) in &steps {
            println!("\n{order}. {phase} ({purpose})\ncommand: {command}\nwrites={writes}");
        }
    })
}

fn release_readiness_command(format: &str) -> Result<()> {
    check_fmt(format, "release-readiness")?;
    let root = env::current_dir()?;
    let toml = fs::read_to_string(root.join("Cargo.toml")).unwrap_or_default();
    let has = |p: &str| root.join(p).is_file();
    let c = |n: &str, p: bool, d: &str| json!({ "name": n, "passed": p, "detail": d });
    let cargo_ok = toml.contains("name = \"mempal\"")
        && toml.contains("version = ")
        && toml.contains("readme = \"README.md\"");
    let checks = vec![
        c(
            "cargo-metadata",
            cargo_ok,
            "Cargo.toml includes package name, version, and README metadata",
        ),
        c(
            "readme-docs",
            has("README.md") && has("README_zh.md"),
            "README.md and README_zh.md are present",
        ),
        c(
            "architecture-invariants",
            has("clippy.toml") && has("tests/architecture_invariants.rs"),
            "Workspace lints (clippy.toml) and tests/architecture_invariants.rs are present",
        ),
        c(
            "runbooks",
            has("docs/COWORK-RUNBOOK.md") && has("docs/MAINTENANCE-RUNBOOK.md"),
            "Cowork and maintenance runbooks are present",
        ),
        c(
            "doctor",
            true,
            "mempal doctor is available for install/runtime diagnostics",
        ),
        c(
            "schema-support",
            CURRENT_SCHEMA_VERSION == 9,
            &format!("current supported schema version is {CURRENT_SCHEMA_VERSION}"),
        ),
    ];
    let warns: Vec<String> = checks
        .iter()
        .filter(|x| x["passed"] == false)
        .filter_map(|x| {
            x["name"]
                .as_str()
                .map(|n| format!("release check failed: {n}"))
        })
        .collect();
    let cmds = [
        "mempal doctor --format json",
        "cargo test",
        "cargo clippy -- -D warnings",
        "cargo package",
    ];
    let rep = json!({
        "writes": false, "ready": warns.is_empty(), "supported_schema_version": CURRENT_SCHEMA_VERSION,
        "checks": checks, "warnings": warns, "recommended_commands": cmds,
    });
    emit(&rep, format, "release-readiness", |jv| {
        println!("Release Readiness");
        print_kv(
            jv,
            "writes ready supported_schema_version checks[^check:name|passed|detail] warning@warnings",
        );
        println!("recommended_commands:");
        for cmd in cmds {
            println!("- {cmd}");
        }
    })
}

// --- Core: init, ingest, search, context, brief, projects, resume, wake-up, reindex ---

fn init_command(
    db: &Database,
    dir: &Path,
    dry_run: bool,
    filter: ProjectPathFilterOptions,
) -> Result<()> {
    let wing = dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("default")
        .to_string();
    let rooms = detect_rooms_with_options(dir, &filter)?;
    if !dry_run {
        let sql = "INSERT OR IGNORE INTO taxonomy (wing, room, display_name, keywords) VALUES (?1, ?2, ?3, ?4)";
        for room in &rooms {
            let kw = serde_json::to_string(&[room])?;
            db.conn().execute(sql, (&wing, room, room, kw.as_str()))?;
        }
    }
    println!("dry_run={dry_run}\nwing: {wing}");
    if rooms.is_empty() {
        println!("rooms: none detected");
    } else {
        println!("rooms:");
        for r in rooms {
            println!("- {r}");
        }
    }
    Ok(())
}

async fn ingest_path<E: Embedder + ?Sized>(
    db: &Database,
    emb: &E,
    path: &Path,
    wing: &str,
    opts: IngestOptions<'_>,
) -> mempal::ingest::Result<IngestStats> {
    if path.is_file() {
        ingest_file_with_options(db, emb, path, wing, opts).await
    } else {
        ingest_dir_with_options(db, emb, path, wing, opts).await
    }
}

async fn ingest_command(db: &Database, config: &Config, a: IngestArgs) -> Result<()> {
    if let Some(fmt) = a.format.as_deref().filter(|&f| f != "convos") {
        bail!("unsupported --format value: {fmt}");
    }
    let opts = IngestOptions {
        room: a.room.as_deref(),
        source_root: if a.dir.is_file() {
            a.dir.parent()
        } else {
            Some(&a.dir)
        },
        dry_run: a.dry_run,
        source_file_override: None,
        replace_existing_source: false,
        replace_across_rooms: false,
        no_strip_noise: a.no_strip_noise,
        diary_rollup: a.diary_rollup,
        diary_rollup_day: None,
        project_filter: a.ignore.into_options(),
    };
    let s = if a.dry_run {
        ingest_path(db, &NoopEmbedder, &a.dir, &a.wing, opts).await?
    } else {
        ingest_path(db, &*build_embedder(config).await?, &a.dir, &a.wing, opts).await?
    };
    append_audit_json(
        db,
        &json!({
            "timestamp": current_timestamp(), "command": "ingest", "wing": a.wing,
            "dir": a.dir.to_string_lossy(), "format": a.format, "dry_run": a.dry_run,
            "files": s.files, "chunks": s.chunks, "skipped": s.skipped,
        }),
    )?;
    println!(
        "dry_run={} files={} chunks={} skipped={} noise_bytes_stripped={} lock_wait_ms={}",
        a.dry_run,
        s.files,
        s.chunks,
        s.skipped,
        s.noise_bytes_stripped.unwrap_or(0),
        s.lock_wait_ms.unwrap_or(0),
    );
    Ok(())
}

#[derive(Default)]
struct NoopEmbedder;

#[async_trait::async_trait]
impl Embedder for NoopEmbedder {
    async fn embed(
        &self,
        _: &[&str],
    ) -> std::result::Result<Vec<Vec<f32>>, mempal::embed::EmbedError> {
        Ok(Vec::new())
    }
    fn dimensions(&self) -> usize {
        384
    }
    fn name(&self) -> &str {
        "noop"
    }
}

fn append_audit_json(db: &Database, entry: &Value) -> Result<()> {
    let path = db
        .path()
        .parent()
        .map_or_else(|| PathBuf::from("audit.jsonl"), |p| p.join("audit.jsonl"));
    let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
    Ok(writeln!(file, "{entry}")?)
}

struct ResolvedScope {
    query: String,
    domain: MemoryDomain,
    field: String,
    cwd: PathBuf,
    format: String,
    max_items: usize,
    dao_tian_limit: usize,
    embedder: Box<dyn Embedder>,
}

async fn resolve_scope(
    s: ScopeQueryArgs,
    config: &Config,
    fmt_label: Option<&str>,
) -> Result<ResolvedScope> {
    if s.max_items == 0 {
        bail!("--max-items must be greater than 0");
    }
    if let Some(lbl) = fmt_label {
        check_fmt(&s.format, lbl)?;
    }
    Ok(ResolvedScope {
        query: s.query,
        domain: parse_enum("domain", &s.domain)?,
        field: s.field,
        cwd: s.cwd.map_or_else(env::current_dir, Ok)?,
        format: s.format,
        max_items: s.max_items,
        dao_tian_limit: s.dao_tian_limit,
        embedder: build_embedder(config).await?,
    })
}

async fn context_command(db: &Database, config: &Config, a: ContextArgs) -> Result<()> {
    let s = resolve_scope(a.scope, config, None).await?;
    let include_cards =
        !a.no_include_cards && (a.include_cards || config.context.include_cards_default);
    let req = ContextRequest {
        query: s.query,
        domain: s.domain,
        field: s.field,
        cwd: s.cwd,
        include_evidence: a.include_evidence,
        include_cards,
        max_items: s.max_items,
        dao_tian_limit: s.dao_tian_limit,
        include_distill_suggestions: !a.no_distill_suggestions,
    };
    emit(
        &assemble_context(db, &*s.embedder, req).await?,
        &s.format,
        "context",
        print_context_plain,
    )
}

async fn brief_command(db: &Database, config: &Config, scope: ScopeQueryArgs) -> Result<()> {
    let s = resolve_scope(scope, config, Some("brief")).await?;
    let req = BriefRequest {
        query: s.query,
        domain: s.domain,
        field: s.field,
        cwd: s.cwd,
        max_items: s.max_items,
        dao_tian_limit: s.dao_tian_limit,
    };
    emit(
        &assemble_brief(db, &*s.embedder, req).await?,
        &s.format,
        "brief",
        print_brief_plain,
    )
}

fn print_context_plain(pack: &ContextPack) {
    if pack.sections.is_empty() {
        println!("no context");
    }
    for sec in &pack.sections {
        println!("## {}", sec.name);
        for it in &sec.items {
            println!(
                "- {}\n  source: {}\n  drawer: {}",
                it.text, it.source_file, it.drawer_id
            );
            if let Some(cid) = it.card_id.as_deref() {
                println!("  card: {cid}");
            }
            println!("  anchor: {} {}", it.anchor_kind, it.anchor_id);
            if let (Some(t), Some(st)) = (&it.tier, &it.status) {
                println!("  knowledge: tier={t} status={st}");
            }
            if let Some(th) = &it.trigger_hints {
                println!(
                    "  trigger_hints: intent_tags={} workflow_bias={} tool_needs={}",
                    th.intent_tags.join(","),
                    th.workflow_bias.join(","),
                    th.tool_needs.join(","),
                );
            }
            for c in &it.evidence_citations {
                println!(
                    "  evidence: {} role={} source={}",
                    c.evidence_drawer_id, c.role, c.source_file
                );
            }
        }
        println!();
    }
    if !pack.distill_suggestions.is_empty() {
        println!("## distill_suggestions");
        for s in &pack.distill_suggestions {
            println!(
                "- field={} evidence_count={} suggested_tier={}",
                s.field, s.evidence_count, s.suggested_tier
            );
            if !s.sample_evidence_drawer_ids.is_empty() {
                println!("  samples: {}", s.sample_evidence_drawer_ids.join(","));
            }
        }
    }
}

fn print_section<T>(title: &str, items: &[T], render: impl Fn(&T)) {
    println!("## {title}");
    if items.is_empty() {
        println!("- none");
    } else {
        items.iter().for_each(render);
    }
}

fn print_brief_plain(b: &CognitiveBrief) {
    println!("## Summary\n{}", b.summary.narrative);
    let cited = |t: &str, id: &str, src: &str| println!("- {t}\n  drawer: {id}\n  source: {src}");
    print_section("Key Facts", &b.key_facts, |f| {
        cited(&f.text, &f.citation.drawer_id, &f.citation.source_file)
    });
    print_section("Evidence", &b.evidence, |e| {
        cited(&e.text, &e.citation.drawer_id, &e.citation.source_file)
    });
    print_section("Cards", &b.cards, |c| {
        println!(
            "- {}\n  card: {}\n  drawer: {}\n  source: {}",
            c.text, c.card_id, c.citation.drawer_id, c.citation.source_file
        );
        for ev in &c.evidence_citations {
            println!("  evidence: {} role={}", ev.evidence_drawer_id, ev.role);
        }
    });
    print_section("Entities", &b.entities, |e| println!("- {e}"));
    print_section("Unresolved", &b.unresolved_items, |u| {
        cited(&u.text, &u.citation.drawer_id, &u.citation.source_file)
    });
    print_section("Uncertainty", &b.uncertainty, |u| {
        println!("- {}: {}", u.kind, u.message);
        for c in &u.citations {
            println!("  citation: {} {}", c.drawer_id, c.source_file);
        }
    });
    print_section("Next Actions", &b.next_actions, |a| println!("- {a}"));
}

async fn search_command(db: &Database, config: &Config, a: SearchArgs) -> Result<()> {
    let emb = build_embedder(config).await?;
    let opts = SearchOptions {
        filters: SearchFilters {
            memory_kind: a.memory_kind,
            domain: a.domain,
            field: a.field,
            tier: a.tier,
            status: a.status,
            anchor_kind: a.anchor_kind,
        },
        with_neighbors: a.with_neighbors,
    };
    let hits: Vec<SearchResult> = search_with_options(
        db,
        &*emb,
        &a.query,
        a.wing.as_deref(),
        a.room.as_deref(),
        opts,
        a.top_k,
    )
    .await?;
    if a.json {
        println!("{}", serde_json::to_string_pretty(&hits)?);
        return Ok(());
    }
    if hits.is_empty() {
        println!("no results");
        return Ok(());
    }
    for r in hits {
        let room = r.room.as_deref().unwrap_or("default");
        println!(
            "[{:.3}] {}/{room} {}\nsource: {}\nkind: {} domain: {} field: {} anchor: {} {}",
            r.similarity,
            r.wing,
            r.drawer_id,
            r.source_file,
            r.memory_kind,
            r.domain,
            r.field,
            r.anchor_kind,
            r.anchor_id,
        );
        if let Some(pa) = r.parent_anchor_id.as_deref() {
            println!("parent_anchor: {pa}");
        }
        if let Some(t) = &r.tier {
            println!(
                "knowledge: tier={t} status={}",
                r.status.as_ref().map_or("unknown", KnowledgeStatus::as_str)
            );
        }
        if let Some(s) = r.statement.as_deref() {
            println!("statement: {s}");
        }
        if !r.tunnel_hints.is_empty() {
            println!("tunnel: also in {}", r.tunnel_hints.join(", "));
        }
        if let Some(nb) = &r.neighbors {
            if let Some(p) = &nb.prev {
                println!("prev[{}]: {}", p.chunk_index, p.content);
            }
            if let Some(n) = &nb.next {
                println!("next[{}]: {}", n.chunk_index, n.content);
            }
        }
        println!("{}\n", r.content);
    }
    Ok(())
}

fn projects_command(db: &Database, format: &str) -> Result<()> {
    emit_u(&list_projects(db)?, format, |ps| {
        if ps.is_empty() {
            println!("(no projects)");
        }
        for p in ps {
            let path = p.path.as_deref().unwrap_or("(no worktree path)");
            println!(
                "{}\t{path}\tdrawers={} (ev={} kn={})\tlast={}",
                p.wing, p.total, p.evidence, p.knowledge, p.last_activity
            );
        }
    })
}

fn resume_command(db: &Database, a: ResumeArgs) -> Result<()> {
    emit_u(
        &resume_project(db, &a.query, a.evidence_limit, a.candidate_limit)?,
        &a.format,
        |res| match res {
            ResumeResolution::Resolved(p) => {
                println!(
                    "resolved: {}\npath: {}\ndrawers: {} (evidence={} knowledge={}) last={}",
                    p.wing,
                    p.path.as_deref().unwrap_or("(unknown)"),
                    p.total,
                    p.evidence,
                    p.knowledge,
                    p.last_activity,
                );
                if !p.recent_evidence.is_empty() {
                    println!("recent evidence:");
                    for e in &p.recent_evidence {
                        println!(
                            "  [{}] {} :: {}",
                            e.drawer_id,
                            e.source_file.as_deref().unwrap_or("(no source)"),
                            e.snippet
                        );
                    }
                }
                if !p.in_flight.is_empty() {
                    println!("in-flight candidate knowledge:");
                    for c in &p.in_flight {
                        println!(
                            "  [{}] {}",
                            c.drawer_id,
                            c.statement.as_deref().unwrap_or("(no statement)")
                        );
                    }
                }
                println!("next: {}", p.next_step);
            }
            ResumeResolution::Ambiguous { query, candidates } => {
                println!("ambiguous '{query}' — matches:");
                for c in candidates {
                    println!("  {} ({})", c.wing, c.path.as_deref().unwrap_or("no path"));
                }
            }
            ResumeResolution::NotFound { query, available } => {
                println!("not found '{query}'. available projects:");
                for w in available {
                    println!("  {w}");
                }
            }
        },
    )
}

fn effective_wake_up_text(d: &Drawer) -> &str {
    match d.memory_kind {
        MemoryKind::Knowledge => d
            .statement
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .unwrap_or(&d.content),
        MemoryKind::Evidence => &d.content,
    }
}

fn wake_up_command(db: &Database, format: Option<&str>) -> Result<()> {
    match format {
        Some("protocol") => {
            println!("{MEMORY_PROTOCOL}");
            return Ok(());
        }
        Some("aaak") => {
            let top = db.top_drawers(5)?;
            let text = if top.is_empty() {
                "mempal wake-up: no recent drawers".into()
            } else {
                top.iter()
                    .map(effective_wake_up_text)
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            let meta = AaakMeta {
                wing: top.first().map_or("mempal", |d| d.wing.as_str()).into(),
                room: top
                    .first()
                    .and_then(|d| d.room.as_deref())
                    .unwrap_or("default")
                    .into(),
                date: current_timestamp(),
                source: "wake-up".into(),
            };
            println!("{}", AaakCodec::default().encode(&text, &meta).document);
            return Ok(());
        }
        Some(other) => bail!("unsupported wake-up format: {other}"),
        None => {}
    }
    let (drawers, tax, top) = (db.drawer_count()?, db.taxonomy_count()?, db.top_drawers(5)?);
    let tokens: usize = top
        .iter()
        .map(|d| effective_wake_up_text(d).split_whitespace().count())
        .sum();
    let id_txt = env::var_os("HOME")
        .and_then(|h| fs::read_to_string(PathBuf::from(h).join(".mempal/identity.txt")).ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let ident = if id_txt.is_empty() {
        DEFAULT_IDENTITY_HINT
    } else {
        &id_txt
    };
    println!(
        "## L0 — Identity\n{ident}\n\ndrawer_count: {drawers}\ntaxonomy_entries: {tax}\n\n## L1 — Recent Context"
    );
    if top.is_empty() {
        println!("no recent drawers");
    }
    for d in &top {
        println!("- {}/{} {}", d.wing, render_room(d.room.as_deref()), d.id);
        if let Some(src) = d.source_file.as_deref() {
            println!("  source: {src}");
        }
        println!("  {}", truncate_for_summary(effective_wake_up_text(d), 120));
    }
    println!("\nestimated_tokens: {tokens}\n\n## Memory Protocol\n{MEMORY_PROTOCOL}");
    Ok(())
}

async fn reindex_command(db: &Database, config: &Config, a: ReindexArgs) -> Result<()> {
    if a.stale && a.force {
        bail!("--stale and --force are mutually exclusive");
    }
    let opts = ReindexOptions {
        mode: if a.force {
            ReindexMode::Force
        } else {
            ReindexMode::Stale
        },
        dry_run: a.dry_run,
    };
    let r = if a.dry_run {
        reindex_sources(db, &NoopEmbedder, opts).await?
    } else {
        let emb = build_embedder(config).await?;
        println!("embedder: {} ({}d)", emb.name(), emb.dimensions());
        reindex_sources(db, &*emb, opts).await?
    };
    if a.dry_run {
        println!(
            "would reprocess {} drawers from {} sources",
            r.candidate_drawers, r.candidate_sources
        );
        if r.skipped_missing_drawers > 0 {
            println!(
                "would skip {} drawers from {} missing sources",
                r.skipped_missing_drawers, r.skipped_missing_sources
            );
        }
        if r.skipped_protected_drawers > 0 {
            println!(
                "would skip {} drawers from {} governance-protected sources ({} knowledge references)",
                r.skipped_protected_drawers, r.skipped_protected_sources, r.protecting_references
            );
        }
    } else {
        println!(
            "reindex complete: processed {} sources, {} drawers selected, {} chunks written, skipped {} existing chunks, skipped {} missing-source drawers, skipped {} governance-protected drawers from {} sources ({} knowledge references)",
            r.processed_sources,
            r.candidate_drawers,
            r.reingested_chunks,
            r.skipped_existing_chunks,
            r.skipped_missing_drawers,
            r.skipped_protected_drawers,
            r.skipped_protected_sources,
            r.protecting_references
        );
    }
    Ok(())
}

// --- Knowledge & Knowledge Cards ---

fn print_gate_tail(ev: &GateEvidenceCounts, q: &GateRequirements) {
    println!(
        "evidence_counts supporting={} verification={} teaching={} counterexample={}\n\
         requirements supporting>={} verification>={} teaching>={} reviewer_required={} counterexamples_block={}",
        ev.supporting,
        ev.verification,
        ev.teaching,
        ev.counterexample,
        q.min_supporting_refs,
        q.min_verification_refs,
        q.min_teaching_refs,
        q.reviewer_required,
        q.counterexamples_block
    );
}

fn print_backfill_candidates(candidates: &[KnowledgeCardBackfillCandidate]) {
    if candidates.is_empty() {
        println!("no knowledge drawers");
    }
    for c in candidates {
        println!(
            "{} -> {} status={:?}",
            c.source_drawer_id, c.prospective_card_id, c.status
        );
        if !c.reasons.is_empty() {
            println!("  reasons: {}", c.reasons.join("; "));
        }
        if let Some(s) = c.statement.as_deref() {
            println!("  statement: {s}");
        }
    }
}

fn print_cards_plain(cards: &[KnowledgeCard]) {
    if cards.is_empty() {
        println!("no knowledge cards");
    }
    for c in cards {
        println!(
            "{} tier={} status={} domain={} field={} anchor={} {}\nstatement: {}",
            c.id, c.tier, c.status, c.domain, c.field, c.anchor_kind, c.anchor_id, c.statement
        );
    }
}

async fn knowledge_command(db: &Database, config: &Config, cmd: KnowledgeCommands) -> Result<()> {
    match cmd {
        KnowledgeCommands::Distill(a) => {
            let req = DistillRequest {
                statement: a.statement,
                content: a.content,
                tier: a.tier,
                supporting_refs: a.supporting_refs,
                wing: a.wing,
                room: a.room,
                domain: a.domain,
                field: a.field,
                cwd: a.cwd,
                scope_constraints: a.scope_constraints,
                counterexample_refs: a.counterexample_refs,
                teaching_refs: a.teaching_refs,
                trigger_hints: a.hints.into_hints(),
                importance: a.importance,
                dry_run: a.dry_run,
            };
            let o = match prepare_distill(db, req)? {
                DistillPlan::Done(o) => o,
                DistillPlan::Create(p) => {
                    let v = build_embedder(config)
                        .await?
                        .embed(&[&p.content])
                        .await?
                        .into_iter()
                        .next()
                        .context("embedder returned no vector")?;
                    commit_distill(db, *p, &v)?
                }
            };
            if o.dry_run {
                println!("dry_run=true drawer_id={}", o.drawer_id);
            } else {
                println!("drawer_id={} created={}", o.drawer_id, o.created);
            }
            Ok(())
        }
        KnowledgeCommands::Promote(a) => {
            let id = a.drawer_id.clone();
            let req = PromoteRequest {
                drawer_id: a.drawer_id,
                status: a.status,
                verification_refs: a.verification_refs,
                reason: a.reason,
                reviewer: a.reviewer,
                allow_counterexamples: false,
                enforce_gate: false,
            };
            let o = promote_knowledge(db, req)?;
            println!("promoted {id}: {} -> {}", o.old_status, o.new_status);
            Ok(())
        }
        KnowledgeCommands::Demote(a) => {
            let id = a.drawer_id.clone();
            let req = DemoteRequest {
                drawer_id: a.drawer_id,
                status: a.status,
                evidence_refs: a.evidence_refs,
                reason: a.reason,
                reason_type: a.reason_type,
            };
            let o = demote_knowledge(db, req)?;
            println!("demoted {id}: {} -> {}", o.old_status, o.new_status);
            Ok(())
        }
        KnowledgeCommands::Gate(a) => {
            let r = evaluate_gate_by_id(
                db,
                &a.drawer_id,
                a.target_status.as_deref(),
                a.reviewer.as_deref(),
                a.allow_counterexamples,
            )?;
            emit_kv_then(
                &r,
                &a.format,
                "gate",
                "drawer_id tier status target_status allowed",
                |r, jv| {
                    print_gate_tail(&r.evidence_counts, &r.requirements);
                    print_kv(jv, "reason@reasons");
                },
            )
        }
        KnowledgeCommands::Policy(FmtArg { format }) => {
            emit(&promotion_policy(), &format, "policy", |policy| {
                for e in policy {
                    let q = &e.requirements;
                    println!(
                        "{} -> {} supporting>={} verification>={} teaching>={} reviewer_required={} counterexamples_block={}",
                        e.tier,
                        e.target_status,
                        q.min_supporting_refs,
                        q.min_verification_refs,
                        q.min_teaching_refs,
                        q.reviewer_required,
                        q.counterexamples_block
                    );
                }
            })
        }
        KnowledgeCommands::PublishAnchor(a) => {
            let id = a.drawer_id.clone();
            let req = PublishAnchorRequest {
                drawer_id: a.drawer_id,
                to: a.to,
                target_anchor_id: a.target_anchor_id,
                cwd: a.cwd,
                reason: a.reason,
                reviewer: a.reviewer,
            };
            let o = publish_anchor(db, req)?;
            println!(
                "published {id}: {}:{} -> {}:{}",
                o.old_anchor_kind, o.old_anchor_id, o.new_anchor_kind, o.new_anchor_id
            );
            Ok(())
        }
    }
}

async fn knowledge_card_command(
    db: &Database,
    config: &Config,
    cmd: KnowledgeCardCommands,
) -> Result<()> {
    match cmd {
        KnowledgeCardCommands::Create(a) => {
            let tier: KnowledgeTier = parse_enum("knowledge tier", &a.tier)?;
            let status: KnowledgeStatus = parse_enum("knowledge status", &a.status)?;
            let domain: MemoryDomain = parse_enum("domain", &a.domain)?;
            let anchor_kind: AnchorKind = parse_enum("anchor kind", &a.anchor_kind)?;
            let id = a.id.unwrap_or_else(|| {
                let p = [
                    &a.statement,
                    &a.content,
                    tier.as_str(),
                    status.as_str(),
                    domain.as_str(),
                    &a.field,
                    anchor_kind.as_str(),
                    &a.anchor_id,
                ];
                stable_cli_id("card", &p)
            });
            let now = current_timestamp();
            let card = KnowledgeCard {
                id: id.clone(),
                statement: a.statement,
                content: a.content,
                tier,
                status,
                domain,
                field: a.field,
                anchor_kind,
                anchor_id: a.anchor_id,
                parent_anchor_id: a.parent_anchor_id,
                scope_constraints: a.scope_constraints,
                trigger_hints: a.hints.into_hints(),
                created_at: now.clone(),
                updated_at: now,
            };
            db.insert_knowledge_card(&card)?;
            emit_card(&card, &a.format, |_| println!("card_id={id} created=true"))
        }
        KnowledgeCardCommands::Get(a) => {
            let card = db
                .get_knowledge_card(&a.card_id)?
                .with_context(|| format!("knowledge card not found: {}", a.card_id))?;
            emit_card(&card, &a.format, |c| {
                print_cards_plain(std::slice::from_ref(c))
            })
        }
        KnowledgeCardCommands::List(f) => {
            let (filter, format) = f.into_filter()?;
            emit_card(&db.list_knowledge_cards(&filter)?, &format, |cs| {
                print_cards_plain(cs)
            })
        }
        KnowledgeCardCommands::Retrieve(a) => {
            if a.top_k == 0 {
                bail!("--top-k must be greater than 0");
            }
            let req = KnowledgeCardRetrievalRequest {
                query: a.query,
                domain: parse_enum("domain", &a.domain)?,
                field: a.field,
                cwd: a.cwd.map_or_else(env::current_dir, Ok)?,
                top_k: a.top_k,
                evidence_top_k: a.evidence_top_k,
            };
            let rs = retrieve_knowledge_cards(db, &*build_embedder(config).await?, req).await?;
            emit(&rs, &a.format, "knowledge-card retrieve", |rs| {
                if rs.is_empty() {
                    println!("no retrieved knowledge cards");
                }
                for r in rs {
                    let c = &r.card;
                    println!(
                        "{} score={:.6} tier={} status={} domain={} field={}\nstatement: {}",
                        c.id, r.score, c.tier, c.status, c.domain, c.field, c.statement
                    );
                    for ev in &r.evidence_citations {
                        println!(
                            "evidence: {} role={} source={} score={:.6}",
                            ev.evidence_drawer_id, ev.role, ev.source_file, ev.score
                        );
                    }
                }
            })
        }
        KnowledgeCardCommands::Link(a) => {
            let role: KnowledgeEvidenceRole = parse_enum("knowledge evidence role", &a.role)?;
            let id = a.id.unwrap_or_else(|| {
                stable_cli_id(
                    "link",
                    &[
                        &a.card_id,
                        &a.evidence_drawer_id,
                        role.as_str(),
                        a.note.as_deref().unwrap_or(""),
                    ],
                )
            });
            let link = KnowledgeEvidenceLink {
                id: id.clone(),
                card_id: a.card_id,
                evidence_drawer_id: a.evidence_drawer_id,
                role,
                note: a.note,
                created_at: current_timestamp(),
            };
            db.insert_knowledge_evidence_link(&link)?;
            println!("link_id={id} created=true");
            Ok(())
        }
        KnowledgeCardCommands::Event(a) => {
            let event_type: KnowledgeEventType = parse_enum("knowledge event type", &a.event_type)?;
            let created_at = current_timestamp();
            let id = a.id.unwrap_or_else(|| {
                stable_cli_id(
                    "event",
                    &[&a.card_id, event_type.as_str(), &a.reason, &created_at],
                )
            });
            let ev = KnowledgeCardEvent {
                id: id.clone(),
                card_id: a.card_id,
                event_type,
                from_status: parse_opt("knowledge status", a.from_status.as_deref())?,
                to_status: parse_opt("knowledge status", a.to_status.as_deref())?,
                reason: a.reason,
                actor: a.actor,
                metadata: parse_meta_json(a.metadata_json.as_deref())?,
                created_at,
            };
            db.append_knowledge_event(&ev)?;
            println!("event_id={id} created=true");
            Ok(())
        }
        KnowledgeCardCommands::Events(a) => {
            emit_card(&db.knowledge_events(&a.card_id)?, &a.format, |es| {
                if es.is_empty() {
                    println!("no knowledge card events");
                }
                for e in es {
                    println!(
                        "{} card_id={} type={} reason={}",
                        e.id, e.card_id, e.event_type, e.reason
                    );
                }
            })
        }
        KnowledgeCardCommands::Gate(a) => {
            let r = evaluate_card_gate_by_id(
                db,
                &a.card_id,
                a.target_status.as_deref(),
                a.reviewer.as_deref(),
                a.allow_counterexamples,
            )?;
            emit_kv_then(
                &r,
                &a.format,
                "knowledge-card gate",
                "card_id tier status target_status allowed",
                |r, _| {
                    print_gate_tail(&r.evidence_counts, &r.requirements);
                    if !r.reasons.is_empty() {
                        println!("reasons={}", r.reasons.join("; "));
                    }
                },
            )
        }
        KnowledgeCardCommands::Promote(a) => {
            let req = PromoteCardRequest {
                card_id: a.card_id,
                status: a.status,
                verification_refs: a.verification_refs,
                reason: a.reason,
                reviewer: a.reviewer,
                allow_counterexamples: a.allow_counterexamples,
                enforce_gate: a.enforce_gate,
            };
            emit_kv(
                &promote_card(db, req)?,
                &a.format,
                "knowledge-card promote",
                "^card_id|old_status|new_status|verification_refs,verification_refs",
            )
        }
        KnowledgeCardCommands::Demote(a) => {
            let req = DemoteCardRequest {
                card_id: a.card_id,
                status: a.status,
                evidence_refs: a.evidence_refs,
                reason: a.reason,
                reason_type: a.reason_type,
            };
            emit_kv(
                &demote_card(db, req)?,
                &a.format,
                "knowledge-card demote",
                "^card_id|old_status|new_status|counterexample_refs,counterexample_refs",
            )
        }
        KnowledgeCardCommands::BackfillPlan(f) => {
            let (filter, format) = f.into_filter()?;
            emit_kv_then(
                &build_backfill_report(db, &filter)?,
                &format,
                "knowledge-card backfill-plan",
                "^ready:ready_count|skipped:skipped_count|already_exists:already_exists_count",
                |r, _| print_backfill_candidates(&r.candidates),
            )
        }
        KnowledgeCardCommands::BackfillApply(a) => {
            let (filter, format) = a.filter.into_filter()?;
            let r = apply_backfill(
                db,
                &filter,
                KnowledgeCardBackfillApplyOptions { execute: a.execute },
            )?;
            emit_kv_then(
                &r,
                &format,
                "knowledge-card backfill-apply",
                "^dry_run|ready:ready_count|skipped:skipped_count|already_exists:already_exists_count|created_count|linked_count|event_count|link_errors#link_errors",
                |r, jv| {
                    print_backfill_candidates(&r.candidates);
                    print_kv(
                        jv,
                        "link_errors[^!link_error|card_id|evidence_drawer_id|role|error]",
                    );
                },
            )
        }
    }
}

// --- Phase 3 ---

#[derive(Debug, Default, Serialize)]
struct RuntimeAdoptionStats {
    total: usize,
    used: usize,
    accepted: usize,
    rejected: usize,
    misses: usize,
    rollbacks: usize,
    contradictions: usize,
    neutral: usize,
}

impl RuntimeAdoptionStats {
    fn from_events(events: &[RuntimeAdoptionEvent]) -> Self {
        let mut s = Self {
            total: events.len(),
            ..Self::default()
        };
        for e in events {
            match e.signal {
                RuntimeAdoptionSignal::Used => s.used += 1,
                RuntimeAdoptionSignal::Accepted => s.accepted += 1,
                RuntimeAdoptionSignal::Rejected => s.rejected += 1,
                RuntimeAdoptionSignal::Miss => s.misses += 1,
                RuntimeAdoptionSignal::Rollback => s.rollbacks += 1,
                RuntimeAdoptionSignal::Contradiction => s.contradictions += 1,
                RuntimeAdoptionSignal::Neutral => s.neutral += 1,
            }
        }
        s
    }
}

fn expect_cand(got: &str, want: &str, kind: &str) -> Result<()> {
    if got != want {
        bail!("unsupported phase3 {kind} candidate: {got}");
    }
    Ok(())
}

fn list_adoption(
    db: &Database,
    track: Option<RuntimeAdoptionTrack>,
    feature: Option<String>,
    limit: usize,
) -> Result<Vec<RuntimeAdoptionEvent>> {
    Ok(db.list_runtime_adoption_events(&RuntimeAdoptionFilter { track, feature }, limit)?)
}

fn card_context_events(db: &Database) -> Result<Vec<RuntimeAdoptionEvent>> {
    list_adoption(
        db,
        Some(RuntimeAdoptionTrack::CardContext),
        Some("include_cards".into()),
        10_000,
    )
}

fn phase3_default_proposal(
    db: &Database,
    cand: &str,
    criteria: Vec<String>,
) -> Result<CardContextDefaultProposalReport> {
    expect_cand(cand, "card-context", "default proposal")?;
    Ok(phase3::card_context_default_proposal(
        &card_context_events(db)?,
        criteria,
    ))
}

fn adoption_event_from_input(
    input: RuntimeAdoptionRecordPlanInput,
    track: RuntimeAdoptionTrack,
    signal: RuntimeAdoptionSignal,
) -> RuntimeAdoptionEvent {
    let created_at = current_timestamp();
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or_else(|_| "0".into(), |d| d.as_nanos().to_string());
    let id = input.id.unwrap_or_else(|| {
        stable_cli_id(
            "adoption",
            &[
                track.as_str(),
                signal.as_str(),
                &input.feature,
                input.query.as_deref().unwrap_or(""),
                input.context_hash.as_deref().unwrap_or(""),
                input.card_id.as_deref().unwrap_or(""),
                input.evaluator_id.as_deref().unwrap_or(""),
                input.research_report_id.as_deref().unwrap_or(""),
                &created_at,
                &nonce,
            ],
        )
    });
    RuntimeAdoptionEvent {
        id,
        track,
        signal,
        feature: input.feature,
        query: input.query,
        context_hash: input.context_hash,
        card_id: input.card_id,
        evaluator_id: input.evaluator_id,
        research_report_id: input.research_report_id,
        note: input.note,
        metadata: input.metadata,
        created_at,
    }
}

fn write_checked_adoption(
    db: &Database,
    input: RuntimeAdoptionRecordPlanInput,
    track: RuntimeAdoptionTrack,
    signal: RuntimeAdoptionSignal,
    quality: RuntimeAdoptionRecordQualityReport,
    allow_warnings: bool,
) -> Result<RuntimeAdoptionCheckedRecordReport> {
    let event = phase3::should_write_checked_record(&quality, allow_warnings)
        .then(|| {
            let ev = adoption_event_from_input(input, track, signal);
            db.insert_runtime_adoption_event(&ev).map(|()| ev)
        })
        .transpose()?;
    Ok(RuntimeAdoptionCheckedRecordReport {
        writes: event.is_some(),
        blocked: event.is_none(),
        record_quality: quality,
        event,
    })
}

fn run_adoption_capture(
    db: &Database,
    base: AdoptionCapBaseArgs,
    outcome: String,
) -> Result<(RuntimeAdoptionCaptureReport, String)> {
    let format = base.meta.format;
    let cap_in = RuntimeAdoptionCaptureInput {
        id: base.meta.id,
        surface: base.surface.clone(),
        outcome: outcome.clone(),
        query: base.meta.query,
        context_hash: base.meta.context_hash,
        card_id: base.meta.card_id,
        evaluator_id: base.meta.evaluator_id,
        research_report_id: base.meta.research_report_id,
        note: base.meta.note,
        metadata: parse_meta_json(base.meta.metadata_json.as_deref())?,
    };
    let rec_in =
        phase3::capture_runtime_adoption_record_input(cap_in).map_err(anyhow::Error::msg)?;
    let mut rep = phase3::prepare_runtime_adoption_capture(
        base.surface,
        outcome,
        base.execute,
        rec_in.clone(),
    );
    if base.execute {
        let track = parse_enum("runtime adoption track", &rec_in.track)?;
        let signal = parse_enum("runtime adoption signal", &rec_in.signal)?;
        let checked = write_checked_adoption(
            db,
            rec_in,
            track,
            signal,
            rep.record_quality.clone(),
            base.allow_warnings,
        )?;
        rep.writes = checked.writes;
        rep.record_checked = Some(checked);
    }
    Ok((rep, format))
}

async fn phase3_command(db: &Database, config: &Config, cmd: Phase3Commands) -> Result<()> {
    match cmd {
        Phase3Commands::Adoption { command } => phase3_adoption_command(db, command),
        Phase3Commands::Evaluator {
            command: Phase3EvaluatorCommands::Advise(a),
        } => {
            let r = phase3::evaluator_advice(EvaluatorAdviceInput {
                evaluator_id: a.evaluator_id.unwrap_or_default(),
                subject_kind: a.subject_kind,
                subject_id: a.subject_id,
                proposed_action: a.proposed_action,
                evidence_refs: a.evidence_refs,
                counterexample_refs: a.counterexample_refs,
                risk_notes: a.risk_notes,
                note: a.note,
            })
            .map_err(anyhow::Error::msg)?;
            emit_kv(
                &r,
                &a.format,
                "phase3 evaluator",
                "writes evaluator_id subject_kind subject_id proposed_action recommendation \
                 lifecycle_authority deterministic_gate_required requires_human_review reason@reasons",
            )
        }
        Phase3Commands::DefaultProposal(a) => emit_kv(
            &phase3_default_proposal(db, &a.candidate, a.rollback_criteria)?,
            &a.format,
            "phase3 default proposal",
            "writes candidate proposal_ready decision readiness_ready:readiness.ready \
             rollback_criterion@rollback_criteria reason@reasons",
        ),
        Phase3Commands::DefaultControl(a) => {
            if a.enable == a.disable {
                bail!("exactly one of --enable or --disable is required");
            }
            expect_cand(&a.candidate, "card-context", "default-control")?;
            let mut cfg = Config::load()?;
            let (requested, proposal, ready, reason) = if a.disable {
                cfg.context.include_cards_default = false;
                cfg.save_default()?;
                ("disable", None, true, "card context default disabled")
            } else {
                let p = phase3_default_proposal(db, &a.candidate, a.rollback_criteria)?;
                let ok = p.proposal_ready;
                if ok {
                    cfg.context.include_cards_default = true;
                    cfg.save_default()?;
                }
                let msg = if ok {
                    "card context default enabled"
                } else {
                    "default-on proposal is not ready"
                };
                ("enable", Some(p), ok, msg)
            };
            let rep = json!({
                "writes": ready, "candidate": a.candidate, "requested": requested, "applied": ready,
                "include_cards_default": cfg.context.include_cards_default, "proposal": proposal, "reasons": [reason],
            });
            emit_kv(
                &rep,
                &a.format,
                "phase3 default control",
                "writes candidate requested applied include_cards_default reason@reasons",
            )
        }
        Phase3Commands::RollbackControl(a) => {
            expect_cand(&a.candidate, "card-context", "rollback-control")?;
            let mut cfg = Config::load()?;
            let r = phase3::card_context_rollback_control(
                &card_context_events(db)?,
                cfg.context.include_cards_default,
                a.execute,
            );
            if r.applied {
                cfg.context.include_cards_default = false;
                cfg.save_default()?;
            }
            emit_kv(
                &r,
                &a.format,
                "phase3 rollback-control",
                "writes candidate execute rollback_required applied include_cards_default_before \
                 include_cards_default_after rollback_events:review.stats.rollbacks reason@reasons",
            )
        }
        Phase3Commands::Gate(CandFmtArgs { candidate, format }) => {
            let (track, ok_fn): (RuntimeAdoptionTrack, fn(&RuntimeAdoptionStats) -> bool) =
                match candidate.as_str() {
                    "card-context-default" => (RuntimeAdoptionTrack::CardContext, |s| {
                        s.accepted >= 3 && s.rollbacks == 0 && s.rejected <= s.accepted
                    }),
                    "card-embeddings" => (RuntimeAdoptionTrack::CardEmbedding, |s| {
                        s.misses >= 3 && s.rollbacks == 0
                    }),
                    "evaluator-api" => (RuntimeAdoptionTrack::Evaluator, |s| {
                        s.accepted >= 3 && s.rollbacks == 0 && s.contradictions == 0
                    }),
                    "research-adapter" => (RuntimeAdoptionTrack::ResearchAdapter, |s| {
                        s.accepted >= 1 && s.contradictions == 0 && s.rollbacks == 0
                    }),
                    other => bail!("unsupported phase3 candidate: {other}"),
                };
            let stats = RuntimeAdoptionStats::from_events(&list_adoption(
                db,
                Some(track.clone()),
                None,
                10_000,
            )?);
            let ready = ok_fn(&stats);
            let mut reasons = vec![if ready {
                "minimum evidence threshold satisfied"
            } else {
                "minimum evidence threshold not satisfied"
            }];
            if stats.rollbacks > 0 {
                reasons.push("rollback signals block default or authority changes");
            }
            if stats.contradictions > 0 {
                reasons.push("contradiction signals require review before implementation");
            }
            let rep = json!({ "candidate": candidate, "ready": ready, "required_track": track.as_str(), "stats": stats, "reasons": reasons });
            emit_kv(
                &rep,
                &format,
                "phase3 gate",
                "candidate ready required_track accepted:stats.accepted misses:stats.misses rollbacks:stats.rollbacks reason@reasons",
            )
        }
        Phase3Commands::Readiness(CandFmtArgs { candidate, format }) => {
            expect_cand(&candidate, "card-context-default", "readiness")?;
            emit_kv(
                &phase3::card_context_default_readiness(&card_context_events(db)?),
                &format,
                "phase3 readiness",
                "writes candidate ready decision required_track required_feature \
                 accepted:review.stats.accepted rejected:review.stats.rejected \
                 misses:review.stats.misses rollbacks:review.stats.rollbacks \
                 contradictions:review.stats.contradictions reason@reasons",
            )
        }
        Phase3Commands::ResearchValidatePlan(a) => {
            let p = build_research_ingest_plan(&a.path)?;
            let rep = json!({
                "valid": p.valid, "report_id": p.report_id, "title": p.title,
                "source_count": p.source_count, "finding_count": p.finding_count,
                "candidate_insight_count": p.candidate_insight_count, "errors": p.errors,
            });
            emit_kv(
                &rep,
                &a.format,
                "research adapter plan",
                "valid report_id title source_count finding_count candidate_insight_count error@errors",
            )
        }
        Phase3Commands::ResearchIngestPlan(a) => {
            research_ingest_plan_command(db, config, &a.path, a.execute, &a.format).await
        }
    }
}

fn phase3_adoption_command(db: &Database, cmd: Phase3AdoptionCommands) -> Result<()> {
    match cmd {
        Phase3AdoptionCommands::Guidance(FmtArg { format }) => emit_adopt_kv(
            &phase3::runtime_adoption_guidance(),
            &format,
            "version recording_rule required_fields,required_fields optional_fields,optional_fields \
             signals[^signal|when] tracks[^track|when|feature_examples,feature_examples]",
        ),
        Phase3AdoptionCommands::InstrumentationPolicy(FmtArg { format }) => emit_adopt_kv(
            &phase3::runtime_adoption_instrumentation_policy(),
            &format,
            "version writes default_mode \
             allowed_modes[^allowed_mode:mode|requires_execute|requires_checked_capture] \
             forbidden_mode@forbidden_modes requirement@requirements rollback_requirement@rollback_requirements",
        ),
        Phase3AdoptionCommands::PrepareRecord(a) => {
            let (_, _, input, format) = a.into_plan_input()?;
            emit_adopt_kv(
                &phase3::prepare_runtime_adoption_record(input),
                &format,
                "writes record_command;record_command action?record_payload.action",
            )
        }
        Phase3AdoptionCommands::Capture(a) => {
            let (rep, format) = run_adoption_capture(db, a.base, a.outcome)?;
            emit_adopt_kv(
                &rep,
                &format,
                "writes execute surface outcome quality:record_quality.quality \
                 blocked?record_checked.blocked event_id?record_checked.event.id \
                 error@record_quality.errors warning@record_quality.warnings",
            )
        }
        Phase3AdoptionCommands::Wrap(a) => {
            let (prog, argv) = a
                .command
                .split_first()
                .ok_or_else(|| anyhow::anyhow!("child command is required after `--`"))?;
            let out = ProcessCommand::new(prog)
                .args(argv)
                .output()
                .with_context(|| format!("failed to execute child command `{prog}`"))?;
            let code = out.status.code().unwrap_or(1);
            let outcome: String = match a.outcome.as_str() {
                "auto" => if code == 0 { "accepted" } else { "rejected" }.into(),
                other => other.into(),
            };
            let (surface, execute) = (a.base.surface.clone(), a.base.execute);
            let (capture, format) = run_adoption_capture(db, a.base, outcome.clone())?;
            let rep = json!({
                "writes": capture.writes, "execute": execute, "surface": surface, "outcome": outcome,
                "child_exit_code": code,
                "child_stdout": String::from_utf8_lossy(&out.stdout),
                "child_stderr": String::from_utf8_lossy(&out.stderr),
                "capture": capture,
            });
            emit_adopt_kv(
                &rep,
                &format,
                "writes execute surface outcome child_exit_code child_stdout?!child_stdout \
                 child_stderr?!child_stderr quality:capture.record_quality.quality \
                 blocked?capture.record_checked.blocked event_id?capture.record_checked.event.id \
                 error@capture.record_quality.errors warning@capture.record_quality.warnings",
            )?;
            if code != 0 {
                std::process::exit(code);
            }
            Ok(())
        }
        Phase3AdoptionCommands::CheckRecord(a) => {
            let (_, _, input, format) = a.into_plan_input()?;
            emit_adopt_kv(
                &phase3::check_runtime_adoption_record(&input),
                &format,
                "writes valid quality error@errors warning@warnings",
            )
        }
        Phase3AdoptionCommands::RecordChecked(a) => {
            let (track, signal, input, format) = a.rec.into_plan_input()?;
            let quality = phase3::check_runtime_adoption_record(&input);
            let rep = write_checked_adoption(db, input, track, signal, quality, a.allow_warnings)?;
            emit_adopt_kv(
                &rep,
                &format,
                "writes blocked quality:record_quality.quality event_id?event.id error@record_quality.errors warning@record_quality.warnings",
            )
        }
        Phase3AdoptionCommands::Review(a) => {
            let track: Option<RuntimeAdoptionTrack> =
                parse_opt("runtime adoption track", a.filter.track.as_deref())?;
            let signal: Option<RuntimeAdoptionSignal> =
                parse_opt("runtime adoption signal", a.signal.as_deref())?;
            let evs = list_adoption(db, track.clone(), a.filter.feature.clone(), a.limit)?;
            let filters = RuntimeAdoptionReviewFilters {
                track: track.as_ref().map(|t| t.as_str().into()),
                feature: a.filter.feature,
                signal: signal.as_ref().map(|s| s.as_str().into()),
                limit: a.limit,
            };
            emit_adopt_kv(
                &phase3::review_runtime_adoption_events(&evs, filters),
                &a.filter.format,
                "writes total conclusion reason@reasons \
                 features[^feature|total:stats.total|accepted:stats.accepted|rejected:stats.rejected|misses:stats.misses|rollbacks:stats.rollbacks]",
            )
        }
        Phase3AdoptionCommands::Record(a) => {
            let (track, signal, input, format) = a.into_plan_input()?;
            let ev = adoption_event_from_input(input, track, signal);
            let id = ev.id.clone();
            db.insert_runtime_adoption_event(&ev)?;
            emit_adopt(&ev, &format, |_| println!("event_id={id} created=true"))
        }
        Phase3AdoptionCommands::List(a) => {
            let track = parse_opt("runtime adoption track", a.filter.track.as_deref())?;
            emit_adopt(
                &list_adoption(db, track, a.filter.feature, a.limit)?,
                &a.filter.format,
                |es| {
                    if es.is_empty() {
                        println!("no runtime adoption events");
                    }
                    for e in es {
                        println!(
                            "{} track={} signal={} feature={} at={}",
                            e.id, e.track, e.signal, e.feature, e.created_at
                        );
                        if let Some(n) = e.note.as_deref() {
                            println!("  note: {n}");
                        }
                    }
                },
            )
        }
        Phase3AdoptionCommands::Stats(f) => {
            let track = parse_opt("runtime adoption track", f.track.as_deref())?;
            let stats =
                RuntimeAdoptionStats::from_events(&list_adoption(db, track, f.feature, 10_000)?);
            emit_adopt_kv(
                &stats,
                &f.format,
                "total used accepted rejected misses rollbacks contradictions neutral",
            )
        }
        Phase3AdoptionCommands::Analytics(FmtArg { format }) => {
            let rep = build_runtime_adoption_analytics(&list_adoption(db, None, None, 10_000)?);
            emit(&rep, &format, "phase3 adoption analytics", |r| {
                println!("adoption analytics");
                if let Ok(jv) = serde_json::to_value(r) {
                    print_kv(&jv, "writes total_events");
                    if r.groups.is_empty() {
                        println!("groups=none");
                    } else {
                        print_kv(
                            &jv,
                            "groups[^track|feature|total|used|accepted|rejected|misses|rollbacks|contradictions|neutral|recommendation]",
                        );
                    }
                }
            })
        }
    }
}

fn build_research_ingest_plan(path: &Path) -> Result<phase3::ResearchIngestPlanReport> {
    let raw = fs::read_to_string(path)
        .with_context(|| format!("failed to read research report {}", path.display()))?;
    let val: Value = serde_json::from_str(&raw)
        .with_context(|| format!("failed to parse research report {}", path.display()))?;
    Ok(phase3::build_research_ingest_plan_from_value(&val))
}

async fn research_ingest_plan_command(
    db: &Database,
    config: &Config,
    path: &Path,
    execute: bool,
    format: &str,
) -> Result<()> {
    let mut rep = build_research_ingest_plan(path)?;
    if rep.valid && execute {
        for p in &mut rep.evidence_drawers {
            p.skipped = db.get_drawer(&p.drawer_id).ok().flatten().is_some();
        }
        let pending: Vec<_> = rep
            .evidence_drawers
            .iter()
            .enumerate()
            .filter(|(_, p)| !p.skipped)
            .map(|(i, p)| (i, p.drawer_id.clone(), p.content.clone()))
            .collect();
        if !pending.is_empty() {
            let emb = build_embedder(config).await?;
            let refs: Vec<&str> = pending.iter().map(|(_, _, c)| c.as_str()).collect();
            let vecs = emb.embed(&refs).await?;
            for ((idx, id, content), vec) in pending.into_iter().zip(vecs) {
                let base = Drawer::new_bootstrap_evidence(BootstrapEvidenceArgs {
                    id: id.clone(),
                    content,
                    wing: "mempal".into(),
                    room: Some("research".into()),
                    source_file: Some(rep.evidence_drawers[idx].source_file.clone()),
                    source_type: SourceType::Project,
                    added_at: current_timestamp(),
                    chunk_index: Some(idx as i64),
                    importance: 3,
                });
                let drawer = Drawer {
                    normalize_version: CURRENT_NORMALIZE_VERSION,
                    field: "research".into(),
                    anchor_id: anchor::LEGACY_REPO_ANCHOR_ID.into(),
                    statement: Some(format!("Research finding from {} #{idx}", rep.report_id)),
                    ..base
                };
                db.insert_drawer(&drawer)?;
                db.insert_vector(&id, &vec)?;
                rep.evidence_drawers[idx].created = true;
            }
        }
        rep.created_count = rep.evidence_drawers.iter().filter(|p| p.created).count();
        rep.skipped_count = rep.evidence_drawers.iter().filter(|p| p.skipped).count();
        rep.writes = rep.created_count > 0;
    }
    emit_kv(
        &rep,
        format,
        "phase3 research ingest",
        "valid writes report_id title planned_evidence_count created_count skipped_count \
         candidate_insight_count error@errors evidence_drawers[^drawer:drawer_id|finding_index|created|skipped]",
    )
}

// --- Delete, Purge, KG, Tunnels, Taxonomy, FactCheck, Status, Serve ---

fn delete_command(db: &Database, drawer_id: &str) -> Result<()> {
    let d = db
        .get_drawer(drawer_id)?
        .ok_or_else(|| anyhow::anyhow!("drawer not found: {drawer_id}"))?;
    db.soft_delete_drawer(drawer_id)?;
    append_audit_json(
        db,
        &json!({ "timestamp": current_timestamp(), "command": "delete", "details": { "drawer_id": drawer_id } }),
    )?;
    println!(
        "soft-deleted {drawer_id}\n  wing={} room={} source={}\n  content: {}\n  (use `mempal purge` to permanently remove)",
        d.wing,
        d.room.as_deref().unwrap_or("default"),
        d.source_file.as_deref().unwrap_or("(none)"),
        truncate_for_summary(&d.content, 100),
    );
    Ok(())
}

fn purge_command(db: &Database, before: Option<&str>) -> Result<()> {
    if db.deleted_drawer_count()? == 0 {
        println!("no soft-deleted drawers to purge");
        return Ok(());
    }
    let purged = db.purge_deleted(before)?;
    append_audit_json(
        db,
        &json!({ "timestamp": current_timestamp(), "command": "purge", "details": { "before": before, "purged": purged } }),
    )?;
    println!("permanently removed {purged} drawer(s)");
    Ok(())
}

fn triple_valid_span(t: &Triple) -> String {
    match (&t.valid_from, &t.valid_to) {
        (Some(f), Some(to)) => format!("{f}..{to}"),
        (Some(f), None) => format!("{f}..now"),
        _ => "always".into(),
    }
}

fn kg_command(db: &Database, cmd: KgCommands) -> Result<()> {
    match cmd {
        KgCommands::Add(a) => {
            let id = build_triple_id(&a.subject, &a.predicate, &a.object);
            let t = Triple {
                id: id.clone(),
                subject: a.subject.clone(),
                predicate: a.predicate.clone(),
                object: a.object.clone(),
                valid_from: Some(current_timestamp()),
                valid_to: None,
                confidence: 1.0,
                source_drawer: a.source_drawer,
            };
            db.insert_triple(&t)?;
            println!(
                "added: ({}) --[{}]--> ({})\n  id: {id}",
                a.subject, a.predicate, a.object
            );
        }
        KgCommands::Query(a) => {
            let ts = db.query_triples(
                a.subject.as_deref(),
                a.predicate.as_deref(),
                a.object.as_deref(),
                !a.all,
            )?;
            if ts.is_empty() {
                println!("no triples found");
                return Ok(());
            }
            for t in &ts {
                println!(
                    "({}) --[{}]--> ({})  [{}]  id={}",
                    t.subject,
                    t.predicate,
                    t.object,
                    triple_valid_span(t),
                    t.id
                );
            }
            println!("\n{} triple(s)", ts.len());
        }
        KgCommands::Invalidate {
            triple_id,
            valid_to,
        } => {
            let ok = match valid_to.as_deref().map(str::trim) {
                None => db.invalidate_triple(&triple_id)?,
                Some(ts) => match db.invalidate_triple_at(&triple_id, ts) {
                    Ok(v) => v,
                    Err(DbError::InvalidTimestamp(_)) => {
                        bail!(
                            "invalid --valid-to `{ts}`: expected Unix epoch seconds (unsigned integer, e.g. 1799999999)"
                        );
                    }
                    Err(e) => return Err(e.into()),
                },
            };
            println!(
                "triple {triple_id} {}",
                if ok {
                    "invalidated"
                } else {
                    "not found or already invalidated"
                }
            );
        }
        KgCommands::Timeline { entity } => {
            let ts = db.timeline_for_entity(&entity)?;
            if ts.is_empty() {
                println!("no triples for '{entity}'");
                return Ok(());
            }
            for t in &ts {
                let span = triple_valid_span(t);
                if t.subject == entity {
                    println!(
                        "({}) --[{}]--> ({})  [{span}]",
                        t.subject, t.predicate, t.object
                    );
                } else {
                    println!(
                        "({entity}) <--[{}]-- ({})  [{span}]",
                        t.predicate, t.subject
                    );
                }
            }
            println!("\n{} event(s) for '{entity}'", ts.len());
        }
        KgCommands::Stats => {
            let s = db.triple_stats()?;
            println!(
                "total: {}\nactive: {}\nexpired: {}\nentities: {}",
                s.total, s.active, s.expired, s.entities
            );
            if !s.top_predicates.is_empty() {
                println!("top predicates:");
                for (p, c) in &s.top_predicates {
                    println!("  {p}: {c}");
                }
            }
        }
        KgCommands::List => println!("triple_count: {}", db.triple_count()?),
    }
    Ok(())
}

fn parse_tunnel_endpoint(value: &str) -> Result<TunnelEndpoint> {
    let trimmed = value.trim();
    let (wing, room) = trimmed
        .split_once(':')
        .map_or((trimmed, None), |(w, r)| (w.trim(), Some(r.trim())));
    if wing.is_empty() {
        bail!("tunnel endpoint wing is required");
    }
    Ok(TunnelEndpoint {
        wing: wing.into(),
        room: room.filter(|r| !r.is_empty()).map(str::to_string),
    })
}

fn fmt_explicit_tunnel(t: &ExplicitTunnel) -> String {
    format!(
        "{} <-> {} | {}",
        format_tunnel_endpoint(&t.left),
        format_tunnel_endpoint(&t.right),
        t.label
    )
}

fn tunnels_command(db: &Database, cmd: Option<TunnelCommands>) -> Result<()> {
    match cmd {
        None => {
            let ts = db.find_tunnels()?;
            if ts.is_empty() {
                println!("no tunnels (need rooms shared across multiple wings)");
                return Ok(());
            }
            for (r, ws) in &ts {
                println!("room '{r}' ↔ wings: {}", ws.join(", "));
            }
            println!("\n{} tunnel(s)", ts.len());
        }
        Some(TunnelCommands::Add { left, right, label }) => {
            let t = db.create_tunnel(
                &parse_tunnel_endpoint(&left)?,
                &parse_tunnel_endpoint(&right)?,
                &label,
                Some("mempal-cli"),
            )?;
            println!("created tunnel {}\n{}", t.id, fmt_explicit_tunnel(&t));
        }
        Some(TunnelCommands::List { wing, kind }) => {
            if !matches!(kind.as_str(), "all" | "passive" | "explicit") {
                bail!("unsupported tunnel kind: {kind}");
            }
            let mut n = 0usize;
            if matches!(kind.as_str(), "all" | "passive") {
                for (r, ws) in db.find_tunnels()? {
                    if wing.as_deref().is_none_or(|f| ws.iter().any(|w| w == f)) {
                        println!("passive passive_{r}: room '{r}' ↔ wings: {}", ws.join(", "));
                        n += 1;
                    }
                }
            }
            if matches!(kind.as_str(), "all" | "explicit") {
                for t in db.list_explicit_tunnels(wing.as_deref())? {
                    println!("explicit {}: {}", t.id, fmt_explicit_tunnel(&t));
                    n += 1;
                }
            }
            if n == 0 {
                println!("no tunnels");
            } else {
                println!("\n{n} tunnel(s)");
            }
        }
        Some(TunnelCommands::Delete { tunnel_id }) => {
            if tunnel_id.starts_with("passive_") {
                bail!("cannot delete passive tunnel");
            }
            if !db.delete_explicit_tunnel(&tunnel_id)? {
                bail!("tunnel not found: {tunnel_id}");
            }
            println!("deleted tunnel {tunnel_id}");
        }
        Some(TunnelCommands::Follow { from, hops }) => {
            let rs = db.follow_explicit_tunnels(&parse_tunnel_endpoint(&from)?, hops)?;
            if rs.is_empty() {
                println!("no explicit tunnel neighbors");
                return Ok(());
            }
            for r in &rs {
                println!(
                    "hop {} via {} -> {}",
                    r.hop,
                    r.via_tunnel_id,
                    format_tunnel_endpoint(&r.endpoint)
                );
            }
            println!("\n{} tunnel neighbor(s)", rs.len());
        }
    }
    Ok(())
}

fn taxonomy_command(db: &Database, cmd: TaxonomyCommands) -> Result<()> {
    match cmd {
        TaxonomyCommands::List => {
            let entries = db.taxonomy_entries()?;
            if entries.is_empty() {
                println!("no taxonomy entries");
            }
            for e in entries {
                let kw = if e.keywords.is_empty() {
                    "<none>".into()
                } else {
                    e.keywords.join(", ")
                };
                println!("- {}/{} [{kw}]", e.wing, render_room(Some(&e.room)));
            }
        }
        TaxonomyCommands::Edit {
            wing,
            room,
            keywords,
        } => {
            let kw: Vec<String> = keywords
                .split(',')
                .map(str::trim)
                .filter(|k| !k.is_empty())
                .map(str::to_string)
                .collect();
            let entry = TaxonomyEntry {
                wing: wing.clone(),
                room: room.clone(),
                display_name: Some(room.clone()),
                keywords: kw,
            };
            db.upsert_taxonomy_entry(&entry)?;
            println!(
                "updated {wing}/{} [{}]",
                render_room(Some(&room)),
                entry.keywords.join(", ")
            );
        }
    }
    Ok(())
}

fn fact_check_command(db: &Database, a: FactCheckArgs) -> Result<()> {
    let text = match a.path.as_deref() {
        Some(p) if p.as_os_str() != "-" => {
            fs::read_to_string(p).with_context(|| format!("failed to read {}", p.display()))?
        }
        _ => {
            let mut b = String::new();
            std::io::stdin().read_to_string(&mut b)?;
            b
        }
    };
    let now = mempal::factcheck::resolve_now(a.now.as_deref())?;
    let scope = mempal::factcheck::validate_scope(a.wing.as_deref(), a.room.as_deref())?;
    println!(
        "{}",
        serde_json::to_string_pretty(&mempal::factcheck::check(&text, db, now, scope)?)?
    );
    Ok(())
}

fn status_command(db: &Database) -> Result<()> {
    println!(
        "schema_version: {}\ndrawer_count: {}\ndiary_rollup_days: {}",
        db.schema_version()?,
        db.drawer_count()?,
        db.diary_rollup_days()?
    );
    let del = db.deleted_drawer_count()?;
    if del > 0 {
        println!("deleted_drawers: {del} (use `mempal purge` to remove)");
    }
    println!("taxonomy_entries: {}", db.taxonomy_count()?);
    let tri = db.triple_count()?;
    if tri > 0 {
        println!("triples: {tri}");
    }
    println!("db_size_bytes: {}\nscopes:", db.database_size_bytes()?);
    let counts = db.scope_counts()?;
    if counts.is_empty() {
        println!("- none");
    }
    for (w, r, n) in counts {
        println!("- {w}/{}: {n}", render_room(r.as_deref()));
    }
    Ok(())
}

async fn serve_command(config: &Config, mcp: bool) -> Result<()> {
    #[cfg(feature = "rest")]
    if !mcp {
        return serve_mcp_and_rest_command(config).await;
    }
    let _ = mcp;
    MempalMcpServer::new(expand_home(&config.db_path), config.clone())
        .serve_stdio()
        .await?
        .waiting()
        .await?;
    Ok(())
}

#[cfg(feature = "rest")]
async fn serve_mcp_and_rest_command(config: &Config) -> Result<()> {
    let db_path = expand_home(&config.db_path);
    let listener = tokio::net::TcpListener::bind(DEFAULT_REST_ADDR)
        .await
        .with_context(|| format!("failed to bind REST server to {DEFAULT_REST_ADDR}"))?;
    eprintln!("REST listening on http://{}", listener.local_addr()?);
    let state = ApiState::new(
        db_path.clone(),
        Arc::new(ConfiguredEmbedderFactory::new(config.clone())),
    );
    let mut rest_task = tokio::spawn(async move {
        serve_rest_api(listener, state)
            .await
            .context("REST server failed")
    });
    let svc = MempalMcpServer::new(db_path, config.clone())
        .serve_stdio()
        .await?;
    let mut mcp_task =
        Box::pin(async move { svc.waiting().await.context("MCP server failed").map(|_| ()) });
    tokio::select! {
        mcp_res = &mut mcp_task => {
            rest_task.abort();
            match rest_task.await {
                Ok(Err(e)) => return Err(e),
                Err(e) if !e.is_cancelled() => return Err(e.into()),
                _ => {}
            }
            mcp_res
        }
        rest_res = &mut rest_task => match rest_res {
            Ok(Ok(())) => bail!("REST server exited unexpectedly"),
            Ok(Err(e)) => Err(e),
            Err(e) => Err(e.into()),
        },
    }
}

// --- Cowork commands ---

fn static_runbook(title: &str, content: &str, format: &str) -> Result<()> {
    emit_u(
        &json!({ "title": title, "content": content }),
        format,
        |_| print!("{content}"),
    )
}

fn cowork_register_command(a: CoworkRegisterArgs) -> Result<()> {
    let req = RegisterAgentRequest {
        agent_id: a.agent.agent_id,
        tool: a.tool,
        transport: a.transport,
        tmux_target: a.tmux_target,
    };
    let r = bus::register_agent(&inbox::mempal_home(), &a.agent.cwd, req)?;
    println!(
        "registered agent {} tool={} transport={}",
        r.agent_id, r.tool, r.transport
    );
    if let Some(t) = r.tmux_target {
        println!("tmux_target={t}");
    }
    Ok(())
}

fn cowork_send_command(
    msg: CoworkMsgArgs,
    targets: Vec<String>,
    operation: SendOperation,
) -> Result<()> {
    let req = SendRequest {
        from: msg.from,
        targets,
        message: msg.message,
        operation,
        thread_id: msg.thread_id,
        channel: msg.channel,
    };
    print_delivery_report(bus::send(&inbox::mempal_home(), &msg.cwd, req)?.delivered);
    Ok(())
}

fn print_delivery_report(deliveries: Vec<DeliveryReport>) {
    let opt = |k, v: Option<&str>| v.map_or_else(String::new, |x| format!(" {k}={x}"));
    for d in deliveries {
        let (th, ch) = (
            opt("thread", d.thread_id.as_deref()),
            opt("channel", d.channel.as_deref()),
        );
        match d.transport.as_str() {
            "inbox" => {
                let p = d
                    .inbox_path
                    .as_ref()
                    .map_or_else(String::new, |p| p.display().to_string());
                println!(
                    "sent to {} message_id={} transport=inbox{th}{ch} inbox={p} bytes={}",
                    d.target_agent_id,
                    d.message_id,
                    d.inbox_size_after.unwrap_or_default()
                );
            }
            "tmux" => println!(
                "sent to {} message_id={} transport=tmux{th}{ch} tmux_target={}",
                d.target_agent_id,
                d.message_id,
                d.tmux_target.unwrap_or_default()
            ),
            other => println!("sent to {} transport={other}", d.target_agent_id),
        }
    }
}

fn cowork_agent_drain_command(agent: &CoworkAgentArgs, format: &str) -> Result<()> {
    let msgs = bus::drain_agent(&inbox::mempal_home(), &agent.cwd, &agent.agent_id)?;
    if msgs.is_empty() {
        return Ok(());
    }
    if format == "plain" {
        print!("{}", bus::format_agent_plain(&agent.agent_id, &msgs));
        Ok(())
    } else {
        bail!("unknown format: {format}")
    }
}

fn cowork_agents_command(cwd: &Path, now: Option<&str>) -> Result<()> {
    let statuses = bus::list_agent_status_at(&inbox::mempal_home(), cwd, now)?;
    println!("Project: {}\n", cwd.display());
    if statuses.is_empty() {
        println!("no registered agents");
    }
    for s in statuses {
        let r = s.record;
        println!(
            "{}: tool={} transport={} presence={} last_seen_at={} pending={} bytes={}",
            r.agent_id,
            r.tool,
            r.transport,
            s.presence,
            r.last_seen_at.as_deref().unwrap_or("-"),
            s.pending_count,
            s.pending_bytes
        );
        if let Some(t) = r.tmux_target {
            println!("  tmux_target={t}");
        }
        for m in s.preview {
            println!("  from {} @ {}: {}", m.from, m.pushed_at, m.content);
        }
    }
    Ok(())
}

fn cowork_peek_command(a: CoworkPeekArgs) -> Result<()> {
    let target = PeekTool::from_str_ci(&a.tool)
        .ok_or_else(|| anyhow::anyhow!("unknown tool `{}`: expected claude|codex", a.tool))?;
    let req = PeekRequest {
        tool: target,
        limit: a.limit,
        since: a.since,
        cwd: a.cf.cwd,
        caller_tool: None,
        home_override: None,
    };
    let resp = peek::peek_partner(req).map_err(|e| anyhow::anyhow!(e.to_string()))?;
    emit_u(&resp, &a.cf.format, |r| {
        println!(
            "partner={} active={} session={}",
            r.partner_tool.as_str(),
            r.partner_active,
            r.session_path.as_deref().unwrap_or("(none)")
        );
        for m in &r.messages {
            println!("[{} @ {}] {}", m.role, m.at, m.text);
        }
    })
}

fn open_opt_db(execute: bool) -> Result<Option<Database>> {
    execute.then(|| Ok(open_config_and_db()?.1)).transpose()
}

fn cowork_session_close_command(a: CoworkSessionCloseArgs) -> Result<()> {
    check_u(&a.format)?;
    let home = inbox::mempal_home();
    let session = bus::update_session_status(&home, &a.s.cwd, &a.s.session_id, "closed")?;
    let capture = if a.capture {
        let db = open_opt_db(a.execute)?;
        let req = CoworkCaptureRequest {
            summary_source: "handoff".into(),
            wing: "cowork-capture".into(),
            room: None,
            thread_id: None,
            channel: None,
            session_id: Some(a.s.session_id),
            note: Some("Session closed through cowork-session-close.".into()),
            execute: a.execute,
        };
        Some(bus::capture_handoff_to_memory(
            db.as_ref(),
            &home,
            &a.s.cwd,
            req,
        )?)
    } else {
        None
    };
    let mut rep = json!({ "session": session });
    if let Some(c) = &capture {
        rep["capture"] = json!(c);
    }
    emit_u(&rep, &a.format, |_| {
        println!("session {} status={}", session.session_id, session.status);
        if let Some(c) = &capture {
            print!("{}", bus::format_capture_plain(c));
        }
    })
}

fn cowork_capture_command(a: CoworkCaptureArgs) -> Result<()> {
    let db = open_opt_db(a.execute)?;
    let req = CoworkCaptureRequest {
        summary_source: a.summary_source,
        wing: a.wing,
        room: a.room,
        thread_id: a.scope.thread_id,
        channel: a.scope.channel,
        session_id: a.scope.session_id,
        note: a.note,
        execute: a.execute,
    };
    let rep =
        bus::capture_handoff_to_memory(db.as_ref(), &inbox::mempal_home(), &a.scope.cf.cwd, req)?;
    emit_str(&rep, &a.scope.cf.format, bus::format_capture_plain)
}

fn cowork_drain_command(a: CoworkDrainArgs) -> Result<()> {
    let inner = (|| -> Result<()> {
        let target = Tool::from_target_str(&a.target).ok_or_else(|| {
            anyhow::anyhow!("invalid target `{}`: expected claude|codex", a.target)
        })?;
        if !matches!(a.format.as_str(), "plain" | "codex-hook-json") {
            bail!("unknown format: {}", a.format);
        }
        let home = inbox::mempal_home();
        let cwd = match (a.cwd, a.cwd_source.as_deref()) {
            (Some(p), None) => p,
            (None, Some("stdin-json")) => {
                let mut buf = String::new();
                std::io::stdin().read_to_string(&mut buf)?;
                let v: Value = serde_json::from_str(&buf)?;
                PathBuf::from(
                    v.get("cwd")
                        .and_then(Value::as_str)
                        .context("stdin JSON payload missing `cwd` string field")?,
                )
            }
            (None, Some(o)) => bail!("unsupported --cwd-source: {o}"),
            (None, None) => bail!("must provide --cwd or --cwd-source"),
            (Some(_), Some(_)) => unreachable!(),
        };
        let msgs = inbox::drain(&home, target, &cwd)?;
        if msgs.is_empty() {
            return Ok(());
        }
        let partner = target.partner().context("target has no partner (auto)")?;
        let out = if a.format == "plain" {
            inbox::format_plain(partner, &msgs)
        } else {
            inbox::format_codex_hook_json(partner, &msgs)?
        };
        {
            let mut s = std::io::stdout().lock();
            s.write_all(out.as_bytes())?;
            s.flush()?;
        }
        let meta = DrainMeta {
            injected_as: a.format,
            hook_runtime: a.hook_runtime,
            drained_at: peek::format_rfc3339(std::time::SystemTime::now()),
        };
        receipts::record_drained(&home, target, &cwd, &msgs, &meta);
        Ok(())
    })();
    if let Err(e) = inner {
        eprintln!("mempal cowork-drain: {e}");
    }
    Ok(())
}

fn cowork_status_command(cwd: &Path) -> Result<()> {
    let home = inbox::mempal_home();
    println!("Project: {}\n", cwd.display());
    for target in [Tool::Claude, Tool::Codex] {
        let dir = target.dir_name();
        let Ok(path) = inbox::inbox_path(&home, target, cwd) else {
            println!("{dir} inbox:  <invalid cwd>");
            continue;
        };
        if !path.exists() {
            println!("{dir} inbox:  0 messages");
            continue;
        }
        let body = fs::read_to_string(&path).unwrap_or_default();
        let count = body.lines().filter(|l| !l.trim().is_empty()).count();
        println!(
            "{dir} inbox:  {count} message{}, {} B",
            if count == 1 { "" } else { "s" },
            body.len()
        );
        for line in body.lines().take(3) {
            if let Ok(m) = serde_json::from_str::<inbox::InboxMessage>(line) {
                println!("  from {} @ {}: {}", m.from, m.pushed_at, m.content);
            }
        }
    }
    println!();
    match receipts::message_states(&home, cwd) {
        Ok(states) => {
            for target in [Tool::Claude, Tool::Codex] {
                let d = target.dir_name();
                let n = |st: &str| {
                    states
                        .iter()
                        .filter(|s| s.to == d && s.status == st)
                        .count()
                };
                println!(
                    "{d} receipts: {} pending, {} drained, {} lost",
                    n("pending"),
                    n("drained"),
                    n("lost")
                );
            }
            println!("see `mempal cowork-receipts --cwd {}`", cwd.display());
        }
        Err(e) => println!("receipts: unavailable ({e})"),
    }
    Ok(())
}

fn cowork_receipts_command(cwd: &Path, limit: Option<usize>, format: &str) -> Result<()> {
    let mut states = receipts::message_states(&inbox::mempal_home(), cwd)
        .map_err(|e| anyhow::anyhow!("cowork-receipts: {e}"))?;
    if let Some(lim) = limit {
        states.truncate(lim);
    }
    emit_raw(&states, format, "unsupported --format value", |states| {
        if states.is_empty() {
            println!("no delivery receipts for {}", cwd.display());
            return;
        }
        let n = |st: &str| states.iter().filter(|s| s.status == st).count();
        let sfx = if states.len() == 1 { "" } else { "s" };
        println!(
            "{} message{sfx} ({} pending, {} drained, {} lost)",
            states.len(),
            n("pending"),
            n("drained"),
            n("lost")
        );
        for s in states {
            let mut line = format!(
                "{:8} {} {} -> {} queued={}",
                s.status,
                s.message_id.as_deref().unwrap_or("<pre-P116>"),
                s.from,
                s.to,
                s.queued_at.as_deref().unwrap_or("-")
            );
            if let Some(d) = &s.drained_at {
                let _ = write!(&mut line, " drained={d}");
            }
            if let Some(i) = &s.injected_as {
                let _ = write!(&mut line, " injected_as={i}");
            }
            if let Some(h) = &s.hook_runtime {
                let _ = write!(&mut line, " hook_runtime={h:?}");
            }
            println!("{line}");
        }
    })
}

fn upsert_user_prompt_hook(
    path: &Path,
    strict_root: bool,
    canonical_cmd: &str,
    stale_needles: &[&str],
    entry_json: Value,
    msgs: (&str, &str, &str),
) -> Result<()> {
    let mut root: Value = if path.exists() {
        serde_json::from_str(&fs::read_to_string(path)?).map_err(|e| {
            if strict_root {
                anyhow::anyhow!("refusing to overwrite existing .claude/settings.json — file is not valid JSON: {e}. Fix the file by hand and re-run.")
            } else {
                e.into()
            }
        })?
    } else {
        json!({ "hooks": {} })
    };
    if !root.is_object() {
        if strict_root {
            bail!("refusing to overwrite .claude/settings.json — top-level value is not an object");
        }
        root = json!({ "hooks": {} });
    }
    let arr = root
        .as_object_mut()
        .context("root is not object")?
        .entry("hooks")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .context("`hooks` field is not an object")?
        .entry("UserPromptSubmit")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .context("UserPromptSubmit is not array")?;

    let classify = |entry: &Value| -> Option<bool> {
        entry.get("hooks")?.as_array()?.iter().find_map(|h| {
            let cmd = h.get("command")?.as_str()?;
            (cmd == canonical_cmd).then_some(true).or_else(|| {
                stale_needles
                    .iter()
                    .any(|n| cmd.contains(n))
                    .then_some(false)
            })
        })
    };
    let canonical = arr.iter().filter(|e| classify(e) == Some(true)).count();
    let stale = arr.iter().any(|e| classify(e) == Some(false));
    if !stale && canonical == 1 {
        println!("= {} {} (no-op)", msgs.0, path.display());
    } else {
        arr.retain(|e| classify(e).is_none());
        arr.push(entry_json);
        fs::write(path, serde_json::to_string_pretty(&root)?)?;
        println!(
            "✓ {} {}",
            if stale { msgs.1 } else { msgs.2 },
            path.display()
        );
    }
    Ok(())
}

fn cowork_install_hooks_command(global_codex: bool) -> Result<()> {
    const CLAUDE_CMD: &str = "bash .claude/hooks/user-prompt-submit.sh";
    const CODEX_CMD: &str =
        "mempal cowork-drain --target codex --format codex-hook-json --cwd-source stdin-json";
    const CLAUDE_SH: &str = "#!/bin/bash\n# mempal cowork inbox drain — prepends partner handoff messages to user prompt\n# Graceful degrade: any failure exits 0 with empty stdout\nmempal cowork-drain --target claude --cwd \"${CLAUDE_PROJECT_CWD:-$PWD}\" 2>/dev/null || true\n";

    let inner = (|| -> Result<()> {
        let cwd = env::current_dir()?;
        let claude_dir = cwd.join(".claude/hooks");
        fs::create_dir_all(&claude_dir)?;
        let script = claude_dir.join("user-prompt-submit.sh");
        fs::write(&script, CLAUDE_SH)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&script)?.permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&script, perms)?;
        }
        println!("✓ installed Claude Code hook at {}", script.display());
        upsert_user_prompt_hook(
            &cwd.join(".claude/settings.json"),
            true,
            CLAUDE_CMD,
            &["user-prompt-submit.sh", "mempal cowork-drain"],
            json!({ "hooks": [{ "type": "command", "command": CLAUDE_CMD }] }),
            (
                "Claude Code hook already registered in",
                "healed stale Claude Code drain hook in",
                "registered Claude Code hook in",
            ),
        )?;
        if global_codex {
            let codex_dir =
                PathBuf::from(env::var_os("HOME").context("cannot resolve $HOME env var")?)
                    .join(".codex");
            fs::create_dir_all(&codex_dir)?;
            upsert_user_prompt_hook(
                &codex_dir.join("hooks.json"),
                false,
                CODEX_CMD,
                &["mempal cowork-drain"],
                json!({ "hooks": [{ "type": "command", "command": CODEX_CMD, "statusMessage": "mempal cowork drain" }] }),
                (
                    "Codex hook already installed in",
                    "healed stale Codex drain hook in",
                    "merged Codex hook into",
                ),
            )?;
            if !codex_hooks_feature_enabled(&codex_dir) {
                println!(
                    "\n⚠  Codex `codex_hooks` feature is currently disabled.\n   This is an 'under development' feature in shipped Codex and is OFF\n   by default. Without it, ~/.codex/hooks.json is silently ignored and\n   the hook you just installed will never fire on user prompt submit.\n\n   To activate:\n     codex features enable codex_hooks\n\n   Or equivalent: add `codex_hooks = true` under `[features]` in\n     ~/.codex/config.toml"
                );
            }
        }
        println!(
            "\nNext steps:\n  1. Claude Code picks up settings.json changes on the next prompt — no restart needed\n  2. Restart Codex TUI so it re-reads ~/.codex/hooks.json (session-scoped cache)\n  3. Test: ask Claude to push a test message to codex;\n     then in Codex, type anything — the message should be prepended"
        );
        Ok(())
    })();
    if let Err(e) = inner {
        eprintln!("mempal cowork-install-hooks: {e}");
        bail!("cowork-install-hooks failed");
    }
    Ok(())
}

fn codex_hooks_feature_enabled(codex_dir: &Path) -> bool {
    fs::read_to_string(codex_dir.join("config.toml")).is_ok_and(|content| {
        content.lines().any(|line| {
            line.split('#')
                .next()
                .unwrap_or("")
                .trim()
                .split_once('=')
                .is_some_and(|(k, v)| {
                    let key = k.trim();
                    key.strip_prefix("features.").unwrap_or(key) == "codex_hooks"
                        && v.trim() == "true"
                })
        })
    })
}

// --- Shared utilities ---

async fn build_embedder(config: &Config) -> Result<Box<dyn Embedder>> {
    Ok(ConfiguredEmbedderFactory::new(config.clone())
        .build()
        .await?)
}

fn stable_cli_id(prefix: &str, parts: &[&str]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update([0]);
        h.update(p.trim().as_bytes());
    }
    format!("{prefix}_{}", &format!("{:x}", h.finalize())[..16])
}

fn expand_home(path: &str) -> PathBuf {
    expand_home_with_home(path, home_dir())
}

fn expand_home_with_home(path: &str, home: Option<PathBuf>) -> PathBuf {
    let base = || home.clone().unwrap_or_else(|| PathBuf::from("."));
    if path == "~" {
        base()
    } else if let Some(rest) = path.strip_prefix("~/") {
        base().join(rest)
    } else {
        PathBuf::from(path)
    }
}

fn home_dir() -> Option<PathBuf> {
    ["HOME", "USERPROFILE"]
        .into_iter()
        .find_map(|k| env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from))
        .or_else(|| {
            let (d, p) = (env::var_os("HOMEDRIVE")?, env::var_os("HOMEPATH")?);
            (!d.is_empty() && !p.is_empty()).then(|| PathBuf::from(d).join(p))
        })
}

fn render_room(room: Option<&str>) -> &str {
    room.filter(|r| !r.is_empty()).unwrap_or("default")
}

fn truncate_for_summary(content: &str, limit: usize) -> String {
    let compact = content.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.chars().count() <= limit {
        compact
    } else {
        compact.chars().take(limit).collect::<String>() + "..."
    }
}

fn detect_rooms_with_options(dir: &Path, filter: &ProjectPathFilterOptions) -> Result<Vec<String>> {
    let mut rooms = BTreeSet::new();
    for entry in project_walk(dir, filter)? {
        let p = entry
            .with_context(|| format!("failed to walk {}", dir.display()))?
            .into_path();
        if p != dir
            && p.is_dir()
            && let Some(n) = p.file_name().and_then(|n| n.to_str())
            && !matches!(n, "src" | "tests")
        {
            rooms.insert(n.to_string());
        }
    }
    Ok(rooms.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::{ArgMatches, CommandFactory};

    fn parse_sub(cmd: &str) -> (String, ArgMatches) {
        let argv: Vec<String> = cmd.split_whitespace().map(str::to_string).collect();
        let mut m = std::thread::Builder::new()
            .stack_size(16 * 1024 * 1024)
            .spawn(move || {
                Cli::command()
                    .try_get_matches_from(argv)
                    .expect("cli must parse")
            })
            .expect("spawn")
            .join()
            .expect("join");
        m.remove_subcommand().expect("subcommand")
    }

    fn assert_args(m: &ArgMatches, spec: &str) {
        for tok in spec.split_whitespace() {
            if let Some(f) = tok.strip_prefix('+') {
                assert!(m.get_flag(f), "flag +{f}");
            } else if let Some(f) = tok.strip_prefix('-') {
                assert!(!m.get_flag(f), "flag -{f}");
            } else if let Some(rest) = tok.strip_prefix("@@") {
                let (k, vs) = rest.split_once('=').expect("@@k=v");
                let got: Vec<_> = m.get_many::<PathBuf>(k).expect(k).cloned().collect();
                let want: Vec<_> = vs.split(',').map(PathBuf::from).collect();
                assert_eq!(got, want, "paths {k}");
            } else if let Some(rest) = tok.strip_prefix('@') {
                let (k, v) = rest.split_once('=').expect("@k=v");
                assert_eq!(m.get_one::<PathBuf>(k), Some(&PathBuf::from(v)), "path {k}");
            } else if let Some(rest) = tok.strip_prefix('#') {
                let (k, v) = rest.split_once('=').expect("#k=n");
                assert_eq!(
                    m.get_one::<usize>(k),
                    Some(&v.parse::<usize>().expect("usize")),
                    "num {k}"
                );
            } else if let Some(k) = tok.strip_suffix('?') {
                assert_eq!(m.get_one::<String>(k), None, "none {k}");
            } else if let Some((k, v)) = tok.split_once('=') {
                assert_eq!(
                    m.get_one::<String>(k).map(String::as_str),
                    Some(v),
                    "str {k}"
                );
            }
        }
    }

    fn setup_dirs(dirs: &str, files: &[(&str, &str)]) -> tempfile::TempDir {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        for d in dirs.split_whitespace() {
            fs::create_dir_all(tmp.path().join(d)).expect("mkdir");
        }
        for (f, body) in files {
            fs::write(tmp.path().join(f), body).expect("write");
        }
        tmp
    }

    #[test]
    fn test_init_detect_rooms_respects_gitignore_and_mempalignore() {
        let tmp = setup_dirs(
            "src/auth dist/build-room generated/gen-room target/release-room node_modules/pkg-room",
            &[(".gitignore", "dist/\n"), (".mempalignore", "generated/\n")],
        );
        let rooms = detect_rooms_with_options(tmp.path(), &Default::default()).expect("detect");
        assert!(rooms.contains(&"auth".into()));
        for x in ["build-room", "gen-room", "release-room", "pkg-room"] {
            assert!(!rooms.contains(&x.into()));
        }
    }

    #[test]
    fn test_init_no_gitignore_keeps_mempalignore() {
        let tmp = setup_dirs(
            "dist/build-room generated/gen-room",
            &[(".gitignore", "dist/\n"), (".mempalignore", "generated/\n")],
        );
        let opts = ProjectPathFilterOptions {
            respect_gitignore: false,
            ..Default::default()
        };
        let rooms = detect_rooms_with_options(tmp.path(), &opts).expect("detect");
        assert!(rooms.contains(&"build-room".into()) && !rooms.contains(&"gen-room".into()));
    }

    #[test]
    fn test_init_custom_ignore_file_excludes_rooms() {
        let tmp = setup_dirs("notes/api", &[("custom.ignore", "notes/\n")]);
        let opts = ProjectPathFilterOptions {
            custom_ignore_files: vec![tmp.path().join("custom.ignore")],
            ..Default::default()
        };
        assert!(
            !detect_rooms_with_options(tmp.path(), &opts)
                .expect("detect")
                .contains(&"api".into())
        );
    }

    #[test]
    fn test_init_missing_ignore_file_fails() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let missing = tmp.path().join("missing.ignore");
        let opts = ProjectPathFilterOptions {
            custom_ignore_files: vec![missing.clone()],
            ..Default::default()
        };
        let err = detect_rooms_with_options(tmp.path(), &opts).expect_err("should fail");
        assert!(err.to_string().contains(&missing.display().to_string()));
    }

    #[test]
    fn test_cli_init_ignore_flags_parse() {
        let (name, sub) = parse_sub(
            "mempal init . --dry-run --ignore-file extra.ignore --no-gitignore --no-mempalignore",
        );
        assert_eq!(name, "init");
        assert_args(
            &sub,
            "@dir=. +dry_run +no_gitignore +no_mempalignore @@ignore_files=extra.ignore",
        );
    }

    #[test]
    fn test_cli_ingest_ignore_flags_parse() {
        let (name, sub) = parse_sub(
            "mempal ingest . --wing demo --ignore-file extra.ignore --no-gitignore --no-mempalignore",
        );
        assert_eq!(name, "ingest");
        assert_args(
            &sub,
            "@dir=. wing=demo room? format? -dry_run -no_strip_noise -diary_rollup +no_gitignore +no_mempalignore @@ignore_files=extra.ignore",
        );
    }

    #[test]
    fn test_cli_cowork_peek_parses() {
        let (name, sub) = parse_sub("mempal cowork-peek --tool codex --cwd /tmp/project");
        assert_eq!(name, "cowork-peek");
        assert_args(
            &sub,
            "tool=codex since? format=plain @cwd=/tmp/project #limit=30",
        );
    }

    #[test]
    fn test_cli_projects_and_resume_parse() {
        let (name, sub) = parse_sub("mempal projects --format json");
        assert_eq!(name, "projects");
        assert_args(&sub, "format=json");

        let (name, sub) = parse_sub("mempal resume auth-service");
        assert_eq!(name, "resume");
        assert_args(
            &sub,
            "query=auth-service format=plain #evidence_limit=5 #candidate_limit=5",
        );
    }

    #[test]
    fn test_expand_home_handles_tilde_without_home_env() {
        let home = PathBuf::from("/tmp/mempal-home");
        assert_eq!(expand_home_with_home("~", Some(home.clone())), home);
        assert_eq!(
            expand_home_with_home("~/palace.db", Some(home)),
            PathBuf::from("/tmp/mempal-home/palace.db")
        );
        let fallback = expand_home_with_home("~/palace.db", None);
        assert_ne!(fallback, PathBuf::from("~/palace.db"));
        assert_eq!(fallback, PathBuf::from(".").join("palace.db"));
    }

    #[test]
    fn test_cli_kg_invalidate_and_cowork_channels_parse() {
        let (_, mut kg) = parse_sub("mempal kg invalidate triple_abc --valid-to 1799999999");
        let (name, inv) = kg.remove_subcommand().expect("invalidate");
        assert_eq!(name, "invalidate");
        assert_args(&inv, "triple_id=triple_abc valid_to=1799999999");

        let (name, sub) = parse_sub("mempal cowork-channels --cwd /tmp/project --format json");
        assert_eq!(name, "cowork-channels");
        assert_args(&sub, "@cwd=/tmp/project format=json");
    }
}
