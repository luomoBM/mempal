//! Multi-agent cowork bus for concrete agent instances.

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as FmtWrite;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use thiserror::Error;

use crate::core::{
    db::{Database, DbError},
    types::{BootstrapEvidenceArgs, Drawer, SourceType},
    utils::{build_bootstrap_evidence_drawer_id, current_timestamp, current_unix_secs},
};

use super::inbox::{
    InboxError, InboxMessage, MAX_MESSAGE_SIZE, MAX_PENDING_MESSAGES, MAX_TOTAL_INBOX_BYTES,
    append_inbox_jsonl, append_raw_line, drain_jsonl_file, encode_project_identity,
    project_identity, read_inbox_stats,
};
use super::peek::{format_rfc3339, parse_rfc3339};

const MAX_PREVIEW_CHARS: usize = 200;
const PRESENCE_STALE_SECS: i64 = 10 * 60;
static BUS_EVENT_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Error)]
pub enum BusError {
    #[error("invalid agent id `{0}`: expected 1-64 ASCII letters, digits, `_`, `-`, or `.`")]
    InvalidAgentId(String),
    #[error("invalid tool name `{0}`: expected 1-64 ASCII letters, digits, `_`, `-`, or `.`")]
    InvalidTool(String),
    #[error("unsupported transport `{0}`: expected inbox|tmux")]
    UnsupportedTransport(String),
    #[error("invalid channel `{0}`: expected 1-64 ASCII letters, digits, `_`, `-`, or `.`")]
    InvalidChannel(String),
    #[error("invalid thread id `{0}`: expected 1-64 ASCII letters, digits, `_`, `-`, or `.`")]
    InvalidThreadId(String),
    #[error("unknown channel `{0}`")]
    UnknownChannel(String),
    #[error("channel `{0}` must contain at least one agent")]
    EmptyChannel(String),
    #[error("tmux_target is required when transport=tmux")]
    TmuxTargetRequired,
    #[error("tmux delivery failed with status {0}")]
    TmuxFailed(String),
    #[error("tmux capture failed with status {0}")]
    TmuxCaptureFailed(String),
    #[error("tmux probe failed with status {0}")]
    TmuxProbeFailed(String),
    #[error("agent `{0}` is not registered with transport=tmux")]
    NotTmuxAgent(String),
    #[error("invalid tmux capture line count `{0}`: expected 1..=500")]
    InvalidLineCount(usize),
    #[error("invalid session id `{0}`: expected 1-64 ASCII letters, digits, `_`, `-`, or `.`")]
    InvalidSessionId(String),
    #[error("session `{0}` must contain at least one agent")]
    EmptySession(String),
    #[error("unknown session `{0}`")]
    UnknownSession(String),
    #[error("unsupported session status `{0}`: expected active|paused|closed")]
    InvalidSessionStatus(String),
    #[error("unsupported cowork capture summary source `{0}`: expected handoff")]
    UnsupportedCaptureSource(String),
    #[error("capture execute requires an open database")]
    MissingCaptureDatabase,
    #[error("invalid timestamp `{0}`: expected RFC3339")]
    InvalidTimestamp(String),
    #[error("unknown delivery message id `{0}`")]
    UnknownDelivery(String),
    #[error("delivery `{message_id}` is addressed to `{target_agent_id}`, not `{agent_id}`")]
    DeliveryTargetMismatch {
        message_id: String,
        target_agent_id: String,
        agent_id: String,
    },
    #[error("cannot ack failed delivery `{0}`")]
    CannotAckFailed(String),
    #[error("unknown source agent `{0}`")]
    UnknownSource(String),
    #[error("unknown target agent `{0}`")]
    UnknownTarget(String),
    #[error("unknown agent `{0}`")]
    UnknownAgent(String),
    #[error("cannot send to self `{0}`")]
    SelfSend(String),
    #[error("message content exceeds {MAX_MESSAGE_SIZE} bytes: got {0} bytes")]
    MessageTooLarge(usize),
    #[error(
        "agent inbox full: {current_count} messages / {current_bytes} bytes pending (limits: {MAX_PENDING_MESSAGES} messages, {MAX_TOTAL_INBOX_BYTES} bytes)"
    )]
    InboxFull {
        current_count: usize,
        current_bytes: u64,
    },
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("db error: {0}")]
    Db(#[from] DbError),
    #[error("legacy inbox error: {0}")]
    LegacyInbox(#[from] InboxError),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentRecord {
    pub agent_id: String,
    pub tool: String,
    pub transport: String,
    pub tmux_target: Option<String>,
    pub registered_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub last_seen_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AgentRegistry {
    pub agents: BTreeMap<String, AgentRecord>,
    #[serde(default)]
    pub channels: BTreeMap<String, ChannelRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelRecord {
    pub channel: String,
    pub agents: Vec<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone)]
pub struct RegisterAgentRequest {
    pub agent_id: String,
    pub tool: String,
    pub transport: String,
    pub tmux_target: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SendRequest {
    pub from: String,
    pub targets: Vec<String>,
    pub message: String,
    pub operation: SendOperation,
    pub thread_id: Option<String>,
    pub channel: Option<String>,
}

#[derive(Debug, Clone, Copy)]
pub enum SendOperation {
    Send,
    Broadcast,
}

#[derive(Debug, Clone)]
pub struct SendReport {
    pub delivered: Vec<DeliveryReport>,
}

#[derive(Debug, Clone)]
pub struct DeliveryReport {
    pub message_id: String,
    pub target_agent_id: String,
    pub transport: String,
    pub inbox_path: Option<PathBuf>,
    pub inbox_size_after: Option<u64>,
    pub tmux_target: Option<String>,
    pub thread_id: Option<String>,
    pub channel: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AgentStatus {
    pub record: AgentRecord,
    pub presence: String,
    pub pending_count: usize,
    pub pending_bytes: u64,
    pub preview: Vec<InboxMessage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BusEvent {
    pub event_id: String,
    pub occurred_at: String,
    pub event_type: String,
    pub status: String,
    pub actor_agent_id: Option<String>,
    pub target_agent_ids: Vec<String>,
    pub transport: Option<String>,
    pub message_preview: Option<String>,
    pub details: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeliveryStatus {
    pub message_id: String,
    pub event_type: String,
    pub status: String,
    pub from: String,
    pub target_agent_id: String,
    pub transport: String,
    pub message_preview: Option<String>,
    pub thread_id: Option<String>,
    pub channel: Option<String>,
    pub delivered_at: String,
    pub updated_at: String,
    pub acked_by: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TmuxPeek {
    pub agent_id: String,
    pub tmux_target: String,
    pub lines: usize,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoctorReport {
    pub status: String,
    pub agent_count: usize,
    pub channel_count: usize,
    pub session_count: usize,
    pub stale_agents: usize,
    pub never_seen_agents: usize,
    pub pending_deliveries: usize,
    pub warnings: Vec<String>,
    pub tmux: Vec<TmuxProbeReport>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TmuxProbeReport {
    pub agent_id: String,
    pub tmux_target: String,
    pub status: String,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SessionRegistry {
    pub sessions: BTreeMap<String, TeamSession>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamSession {
    pub session_id: String,
    pub title: String,
    pub goal: Option<String>,
    pub agents: Vec<String>,
    pub channels: Vec<String>,
    pub thread_id: Option<String>,
    pub status: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone)]
pub struct CreateSessionRequest {
    pub session_id: String,
    pub title: String,
    pub goal: Option<String>,
    pub agents: Vec<String>,
    pub channels: Vec<String>,
    pub thread_id: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct HandoffFilters {
    pub thread_id: Option<String>,
    pub channel: Option<String>,
    pub session_id: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HandoffSummary {
    pub filters: HandoffSummaryFilters,
    pub sessions: Vec<TeamSession>,
    pub agents: Vec<AgentStatusSummary>,
    pub pending_deliveries: Vec<DeliveryStatus>,
    pub recent_events: Vec<BusEvent>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HandoffSummaryFilters {
    pub thread_id: Option<String>,
    pub channel: Option<String>,
    pub session_id: Option<String>,
    pub limit: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentStatusSummary {
    pub agent_id: String,
    pub tool: String,
    pub presence: String,
    pub pending_count: usize,
}

#[derive(Debug, Clone)]
pub struct CoworkCaptureRequest {
    pub summary_source: String,
    pub wing: String,
    pub room: Option<String>,
    pub thread_id: Option<String>,
    pub channel: Option<String>,
    pub session_id: Option<String>,
    pub note: Option<String>,
    pub execute: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoworkCaptureReport {
    pub writes: bool,
    pub drawer_id: Option<String>,
    pub wing: String,
    pub room: Option<String>,
    pub source: String,
    pub content: String,
}

struct Bus(PathBuf);

impl Bus {
    fn open(home: &Path, cwd: &Path) -> Result<Self, BusError> {
        let enc = encode_project_identity(&project_identity(cwd))?;
        Ok(Self(home.join("cowork-bus").join(enc)))
    }
    fn inbox(&self, id: &str) -> PathBuf {
        self.0.join("inbox").join(format!("{id}.jsonl"))
    }
    fn load<T: Default + DeserializeOwned>(&self, file: &str) -> Result<T, BusError> {
        let p = self.0.join(file);
        let raw = match fs::read_to_string(&p) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(T::default()),
            Err(e) => return Err(e.into()),
        };
        Ok(if raw.trim().is_empty() {
            T::default()
        } else {
            serde_json::from_str(&raw)?
        })
    }
    fn save<T: Serialize>(&self, file: &str, value: &T) -> Result<(), BusError> {
        let p = self.0.join(file);
        if let Some(dir) = p.parent() {
            fs::create_dir_all(dir)?;
        }
        Ok(fs::write(p, serde_json::to_string_pretty(value)?)?)
    }
    fn log(&self, ev: BusEvent) -> Result<BusEvent, BusError> {
        append_raw_line(&self.0.join("events.jsonl"), &serde_json::to_string(&ev)?)?;
        Ok(ev)
    }
    fn emit_self(
        &self,
        ty: &str,
        st: &str,
        id: &str,
        tr: &str,
        det: &[(&str, Option<&str>)],
    ) -> Result<BusEvent, BusError> {
        self.log(mk_event(
            ty,
            st,
            Some(id),
            vec![id.into()],
            Some(tr),
            None,
            det,
        ))
    }
    fn emit_grp(
        &self,
        ty: &str,
        st: &str,
        targets: Vec<String>,
        det: &[(&str, Option<&str>)],
    ) -> Result<BusEvent, BusError> {
        self.log(mk_event(ty, st, None, targets, None, None, det))
    }
    fn check_agents(&self, reg: &AgentRegistry, agents: &[String]) -> Result<(), BusError> {
        match agents.iter().find(|id| !reg.agents.contains_key(*id)) {
            Some(id) => Err(BusError::UnknownAgent(id.clone())),
            None => Ok(()),
        }
    }
    fn statuses(&self, reg: AgentRegistry, now_secs: i64) -> Result<Vec<AgentStatus>, BusError> {
        reg.agents
            .into_values()
            .map(|record| {
                validate_tok(&record.agent_id, BusError::InvalidAgentId)?;
                let (pending_count, pending_bytes, preview) =
                    read_inbox_stats(&self.inbox(&record.agent_id))?;
                let presence = match record.last_seen_at.as_deref() {
                    None => "never_seen",
                    Some(ts)
                        if parse_rfc3339(ts)
                            .is_some_and(|s| now_secs.saturating_sub(s) <= PRESENCE_STALE_SECS) =>
                    {
                        "online"
                    }
                    Some(_) => "stale",
                }
                .into();
                Ok(AgentStatus {
                    record,
                    presence,
                    pending_count,
                    pending_bytes,
                    preview,
                })
            })
            .collect()
    }
}

pub fn sessions_path(mempal_home: &Path, cwd: &Path) -> Result<PathBuf, BusError> {
    Ok(Bus::open(mempal_home, cwd)?.0.join("sessions.json"))
}

fn now_rfc() -> String {
    format_rfc3339(SystemTime::now())
}

fn validate_tok(v: &str, err: fn(String) -> BusError) -> Result<(), BusError> {
    let ok = !v.is_empty()
        && v.len() <= 64
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'));
    ok.then_some(()).ok_or_else(|| err(v.into()))
}

fn validate_opt(v: &Option<String>, err: fn(String) -> BusError) -> Result<(), BusError> {
    v.as_deref().map_or(Ok(()), |s| validate_tok(s, err))
}

pub fn register_agent(
    home: &Path,
    cwd: &Path,
    req: RegisterAgentRequest,
) -> Result<AgentRecord, BusError> {
    validate_tok(&req.agent_id, BusError::InvalidAgentId)?;
    validate_tok(&req.tool, BusError::InvalidTool)?;
    if !matches!(req.transport.as_str(), "inbox" | "tmux") {
        return Err(BusError::UnsupportedTransport(req.transport));
    }
    if req.transport == "tmux"
        && req
            .tmux_target
            .as_deref()
            .is_none_or(|t| t.trim().is_empty())
    {
        return Err(BusError::TmuxTargetRequired);
    }
    let bus = Bus::open(home, cwd)?;
    let now = now_rfc();
    let mut reg: AgentRegistry = bus.load("agents.json")?;
    let registered_at = reg
        .agents
        .get(&req.agent_id)
        .map_or_else(|| now.clone(), |e| e.registered_at.clone());
    let rec = AgentRecord {
        agent_id: req.agent_id.clone(),
        tool: req.tool,
        transport: req.transport,
        tmux_target: req.tmux_target,
        registered_at,
        updated_at: now.clone(),
        last_seen_at: Some(now),
    };
    reg.agents.insert(req.agent_id, rec.clone());
    bus.save("agents.json", &reg)?;
    bus.emit_self(
        "register",
        "registered",
        &rec.agent_id,
        &rec.transport,
        &[
            ("tool", Some(&rec.tool)),
            ("tmux_target", rec.tmux_target.as_deref()),
        ],
    )?;
    Ok(rec)
}

pub fn list_agent_status_at(
    home: &Path,
    cwd: &Path,
    now: Option<&str>,
) -> Result<Vec<AgentStatus>, BusError> {
    let now_secs = match now {
        Some(raw) => parse_rfc3339(raw).ok_or_else(|| BusError::InvalidTimestamp(raw.into()))?,
        None => current_unix_secs() as i64,
    };
    let bus = Bus::open(home, cwd)?;
    let reg = bus.load("agents.json")?;
    bus.statuses(reg, now_secs)
}

pub fn heartbeat_agent(
    home: &Path,
    cwd: &Path,
    agent_id: &str,
    seen_at: Option<&str>,
) -> Result<AgentRecord, BusError> {
    validate_tok(agent_id, BusError::InvalidAgentId)?;
    let seen = match seen_at {
        Some(ts) => {
            parse_rfc3339(ts).ok_or_else(|| BusError::InvalidTimestamp(ts.into()))?;
            ts.into()
        }
        None => now_rfc(),
    };
    let bus = Bus::open(home, cwd)?;
    let mut reg: AgentRegistry = bus.load("agents.json")?;
    let rec = reg
        .agents
        .get_mut(agent_id)
        .ok_or_else(|| BusError::UnknownAgent(agent_id.into()))?;
    rec.last_seen_at = Some(seen.clone());
    rec.updated_at = seen.clone();
    let rec = rec.clone();
    bus.save("agents.json", &reg)?;
    bus.emit_self(
        "heartbeat",
        "seen",
        agent_id,
        &rec.transport,
        &[("last_seen_at", Some(&seen))],
    )?;
    Ok(rec)
}

pub fn set_channel(
    home: &Path,
    cwd: &Path,
    channel: &str,
    agents: Vec<String>,
) -> Result<ChannelRecord, BusError> {
    validate_tok(channel, BusError::InvalidChannel)?;
    let agents = dedup_validated(agents, BusError::InvalidAgentId)?;
    if agents.is_empty() {
        return Err(BusError::EmptyChannel(channel.into()));
    }
    let bus = Bus::open(home, cwd)?;
    let mut reg: AgentRegistry = bus.load("agents.json")?;
    bus.check_agents(&reg, &agents)?;
    let rec = ChannelRecord {
        channel: channel.into(),
        agents,
        updated_at: now_rfc(),
    };
    reg.channels.insert(channel.into(), rec.clone());
    bus.save("agents.json", &reg)?;
    let joined = rec.agents.join(",");
    let det = [
        ("channel", Some(channel)),
        ("agents", Some(joined.as_str())),
    ];
    bus.emit_grp("channel_set", "updated", rec.agents.clone(), &det)?;
    Ok(rec)
}

pub fn list_channels(home: &Path, cwd: &Path) -> Result<Vec<ChannelRecord>, BusError> {
    Ok(Bus::open(home, cwd)?
        .load::<AgentRegistry>("agents.json")?
        .channels
        .into_values()
        .collect())
}

pub fn create_session(
    home: &Path,
    cwd: &Path,
    req: CreateSessionRequest,
) -> Result<TeamSession, BusError> {
    validate_tok(&req.session_id, BusError::InvalidSessionId)?;
    validate_opt(&req.thread_id, BusError::InvalidThreadId)?;
    let agents = dedup_validated(req.agents, BusError::InvalidAgentId)?;
    if agents.is_empty() {
        return Err(BusError::EmptySession(req.session_id));
    }
    let bus = Bus::open(home, cwd)?;
    let reg: AgentRegistry = bus.load("agents.json")?;
    bus.check_agents(&reg, &agents)?;
    let channels = dedup_validated(req.channels, BusError::InvalidChannel)?;
    if let Some(ch) = channels.iter().find(|c| !reg.channels.contains_key(*c)) {
        return Err(BusError::UnknownChannel(ch.clone()));
    }
    let now = now_rfc();
    let mut sess: SessionRegistry = bus.load("sessions.json")?;
    let created_at = sess
        .sessions
        .get(&req.session_id)
        .map_or_else(|| now.clone(), |s| s.created_at.clone());
    let s = TeamSession {
        session_id: req.session_id.clone(),
        title: req.title,
        goal: req.goal,
        agents,
        channels,
        thread_id: req.thread_id,
        status: "active".into(),
        created_at,
        updated_at: now,
    };
    sess.sessions.insert(req.session_id, s.clone());
    bus.save("sessions.json", &sess)?;
    let det = [
        ("session_id", Some(s.session_id.as_str())),
        ("title", Some(s.title.as_str())),
        ("status", Some(s.status.as_str())),
        ("thread_id", s.thread_id.as_deref()),
    ];
    bus.emit_grp("session_create", "created", s.agents.clone(), &det)?;
    Ok(s)
}

pub fn list_sessions(home: &Path, cwd: &Path) -> Result<Vec<TeamSession>, BusError> {
    Ok(Bus::open(home, cwd)?
        .load::<SessionRegistry>("sessions.json")?
        .sessions
        .into_values()
        .collect())
}

pub fn update_session_status(
    home: &Path,
    cwd: &Path,
    session_id: &str,
    status: &str,
) -> Result<TeamSession, BusError> {
    validate_tok(session_id, BusError::InvalidSessionId)?;
    if !matches!(status, "active" | "paused" | "closed") {
        return Err(BusError::InvalidSessionStatus(status.into()));
    }
    let bus = Bus::open(home, cwd)?;
    let mut sess: SessionRegistry = bus.load("sessions.json")?;
    let s = sess
        .sessions
        .get_mut(session_id)
        .ok_or_else(|| BusError::UnknownSession(session_id.into()))?;
    s.status = status.into();
    s.updated_at = now_rfc();
    let s = s.clone();
    bus.save("sessions.json", &sess)?;
    let det = [
        ("session_id", Some(s.session_id.as_str())),
        ("status", Some(s.status.as_str())),
    ];
    bus.emit_grp("session_status", status, s.agents.clone(), &det)?;
    Ok(s)
}

pub fn send_channel(
    home: &Path,
    cwd: &Path,
    from: String,
    channel: String,
    message: String,
    thread_id: Option<String>,
) -> Result<SendReport, BusError> {
    validate_tok(&channel, BusError::InvalidChannel)?;
    let rec = Bus::open(home, cwd)?
        .load::<AgentRegistry>("agents.json")?
        .channels
        .remove(&channel)
        .ok_or_else(|| BusError::UnknownChannel(channel.clone()))?;
    send(
        home,
        cwd,
        SendRequest {
            from,
            targets: rec.agents,
            message,
            operation: SendOperation::Broadcast,
            thread_id,
            channel: Some(channel),
        },
    )
}

pub fn tmux_peek_agent(
    home: &Path,
    cwd: &Path,
    agent_id: &str,
    lines: usize,
) -> Result<TmuxPeek, BusError> {
    validate_tok(agent_id, BusError::InvalidAgentId)?;
    if !(1..=500).contains(&lines) {
        return Err(BusError::InvalidLineCount(lines));
    }
    let rec = Bus::open(home, cwd)?
        .load::<AgentRegistry>("agents.json")?
        .agents
        .remove(agent_id)
        .ok_or_else(|| BusError::UnknownAgent(agent_id.into()))?;
    if rec.transport != "tmux" {
        return Err(BusError::NotTmuxAgent(agent_id.into()));
    }
    let target = rec.tmux_target.ok_or(BusError::TmuxTargetRequired)?;
    let out = Command::new("tmux")
        .args([
            "capture-pane",
            "-t",
            &target,
            "-p",
            "-S",
            &format!("-{lines}"),
        ])
        .output()?;
    if !out.status.success() {
        return Err(BusError::TmuxCaptureFailed(exit_str(out.status)));
    }
    Ok(TmuxPeek {
        agent_id: agent_id.into(),
        tmux_target: target,
        lines,
        content: String::from_utf8_lossy(&out.stdout).into_owned(),
    })
}

pub fn doctor(
    home: &Path,
    cwd: &Path,
    now: Option<&str>,
    probe_tmux: bool,
) -> Result<DoctorReport, BusError> {
    let now_secs = match now {
        Some(raw) => parse_rfc3339(raw).ok_or_else(|| BusError::InvalidTimestamp(raw.into()))?,
        None => current_unix_secs() as i64,
    };
    let bus = Bus::open(home, cwd)?;
    let reg: AgentRegistry = bus.load("agents.json")?;
    let channel_count = reg.channels.len();
    let statuses = bus.statuses(reg, now_secs)?;
    let session_count = bus.load::<SessionRegistry>("sessions.json")?.sessions.len();
    let pending_deliveries = list_delivery_statuses(home, cwd, None)?
        .iter()
        .filter(|d| d.status == "pending")
        .count();
    let stale_agents = statuses.iter().filter(|s| s.presence == "stale").count();
    let never_seen_agents = statuses
        .iter()
        .filter(|s| s.presence == "never_seen")
        .count();

    let mut warnings = Vec::new();
    if statuses.is_empty() {
        warnings.push("no registered agents".into());
    }
    for (n, lbl) in [
        (stale_agents, "stale agents"),
        (pending_deliveries, "pending deliveries"),
        (never_seen_agents, "never seen agents"),
    ] {
        if n > 0 {
            warnings.push(format!("{lbl}: {n}"));
        }
    }
    let mut tmux = Vec::new();
    for s in statuses.iter().filter(|s| s.record.transport == "tmux") {
        let id = &s.record.agent_id;
        let (tmux_target, status, detail) = match s.record.tmux_target.clone() {
            None => {
                warnings.push(format!("tmux agent {id} has no target"));
                (String::new(), "missing_target", None)
            }
            Some(t) => {
                let (st, det) = if !probe_tmux {
                    ("not_probed", None)
                } else {
                    match Command::new("tmux")
                        .args(["has-session", "-t", &t])
                        .status()
                    {
                        Ok(s) if s.success() => ("ok", None),
                        Ok(s) => ("failed", Some(exit_str(s))),
                        Err(e) => ("failed", Some(e.to_string())),
                    }
                };
                if st == "failed" {
                    warnings.push(format!("tmux target failed: {id} {t}"));
                }
                (t, st, det)
            }
        };
        tmux.push(TmuxProbeReport {
            agent_id: id.clone(),
            tmux_target,
            status: status.into(),
            detail,
        });
    }
    Ok(DoctorReport {
        status: if warnings.is_empty() { "ok" } else { "warning" }.into(),
        agent_count: statuses.len(),
        channel_count,
        session_count,
        stale_agents,
        never_seen_agents,
        pending_deliveries,
        warnings,
        tmux,
    })
}

pub fn build_handoff_summary(
    home: &Path,
    cwd: &Path,
    f: HandoffFilters,
) -> Result<HandoffSummary, BusError> {
    validate_opt(&f.thread_id, BusError::InvalidThreadId)?;
    validate_opt(&f.channel, BusError::InvalidChannel)?;
    validate_opt(&f.session_id, BusError::InvalidSessionId)?;
    let limit = f.limit.unwrap_or(20);
    let eq = |w: &Option<String>, g: Option<&String>| w.is_none() || w.as_ref() == g;
    let sessions: Vec<_> = list_sessions(home, cwd)?
        .into_iter()
        .filter(|s| {
            eq(&f.session_id, Some(&s.session_id))
                && eq(&f.thread_id, s.thread_id.as_ref())
                && f.channel.as_ref().is_none_or(|c| s.channels.contains(c))
        })
        .collect();
    let agents = list_agent_status_at(home, cwd, None)?
        .into_iter()
        .map(|s| AgentStatusSummary {
            agent_id: s.record.agent_id,
            tool: s.record.tool,
            presence: s.presence,
            pending_count: s.pending_count,
        })
        .collect();
    let pending_deliveries = list_delivery_statuses(home, cwd, None)?
        .into_iter()
        .filter(|d| {
            d.status == "pending"
                && eq(&f.thread_id, d.thread_id.as_ref())
                && eq(&f.channel, d.channel.as_ref())
        })
        .collect();
    let recent_events = list_events(home, cwd, Some(limit))?
        .into_iter()
        .filter(|ev| {
            let tok = f.thread_id.as_ref().is_none_or(|t| {
                ev.details.get("thread_id") == Some(t)
                    || ev.details.get("session_id").is_some_and(|sid| {
                        sessions
                            .iter()
                            .any(|s| &s.session_id == sid && s.thread_id.as_ref() == Some(t))
                    })
            });
            tok && eq(&f.channel, ev.details.get("channel"))
                && eq(&f.session_id, ev.details.get("session_id"))
        })
        .collect();
    Ok(HandoffSummary {
        filters: HandoffSummaryFilters {
            thread_id: f.thread_id,
            channel: f.channel,
            session_id: f.session_id,
            limit,
        },
        sessions,
        agents,
        pending_deliveries,
        recent_events,
    })
}

pub fn capture_handoff_to_memory(
    db: Option<&Database>,
    home: &Path,
    cwd: &Path,
    req: CoworkCaptureRequest,
) -> Result<CoworkCaptureReport, BusError> {
    if req.summary_source != "handoff" {
        return Err(BusError::UnsupportedCaptureSource(req.summary_source));
    }
    let summary = build_handoff_summary(
        home,
        cwd,
        HandoffFilters {
            thread_id: req.thread_id,
            channel: req.channel,
            session_id: req.session_id,
            limit: Some(50),
        },
    )?;
    let id = next_id("cowork-capture");
    let mut content = format!(
        "# Cowork Handoff Capture\n\ncapture_id: {id}\nproject: {}\nsummary_source: handoff\n\n",
        cwd.display()
    );
    if let Some(note) = req.note.as_deref() {
        let _ = write!(content, "## Note\n\n{note}\n\n");
    }
    let _ = write!(
        content,
        "## Handoff Summary\n\n{}",
        format_handoff_plain(&summary)
    );
    let source_file = format!("cowork-capture://{id}");
    let drawer_id = build_bootstrap_evidence_drawer_id(
        &req.wing,
        req.room.as_deref(),
        &content,
        &SourceType::Manual,
        Some(&source_file),
    );
    if req.execute {
        let db = db.ok_or(BusError::MissingCaptureDatabase)?;
        db.insert_drawer(&Drawer::new_bootstrap_evidence(BootstrapEvidenceArgs {
            id: drawer_id.clone(),
            content: content.clone(),
            wing: req.wing.clone(),
            room: req.room.clone(),
            source_file: Some(source_file),
            source_type: SourceType::Manual,
            added_at: current_timestamp(),
            chunk_index: Some(0),
            importance: 3,
        }))?;
    }
    Ok(CoworkCaptureReport {
        writes: req.execute,
        drawer_id: Some(drawer_id),
        wing: req.wing,
        room: req.room,
        source: "handoff".into(),
        content,
    })
}

pub fn send(home: &Path, cwd: &Path, req: SendRequest) -> Result<SendReport, BusError> {
    validate_tok(&req.from, BusError::InvalidAgentId)?;
    validate_opt(&req.thread_id, BusError::InvalidThreadId)?;
    validate_opt(&req.channel, BusError::InvalidChannel)?;
    if req.message.len() > MAX_MESSAGE_SIZE {
        return Err(BusError::MessageTooLarge(req.message.len()));
    }
    let targets = dedup_validated(req.targets, BusError::InvalidAgentId)?;
    if targets.contains(&req.from) {
        return Err(BusError::SelfSend(req.from));
    }
    let bus = Bus::open(home, cwd)?;
    let reg: AgentRegistry = bus.load("agents.json")?;
    let src = reg
        .agents
        .get(&req.from)
        .ok_or_else(|| BusError::UnknownSource(req.from.clone()))?;
    let recs: Vec<_> = targets
        .iter()
        .map(|t| {
            reg.agents
                .get(t)
                .cloned()
                .ok_or_else(|| BusError::UnknownTarget(t.clone()))
        })
        .collect::<Result<_, _>>()?;
    let (pushed_at, preview) = (now_rfc(), message_preview(&req.message));
    let ev_type = match req.operation {
        SendOperation::Send => "send",
        SendOperation::Broadcast => "broadcast",
    };
    let mut delivered = Vec::new();
    for target in recs {
        let emit_send = |st: &str, extra: &[(&str, &str)]| {
            let mut det: Vec<(&str, Option<&str>)> =
                extra.iter().map(|&(k, v)| (k, Some(v))).collect();
            det.extend([
                ("thread_id", req.thread_id.as_deref()),
                ("channel", req.channel.as_deref()),
            ]);
            let ev = mk_event(
                ev_type,
                st,
                Some(&src.agent_id),
                vec![target.agent_id.clone()],
                Some(&target.transport),
                Some(&preview),
                &det,
            );
            bus.log(ev)
        };
        let (inbox_path, inbox_size_after, tmux_target, ev) = match target.transport.as_str() {
            "inbox" => {
                let path = bus.inbox(&target.agent_id);
                let msg = InboxMessage {
                    pushed_at: pushed_at.clone(),
                    from: src.agent_id.clone(),
                    content: req.message.clone(),
                    thread_id: req.thread_id.clone(),
                    channel: req.channel.clone(),
                    message_id: None,
                };
                let size = append_inbox_jsonl(&path, &msg).map_err(|e| match e {
                    InboxError::InboxFull {
                        current_count,
                        current_bytes,
                    } => BusError::InboxFull {
                        current_count,
                        current_bytes,
                    },
                    other => BusError::LegacyInbox(other),
                })?;
                let (ps, sz) = (path.to_string_lossy().into_owned(), size.to_string());
                let ev = emit_send(
                    "delivered",
                    &[("inbox_path", &ps), ("inbox_size_after", &sz)],
                )?;
                (Some(path), Some(size), None, ev)
            }
            "tmux" => {
                let tt = target
                    .tmux_target
                    .as_deref()
                    .ok_or(BusError::TmuxTargetRequired)?;
                let env = format!(
                    "[mempal bus from {} to {}] {}",
                    src.agent_id, target.agent_id, req.message
                );
                let res = Command::new("tmux")
                    .args(["send-keys", "-t", tt, "--", &env, "Enter"])
                    .status()
                    .map_err(BusError::from)
                    .and_then(|s| {
                        s.success()
                            .then_some(())
                            .ok_or_else(|| BusError::TmuxFailed(exit_str(s)))
                    });
                if let Err(err) = res {
                    let es = err.to_string();
                    let _ = emit_send("failed", &[("tmux_target", tt), ("error", &es)]);
                    return Err(err);
                }
                let ev = emit_send("delivered", &[("tmux_target", tt)])?;
                (None, None, Some(tt.to_string()), ev)
            }
            other => return Err(BusError::UnsupportedTransport(other.into())),
        };
        delivered.push(DeliveryReport {
            message_id: ev.event_id,
            target_agent_id: target.agent_id,
            transport: target.transport,
            inbox_path,
            inbox_size_after,
            tmux_target,
            thread_id: req.thread_id.clone(),
            channel: req.channel.clone(),
        });
    }
    Ok(SendReport { delivered })
}

pub fn drain_agent(home: &Path, cwd: &Path, agent_id: &str) -> Result<Vec<InboxMessage>, BusError> {
    validate_tok(agent_id, BusError::InvalidAgentId)?;
    let bus = Bus::open(home, cwd)?;
    if !bus
        .load::<AgentRegistry>("agents.json")?
        .agents
        .contains_key(agent_id)
    {
        return Err(BusError::UnknownAgent(agent_id.into()));
    }
    let (msgs, bytes) = drain_jsonl_file(&bus.inbox(agent_id))?.unwrap_or_default();
    let (cs, bs) = (msgs.len().to_string(), bytes.to_string());
    bus.emit_self(
        "drain",
        "drained",
        agent_id,
        "inbox",
        &[("drained_count", Some(&cs)), ("drained_bytes", Some(&bs))],
    )?;
    Ok(msgs)
}

pub fn list_events(
    home: &Path,
    cwd: &Path,
    limit: Option<usize>,
) -> Result<Vec<BusEvent>, BusError> {
    let path = Bus::open(home, cwd)?.0.join("events.jsonl");
    if !path.exists() {
        return Ok(Vec::new());
    }
    let mut events = fs::read_to_string(path)?
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(serde_json::from_str::<BusEvent>)
        .collect::<Result<Vec<_>, _>>()?;
    if let Some(lim) = limit
        && events.len() > lim
    {
        events.drain(0..events.len() - lim);
    }
    Ok(events)
}

pub fn list_delivery_statuses(
    home: &Path,
    cwd: &Path,
    agent_id: Option<&str>,
) -> Result<Vec<DeliveryStatus>, BusError> {
    if let Some(id) = agent_id {
        validate_tok(id, BusError::InvalidAgentId)?;
    }
    let (mut statuses, mut by_id) = (
        Vec::<DeliveryStatus>::new(),
        BTreeMap::<String, usize>::new(),
    );
    for ev in list_events(home, cwd, None)? {
        match (ev.event_type.as_str(), ev.status.as_str()) {
            ("send" | "broadcast", "delivered" | "failed") => {
                let status = if ev.status == "failed" {
                    "failed"
                } else {
                    "pending"
                };
                for target in &ev.target_agent_ids {
                    by_id.insert(ev.event_id.clone(), statuses.len());
                    statuses.push(DeliveryStatus {
                        message_id: ev.event_id.clone(),
                        event_type: ev.event_type.clone(),
                        status: status.into(),
                        from: ev.actor_agent_id.clone().unwrap_or_default(),
                        target_agent_id: target.clone(),
                        transport: ev.transport.clone().unwrap_or_default(),
                        message_preview: ev.message_preview.clone(),
                        thread_id: ev.details.get("thread_id").cloned(),
                        channel: ev.details.get("channel").cloned(),
                        delivered_at: ev.occurred_at.clone(),
                        updated_at: ev.occurred_at.clone(),
                        acked_by: None,
                    });
                }
            }
            ("drain", "drained") => {
                let Some(target) = ev.target_agent_ids.first() else {
                    continue;
                };
                let n = ev
                    .details
                    .get("drained_count")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
                for st in statuses
                    .iter_mut()
                    .filter(|s| s.target_agent_id == *target && s.status == "pending")
                    .take(n)
                {
                    st.status = "drained".into();
                    st.updated_at = ev.occurred_at.clone();
                }
            }
            ("ack", "acked") => {
                if let Some(&i) = ev
                    .details
                    .get("delivery_event_id")
                    .and_then(|id| by_id.get(id))
                {
                    statuses[i].status = "acked".into();
                    statuses[i].updated_at = ev.occurred_at;
                    statuses[i].acked_by = ev.actor_agent_id;
                }
            }
            _ => {}
        }
    }
    if let Some(id) = agent_id {
        statuses.retain(|s| s.target_agent_id == id);
    }
    Ok(statuses)
}

pub fn ack_delivery(
    home: &Path,
    cwd: &Path,
    agent_id: &str,
    message_id: &str,
) -> Result<DeliveryStatus, BusError> {
    validate_tok(agent_id, BusError::InvalidAgentId)?;
    let bus = Bus::open(home, cwd)?;
    if !bus
        .load::<AgentRegistry>("agents.json")?
        .agents
        .contains_key(agent_id)
    {
        return Err(BusError::UnknownAgent(agent_id.into()));
    }
    let mut d = list_delivery_statuses(home, cwd, None)?
        .into_iter()
        .find(|s| s.message_id == message_id)
        .ok_or_else(|| BusError::UnknownDelivery(message_id.into()))?;
    if d.target_agent_id != agent_id {
        return Err(BusError::DeliveryTargetMismatch {
            message_id: message_id.into(),
            target_agent_id: d.target_agent_id,
            agent_id: agent_id.into(),
        });
    }
    if d.status == "failed" {
        return Err(BusError::CannotAckFailed(message_id.into()));
    }
    if d.status != "acked" {
        let ev = bus.emit_self(
            "ack",
            "acked",
            agent_id,
            &d.transport,
            &[("delivery_event_id", Some(message_id))],
        )?;
        d.status = "acked".into();
        d.updated_at = ev.occurred_at;
        d.acked_by = Some(agent_id.into());
    }
    Ok(d)
}

pub fn format_agent_plain(agent_id: &str, messages: &[InboxMessage]) -> String {
    if messages.is_empty() {
        return String::new();
    }
    let s = if messages.len() == 1 { "" } else { "s" };
    let mut out = format!(
        "[Multi-agent cowork inbox for {agent_id} ({} message{s} since last check):]\n",
        messages.len()
    );
    for m in messages {
        let meta: Vec<_> = [("thread", &m.thread_id), ("channel", &m.channel)]
            .into_iter()
            .filter_map(|(k, v)| v.as_deref().map(|val| format!("{k}={val}")))
            .collect();
        let tag = if meta.is_empty() {
            String::new()
        } else {
            format!(" [{}]", meta.join(" "))
        };
        let _ = writeln!(out, "- {} from {}{tag}: {}", m.pushed_at, m.from, m.content);
    }
    out.push_str("[End multi-agent cowork inbox]\n");
    out
}

pub fn format_events_plain(events: &[BusEvent]) -> String {
    let mut out = String::new();
    for e in events {
        let (a, tg, tr) = (
            opt(&e.actor_agent_id),
            join_dash(&e.target_agent_ids),
            opt(&e.transport),
        );
        let (pr, dt) = (opt(&e.message_preview), fmt_details(&e.details));
        let _ = writeln!(
            out,
            "{} {} type={} status={} actor={a} targets={tg} transport={tr} preview={pr} details={dt}",
            e.event_id, e.occurred_at, e.event_type, e.status
        );
    }
    out
}

pub fn format_delivery_statuses_plain(deliveries: &[DeliveryStatus]) -> String {
    let mut out = String::new();
    for d in deliveries {
        let (th, ch, pr) = (opt(&d.thread_id), opt(&d.channel), opt(&d.message_preview));
        let _ = writeln!(
            out,
            "{} {} status={} from={} target={} transport={} thread={th} channel={ch} preview={pr}",
            d.message_id, d.updated_at, d.status, d.from, d.target_agent_id, d.transport
        );
    }
    out
}

pub fn format_doctor_plain(r: &DoctorReport) -> String {
    let (st, ag, ch, se) = (&r.status, r.agent_count, r.channel_count, r.session_count);
    let (sa, ns, pd) = (r.stale_agents, r.never_seen_agents, r.pending_deliveries);
    let mut out = format!(
        "status={st} agents={ag} channels={ch} sessions={se} stale_agents={sa} never_seen_agents={ns} pending_deliveries={pd}\n"
    );
    for w in &r.warnings {
        let _ = writeln!(out, "warning: {w}");
    }
    for p in &r.tmux {
        let det = opt(&p.detail);
        let _ = writeln!(
            out,
            "tmux agent={} target={} status={} detail={det}",
            p.agent_id, p.tmux_target, p.status
        );
    }
    out
}

pub fn format_sessions_plain(sessions: &[TeamSession]) -> String {
    if sessions.is_empty() {
        return "no sessions\n".into();
    }
    let mut out = String::new();
    for s in sessions {
        let (ag, ch, th) = (
            s.agents.join(","),
            join_dash(&s.channels),
            opt(&s.thread_id),
        );
        let _ = writeln!(
            out,
            "{} status={} title={} agents={ag} channels={ch} thread={th} updated_at={}",
            s.session_id, s.status, s.title, s.updated_at
        );
        if let Some(goal) = &s.goal {
            let _ = writeln!(out, "  goal={goal}");
        }
    }
    out
}

pub fn format_handoff_plain(s: &HandoffSummary) -> String {
    let (ft, fc, fs, lim) = (
        opt(&s.filters.thread_id),
        opt(&s.filters.channel),
        opt(&s.filters.session_id),
        s.filters.limit,
    );
    let mut out = format!(
        "Cowork Handoff Summary\nfilters thread={ft} channel={fc} session={fs} limit={lim}\n\n"
    );
    let active: Vec<_> = s.sessions.iter().filter(|x| x.status == "active").collect();
    write_section(&mut out, "Active sessions", &active, |o, x| {
        let (ag, th, gl) = (x.agents.join(","), opt(&x.thread_id), opt(&x.goal));
        let _ = writeln!(
            o,
            "- {} [{}] agents={ag} thread={th} goal={gl}",
            x.session_id, x.title
        );
    });
    write_section(&mut out, "\nAgents", &s.agents, |o, a| {
        let _ = writeln!(
            o,
            "- {} tool={} presence={} pending={}",
            a.agent_id, a.tool, a.presence, a.pending_count
        );
    });
    write_section(
        &mut out,
        "\nPending deliveries",
        &s.pending_deliveries,
        |o, d| {
            let (th, ch, pr) = (opt(&d.thread_id), opt(&d.channel), opt(&d.message_preview));
            let _ = writeln!(
                o,
                "- {} from={} target={} thread={th} channel={ch} preview={pr}",
                d.message_id, d.from, d.target_agent_id
            );
        },
    );
    write_section(&mut out, "\nRecent events", &s.recent_events, |o, e| {
        let (ac, tg, dt) = (
            opt(&e.actor_agent_id),
            e.target_agent_ids.join(","),
            fmt_details(&e.details),
        );
        let _ = writeln!(
            o,
            "- {} type={} status={} actor={ac} targets={tg} details={dt}",
            e.event_id, e.event_type, e.status
        );
    });
    out
}

pub fn format_capture_plain(r: &CoworkCaptureReport) -> String {
    let (did, rm) = (opt(&r.drawer_id), opt(&r.room));
    format!(
        "writes={} drawer_id={did} wing={} room={rm} source={}\n",
        r.writes, r.wing, r.source
    )
}

fn mk_event(
    ty: &str,
    st: &str,
    actor: Option<&str>,
    targets: Vec<String>,
    tr: Option<&str>,
    preview: Option<&str>,
    det: &[(&str, Option<&str>)],
) -> BusEvent {
    BusEvent {
        event_id: next_id("evt"),
        occurred_at: now_rfc(),
        event_type: ty.into(),
        status: st.into(),
        actor_agent_id: actor.map(str::to_string),
        target_agent_ids: targets,
        transport: tr.map(str::to_string),
        message_preview: preview.map(str::to_string),
        details: det
            .iter()
            .filter_map(|&(k, v)| v.map(|s| (k.into(), s.into())))
            .collect(),
    }
}

fn dedup_validated(
    items: Vec<String>,
    err: fn(String) -> BusError,
) -> Result<Vec<String>, BusError> {
    let (mut seen, mut out) = (BTreeSet::new(), Vec::new());
    for item in items {
        validate_tok(&item, err)?;
        if seen.insert(item.clone()) {
            out.push(item);
        }
    }
    Ok(out)
}

fn next_id(prefix: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!(
        "{prefix}-{nanos}-{}",
        BUS_EVENT_COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

fn exit_str(st: ExitStatus) -> String {
    st.code().map_or_else(|| st.to_string(), |c| c.to_string())
}

fn message_preview(msg: &str) -> String {
    let flat = msg.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out: String = flat.chars().take(MAX_PREVIEW_CHARS).collect();
    if flat.chars().count() > MAX_PREVIEW_CHARS {
        out.push_str("...");
    }
    out
}

fn opt(v: &Option<String>) -> &str {
    v.as_deref().unwrap_or("-")
}

fn join_dash(items: &[String]) -> String {
    if items.is_empty() {
        "-".into()
    } else {
        items.join(",")
    }
}

fn fmt_details(details: &BTreeMap<String, String>) -> String {
    if details.is_empty() {
        "-".into()
    } else {
        details
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join(",")
    }
}

fn write_section<T>(
    out: &mut String,
    heading: &str,
    items: &[T],
    mut render: impl FnMut(&mut String, &T),
) {
    let _ = writeln!(out, "{heading}:");
    if items.is_empty() {
        out.push_str("- none\n");
    } else {
        for item in items {
            render(out, item);
        }
    }
}
