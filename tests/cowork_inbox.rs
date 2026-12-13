//! Integration tests for P8 cowork inbox push, drain, and hook installation.

mod common;

use std::fs;
use std::path::Path;
use std::sync::Arc;

use common::{CliHome, assert_has, assert_json, assert_ok, stderr_str, stdout_str};
use mempal::core::db::Database;
use mempal::cowork::Tool;
use mempal::cowork::inbox::{InboxMessage, drain, push, push_from_client_with_receipt};
use serde_json::{Value, json};
use tempfile::TempDir;

fn ups_commands(path: &Path) -> Vec<String> {
    let parsed: Value =
        serde_json::from_str(&fs::read_to_string(path).expect("read")).expect("json");
    parsed["hooks"]["UserPromptSubmit"]
        .as_array()
        .expect("ups")
        .iter()
        .flat_map(|e| e["hooks"].as_array().into_iter().flatten())
        .filter_map(|h| h["command"].as_str().map(str::to_string))
        .collect()
}

fn install_hooks(home: &CliHome, cwd: &Path, global_codex: bool) -> String {
    let args: &[&str] = if global_codex {
        &["cowork-install-hooks", "--global-codex"]
    } else {
        &["cowork-install-hooks"]
    };
    let out = home.run_opts(args, Some(cwd), &[]);
    assert_ok(&out);
    stdout_str(&out)
}

#[tokio::test]
async fn concurrent_drain_is_winner_takes_all_at_most_once() {
    let tmp = TempDir::new().expect("tmp");
    let home = Arc::new(tmp.path().to_path_buf());
    let repo = tmp.path().join("proj");
    fs::create_dir_all(repo.join(".git")).expect("git");
    let repo = Arc::new(repo);

    for i in 0..3 {
        push(
            &home,
            Tool::Claude,
            Tool::Codex,
            &repo,
            format!("concurrent-{i}"),
            "2026-04-15T02:00:00Z".into(),
        )
        .expect("push");
    }
    let (h1, r1, h2, r2) = (
        Arc::clone(&home),
        Arc::clone(&repo),
        Arc::clone(&home),
        Arc::clone(&repo),
    );
    let (a, b) = tokio::join!(
        tokio::task::spawn_blocking(move || drain(&h1, Tool::Codex, &r1).expect("drain a")),
        tokio::task::spawn_blocking(move || drain(&h2, Tool::Codex, &r2).expect("drain b")),
    );
    let (a_msgs, b_msgs): (Vec<InboxMessage>, Vec<InboxMessage>) = (a.expect("a"), b.expect("b"));
    assert_eq!(a_msgs.len() + b_msgs.len(), 3);
    assert_eq!(
        (
            a_msgs.len().max(b_msgs.len()),
            a_msgs.len().min(b_msgs.len())
        ),
        (3, 0)
    );
    let winner = if a_msgs.len() == 3 { &a_msgs } else { &b_msgs };
    let bodies: Vec<_> = winner.iter().map(|m| m.content.as_str()).collect();
    assert_eq!(bodies, vec!["concurrent-0", "concurrent-1", "concurrent-2"]);
}

#[tokio::test]
async fn push_and_drain_have_no_palace_db_side_effects() {
    let tmp = TempDir::new().expect("tmp");
    let db_path = tmp.path().join("palace.db");
    let db = Database::open(&db_path).expect("db");
    let before = (
        db.drawer_count().expect("d"),
        db.triple_count().expect("t"),
        db.schema_version().expect("s"),
    );
    drop(db);

    let mempal_home = tmp.path().join("home");
    let repo = tmp.path().join("proj");
    fs::create_dir_all(repo.join(".git")).expect("git");
    for i in 0..3 {
        push(
            &mempal_home,
            Tool::Claude,
            Tool::Codex,
            &repo,
            format!("msg-{i}"),
            "2026-04-15T03:00:00Z".into(),
        )
        .expect("push");
    }
    let _ = drain(&mempal_home, Tool::Codex, &repo).expect("d1");
    let _ = drain(&mempal_home, Tool::Codex, &repo).expect("d2");

    let db = Database::open(&db_path).expect("reopen");
    assert_eq!(
        (
            db.drawer_count().expect("d"),
            db.triple_count().expect("t"),
            db.schema_version().expect("s")
        ),
        before
    );
}

#[test]
fn cowork_drain_cli_graceful_degrade_stdin_json_status_and_attribution() {
    let home = CliHome::bare();

    let auto = home.run_s("cowork-drain --target auto --cwd /tmp/whatever");
    assert_eq!(auto.status.code(), Some(0));
    assert!(auto.stdout.is_empty());
    assert_has(
        &stderr_str(&auto),
        &["invalid target", "expected claude|codex"],
    );

    let missing = home.run_s("cowork-drain --target claude --cwd /tmp/fake-project");
    assert_eq!(missing.status.code(), Some(0));
    assert!(missing.stdout.is_empty());

    let repo = home.setup_repo("proj-delta");
    let mempal_home = home.path().join(".mempal");
    push(
        &mempal_home,
        Tool::Claude,
        Tool::Codex,
        &repo,
        "stdin json test".into(),
        "2026-04-15T04:00:00Z".into(),
    )
    .expect("push");
    let stdin_args = [
        "cowork-drain",
        "--target",
        "codex",
        "--format",
        "codex-hook-json",
        "--cwd-source",
        "stdin-json",
    ];
    let valid_payload = format!(
        r#"{{"session_id":"s1","turn_id":"t1","transcript_path":null,"cwd":"{}","hook_event_name":"UserPromptSubmit","model":"gpt-5-codex","permission_mode":"workspace-write","prompt":"继续"}}"#,
        repo.display()
    );
    let ok = home.run_stdin(&stdin_args, &valid_payload);
    assert_eq!(ok.status.code(), Some(0));
    let out = stdout_str(&ok);
    assert!(out.contains("stdin json test"), "{out}");
    assert_eq!(
        serde_json::from_str::<Value>(&out).expect("json")["hookSpecificOutput"]["hookEventName"],
        "UserPromptSubmit"
    );

    for bad in [
        "not json at all",
        r#"{"session_id":"s","prompt":"继续"}"#,
        r#"{"cwd":42}"#,
    ] {
        let r = home.run_stdin(&stdin_args, bad);
        assert_eq!(r.status.code(), Some(0), "bad={bad}");
        assert!(r.stdout.is_empty(), "bad={bad}");
    }

    let st_repo = home.setup_repo("proj-status");
    for (from, to, body) in [
        (Tool::Codex, Tool::Claude, "a"),
        (Tool::Codex, Tool::Claude, "b"),
        (Tool::Claude, Tool::Codex, "c"),
    ] {
        push(&mempal_home, from, to, &st_repo, body.into(), "t".into()).expect("push");
    }
    let st = home.ok_s(&format!("cowork-status --cwd '{}'", st_repo.display()));
    assert_has(
        &st,
        &["claude inbox", "2 messages", "codex inbox", "1 message"],
    );
    assert_eq!(
        drain(&mempal_home, Tool::Claude, &st_repo)
            .expect("drain")
            .len(),
        2
    );

    let tp_repo = home.setup_repo("third-party-handoff");
    push_from_client_with_receipt(
        &mempal_home,
        None,
        "antigravity",
        Tool::Claude,
        &tp_repo,
        "schema verified, ready for final review".into(),
        "2026-12-12T10:00:00Z".into(),
    )
    .expect("tp1");
    let single = home.ok_s(&format!(
        "cowork-drain --target claude --cwd '{}' --format plain",
        tp_repo.display()
    ));
    assert!(
        single.starts_with("[Partner inbox from antigravity (1 message since last check):]\n")
            && !single.contains("from codex")
    );
    assert!(single.contains("- 2026-12-12T10:00:00Z: schema verified, ready for final review\n"));

    push(
        &mempal_home,
        Tool::Claude,
        Tool::Codex,
        &tp_repo,
        "claude note".into(),
        "2026-12-12T10:01:00Z".into(),
    )
    .expect("p1");
    push_from_client_with_receipt(
        &mempal_home,
        None,
        "antigravity",
        Tool::Codex,
        &tp_repo,
        "antigravity note".into(),
        "2026-12-12T10:02:00Z".into(),
    )
    .expect("p2");
    let mixed = home.json_s(&format!(
        "cowork-drain --target codex --cwd '{}' --format codex-hook-json",
        tp_repo.display()
    ));
    let ctx = mixed["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .expect("ctx");
    assert!(
        ctx.starts_with(
            "[Partner inbox from claude, antigravity (2 messages since last check):]\n"
        ),
        "{ctx}"
    );
    assert_has(
        ctx,
        &["[claude]: claude note", "[antigravity]: antigravity note"],
    );
}

#[test]
fn cowork_install_hooks_claude_script_settings_preserve_heal_and_idempotency() {
    let home = CliHome::bare();
    let proj = home.path().join("proj-fresh");
    fs::create_dir_all(&proj).expect("mkdir");

    for i in 0..3 {
        let out = install_hooks(&home, &proj, false);
        assert!(
            out.contains(if i == 0 {
                "registered Claude Code hook"
            } else {
                "already registered"
            }),
            "run {i}: {out}"
        );
    }
    let script = proj.join(".claude/hooks/user-prompt-submit.sh");
    assert_has(
        &fs::read_to_string(&script).expect("script"),
        &["mempal cowork-drain", "--target claude"],
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_ne!(
            fs::metadata(&script).expect("meta").permissions().mode() & 0o100,
            0
        );
    }
    let settings = proj.join(".claude/settings.json");
    let parsed: Value =
        serde_json::from_str(&fs::read_to_string(&settings).expect("settings")).expect("json");
    let arr = parsed["hooks"]["UserPromptSubmit"].as_array().expect("ups");
    assert_eq!(arr.len(), 1);
    assert_json(
        &arr[0],
        json!({"hooks.0.type": "command", "hooks.0.command": "bash .claude/hooks/user-prompt-submit.sh"}),
    );
    assert!(arr[0]["matcher"].is_null());

    let proj2 = home.path().join("proj-preserve");
    fs::create_dir_all(proj2.join(".claude")).expect("mkdir");
    let s2 = proj2.join(".claude/settings.json");
    fs::write(&s2, json!({"hooks": {"PostToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "echo post-tool-use guard"}]}], "UserPromptSubmit": [{"hooks": [{"type": "command", "command": "echo unrelated prompt hook"}]}]}}).to_string()).expect("seed");
    install_hooks(&home, &proj2, false);
    let p2: Value = serde_json::from_str(&fs::read_to_string(&s2).expect("s2")).expect("json");
    assert_json(
        &p2,
        json!({"hooks.PostToolUse.0.matcher": "Bash", "hooks.PostToolUse.0.hooks.0.command": "echo post-tool-use guard"}),
    );
    let cmds2 = ups_commands(&s2);
    assert_eq!(cmds2.len(), 2);
    assert!(
        cmds2.iter().any(|c| c == "echo unrelated prompt hook")
            && cmds2
                .iter()
                .any(|c| c == "bash .claude/hooks/user-prompt-submit.sh")
    );

    let proj3 = home.path().join("proj-heal");
    fs::create_dir_all(proj3.join(".claude")).expect("mkdir");
    let s3 = proj3.join(".claude/settings.json");
    fs::write(&s3, json!({"hooks": {"UserPromptSubmit": [
        {"hooks": [{"type": "command", "command": "mempal cowork-drain --target claude --cwd \"$PWD\""}]},
        {"hooks": [{"type": "command", "command": "bash /some/old/path/user-prompt-submit.sh"}]},
        {"hooks": [{"type": "command", "command": "echo unrelated survives"}]}
    ]}}).to_string()).expect("seed");
    assert!(install_hooks(&home, &proj3, false).contains("healed stale Claude Code drain hook"));
    let cmds3 = ups_commands(&s3);
    assert!(
        !cmds3
            .iter()
            .any(|c| c.contains("$PWD") || c.contains("/some/old/path/"))
    );
    assert_eq!(
        cmds3
            .iter()
            .filter(|c| c.as_str() == "bash .claude/hooks/user-prompt-submit.sh")
            .count(),
        1
    );
    assert!(cmds3.iter().any(|c| c == "echo unrelated survives"));
}

#[test]
fn cowork_install_hooks_codex_feature_warnings_shape_idempotency_and_heal() {
    for (toml, expect_warn) in [
        ("model = \"gpt-5-codex\"\n", true),
        (
            "model = \"gpt-5-codex\"\n[features]\ncodex_hooks = true\n",
            false,
        ),
        (
            "model = \"gpt-5-codex\"\nfeatures.codex_hooks = true\n",
            false,
        ),
        ("[features]\ncodex_hooks = false\n", true),
    ] {
        let home = CliHome::bare();
        fs::create_dir_all(home.path().join(".codex")).expect("codex");
        fs::write(home.path().join(".codex/config.toml"), toml).expect("cfg");
        let proj = home.path().join("proj");
        fs::create_dir_all(&proj).expect("proj");
        let out = install_hooks(&home, &proj, true);
        assert_eq!(
            out.contains("codex_hooks` feature is currently disabled"),
            expect_warn,
            "toml={toml:?}\n{out}"
        );
        if expect_warn {
            assert!(out.contains("codex features enable codex_hooks"), "{out}");
        }
    }

    let home = CliHome::bare();
    let proj = home.path().join("proj");
    fs::create_dir_all(&proj).expect("proj");
    for _ in 0..3 {
        install_hooks(&home, &proj, true);
    }
    let hooks_path = home.path().join(".codex/hooks.json");
    let parsed: Value =
        serde_json::from_str(&fs::read_to_string(&hooks_path).expect("hooks")).expect("json");
    let entry = &parsed["hooks"]["UserPromptSubmit"][0];
    let cmd = entry["hooks"][0]["command"].as_str().expect("cmd");
    assert_eq!(entry["hooks"][0]["type"], "command");
    assert!(entry["matcher"].is_null());
    assert_has(
        cmd,
        &[
            "mempal cowork-drain",
            "--target codex",
            "--format codex-hook-json",
            "--cwd-source stdin-json",
        ],
    );
    assert!(!cmd.contains("$PWD"));
    assert_eq!(
        ups_commands(&hooks_path)
            .iter()
            .filter(|c| c.contains("mempal cowork-drain"))
            .count(),
        1
    );

    let h2 = CliHome::bare();
    fs::create_dir_all(h2.path().join(".codex")).expect("codex");
    let p2 = h2.path().join("proj");
    fs::create_dir_all(&p2).expect("proj");
    let hp2 = h2.path().join(".codex/hooks.json");
    fs::write(&hp2, json!({"hooks": {"UserPromptSubmit": [
        {"hooks": [{"type": "command", "command": "mempal cowork-drain --target codex --format plain", "statusMessage": "stale"}]},
        {"hooks": [{"type": "command", "command": "echo unrelated", "statusMessage": "unrelated"}]}
    ]}}).to_string()).expect("seed");
    install_hooks(&h2, &p2, true);
    let cmds = ups_commands(&hp2);
    let drains: Vec<_> = cmds
        .iter()
        .filter(|c| c.contains("mempal cowork-drain"))
        .collect();
    assert_eq!(
        drains,
        vec!["mempal cowork-drain --target codex --format codex-hook-json --cwd-source stdin-json"]
    );
    assert!(cmds.iter().any(|c| c == "echo unrelated"));
}
