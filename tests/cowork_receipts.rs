//! P116 CLI integration: `mempal cowork-receipts` + `cowork-drain --hook-runtime`.

mod common;

use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

use common::{CliHome, assert_has, assert_json, assert_ok, mempal_bin, stderr_str};
use mempal::cowork::{Tool, inbox};
use serde_json::{Value, json};

fn receipts(home: &CliHome, repo: &Path) -> Vec<Value> {
    home.json_s(&format!(
        "cowork-receipts --cwd '{}' --format json",
        repo.display()
    ))
    .as_array()
    .expect("receipts array")
    .clone()
}

fn push(home: &CliHome, from: Tool, to: Tool, repo: &Path, body: &str, ts: &str) -> String {
    inbox::push_with_receipt(
        &home.path().join(".mempal"),
        from,
        to,
        repo,
        body.into(),
        ts.into(),
    )
    .expect("push")
    .message_id
}

#[test]
fn cowork_receipts_tracks_pending_drained_and_status_summary() {
    let home = CliHome::bare();
    let repo = home.setup_repo("proj");
    let cwd = repo.display();

    let msg_id = push(
        &home,
        Tool::Claude,
        Tool::Codex,
        &repo,
        "receipt cli test",
        "2026-07-26T02:00:00Z",
    );
    let pending = receipts(&home, &repo);
    assert_eq!(pending.len(), 1);
    assert_json(
        &pending[0],
        json!({"message_id": msg_id, "status": "pending"}),
    );

    let out = home.ok_s(&format!("cowork-drain --target codex --cwd '{cwd}' --format plain --hook-runtime 'test UserPromptSubmit'"));
    assert!(out.contains("receipt cli test"));

    let drained = receipts(&home, &repo);
    assert_eq!(drained.len(), 1);
    assert_json(
        &drained[0],
        json!({"status": "drained", "injected_as": "plain", "hook_runtime": "test UserPromptSubmit"}),
    );
    assert!(
        home.ok_s(&format!("cowork-receipts --cwd '{cwd}'"))
            .contains("drained")
    );

    let h2 = CliHome::bare();
    let r2 = h2.setup_repo("proj2");
    let cwd2 = r2.display();
    push(
        &h2,
        Tool::Claude,
        Tool::Codex,
        &r2,
        "pending for codex",
        "2026-07-26T02:10:00Z",
    );
    push(
        &h2,
        Tool::Codex,
        Tool::Claude,
        &r2,
        "drained by claude",
        "2026-07-26T02:10:01Z",
    );
    h2.ok_s(&format!("cowork-drain --target claude --cwd '{cwd2}'"));
    assert_has(
        &h2.ok_s(&format!("cowork-status --cwd '{cwd2}'")),
        &[
            "claude receipts: 0 pending, 1 drained, 0 lost",
            "codex receipts: 1 pending, 0 drained, 0 lost",
        ],
    );
}

#[test]
fn cowork_drain_stdout_failure_and_invalid_format_receipt_safety() {
    let home = CliHome::bare();
    let repo = home.setup_repo("proj");
    let cwd = repo.to_str().expect("utf8");
    push(
        &home,
        Tool::Claude,
        Tool::Codex,
        &repo,
        "never injected",
        "2026-07-27T02:00:00Z",
    );

    let mut helper = Command::new(mempal_bin())
        .arg("--help")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("helper");
    let writer = helper.stdin.take().expect("stdin");
    assert!(helper.wait().expect("wait").success());
    let drain = Command::new(mempal_bin())
        .args([
            "cowork-drain",
            "--target",
            "codex",
            "--cwd",
            cwd,
            "--format",
            "codex-hook-json",
        ])
        .env("HOME", home.path())
        .stdout(Stdio::from(writer))
        .output()
        .expect("drain");
    assert_ok(&drain);
    assert!(stderr_str(&drain).contains("cowork-drain"));
    let lost = receipts(&home, &repo);
    assert_eq!((lost.len(), &lost[0]["status"]), (1, &json!("lost")));

    let h2 = CliHome::bare();
    let r2 = h2.setup_repo("proj2");
    push(
        &h2,
        Tool::Claude,
        Tool::Codex,
        &r2,
        "must survive typo",
        "2026-07-26T05:00:00Z",
    );
    let bad = h2.run_s(&format!(
        "cowork-drain --target codex --cwd '{}' --format codex-hook-jsn",
        r2.display()
    ));
    assert_ok(&bad);
    assert!(stderr_str(&bad).contains("format"));
    let inbox_path =
        inbox::inbox_path(&h2.path().join(".mempal"), Tool::Codex, &r2).expect("inbox");
    assert!(
        inbox_path.exists()
            && fs::read_to_string(&inbox_path)
                .expect("r")
                .contains("must survive typo")
    );
    let still = receipts(&h2, &r2);
    assert_eq!((still.len(), &still[0]["status"]), (1, &json!("pending")));
}
