//! Multi-agent cowork bus for concrete agent instances.

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as FmtWrite;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;
use thiserror::Error;

use crate::core::{
    anchor,
    db::{Database, DbError},
    types::{BootstrapEvidenceArgs, Drawer, Provenance, SourceType},
    utils::{
        build_bootstrap_drawer_id_from_parts_with_source_file, current_timestamp,
        current_unix_nanos, current_unix_secs, evidence_identity_parts,
    },
};
use crate::dto;

use super::inbox::{
    InboxError, InboxMessage, MAX_MESSAGE_SIZE, MAX_PENDING_MESSAGES, MAX_TOTAL_INBOX_BYTES,
    append_inbox_jsonl, append_raw_line, drain_jsonl_file, encode_project_identity,
    non_empty_lines, project_identity, read_inbox_stats, read_optional,
};
use super::peek::{format_rfc3339, parse_rfc3339};

const MAX_PREVIEW_CHARS: usize = 200;
const PRESENCE_STALE_SECS: i64 = 10 * 60;
const AGENTS_FILE: &str = "agents.json";
const SESSIONS_FILE: &str = "sessions.json";
static BUS_EVENT_COUNTER: AtomicU64 = AtomicU64::new(0);

pub type Result<T> = std::result::Result<T, BusError>;

#[derive(Debug, Error)]
pub enum BusError {
    #[error("{0}")]
    Invalid(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("db error: {0}")]
    Db(#[from] DbError),
    #[error("legacy inbox error: {0}")]
    LegacyInbox(#[from] InboxError),
}

macro_rules! bail_bus {
    ($($arg:tt)*) => { return Err(BusError::Invalid(format!($($arg)*))) };
}

fn unknown(kind: &str, id: &str) -> BusError {
    BusError::Invalid(format!("unknown {kind} `{id}`"))
}

#[derive(Debug, Clone, Copy)]
pub enum SendOperation {
    Send,
    Broadcast,
}

dto! {
    #[derive(Serialize, Deserialize)]
    struct AgentRecord {
        agent_id: String, tool: String, transport: String, tmux_target: Option<String>,
        registered_at: String, updated_at: String, #[serde(default)] last_seen_at: Option<String>,
    }
    #[derive(Serialize, Deserialize, Default)]
    struct AgentRegistry {
        agents: BTreeMap<String, AgentRecord>,
        #[serde(default)] channels: BTreeMap<String, ChannelRecord>,
    }
    #[derive(Serialize, Deserialize)]
    struct ChannelRecord { channel: String, agents: Vec<String>, updated_at: String }
    struct RegisterAgentRequest {
        agent_id: String, tool: String, transport: String, tmux_target: Option<String>,
    }
    struct SendRequest {
        from: String, targets: Vec<String>, message: String, operation: SendOperation,
        thread_id: Option<String>, channel: Option<String>,
    }
    struct SendReport { delivered: Vec<DeliveryReport> }
    struct DeliveryReport {
        message_id: String, target_agent_id: String, transport: String,
        inbox_path: Option<PathBuf>, inbox_size_after: Option<u64>,
        tmux_target: Option<String>, thread_id: Option<String>, channel: Option<String>,
    }
    struct AgentStatus {
        record: AgentRecord, presence: String, pending_count: usize, pending_bytes: u64,
        preview: Vec<InboxMessage>,
    }
    #[derive(Serialize, Deserialize)]
    struct BusEvent {
        event_id: String, occurred_at: String, event_type: String, status: String,
        actor_agent_id: Option<String>, target_agent_ids: Vec<String>,
        transport: Option<String>, message_preview: Option<String>,
        details: BTreeMap<String, String>,
    }
    #[derive(Serialize, Deserialize)]
    struct DeliveryStatus {
        message_id: String, event_type: String, status: String, from: String,
        target_agent_id: String, transport: String, message_preview: Option<String>,
        thread_id: Option<String>, channel: Option<String>,
        delivered_at: String, updated_at: String, acked_by: Option<String>,
    }
    #[derive(Serialize, Deserialize)]
    struct TmuxPeek { agent_id: String, tmux_target: String, lines: usize, content: String }
    #[derive(Serialize, Deserialize)]
    struct DoctorReport {
        status: String, agent_count: usize, channel_count: usize, session_count: usize,
        stale_agents: usize, never_seen_agents: usize, pending_deliveries: usize,
        warnings: Vec<String>, tmux: Vec<TmuxProbeReport>,
    }
    #[derive(Serialize, Deserialize)]
    struct TmuxProbeReport {
        agent_id: String, tmux_target: String, status: String, detail: Option<String>,
    }
    #[derive(Serialize, Deserialize, Default)]
    struct SessionRegistry { sessions: BTreeMap<String, TeamSession> }
    #[derive(Serialize, Deserialize)]
    struct TeamSession {
        session_id: String, title: String, goal: Option<String>, agents: Vec<String>,
        channels: Vec<String>, thread_id: Option<String>, status: String,
        created_at: String, updated_at: String,
    }
    struct CreateSessionRequest {
        session_id: String, title: String, goal: Option<String>,
        agents: Vec<String>, channels: Vec<String>, thread_id: Option<String>,
    }
    #[derive(Default)]
    struct HandoffFilters {
        thread_id: Option<String>, channel: Option<String>,
        session_id: Option<String>, limit: Option<usize>,
    }
    #[derive(Serialize, Deserialize)]
    struct HandoffSummary {
        filters: HandoffSummaryFilters, sessions: Vec<TeamSession>,
        agents: Vec<AgentStatusSummary>, pending_deliveries: Vec<DeliveryStatus>,
        recent_events: Vec<BusEvent>,
    }
    #[derive(Serialize, Deserialize)]
    struct HandoffSummaryFilters {
        thread_id: Option<String>, channel: Option<String>,
        session_id: Option<String>, limit: usize,
    }
    #[derive(Serialize, Deserialize)]
    struct AgentStatusSummary {
        agent_id: String, tool: String, presence: String, pending_count: usize,
    }
    struct CoworkCaptureRequest {
        summary_source: String, wing: String, room: Option<String>, thread_id: Option<String>,
        channel: Option<String>, session_id: Option<String>, note: Option<String>, execute: bool,
    }
    #[derive(Serialize, Deserialize)]
    struct CoworkCaptureReport {
        writes: bool, drawer_id: Option<String>, wing: String, room: Option<String>,
        source: String, content: String,
    }
}

struct EmitEvent<'a> {
    event_type: &'a str,
    status: &'a str,
    actor: Option<&'a str>,
    targets: Vec<String>,
    transport: Option<&'a str>,
    preview: Option<&'a str>,
    details: &'a [(&'a str, Option<&'a str>)],
}

struct Bus(PathBuf);

impl Bus {
    fn open(home: &Path, cwd: &Path) -> Result<Self> {
        let enc = encode_project_identity(&project_identity(cwd))?;
        Ok(Self(home.join("cowork-bus").join(enc)))
    }

    fn inbox(&self, id: &str) -> PathBuf {
        self.0.join("inbox").join(format!("{id}.jsonl"))
    }

    fn load<T: Default + DeserializeOwned>(&self, file: &str) -> Result<T> {
        match read_optional(&self.0.join(file))? {
            Some(s) if !s.trim().is_empty() => Ok(serde_json::from_str(&s)?),
            _ => Ok(T::default()),
        }
    }

    fn edit<T: Default + Serialize + DeserializeOwned, R>(
        &self,
        file: &str,
        f: impl FnOnce(&mut T) -> Result<R>,
    ) -> Result<R> {
        let mut val: T = self.load(file)?;
        let out = f(&mut val)?;
        let p = self.0.join(file);
        if let Some(dir) = p.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::write(p, serde_json::to_string_pretty(&val)?)?;
        Ok(out)
    }

    fn require_agent(&self, id: &str) -> Result<AgentRecord> {
        validate_tok("agent id", id)?;
        self.load::<AgentRegistry>(AGENTS_FILE)?
            .agents
            .remove(id)
            .ok_or_else(|| unknown("agent", id))
    }

    fn emit(&self, input: EmitEvent<'_>) -> Result<BusEvent> {
        let details = input
            .details
            .iter()
            .filter_map(|&(key, value)| value.map(|val| (key.into(), val.into())))
            .collect();
        let event = BusEvent {
            event_id: next_id("evt"),
            occurred_at: now_rfc(),
            event_type: input.event_type.into(),
            status: input.status.into(),
            actor_agent_id: input.actor.map(str::to_string),
            target_agent_ids: input.targets,
            transport: input.transport.map(str::to_string),
            message_preview: input.preview.map(str::to_string),
            details,
        };
        append_raw_line(
            &self.0.join("events.jsonl"),
            &serde_json::to_string(&event)?,
        )?;
        Ok(event)
    }

    fn emit_self(
        &self,
        event_type: &str,
        status: &str,
        agent_id: &str,
        transport: &str,
        details: &[(&str, Option<&str>)],
    ) -> Result<BusEvent> {
        self.emit(EmitEvent {
            event_type,
            status,
            actor: Some(agent_id),
            targets: vec![agent_id.into()],
            transport: Some(transport),
            preview: None,
            details,
        })
    }

    fn emit_group(
        &self,
        event_type: &str,
        status: &str,
        targets: Vec<String>,
        details: &[(&str, Option<&str>)],
    ) -> Result<BusEvent> {
        self.emit(EmitEvent {
            event_type,
            status,
            actor: None,
            targets,
            transport: None,
            preview: None,
            details,
        })
    }

    fn statuses(&self, reg: AgentRegistry, now_secs: i64) -> Result<Vec<AgentStatus>> {
        reg.agents
            .into_values()
            .map(|record| {
                validate_tok("agent id", &record.agent_id)?;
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
                };
                Ok(AgentStatus {
                    record,
                    presence: presence.into(),
                    pending_count,
                    pending_bytes,
                    preview,
                })
            })
            .collect()
    }

    fn events(&self, limit: Option<usize>) -> Result<Vec<BusEvent>> {
        let Some(raw) = read_optional(&self.0.join("events.jsonl"))? else {
            return Ok(Vec::new());
        };
        let mut events: Vec<BusEvent> = non_empty_lines(&raw)
            .map(serde_json::from_str)
            .collect::<std::result::Result<_, _>>()?;
        if let Some(lim) = limit {
            if events.len() > lim {
                events.drain(0..events.len() - lim);
            }
        }
        Ok(events)
    }

    fn deliveries(&self, agent_id: Option<&str>) -> Result<Vec<DeliveryStatus>> {
        let (mut statuses, mut by_id) = (Vec::new(), BTreeMap::new());
        for ev in self.events(None)? {
            match (ev.event_type.as_str(), ev.status.as_str()) {
                ("send" | "broadcast", "delivered" | "failed") => {
                    let st = if ev.status == "failed" {
                        "failed"
                    } else {
                        "pending"
                    };
                    for target in &ev.target_agent_ids {
                        by_id.insert(ev.event_id.clone(), statuses.len());
                        statuses.push(DeliveryStatus {
                            message_id: ev.event_id.clone(),
                            event_type: ev.event_type.clone(),
                            status: st.into(),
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
                    for s in statuses
                        .iter_mut()
                        .filter(|s| s.target_agent_id == *target && s.status == "pending")
                        .take(n)
                    {
                        s.status = "drained".into();
                        s.updated_at = ev.occurred_at.clone();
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
}

fn now_rfc() -> String {
    format_rfc3339(SystemTime::now())
}

fn parse_now_secs(now: Option<&str>) -> Result<i64> {
    let Some(raw) = now else {
        return Ok(current_unix_secs() as i64);
    };
    parse_rfc3339(raw)
        .ok_or_else(|| BusError::Invalid(format!("invalid timestamp `{raw}`: expected RFC3339")))
}

fn validate_tok(kind: &str, v: &str) -> Result<()> {
    let ok = !v.is_empty()
        && v.len() <= 64
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'));
    if !ok {
        bail_bus!("invalid {kind} `{v}`: expected 1-64 ASCII letters, digits, `_`, `-`, or `.`");
    }
    Ok(())
}

fn validate_opt(kind: &str, v: &Option<String>) -> Result<()> {
    v.as_deref().map_or(Ok(()), |s| validate_tok(kind, s))
}

fn check_agents(reg: &AgentRegistry, agents: &[String]) -> Result<()> {
    match agents.iter().find(|id| !reg.agents.contains_key(*id)) {
        Some(id) => Err(unknown("agent", id)),
        None => Ok(()),
    }
}

pub fn register_agent(home: &Path, cwd: &Path, req: RegisterAgentRequest) -> Result<AgentRecord> {
    validate_tok("agent id", &req.agent_id)?;
    validate_tok("tool name", &req.tool)?;
    match req.transport.as_str() {
        "inbox" => {}
        "tmux"
            if req
                .tmux_target
                .as_deref()
                .is_some_and(|t| !t.trim().is_empty()) => {}
        "tmux" => bail_bus!("tmux_target is required when transport=tmux"),
        other => bail_bus!("unsupported transport `{other}`: expected inbox|tmux"),
    }
    let (bus, now) = (Bus::open(home, cwd)?, now_rfc());
    let rec = bus.edit(AGENTS_FILE, |reg: &mut AgentRegistry| {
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
        Ok(rec)
    })?;
    let det = [
        ("tool", Some(rec.tool.as_str())),
        ("tmux_target", rec.tmux_target.as_deref()),
    ];
    bus.emit_self(
        "register",
        "registered",
        &rec.agent_id,
        &rec.transport,
        &det,
    )?;
    Ok(rec)
}

pub fn list_agent_status_at(
    home: &Path,
    cwd: &Path,
    now: Option<&str>,
) -> Result<Vec<AgentStatus>> {
    let (now_secs, bus) = (parse_now_secs(now)?, Bus::open(home, cwd)?);
    bus.statuses(bus.load(AGENTS_FILE)?, now_secs)
}

pub fn heartbeat_agent(
    home: &Path,
    cwd: &Path,
    id: &str,
    seen_at: Option<&str>,
) -> Result<AgentRecord> {
    validate_tok("agent id", id)?;
    let seen = match seen_at {
        Some(ts) => {
            parse_now_secs(Some(ts))?;
            ts.into()
        }
        None => now_rfc(),
    };
    let bus = Bus::open(home, cwd)?;
    let rec = bus.edit(AGENTS_FILE, |reg: &mut AgentRegistry| {
        let rec = reg.agents.get_mut(id).ok_or_else(|| unknown("agent", id))?;
        rec.last_seen_at = Some(seen.clone());
        rec.updated_at = seen.clone();
        Ok(rec.clone())
    })?;
    bus.emit_self(
        "heartbeat",
        "seen",
        id,
        &rec.transport,
        &[("last_seen_at", Some(&seen))],
    )?;
    Ok(rec)
}

pub fn set_channel(
    home: &Path,
    cwd: &Path,
    ch: &str,
    agents: Vec<String>,
) -> Result<ChannelRecord> {
    validate_tok("channel", ch)?;
    let agents = dedup_validated("agent id", agents)?;
    if agents.is_empty() {
        bail_bus!("channel `{ch}` must contain at least one agent");
    }
    let bus = Bus::open(home, cwd)?;
    let rec = bus.edit(AGENTS_FILE, |reg: &mut AgentRegistry| {
        check_agents(reg, &agents)?;
        let rec = ChannelRecord {
            channel: ch.into(),
            agents,
            updated_at: now_rfc(),
        };
        reg.channels.insert(ch.into(), rec.clone());
        Ok(rec)
    })?;
    let joined = rec.agents.join(",");
    bus.emit_group(
        "channel_set",
        "updated",
        rec.agents.clone(),
        &[("channel", Some(ch)), ("agents", Some(&joined))],
    )?;
    Ok(rec)
}

pub fn list_channels(home: &Path, cwd: &Path) -> Result<Vec<ChannelRecord>> {
    Ok(Bus::open(home, cwd)?
        .load::<AgentRegistry>(AGENTS_FILE)?
        .channels
        .into_values()
        .collect())
}

pub fn create_session(home: &Path, cwd: &Path, req: CreateSessionRequest) -> Result<TeamSession> {
    validate_tok("session id", &req.session_id)?;
    validate_opt("thread id", &req.thread_id)?;
    let agents = dedup_validated("agent id", req.agents)?;
    if agents.is_empty() {
        bail_bus!(
            "session `{}` must contain at least one agent",
            req.session_id
        );
    }
    let bus = Bus::open(home, cwd)?;
    let reg: AgentRegistry = bus.load(AGENTS_FILE)?;
    check_agents(&reg, &agents)?;
    let channels = dedup_validated("channel", req.channels)?;
    if let Some(ch) = channels.iter().find(|c| !reg.channels.contains_key(*c)) {
        return Err(unknown("channel", ch));
    }
    let now = now_rfc();
    let s = bus.edit(SESSIONS_FILE, |sess: &mut SessionRegistry| {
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
        Ok(s)
    })?;
    let det = [
        ("session_id", Some(s.session_id.as_str())),
        ("title", Some(s.title.as_str())),
        ("status", Some(s.status.as_str())),
        ("thread_id", s.thread_id.as_deref()),
    ];
    bus.emit_group("session_create", "created", s.agents.clone(), &det)?;
    Ok(s)
}

pub fn list_sessions(home: &Path, cwd: &Path) -> Result<Vec<TeamSession>> {
    Ok(Bus::open(home, cwd)?
        .load::<SessionRegistry>(SESSIONS_FILE)?
        .sessions
        .into_values()
        .collect())
}

pub fn update_session_status(
    home: &Path,
    cwd: &Path,
    id: &str,
    status: &str,
) -> Result<TeamSession> {
    validate_tok("session id", id)?;
    if !matches!(status, "active" | "paused" | "closed") {
        bail_bus!("unsupported session status `{status}`: expected active|paused|closed");
    }
    let bus = Bus::open(home, cwd)?;
    let s = bus.edit(SESSIONS_FILE, |sess: &mut SessionRegistry| {
        let s = sess
            .sessions
            .get_mut(id)
            .ok_or_else(|| unknown("session", id))?;
        s.status = status.into();
        s.updated_at = now_rfc();
        Ok(s.clone())
    })?;
    let det = [
        ("session_id", Some(s.session_id.as_str())),
        ("status", Some(s.status.as_str())),
    ];
    bus.emit_group("session_status", status, s.agents.clone(), &det)?;
    Ok(s)
}

pub fn send_channel(
    home: &Path,
    cwd: &Path,
    from: String,
    channel: String,
    message: String,
    thread_id: Option<String>,
) -> Result<SendReport> {
    validate_tok("channel", &channel)?;
    let rec = Bus::open(home, cwd)?
        .load::<AgentRegistry>(AGENTS_FILE)?
        .channels
        .remove(&channel)
        .ok_or_else(|| unknown("channel", &channel))?;
    let req = SendRequest {
        from,
        targets: rec.agents,
        message,
        operation: SendOperation::Broadcast,
        thread_id,
        channel: Some(channel),
    };
    send(home, cwd, req)
}

pub fn tmux_peek_agent(home: &Path, cwd: &Path, id: &str, lines: usize) -> Result<TmuxPeek> {
    if !(1..=500).contains(&lines) {
        bail_bus!("invalid tmux capture line count `{lines}`: expected 1..=500");
    }
    let rec = Bus::open(home, cwd)?.require_agent(id)?;
    if rec.transport != "tmux" {
        bail_bus!("agent `{id}` is not registered with transport=tmux");
    }
    let Some(target) = rec.tmux_target else {
        bail_bus!("tmux_target is required when transport=tmux")
    };
    let start = format!("-{lines}");
    let out = Command::new("tmux")
        .args(["capture-pane", "-t", &target, "-p", "-S", &start])
        .output()?;
    if !out.status.success() {
        bail_bus!("tmux capture failed with status {}", exit_str(out.status));
    }
    Ok(TmuxPeek {
        agent_id: id.into(),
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
) -> Result<DoctorReport> {
    let (now_secs, bus) = (parse_now_secs(now)?, Bus::open(home, cwd)?);
    let reg: AgentRegistry = bus.load(AGENTS_FILE)?;
    let channel_count = reg.channels.len();
    let statuses = bus.statuses(reg, now_secs)?;
    let session_count = bus.load::<SessionRegistry>(SESSIONS_FILE)?.sessions.len();
    let pending_deliveries = bus
        .deliveries(None)?
        .iter()
        .filter(|d| d.status == "pending")
        .count();
    let count = |p: &str| statuses.iter().filter(|s| s.presence == p).count();
    let (stale_agents, never_seen_agents) = (count("stale"), count("never_seen"));
    let mut warnings = Vec::new();
    if statuses.is_empty() {
        warnings.push("no registered agents".into());
    }
    for (n, label) in [
        (stale_agents, "stale agents"),
        (pending_deliveries, "pending deliveries"),
        (never_seen_agents, "never seen agents"),
    ] {
        if n > 0 {
            warnings.push(format!("{label}: {n}"));
        }
    }
    let tmux = statuses
        .iter()
        .filter(|s| s.record.transport == "tmux")
        .map(|s| {
            let id = &s.record.agent_id;
            let (tmux_target, status, detail) = match s.record.tmux_target.clone() {
                None => {
                    warnings.push(format!("tmux agent {id} has no target"));
                    (String::new(), "missing_target", None)
                }
                Some(t) if !probe_tmux => (t, "not_probed", None),
                Some(t) => match Command::new("tmux")
                    .args(["has-session", "-t", &t])
                    .status()
                {
                    Ok(st) if st.success() => (t, "ok", None),
                    res => {
                        let det = res.map(exit_str).unwrap_or_else(|e| e.to_string());
                        warnings.push(format!("tmux target failed: {id} {t}"));
                        (t, "failed", Some(det))
                    }
                },
            };
            TmuxProbeReport {
                agent_id: id.clone(),
                tmux_target,
                status: status.into(),
                detail,
            }
        })
        .collect();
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

pub fn build_handoff_summary(home: &Path, cwd: &Path, f: HandoffFilters) -> Result<HandoffSummary> {
    validate_opt("thread id", &f.thread_id)?;
    validate_opt("channel", &f.channel)?;
    validate_opt("session id", &f.session_id)?;
    let (limit, bus) = (f.limit.unwrap_or(20), Bus::open(home, cwd)?);
    let eq = |w: &Option<String>, g: Option<&String>| w.is_none() || w.as_ref() == g;
    let sessions: Vec<_> = bus
        .load::<SessionRegistry>(SESSIONS_FILE)?
        .sessions
        .into_values()
        .filter(|s| {
            eq(&f.session_id, Some(&s.session_id))
                && eq(&f.thread_id, s.thread_id.as_ref())
                && f.channel.as_ref().is_none_or(|c| s.channels.contains(c))
        })
        .collect();
    let agents = bus
        .statuses(bus.load(AGENTS_FILE)?, current_unix_secs() as i64)?
        .into_iter()
        .map(|s| AgentStatusSummary {
            agent_id: s.record.agent_id,
            tool: s.record.tool,
            presence: s.presence,
            pending_count: s.pending_count,
        })
        .collect();
    let pending_deliveries = bus
        .deliveries(None)?
        .into_iter()
        .filter(|d| {
            d.status == "pending"
                && eq(&f.thread_id, d.thread_id.as_ref())
                && eq(&f.channel, d.channel.as_ref())
        })
        .collect();
    let recent_events = bus
        .events(Some(limit))?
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
    let filters = HandoffSummaryFilters {
        thread_id: f.thread_id,
        channel: f.channel,
        session_id: f.session_id,
        limit,
    };
    Ok(HandoffSummary {
        filters,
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
) -> Result<CoworkCaptureReport> {
    if req.summary_source != "handoff" {
        bail_bus!(
            "unsupported cowork capture summary source `{}`: expected handoff",
            req.summary_source
        );
    }
    let filters = HandoffFilters {
        thread_id: req.thread_id,
        channel: req.channel,
        session_id: req.session_id,
        limit: Some(50),
    };
    let summary = build_handoff_summary(home, cwd, filters)?;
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
    let defaults = anchor::bootstrap_defaults(&SourceType::Manual);
    let drawer_id = build_bootstrap_drawer_id_from_parts_with_source_file(
        &req.wing,
        req.room.as_deref(),
        &content,
        evidence_identity_parts(
            &defaults.field,
            &defaults.anchor_kind,
            &defaults.anchor_id,
            defaults.parent_anchor_id.as_deref(),
            &Provenance::Runtime,
        ),
        Some(&source_file),
    );
    if req.execute {
        let Some(db) = db else {
            bail_bus!("capture execute requires an open database")
        };
        let mut drawer = Drawer::new_bootstrap_evidence(BootstrapEvidenceArgs {
            id: drawer_id.clone(),
            content: content.clone(),
            wing: req.wing.clone(),
            room: req.room.clone(),
            source_file: Some(source_file),
            source_type: SourceType::Manual,
            added_at: current_timestamp(),
            chunk_index: Some(0),
            importance: 3,
        });
        drawer.provenance = Some(Provenance::Runtime);
        db.insert_drawer(&drawer)?;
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

pub fn send(home: &Path, cwd: &Path, req: SendRequest) -> Result<SendReport> {
    validate_tok("agent id", &req.from)?;
    validate_opt("thread id", &req.thread_id)?;
    validate_opt("channel", &req.channel)?;
    if req.message.len() > MAX_MESSAGE_SIZE {
        bail_bus!(
            "message content exceeds {MAX_MESSAGE_SIZE} bytes: got {} bytes",
            req.message.len()
        );
    }
    let targets = dedup_validated("agent id", req.targets)?;
    if targets.contains(&req.from) {
        bail_bus!("cannot send to self `{}`", req.from);
    }
    let bus = Bus::open(home, cwd)?;
    let reg: AgentRegistry = bus.load(AGENTS_FILE)?;
    let src = reg
        .agents
        .get(&req.from)
        .ok_or_else(|| unknown("source agent", &req.from))?;
    let recs: Vec<_> = targets
        .iter()
        .map(|t| reg.agents.get(t).ok_or_else(|| unknown("target agent", t)))
        .collect::<Result<_>>()?;
    let (pushed_at, preview) = (now_rfc(), message_preview(&req.message));
    let ev_type = match req.operation {
        SendOperation::Send => "send",
        SendOperation::Broadcast => "broadcast",
    };
    let mut delivered = Vec::new();
    for target in recs {
        let emit_send = |status: &str, extra: &[(&str, &str)]| {
            let mut details: Vec<_> = extra.iter().map(|&(k, v)| (k, Some(v))).collect();
            details.extend([
                ("thread_id", req.thread_id.as_deref()),
                ("channel", req.channel.as_deref()),
            ]);
            bus.emit(EmitEvent {
                event_type: ev_type,
                status,
                actor: Some(&src.agent_id),
                targets: vec![target.agent_id.clone()],
                transport: Some(&target.transport),
                preview: Some(&preview),
                details: &details,
            })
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
                    InboxError::InboxFull { current_count: c, current_bytes: b } => BusError::Invalid(format!(
                        "agent inbox full: {c} messages / {b} bytes pending (limits: {MAX_PENDING_MESSAGES} messages, {MAX_TOTAL_INBOX_BYTES} bytes)"
                    )),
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
                let Some(tt) = target.tmux_target.as_deref() else {
                    bail_bus!("tmux_target is required when transport=tmux");
                };
                let env = format!(
                    "[mempal bus from {} to {}] {}",
                    src.agent_id, target.agent_id, req.message
                );
                if let Err(err) = deliver_tmux(tt, &env) {
                    let es = err.to_string();
                    let _ = emit_send("failed", &[("tmux_target", tt), ("error", &es)]);
                    return Err(err);
                }
                let ev = emit_send("delivered", &[("tmux_target", tt)])?;
                (None, None, Some(tt.into()), ev)
            }
            other => bail_bus!("unsupported transport `{other}`: expected inbox|tmux"),
        };
        delivered.push(DeliveryReport {
            message_id: ev.event_id,
            target_agent_id: target.agent_id.clone(),
            transport: target.transport.clone(),
            inbox_path,
            inbox_size_after,
            tmux_target,
            thread_id: req.thread_id.clone(),
            channel: req.channel.clone(),
        });
    }
    Ok(SendReport { delivered })
}

pub fn drain_agent(home: &Path, cwd: &Path, id: &str) -> Result<Vec<InboxMessage>> {
    let bus = Bus::open(home, cwd)?;
    bus.require_agent(id)?;
    let (msgs, bytes) = drain_jsonl_file(&bus.inbox(id))?.unwrap_or_default();
    let (cs, bs) = (msgs.len().to_string(), bytes.to_string());
    bus.emit_self(
        "drain",
        "drained",
        id,
        "inbox",
        &[("drained_count", Some(&cs)), ("drained_bytes", Some(&bs))],
    )?;
    Ok(msgs)
}

pub fn list_events(home: &Path, cwd: &Path, limit: Option<usize>) -> Result<Vec<BusEvent>> {
    Bus::open(home, cwd)?.events(limit)
}

pub fn list_delivery_statuses(
    home: &Path,
    cwd: &Path,
    id: Option<&str>,
) -> Result<Vec<DeliveryStatus>> {
    if let Some(id) = id {
        validate_tok("agent id", id)?;
    }
    Bus::open(home, cwd)?.deliveries(id)
}

pub fn ack_delivery(home: &Path, cwd: &Path, id: &str, message_id: &str) -> Result<DeliveryStatus> {
    let bus = Bus::open(home, cwd)?;
    bus.require_agent(id)?;
    let mut d = bus
        .deliveries(None)?
        .into_iter()
        .find(|s| s.message_id == message_id)
        .ok_or_else(|| unknown("delivery message id", message_id))?;
    if d.target_agent_id != id {
        bail_bus!(
            "delivery `{message_id}` is addressed to `{}`, not `{id}`",
            d.target_agent_id
        );
    }
    if d.status == "failed" {
        bail_bus!("cannot ack failed delivery `{message_id}`");
    }
    if d.status != "acked" {
        let ev = bus.emit_self(
            "ack",
            "acked",
            id,
            &d.transport,
            &[("delivery_event_id", Some(message_id))],
        )?;
        d.status = "acked".into();
        d.updated_at = ev.occurred_at;
        d.acked_by = Some(id.into());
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

fn fmt_lines<T>(items: &[T], mut f: impl FnMut(&mut String, &T)) -> String {
    let mut out = String::new();
    for item in items {
        f(&mut out, item);
    }
    out
}

pub fn format_events_plain(events: &[BusEvent]) -> String {
    fmt_lines(events, |out, e| {
        let (a, tg) = (opt(&e.actor_agent_id), join_dash(&e.target_agent_ids));
        let (tr, pr, dt) = (
            opt(&e.transport),
            opt(&e.message_preview),
            fmt_details(&e.details),
        );
        let _ = writeln!(
            out,
            "{} {} type={} status={} actor={a} targets={tg} transport={tr} preview={pr} details={dt}",
            e.event_id, e.occurred_at, e.event_type, e.status
        );
    })
}

pub fn format_delivery_statuses_plain(deliveries: &[DeliveryStatus]) -> String {
    fmt_lines(deliveries, |out, d| {
        let (th, ch, pr) = (opt(&d.thread_id), opt(&d.channel), opt(&d.message_preview));
        let _ = writeln!(
            out,
            "{} {} status={} from={} target={} transport={} thread={th} channel={ch} preview={pr}",
            d.message_id, d.updated_at, d.status, d.from, d.target_agent_id, d.transport
        );
    })
}

pub fn format_doctor_plain(r: &DoctorReport) -> String {
    let mut out = format!(
        "status={} agents={} channels={} sessions={} stale_agents={} never_seen_agents={} pending_deliveries={}\n",
        r.status,
        r.agent_count,
        r.channel_count,
        r.session_count,
        r.stale_agents,
        r.never_seen_agents,
        r.pending_deliveries
    );
    for w in &r.warnings {
        let _ = writeln!(out, "warning: {w}");
    }
    for p in &r.tmux {
        let _ = writeln!(
            out,
            "tmux agent={} target={} status={} detail={}",
            p.agent_id,
            p.tmux_target,
            p.status,
            opt(&p.detail)
        );
    }
    out
}

pub fn format_sessions_plain(sessions: &[TeamSession]) -> String {
    if sessions.is_empty() {
        return "no sessions\n".into();
    }
    fmt_lines(sessions, |out, s| {
        let (ag, ch) = (s.agents.join(","), join_dash(&s.channels));
        let _ = writeln!(
            out,
            "{} status={} title={} agents={ag} channels={ch} thread={} updated_at={}",
            s.session_id,
            s.status,
            s.title,
            opt(&s.thread_id),
            s.updated_at
        );
        if let Some(goal) = &s.goal {
            let _ = writeln!(out, "  goal={goal}");
        }
    })
}

pub fn format_handoff_plain(s: &HandoffSummary) -> String {
    let f = &s.filters;
    let mut out = format!(
        "Cowork Handoff Summary\nfilters thread={} channel={} session={} limit={}\n\n",
        opt(&f.thread_id),
        opt(&f.channel),
        opt(&f.session_id),
        f.limit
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
        let (tg, dt) = (e.target_agent_ids.join(","), fmt_details(&e.details));
        let _ = writeln!(
            o,
            "- {} type={} status={} actor={} targets={tg} details={dt}",
            e.event_id,
            e.event_type,
            e.status,
            opt(&e.actor_agent_id)
        );
    });
    out
}

pub fn format_capture_plain(r: &CoworkCaptureReport) -> String {
    format!(
        "writes={} drawer_id={} wing={} room={} source={}\n",
        r.writes,
        opt(&r.drawer_id),
        r.wing,
        opt(&r.room),
        r.source
    )
}

fn dedup_validated(kind: &str, items: Vec<String>) -> Result<Vec<String>> {
    let (mut seen, mut out) = (BTreeSet::new(), Vec::new());
    for item in items {
        validate_tok(kind, &item)?;
        if seen.insert(item.clone()) {
            out.push(item);
        }
    }
    Ok(out)
}

fn deliver_tmux(target: &str, env: &str) -> Result<()> {
    let st = Command::new("tmux")
        .args(["send-keys", "-t", target, "--", env, "Enter"])
        .status()?;
    if !st.success() {
        bail_bus!("tmux delivery failed with status {}", exit_str(st));
    }
    Ok(())
}

fn next_id(prefix: &str) -> String {
    let seq = BUS_EVENT_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{}-{seq}", current_unix_nanos())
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
