//! Bidirectional cowork inbox for P8 cowork-push protocol.

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::HashSet;
use std::fmt::Write as FmtWrite;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use super::peek::Tool;
use super::receipts::{
    EVENT_QUEUED, ReceiptEvent, acquire_receipts_lock, append_event_assuming_locked,
    load_events_with_completeness,
};
use crate::core::utils::hashed_id;

pub const MAX_MESSAGE_SIZE: usize = 8 * 1024;
pub const MAX_PENDING_MESSAGES: usize = 16;
pub const MAX_TOTAL_INBOX_BYTES: u64 = 32 * 1024;

static UNLOCKED_MESSAGE_ID_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, thiserror::Error)]
pub enum InboxError {
    #[error("message content exceeds {MAX_MESSAGE_SIZE} bytes: got {0} bytes")]
    MessageTooLarge(usize),
    #[error("invalid cwd path (contains `..` or is not absolute): {0}")]
    InvalidCwd(String),
    #[error("invalid target tool ({0:?}): expected a concrete partner (claude|codex)")]
    InvalidTarget(Tool),
    #[error("cannot push to self (both caller and target resolve to {0:?})")]
    SelfPush(Tool),
    #[error(
        "inbox full: {current_count} messages / {current_bytes} bytes pending (limits: {MAX_PENDING_MESSAGES} messages, {MAX_TOTAL_INBOX_BYTES} bytes) — partner must drain first"
    )]
    InboxFull {
        current_count: usize,
        current_bytes: u64,
    },
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboxMessage {
    pub pushed_at: String,
    pub from: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PushOutcome {
    pub inbox_path: PathBuf,
    pub inbox_size_after: u64,
    pub message_id: String,
}

#[must_use]
pub fn build_message_id(pushed_at: &str, from: &str, content: &str) -> String {
    hashed_id("msg", 12, &[pushed_at, from, content])
}

pub fn push_with_receipt(
    home: &Path,
    caller: Tool,
    target: Tool,
    cwd: &Path,
    content: String,
    pushed_at: String,
) -> Result<PushOutcome, InboxError> {
    push_from_client_with_receipt(
        home,
        Some(caller),
        caller.dir_name(),
        target,
        cwd,
        content,
        pushed_at,
    )
}

pub fn push_from_client_with_receipt(
    home: &Path,
    caller_tool: Option<Tool>,
    caller_label: &str,
    target: Tool,
    cwd: &Path,
    content: String,
    pushed_at: String,
) -> Result<PushOutcome, InboxError> {
    let from = resolve_sender(caller_tool, caller_label, target)?;
    let guard = acquire_receipts_lock(home, cwd);
    let base_id = build_message_id(&pushed_at, &from, &content);
    let (used_ids, complete) = collect_used_message_ids(home, cwd);
    let message_id = if guard.is_some() && cfg!(unix) && complete {
        let mut id = base_id.clone();
        for suffix in 2usize.. {
            if !used_ids.contains(&id) {
                break;
            }
            id = format!("{base_id}-{suffix}");
        }
        id
    } else {
        loop {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            let seq = UNLOCKED_MESSAGE_ID_COUNTER.fetch_add(1, Ordering::Relaxed);
            let id = format!("{base_id}-u{:x}-{nanos:x}-{seq:x}", std::process::id());
            if !used_ids.contains(&id) {
                break id;
            }
        }
    };
    let (inbox_path, inbox_size_after) = push_raw(
        home,
        &from,
        target,
        cwd,
        content,
        pushed_at.clone(),
        Some(message_id.clone()),
    )?;
    let ev = ReceiptEvent {
        event: EVENT_QUEUED.into(),
        message_id: Some(message_id.clone()),
        from,
        to: target.dir_name().into(),
        at: pushed_at,
        injected_as: None,
        hook_runtime: None,
    };
    let _ = append_event_assuming_locked(home, cwd, &ev);
    Ok(PushOutcome {
        inbox_path,
        inbox_size_after,
        message_id,
    })
}

fn resolve_sender(
    caller_tool: Option<Tool>,
    caller_label: &str,
    target: Tool,
) -> Result<String, InboxError> {
    if target == Tool::Auto {
        return Err(InboxError::InvalidTarget(target));
    }
    let norm = caller_tool.filter(|c| *c != Tool::Auto);
    if norm == Some(target) {
        return Err(InboxError::SelfPush(target));
    }
    Ok(norm.map_or_else(
        || sanitize_caller_label(caller_label),
        |c| c.dir_name().into(),
    ))
}

fn sanitize_caller_label(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.trim().chars() {
        if out.len() >= 64 {
            break;
        }
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
            out.push(ch);
        } else if (ch.is_whitespace() || ch == '/') && !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let t = out.trim_matches('-');
    if t.is_empty() || t.eq_ignore_ascii_case("auto") {
        "mcp-client".into()
    } else {
        t.into()
    }
}

fn collect_used_message_ids(home: &Path, cwd: &Path) -> (HashSet<String>, bool) {
    let mut used = HashSet::new();
    let mut complete = match load_events_with_completeness(home, cwd) {
        Ok((evs, ok)) => {
            used.extend(evs.into_iter().filter_map(|e| e.message_id));
            ok
        }
        Err(_) => false,
    };
    for target in [Tool::Claude, Tool::Codex] {
        match inbox_path(home, target, cwd)
            .ok()
            .and_then(|p| read_jsonl_tolerant::<InboxMessage>(&p).ok())
        {
            Some((msgs, ok)) => {
                used.extend(msgs.into_iter().filter_map(|m| m.message_id));
                complete &= ok;
            }
            None => complete = false,
        }
    }
    (used, complete)
}

pub fn mempal_home() -> PathBuf {
    std::env::var_os("HOME").map_or_else(
        || PathBuf::from(".mempal"),
        |h| PathBuf::from(h).join(".mempal"),
    )
}

pub fn project_identity(cwd: &Path) -> PathBuf {
    let mut cur = cwd;
    while !cur.join(".git").exists() {
        let Some(p) = cur.parent() else {
            return cwd.to_path_buf();
        };
        cur = p;
    }
    cur.to_path_buf()
}

pub fn encode_project_identity(identity: &Path) -> Result<String, InboxError> {
    let s = identity.to_string_lossy();
    if !identity.is_absolute() || s.contains("..") {
        return Err(InboxError::InvalidCwd(s.into_owned()));
    }
    Ok(s.replace('/', "-"))
}

pub fn inbox_path(home: &Path, target: Tool, cwd: &Path) -> Result<PathBuf, InboxError> {
    let enc = encode_project_identity(&project_identity(cwd))?;
    Ok(home
        .join("cowork-inbox")
        .join(target.dir_name())
        .join(format!("{enc}.jsonl")))
}

pub fn push(
    home: &Path,
    caller: Tool,
    target: Tool,
    cwd: &Path,
    content: String,
    pushed_at: String,
) -> Result<(PathBuf, u64), InboxError> {
    let from = resolve_sender(Some(caller), "", target)?;
    push_raw(home, &from, target, cwd, content, pushed_at, None)
}

fn read_optional(path: &Path) -> Result<Option<String>, std::io::Error> {
    match fs::read_to_string(path) {
        Ok(c) => Ok(Some(c)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub(crate) fn read_jsonl_tolerant<T: DeserializeOwned>(
    path: &Path,
) -> Result<(Vec<T>, bool), std::io::Error> {
    let Some(content) = read_optional(path)? else {
        return Ok((Vec::new(), true));
    };
    let (mut items, mut complete) = (Vec::new(), true);
    for line in content.lines().map(str::trim).filter(|l| !l.is_empty()) {
        match serde_json::from_str::<T>(line) {
            Ok(item) => items.push(item),
            Err(_) => complete = false,
        }
    }
    Ok((items, complete))
}

pub(crate) fn read_inbox_stats(
    path: &Path,
) -> Result<(usize, u64, Vec<InboxMessage>), std::io::Error> {
    let Some(raw) = read_optional(path)? else {
        return Ok((0, 0, Vec::new()));
    };
    let (mut count, mut preview) = (0, Vec::new());
    for line in raw.lines().map(str::trim).filter(|l| !l.is_empty()) {
        count += 1;
        if preview.len() < 3
            && let Ok(msg) = serde_json::from_str::<InboxMessage>(line)
        {
            preview.push(msg);
        }
    }
    Ok((count, raw.len() as u64, preview))
}

pub(crate) fn append_inbox_jsonl(path: &Path, msg: &InboxMessage) -> Result<u64, InboxError> {
    let (current_count, current_bytes, _) = read_inbox_stats(path).unwrap_or((0, 0, Vec::new()));
    let line = serde_json::to_string(msg)?;
    if current_count + 1 > MAX_PENDING_MESSAGES
        || current_bytes.saturating_add(line.len() as u64 + 1) > MAX_TOTAL_INBOX_BYTES
    {
        return Err(InboxError::InboxFull {
            current_count,
            current_bytes,
        });
    }
    append_raw_line(path, &line)?;
    Ok(fs::metadata(path)?.len())
}

pub(crate) fn append_raw_line(path: &Path, line: &str) -> Result<(), std::io::Error> {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p)?;
    }
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(file, "{line}")?;
    file.flush()
}

pub(crate) fn drain_jsonl_file(
    path: &Path,
) -> Result<Option<(Vec<InboxMessage>, u64)>, std::io::Error> {
    let draining = path.with_extension("draining");
    match fs::rename(path, &draining) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    }
    let raw = fs::read_to_string(&draining)?;
    let msgs = raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    let _ = fs::remove_file(&draining);
    Ok(Some((msgs, raw.len() as u64)))
}

fn push_raw(
    home: &Path,
    from: &str,
    target: Tool,
    cwd: &Path,
    content: String,
    pushed_at: String,
    message_id: Option<String>,
) -> Result<(PathBuf, u64), InboxError> {
    if content.len() > MAX_MESSAGE_SIZE {
        return Err(InboxError::MessageTooLarge(content.len()));
    }
    let path = inbox_path(home, target, cwd)?;
    let msg = InboxMessage {
        pushed_at,
        from: from.into(),
        content,
        thread_id: None,
        channel: None,
        message_id,
    };
    let size = append_inbox_jsonl(&path, &msg)?;
    Ok((path, size))
}

pub fn drain(home: &Path, target: Tool, cwd: &Path) -> Result<Vec<InboxMessage>, InboxError> {
    Ok(drain_jsonl_file(&inbox_path(home, target, cwd)?)?.map_or_else(Vec::new, |(m, _)| m))
}

pub fn format_plain(from: Tool, messages: &[InboxMessage]) -> String {
    if messages.is_empty() {
        return String::new();
    }
    fn sender<'a>(m: &'a InboxMessage, def: &'static str) -> &'a str {
        let t = m.from.trim();
        if t.is_empty() { def } else { t }
    }
    let def = from.dir_name();
    let mut unique = Vec::new();
    for m in messages {
        let s = sender(m, def);
        if !unique.contains(&s) {
            unique.push(s);
        }
    }
    let s = if messages.len() == 1 { "" } else { "s" };
    let mut out = format!(
        "[Partner inbox from {} ({} message{s} since last check):]\n",
        unique.join(", "),
        messages.len()
    );
    for m in messages {
        let _ = if unique.len() > 1 {
            writeln!(out, "- {} [{}]: {}", m.pushed_at, sender(m, def), m.content)
        } else {
            writeln!(out, "- {}: {}", m.pushed_at, m.content)
        };
    }
    out.push_str("[End partner inbox]\n");
    out
}

pub fn format_codex_hook_json(from: Tool, messages: &[InboxMessage]) -> Result<String, InboxError> {
    if messages.is_empty() {
        return Ok(String::new());
    }
    Ok(serde_json::json!({
        "hookSpecificOutput": { "hookEventName": "UserPromptSubmit", "additionalContext": format_plain(from, messages) }
    })
    .to_string())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use Tool::{Auto, Claude, Codex};
    use tempfile::TempDir;

    const TS: &str = "2026-04-15T00:00:00Z";

    pub(crate) struct TestEnv {
        pub(crate) home: TempDir,
        pub(crate) repo: PathBuf,
    }
    impl TestEnv {
        pub(crate) fn new() -> Self {
            let home = TempDir::new().unwrap();
            let repo = home.path().join("proj");
            fs::create_dir_all(repo.join(".git")).unwrap();
            Self { home, repo }
        }
        pub(crate) fn push(&self, c: Tool, t: Tool, s: &str) -> Result<(PathBuf, u64), InboxError> {
            push(self.home.path(), c, t, &self.repo, s.into(), TS.into())
        }
        pub(crate) fn c2x(&self, s: &str) -> Result<(PathBuf, u64), InboxError> {
            self.push(Claude, Codex, s)
        }
        pub(crate) fn push_rec(&self, c: Tool, t: Tool, s: &str, at: &str) -> PushOutcome {
            push_with_receipt(self.home.path(), c, t, &self.repo, s.into(), at.into()).unwrap()
        }
        pub(crate) fn push_client(
            &self,
            c: Option<Tool>,
            lbl: &str,
            t: Tool,
            s: &str,
        ) -> Result<PushOutcome, InboxError> {
            let (h, r) = (self.home.path(), &self.repo);
            push_from_client_with_receipt(h, c, lbl, t, r, s.into(), TS.into())
        }
        pub(crate) fn drain(&self, t: Tool) -> Vec<InboxMessage> {
            drain(self.home.path(), t, &self.repo).unwrap()
        }
        pub(crate) fn path(&self, t: Tool) -> PathBuf {
            inbox_path(self.home.path(), t, &self.repo).unwrap()
        }
        pub(crate) fn len(&self, t: Tool) -> u64 {
            fs::metadata(self.path(t)).unwrap().len()
        }
        pub(crate) fn write_inbox(&self, t: Tool, body: &str) {
            let p = self.path(t);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, body).unwrap();
        }
    }

    fn msg(at: &str, from: &str, body: &str) -> InboxMessage {
        InboxMessage {
            pushed_at: at.into(),
            from: from.into(),
            content: body.into(),
            thread_id: None,
            channel: None,
            message_id: None,
        }
    }

    #[test]
    fn identity_encoding_and_paths() {
        let tmp = TempDir::new().unwrap();
        let (root, plain) = (tmp.path().join("project-gamma"), tmp.path().join("no-git"));
        let sub = root.join("src/cowork");
        for d in [&sub, &root.join(".git"), &plain] {
            fs::create_dir_all(d).unwrap();
        }
        assert_eq!(project_identity(&sub), root);
        assert_eq!(project_identity(&root), root);
        assert_eq!(project_identity(&plain), plain);
        for bad in ["relative/path", "/tmp/../etc"] {
            let err = encode_project_identity(Path::new(bad)).unwrap_err();
            assert!(matches!(err, InboxError::InvalidCwd(_)));
        }
        let enc = encode_project_identity(Path::new("/Users/zhangalex/Work/Projects/AI/mempal"));
        assert_eq!(enc.unwrap(), "-Users-zhangalex-Work-Projects-AI-mempal");
        if let Ok(home) = std::env::var("HOME")
            && !home.is_empty()
        {
            assert_eq!(mempal_home(), PathBuf::from(home).join(".mempal"));
        }
        let env = TestEnv::new();
        let p = env.path(Codex);
        assert!(p.starts_with(env.home.path().join("cowork-inbox/codex")));
        assert!(p.to_string_lossy().ends_with(".jsonl"));
        assert!(p.file_name().unwrap().to_string_lossy().contains("proj"));
    }

    #[test]
    fn push_validation_and_limits() {
        let env = TestEnv::new();
        let e = env.c2x(&"x".repeat(MAX_MESSAGE_SIZE + 1)).unwrap_err();
        assert!(matches!(e, InboxError::MessageTooLarge(n) if n == MAX_MESSAGE_SIZE + 1));
        let bad = Path::new("/tmp/../etc");
        let e = push(env.home.path(), Claude, Codex, bad, "x".into(), TS.into()).unwrap_err();
        assert!(matches!(e, InboxError::InvalidCwd(_)));
        assert!(matches!(
            env.push(Codex, Codex, "x"),
            Err(InboxError::SelfPush(Codex))
        ));

        for _ in 0..MAX_PENDING_MESSAGES {
            env.c2x("a").unwrap();
        }
        let e = env.c2x("a").unwrap_err();
        assert!(matches!(
            e,
            InboxError::InboxFull {
                current_count: 16,
                ..
            }
        ));

        let env2 = TestEnv::new();
        let ovh = serde_json::to_string(&msg(TS, "claude", "")).unwrap().len() + 1;
        let payload = "a".repeat(3_270 - ovh);
        for _ in 0..10 {
            env2.c2x(&payload).unwrap();
        }
        assert_eq!(env2.len(Codex), 32_700);
        let raw = fs::read_to_string(env2.path(Codex)).unwrap();
        assert_eq!(raw.lines().filter(|l| !l.trim().is_empty()).count(), 10);
        let e = env2.c2x(&"y".repeat(200)).unwrap_err();
        assert!(matches!(
            e,
            InboxError::InboxFull {
                current_count: 10,
                current_bytes: 32_700
            }
        ));
        assert_eq!(env2.len(Codex), 32_700);

        let env3 = TestEnv::new();
        let seed = "s".repeat(MAX_MESSAGE_SIZE - 100);
        let p3 = env3.path(Codex);
        let used = || if p3.exists() { env3.len(Codex) } else { 0 };
        while MAX_TOTAL_INBOX_BYTES - used() - (ovh + seed.len()) as u64 >= MAX_MESSAGE_SIZE as u64
        {
            env3.c2x(&seed).unwrap();
        }
        env3.c2x(&seed).unwrap();
        let exact = (MAX_TOTAL_INBOX_BYTES - env3.len(Codex) - ovh as u64) as usize;
        assert!(exact <= MAX_MESSAGE_SIZE);
        env3.c2x(&"a".repeat(exact)).unwrap();
        assert_eq!(env3.len(Codex), MAX_TOTAL_INBOX_BYTES);
        assert!(matches!(env3.c2x("x"), Err(InboxError::InboxFull { .. })));
        assert_eq!(env3.len(Codex), MAX_TOTAL_INBOX_BYTES);
    }

    #[test]
    fn drain_formatting_and_client_guards() {
        assert!(TestEnv::new().drain(Claude).is_empty());
        assert!(TestEnv::new().drain(Codex).is_empty());
        for body in [
            "hello from claude, P8 test #1",
            "决策：采用 Arc<Mutex<>> 🔒 because 'shared ownership' 需要",
        ] {
            let env = TestEnv::new();
            env.c2x(body).unwrap();
            let msgs = env.drain(Codex);
            assert!(msgs.len() == 1 && msgs[0].content == body && msgs[0].from == "claude");
            assert!(env.drain(Codex).is_empty() && !env.path(Codex).exists());
        }
        let env = TestEnv::new();
        for i in 0..3 {
            env.c2x(&format!("message-{i}")).unwrap();
        }
        let got: Vec<_> = env.drain(Codex).into_iter().map(|m| m.content).collect();
        assert_eq!(got, ["message-0", "message-1", "message-2"]);

        let tmp = TempDir::new().unwrap();
        let (a, b) = (tmp.path().join("alpha"), tmp.path().join("beta"));
        fs::create_dir_all(a.join(".git")).unwrap();
        fs::create_dir_all(b.join(".git")).unwrap();
        push(tmp.path(), Claude, Codex, &a, "for alpha".into(), TS.into()).unwrap();
        assert!(drain(tmp.path(), Codex, &b).unwrap().is_empty());
        assert!(inbox_path(tmp.path(), Codex, &a).unwrap().exists());

        assert!(format_plain(Codex, &[]).is_empty());
        assert!(format_codex_hook_json(Claude, &[]).unwrap().is_empty());
        let msgs = [
            msg("2026-04-15T01:00:00Z", "codex", "first"),
            msg("2026-04-15T01:01:00Z", "codex", "second"),
        ];
        let out = format_plain(Codex, &msgs);
        for s in [
            "Partner inbox from codex",
            "2 messages",
            "first",
            "second",
            "[End partner inbox]",
        ] {
            assert!(out.contains(s), "{out}");
        }
        let q = [msg(
            "2026-04-15T01:00:00Z",
            "claude",
            "test\nwith\nnewlines and \"quotes\"",
        )];
        let hook = format_codex_hook_json(Claude, &q).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&hook).unwrap();
        let ho = &parsed["hookSpecificOutput"];
        assert_eq!(ho["hookEventName"], "UserPromptSubmit");
        let ac = ho["additionalContext"].as_str().unwrap();
        assert_eq!(ac, format_plain(Claude, &q));
        assert!(ac.contains("test\nwith\nnewlines") && ac.contains("\"quotes\""));

        let env = TestEnv::new();
        let o1 = env
            .push_client(None, "  antigravity/worker\n ", Claude, "first note")
            .unwrap();
        let o2 = env
            .push_client(None, "   ", Claude, "fallback note")
            .unwrap();
        assert!(o1.message_id.starts_with("msg_") && o2.message_id.starts_with("msg_"));
        let d = env.drain(Claude);
        let senders: Vec<_> = d.iter().map(|m| m.from.as_str()).collect();
        assert_eq!(senders, ["antigravity-worker", "mcp-client"]);
        let fmt = format_plain(Codex, &d);
        assert!(fmt.starts_with(
            "[Partner inbox from antigravity-worker, mcp-client (2 messages since last check):]\n"
        ));
        assert!(fmt.contains("[antigravity-worker]: first note"));
        assert!(fmt.contains("[mcp-client]: fallback note"));

        let e1 = env.push_client(None, "antigravity", Auto, "x").unwrap_err();
        let e2 = env.push_client(Some(Auto), "auto", Auto, "x").unwrap_err();
        let e3 = env.push(Claude, Auto, "x").unwrap_err();
        for e in [e1, e2, e3] {
            assert!(matches!(e, InboxError::InvalidTarget(Auto)));
        }
        assert!(!env.home.path().join("cowork-inbox/auto").exists());

        let env2 = TestEnv::new();
        for (c, lbl, body) in [
            (Some(Auto), "antigravity", "named caller"),
            (Some(Auto), "auto", "auto label"),
            (Some(Auto), "", "blank label"),
            (None, " auto ", "mcp client named auto"),
            (Some(Auto), "---auto---", "padded auto label"),
        ] {
            env2.push_client(c, lbl, Claude, body).unwrap();
        }
        env2.push(Auto, Claude, "legacy push with Auto caller")
            .unwrap();
        let d2 = env2.drain(Claude);
        assert_eq!(d2.len(), 6);
        assert_eq!(d2[0].from, "antigravity");
        assert!(d2[1..].iter().all(|m| m.from == "mcp-client"));
        let receipts = super::super::receipts::load_events(env2.home.path(), &env2.repo).unwrap();
        assert_eq!(receipts.len(), 5);
        assert_eq!(receipts[0].from, "antigravity");
        assert!(receipts[1..].iter().all(|r| r.from == "mcp-client"));
    }
}
