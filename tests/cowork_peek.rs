//! Integration tests for P6 cowork peek-and-decide.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use mempal::core::db::Database;
use mempal::cowork::{PeekError, PeekRequest, Tool, peek_partner};
use tempfile::TempDir;

fn today_ymd() -> (i64, u32, u32) {
    let days = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
        .div_euclid(86400)
        + 719468;
    let era = if days >= 0 { days } else { days - 146096 } / 146097;
    let doe = (days - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (
        yoe as i64 + era * 400 + i64::from(m <= 2),
        m as u32,
        (doy - (153 * mp + 2) / 5 + 1) as u32,
    )
}

fn codex_day_dir(home: &Path, (y, m, d): (i64, u32, u32)) -> PathBuf {
    home.join(format!(".codex/sessions/{y:04}/{m:02}/{d:02}"))
}

fn build_fake_home(cwd: &Path) -> (TempDir, PathBuf) {
    let tmp = TempDir::new().expect("tmp");
    let home = tmp.path().to_path_buf();
    let cwd_s = cwd.to_string_lossy();

    let claude_dir = home.join(".claude/projects").join(cwd_s.replace('/', "-"));
    fs::create_dir_all(&claude_dir).expect("claude dir");
    fs::write(
        claude_dir.join("session.jsonl"),
        format!(
            "{{\"type\":\"permission-mode\",\"permissionMode\":\"default\"}}\n\
             {{\"parentUuid\":null,\"isSidechain\":false,\"type\":\"user\",\"message\":{{\"role\":\"user\",\"content\":\"Claude user msg\"}},\"uuid\":\"u1\",\"timestamp\":\"2026-04-13T10:00:00Z\",\"cwd\":\"{cwd_s}\"}}\n\
             {{\"parentUuid\":\"u1\",\"isSidechain\":false,\"type\":\"assistant\",\"message\":{{\"role\":\"assistant\",\"content\":[{{\"type\":\"text\",\"text\":\"Claude reply\"}}]}},\"uuid\":\"a1\",\"timestamp\":\"2026-04-13T10:00:05Z\",\"cwd\":\"{cwd_s}\"}}\n"
        ),
    )
    .expect("claude jsonl");

    let ymd @ (y, m, d) = today_ymd();
    let codex_dir = codex_day_dir(&home, ymd);
    fs::create_dir_all(&codex_dir).expect("codex dir");
    let ts = format!("{y:04}-{m:02}-{d:02}T12:00:00Z");
    fs::write(
        codex_dir.join(format!("rollout-{y:04}-{m:02}-{d:02}T12-00-00-x.jsonl")),
        format!(
            "{{\"timestamp\":\"{ts}\",\"type\":\"session_meta\",\"payload\":{{\"id\":\"x\",\"timestamp\":\"{ts}\",\"cwd\":\"{cwd_s}\",\"originator\":\"codex-tui\"}}}}\n\
             {{\"timestamp\":\"{ts}\",\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":\"Codex user msg\"}}]}}}}\n\
             {{\"timestamp\":\"{ts}\",\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{{\"type\":\"output_text\",\"text\":\"Codex reply\"}}]}}}}\n"
        ),
    )
    .expect("codex jsonl");
    (tmp, home)
}

fn req(home: &Path, cwd: &Path, tool: Tool, caller: Option<Tool>) -> PeekRequest {
    PeekRequest {
        tool,
        limit: 30,
        since: None,
        cwd: cwd.to_path_buf(),
        caller_tool: caller,
        home_override: Some(home.to_path_buf()),
    }
}

#[test]
fn test_peek_partner_reads_infers_filters_activity_empty_and_no_db_side_effects() {
    let cwd = PathBuf::from("/tmp/fake-project-1");
    let (_tmp, home) = build_fake_home(&cwd);

    let r = peek_partner(req(&home, &cwd, Tool::Codex, Some(Tool::Claude))).expect("peek");
    assert_eq!(
        (
            r.partner_tool,
            r.messages.len(),
            r.truncated,
            r.session_path.is_some()
        ),
        (Tool::Codex, 2, false, true)
    );
    assert_eq!(
        (r.messages[0].text.as_str(), r.messages[1].text.as_str()),
        ("Codex user msg", "Codex reply")
    );
    assert!(r.messages[0].at <= r.messages[1].at);

    let auto = peek_partner(req(&home, &cwd, Tool::Auto, Some(Tool::Claude))).expect("auto");
    assert_eq!((auto.partner_tool, auto.messages.len()), (Tool::Codex, 2));
    assert!(matches!(
        peek_partner(req(&home, &cwd, Tool::Auto, None)),
        Err(PeekError::CannotInferPartner)
    ));

    let ymd @ (y, m, d) = today_ymd();
    let ts = format!("{y:04}-{m:02}-{d:02}T13:00:00Z");
    fs::write(
        codex_day_dir(&home, ymd).join(format!("rollout-{y:04}-{m:02}-{d:02}T13-00-00-other.jsonl")),
        format!(
            "{{\"timestamp\":\"{ts}\",\"type\":\"session_meta\",\"payload\":{{\"id\":\"other\",\"timestamp\":\"{ts}\",\"cwd\":\"/tmp/project-b-xyz\",\"originator\":\"codex-tui\"}}}}\n\
             {{\"timestamp\":\"{ts}\",\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"role\":\"user\",\"content\":[{{\"type\":\"input_text\",\"text\":\"should not appear\"}}]}}}}\n"
        ),
    )
    .expect("other jsonl");
    let filt = peek_partner(req(&home, &cwd, Tool::Codex, Some(Tool::Claude))).expect("filt");
    let p = filt.session_path.expect("path");
    assert!(p.contains("-x.jsonl") && !p.contains("other.jsonl"), "{p}");
    assert!(
        filt.messages
            .iter()
            .all(|m| !m.text.contains("should not appear"))
    );

    let codex_path =
        codex_day_dir(&home, ymd).join(format!("rollout-{y:04}-{m:02}-{d:02}T12-00-00-x.jsonl"));
    Command::new("touch")
        .args(["-t", "198001010000"])
        .arg(&codex_path)
        .status()
        .expect("touch");
    let inact = peek_partner(req(&home, &cwd, Tool::Codex, Some(Tool::Claude))).expect("inactive");
    assert!(!inact.partner_active && !inact.messages.is_empty());

    let db_tmp = TempDir::new().expect("db tmp");
    let db_path = db_tmp.path().join("palace.db");
    let db = Database::open(&db_path).expect("db");
    let before = (
        db.drawer_count().expect("d"),
        db.triple_count().expect("t"),
        db.schema_version().expect("s"),
    );
    drop(db);
    let r_rep = req(&home, &cwd, Tool::Codex, Some(Tool::Claude));
    for _ in 0..3 {
        peek_partner(r_rep.clone()).expect("peek");
    }
    let db2 = Database::open(&db_path).expect("reopen");
    assert_eq!(
        (
            db2.drawer_count().expect("d"),
            db2.triple_count().expect("t"),
            db2.schema_version().expect("s")
        ),
        before
    );

    let empty_tmp = TempDir::new().expect("empty");
    let empty = peek_partner(req(
        empty_tmp.path(),
        Path::new("/tmp/no-session-project"),
        Tool::Claude,
        Some(Tool::Codex),
    ))
    .expect("empty");
    assert!(empty.messages.is_empty() && !empty.partner_active && empty.session_path.is_none());
}
