//! Integration tests for P84 multi-agent cowork bus.

mod common;

use std::fs;
use std::path::PathBuf;

use common::{CliHome, assert_has, assert_json, assert_ok, split_args, stderr_str, stdout_str};
use mempal::core::db::Database;
use serde_json::{Value, json};

struct Bus {
    home: CliHome,
    repo: PathBuf,
}

impl Bus {
    fn new(name: &str) -> Self {
        let home = CliHome::bare();
        let repo = home.setup_repo(name);
        Self { home, repo }
    }
    fn with_agents(name: &str, agents: &[(&str, &str)]) -> Self {
        let b = Self::new(name);
        for (id, tool) in agents {
            b.ok(&format!("cowork-register --agent-id {id} --tool {tool}"));
        }
        b
    }
    fn trio(name: &str) -> Self {
        Self::with_agents(
            name,
            &[
                ("claude-main", "claude"),
                ("codex-a", "codex"),
                ("codex-b", "codex"),
            ],
        )
    }
    fn args(&self, cmd: &str) -> Vec<String> {
        let mut parts = split_args(cmd);
        parts.insert(1, "--cwd".into());
        parts.insert(2, self.repo.to_str().expect("utf8").into());
        parts
    }
    fn run_env(&self, cmd: &str, envs: &[(&str, &str)]) -> std::process::Output {
        let owned = self.args(cmd);
        let refs: Vec<&str> = owned.iter().map(String::as_str).collect();
        self.home.run_opts(&refs, None, envs)
    }
    fn ok(&self, cmd: &str) -> String {
        let owned = self.args(cmd);
        let refs: Vec<&str> = owned.iter().map(String::as_str).collect();
        self.home.ok(&refs)
    }
    fn ok_has(&self, cmd: &str, needle: &str) -> String {
        let out = self.ok(cmd);
        assert!(
            out.contains(needle),
            "cmd={cmd} missing {needle:?} in:\n{out}"
        );
        out
    }
    fn err_has(&self, cmd: &str, needle: &str) {
        let owned = self.args(cmd);
        let refs: Vec<&str> = owned.iter().map(String::as_str).collect();
        let err = self.home.err(&refs);
        assert!(
            err.contains(needle),
            "cmd={cmd} missing {needle:?} in:\n{err}"
        );
    }
    fn json(&self, cmd: &str) -> Value {
        serde_json::from_str(&self.ok(&format!("{cmd} --format json"))).expect("json")
    }
    fn send_id(&self, from: &str, to: &str, msg: &str) -> String {
        let out = self.ok(&format!(
            "cowork-send --from {from} --to {to} --message '{msg}'"
        ));
        out.split_whitespace()
            .find_map(|p| p.strip_prefix("message_id="))
            .expect("id")
            .into()
    }
    fn drain(&self, id: &str) -> String {
        self.ok(&format!("cowork-agent-drain --agent-id {id}"))
    }
    fn project_dir(&self) -> PathBuf {
        let key = self.repo.to_str().expect("utf8").replace('/', "-");
        self.home.path().join(".mempal/cowork-bus").join(key)
    }
    fn events_path(&self) -> PathBuf {
        self.project_dir().join("events.jsonl")
    }
    fn sessions_path(&self) -> PathBuf {
        self.project_dir().join("sessions.json")
    }
    fn event_lines(&self) -> Vec<String> {
        fs::read_to_string(self.events_path())
            .expect("events")
            .lines()
            .map(str::to_string)
            .collect()
    }
    fn fake_tmux(&self, exit_code: i32, capture: bool) -> (String, PathBuf) {
        let (dir, log_name, cap_line) = if capture {
            (
                "fake-cap-bin",
                "tmux-cap.log",
                "if [ \"$1\" = \"capture-pane\" ]; then printf 'pane line 1\\npane line 2\\n'; fi\n",
            )
        } else {
            ("fake-bin", "tmux.log", "")
        };
        let log = self.home.path().join(log_name);
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" >> \"$TMUX_LOG\"\n{cap_line}exit {exit_code}\n"
        );
        (self.home.install_fake_bin(dir, "tmux", &script), log)
    }
}

#[test]
fn test_cli_cowork_register_presence_and_legacy_status() {
    let b = Bus::trio("multi-agent-proj");
    let pats = [
        "claude-main",
        "codex-a",
        "codex-b",
        "tool=claude",
        "tool=codex",
        "transport=inbox",
    ];
    assert_has(&b.ok("cowork-agents"), &pats);
    assert!(b.project_dir().join("agents.json").exists());
    assert!(
        !b.home.db_path().exists(),
        "bus commands must not create palace.db"
    );

    b.ok_has(
        "cowork-heartbeat --agent-id codex-a --seen-at 2026-05-25T00:00:00Z",
        "last_seen_at=2026-05-25T00:00:00Z",
    );
    let online = b.ok_has(
        "cowork-agents --now 2026-05-25T00:05:00Z",
        "presence=online",
    );
    assert!(online.contains("last_seen_at=2026-05-25T00:00:00Z"));
    b.ok_has("cowork-agents --now 2026-05-25T00:11:00Z", "presence=stale");
    b.err_has("cowork-heartbeat --agent-id codex-missing", "unknown agent");

    let leg = Bus::new("legacy-proj");
    assert_has(&leg.ok("cowork-status"), &["claude inbox", "codex inbox"]);
    assert!(!leg.home.path().join(".mempal/cowork-bus").exists());
}

#[test]
fn test_cli_cowork_send_drain_deliveries_ack_and_threads() {
    let b = Bus::trio("delivery-proj");
    let msg_id = b.send_id("claude-main", "codex-a", "review P84 bus routing");
    assert!(msg_id.starts_with("evt-"), "{msg_id}");
    assert_has(
        &b.ok("cowork-deliveries"),
        &[&msg_id, "status=pending", "target=codex-a"],
    );

    b.ok_has(
        &format!("cowork-ack --agent-id codex-a --message-id {msg_id}"),
        "status=acked",
    );
    b.ok_has("cowork-deliveries --agent-id codex-a", "status=acked");
    assert!(b.drain("codex-a").contains("review P84 bus routing"));
    assert_eq!(b.drain("codex-b"), "");
    assert_eq!(b.drain("codex-a"), "");

    let msg2 = b.send_id("claude-main", "codex-a", "drain changes status");
    assert!(b.drain("codex-a").contains("drain changes status"));
    assert_has(
        &b.ok("cowork-deliveries --agent-id codex-a"),
        &[&msg2, "status=drained"],
    );

    b.ok("cowork-send --from claude-main --to codex-a --message 'threaded message' --thread-id p90-review");
    assert!(b.drain("codex-a").contains("thread=p90-review"));
    b.ok_has("cowork-events", "thread_id=p90-review");
}

#[test]
fn test_cli_cowork_channels_broadcast_and_addressing_validation() {
    let b = Bus::trio("chan-proj");
    b.ok_has("cowork-channels", "no channels");

    b.ok("cowork-channel-set --channel review --agent codex-a --agent codex-b");
    assert_has(&b.ok("cowork-channels"), &["review", "codex-a,codex-b"]);
    let ch = b.json("cowork-channels");
    assert_eq!(ch.as_array().expect("a").len(), 1);
    assert_json(
        &ch[0],
        json!({"channel": "review", "agents": ["codex-a", "codex-b"]}),
    );

    b.ok("cowork-channel-send --from claude-main --channel review --message 'review channel update' --thread-id p90-review");
    for id in ["codex-a", "codex-b"] {
        assert_has(
            &b.drain(id),
            &[
                "review channel update",
                "thread=p90-review",
                "channel=review",
            ],
        );
    }
    b.ok_has("cowork-deliveries --agent-id codex-a", "channel=review");

    b.ok("cowork-channel-set --channel review --agent codex-b");
    b.ok("cowork-channel-send --from claude-main --channel review --message 'only b'");
    assert_eq!(b.drain("codex-a"), "");
    assert!(b.drain("codex-b").contains("only b"));

    b.ok("cowork-broadcast --from claude-main --to codex-a --to codex-b --message 'main changed'");
    for id in ["codex-a", "codex-b"] {
        assert!(b.drain(id).contains("main changed"));
    }

    b.err_has(
        "cowork-register --agent-id bad/id --tool codex",
        "invalid agent id",
    );
    b.err_has(
        "cowork-send --from codex-a --to codex-a --message self",
        "cannot send to self",
    );
    b.err_has(
        "cowork-send --from codex-a --to codex-missing --message missing",
        "unknown target agent",
    );
    b.err_has(
        "cowork-channel-send --from claude-main --channel missing --message nope",
        "unknown channel",
    );
}

#[test]
fn test_cli_cowork_events_log_json_append_only_and_limit() {
    let b = Bus::with_agents("events-proj", &[("claude-main", "claude")]);
    let ev_out = b.run_env("cowork-events --format json", &[]);
    assert_ok(&ev_out);
    assert_eq!(stderr_str(&ev_out), "");
    let arr: Value = serde_json::from_slice(&ev_out.stdout).expect("events json");
    assert_eq!(arr.as_array().expect("a").len(), 1);
    assert_json(
        &arr[0],
        json!({"event_type": "register", "status": "registered"}),
    );

    b.ok("cowork-register --agent-id codex-a --tool codex");
    let before = b.event_lines();
    b.ok("cowork-send --from claude-main --to codex-a --message 'record this handoff'");
    let after = b.event_lines();
    assert_eq!(after.len(), before.len() + 1);
    assert_eq!(&after[..before.len()], before.as_slice());
    assert!(
        after
            .last()
            .expect("last")
            .contains("\"event_type\":\"send\"")
    );

    b.drain("codex-a");
    let pats = [
        "evt-",
        "type=register",
        "type=send",
        "type=drain",
        "status=registered",
        "status=delivered",
        "status=drained",
        "actor=claude-main",
        "targets=codex-a",
    ];
    assert_has(&b.ok("cowork-events"), &pats);
    assert!(b.events_path().exists());

    let limited = b.ok("cowork-events --limit 2");
    assert_eq!(limited.lines().count(), 2, "{limited}");
    assert!(
        limited.contains("type=send")
            && limited.contains("type=drain")
            && !limited.contains("type=register")
    );
}

#[test]
fn test_cli_cowork_tmux_send_peek_failure_and_doctor() {
    let b = Bus::with_agents(
        "tmux-proj",
        &[("claude-main", "claude"), ("inbox-agent", "codex")],
    );
    b.err_has(
        "cowork-register --agent-id codex-x --tool codex --transport tmux",
        "tmux_target is required",
    );
    b.err_has(
        "cowork-tmux-peek --agent-id inbox-agent",
        "not registered with transport=tmux",
    );

    let (path, log) = b.fake_tmux(0, false);
    let log_s = log.display().to_string();
    let envs = [("PATH", path.as_str()), ("TMUX_LOG", log_s.as_str())];
    b.ok(
        "cowork-register --agent-id codex-a --tool codex --transport tmux --tmux-target mempal:0.1",
    );
    assert_ok(&b.run_env(
        "cowork-send --from claude-main --to codex-a --message 'tmux hello'",
        &envs,
    ));
    let log_body = fs::read_to_string(&log).expect("log");
    assert_has(
        &log_body,
        &[
            "send-keys",
            "-t",
            "mempal:0.1",
            "[mempal bus from claude-main to codex-a] tmux hello",
            "Enter",
        ],
    );
    assert_eq!(b.drain("codex-a"), "");

    let doc = b.run_env("cowork-doctor --probe-tmux --format json", &envs);
    assert_ok(&doc);
    let doc_json: Value = serde_json::from_slice(&doc.stdout).expect("doc json");
    assert_eq!(doc_json["tmux"][0]["status"], "ok");
    assert!(
        fs::read_to_string(&log)
            .expect("log")
            .contains("has-session")
    );

    let (cap_path, cap_log) = b.fake_tmux(0, true);
    let cap_s = cap_log.display().to_string();
    let cap_envs = [("PATH", cap_path.as_str()), ("TMUX_LOG", cap_s.as_str())];
    let events_before = fs::read_to_string(b.events_path()).expect("events");
    let files_before = fs::read_dir(b.project_dir()).expect("dir").count();
    let peek = b.run_env("cowork-tmux-peek --agent-id codex-a --lines 20", &cap_envs);
    assert_ok(&peek);
    assert_eq!(stderr_str(&peek), "");
    assert!(stdout_str(&peek).contains("pane line 1"));
    assert_has(
        &fs::read_to_string(&cap_log).expect("cap"),
        &["capture-pane", "-t", "mempal:0.1", "-p", "-S", "-20"],
    );
    assert_eq!(
        fs::read_to_string(b.events_path()).expect("events"),
        events_before
    );
    assert_eq!(
        fs::read_dir(b.project_dir()).expect("dir").count(),
        files_before
    );
    assert!(!b.home.db_path().exists());

    let bf = Bus::with_agents("tmux-fail-proj", &[("claude-main", "claude")]);
    let (fpath, flog) = bf.fake_tmux(42, false);
    let flog_s = flog.display().to_string();
    let fenvs = [("PATH", fpath.as_str()), ("TMUX_LOG", flog_s.as_str())];
    bf.ok(
        "cowork-register --agent-id codex-a --tool codex --transport tmux --tmux-target mempal:0.1",
    );
    let fail = bf.run_env(
        "cowork-send --from claude-main --to codex-a --message 'tmux should fail'",
        &fenvs,
    );
    assert!(!fail.status.success() && stderr_str(&fail).contains("tmux delivery failed"));
    assert_eq!(bf.drain("codex-a"), "");
    assert_has(
        &bf.ok("cowork-events"),
        &[
            "type=send",
            "status=failed",
            "transport=tmux",
            "targets=codex-a",
        ],
    );
    let evs = bf.json("cowork-events");
    let fid = evs
        .as_array()
        .expect("a")
        .iter()
        .find(|e| e["status"] == "failed")
        .and_then(|e| e["event_id"].as_str())
        .expect("fid");
    assert_has(
        &bf.ok("cowork-deliveries --agent-id codex-a"),
        &[fid, "status=failed"],
    );
    bf.err_has(
        &format!("cowork-ack --agent-id codex-a --message-id {fid}"),
        "cannot ack failed delivery",
    );
}

#[test]
fn test_cli_cowork_doctor_sessions_handoff_capture_and_runbooks() {
    let empty = Bus::new("doctor-empty");
    assert_has(
        &empty.ok("cowork-doctor"),
        &["status=warning", "no registered agents"],
    );
    assert!(!empty.events_path().exists());

    let b = Bus::with_agents(
        "session-proj",
        &[("claude-main", "claude"), ("codex-a", "codex")],
    );
    b.ok("cowork-heartbeat --agent-id codex-a --seen-at 2026-05-25T00:00:00Z");
    b.ok("cowork-send --from claude-main --to codex-a --message 'pending doctor'");
    assert_has(
        &b.ok("cowork-doctor --now 2026-05-25T00:20:00Z"),
        &["stale_agents=1", "pending_deliveries=1", "status=warning"],
    );

    b.err_has(
        "cowork-session-create --session-id r1 --title R1 --agent claude-main --agent missing",
        "unknown agent",
    );
    assert!(!b.sessions_path().exists());

    b.ok("cowork-session-create --session-id review-1 --title 'Review 1' --agent claude-main --agent codex-a");
    b.ok_has("cowork-sessions", "review-1");
    assert!(b.sessions_path().exists());
    b.ok("cowork-session-status --session-id review-1 --status paused");
    assert_eq!(b.json("cowork-sessions")[0]["status"], "paused");
    b.ok_has("cowork-events", "session_status");

    assert_has(
        &b.ok("cowork-handoff"),
        &["Active sessions", "review-1", "Pending deliveries"],
    );
    b.ok("cowork-send --from claude-main --to codex-a --thread-id thread-a --message 'message a'");
    b.ok("cowork-send --from claude-main --to codex-a --thread-id thread-b --message 'message b'");
    let ho_t = b.ok("cowork-handoff --thread-id thread-a --format json");
    assert!(
        ho_t.contains("thread-a") && !ho_t.contains("thread-b"),
        "{ho_t}"
    );
    let ev_before = fs::read_to_string(b.events_path()).expect("events");
    b.err_has("cowork-handoff --format yaml", "");
    assert_eq!(
        fs::read_to_string(b.events_path()).expect("events"),
        ev_before
    );

    b.ok("cowork-session-close --session-id review-1");
    assert_eq!(b.json("cowork-sessions")[0]["status"], "closed");
    assert!(!b.home.db_path().exists());
    assert_eq!(
        b.json("cowork-capture --summary-source handoff")["writes"],
        false
    );
    assert!(!b.home.db_path().exists());
    b.err_has(
        "cowork-capture --summary-source tmux",
        "unsupported cowork capture summary source",
    );

    let cap = b.json("cowork-capture --summary-source handoff --execute");
    assert_eq!(cap["writes"], true);
    let db = Database::open(&b.home.db_path()).expect("db");
    let cap_d = db
        .get_drawer(cap["drawer_id"].as_str().expect("id"))
        .expect("g")
        .expect("e");
    assert_eq!(cap_d.wing, "cowork-capture");
    assert!(cap_d.content.contains("Cowork Handoff Capture"));

    b.ok("cowork-session-create --session-id review-2 --title 'Review 2' --agent claude-main --agent codex-a");
    let closed = b.json("cowork-session-close --session-id review-2 --capture --execute");
    assert_json(
        &closed,
        json!({"session.status": "closed", "capture.writes": true}),
    );
    let cid = closed["capture"]["drawer_id"].as_str().expect("id");
    assert_eq!(
        db.get_drawer(cid).expect("g").expect("e").wing,
        "cowork-capture"
    );

    let check_runbook = |cmd: &str, pats: &[&str], title: &str, content: &str| {
        let h = CliHome::bare();
        let plain = h.run(&[cmd, "--format", "plain"]);
        assert_ok(&plain);
        assert_eq!(stderr_str(&plain), "");
        assert_has(&stdout_str(&plain), pats);
        let j = h.json(&[cmd, "--format", "json"]);
        assert!(j["title"].as_str().unwrap_or_default().contains(title));
        assert!(j["content"].as_str().unwrap_or_default().contains(content));
        h.err_has(&format!("{cmd} --format yaml"), "unknown format");
        assert!(!h.path().join(".mempal").exists());
    };
    check_runbook(
        "cowork-runbook",
        &["cowork-register", "cowork-channel-send", "cowork-tmux-peek"],
        "Multi-Agent Cowork Runbook",
        "cowork-deliveries",
    );
    check_runbook(
        "maintenance-runbook",
        &[
            "research-ingest-plan",
            "knowledge distill",
            "cowork-capture",
        ],
        "Maintenance Runbook",
        "runtime adoption",
    );
}
