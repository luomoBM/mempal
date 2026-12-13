mod common;

use std::fs;
use std::path::Path;

use common::{CliHome, StubEmbedder, evidence_drawer, new_db};
use mempal::core::db::Database;
use mempal::core::types::SourceType;
use mempal::ingest::noise::{strip_claude_jsonl_noise, strip_codex_rollout_noise};
use mempal::ingest::normalize::CURRENT_NORMALIZE_VERSION;
use mempal::ingest::reindex::{ReindexMode, ReindexOptions, reindex_sources};
use mempal::ingest::{IngestOptions, IngestStats, ingest_file_with_options};
use serde_json::json;

fn only_active_content(db: &Database) -> String {
    db.conn()
        .query_row(
            "SELECT content FROM drawers WHERE deleted_at IS NULL",
            [],
            |r| r.get(0),
        )
        .expect("content")
}

async fn ingest_one(db: &Database, path: &Path) -> IngestStats {
    let opts = IngestOptions {
        room: Some("noise"),
        source_root: path.parent(),
        ..Default::default()
    };
    ingest_file_with_options(db, &StubEmbedder::d3(), path, "mempal", opts)
        .await
        .expect("ingest")
}

#[test]
fn test_claude_and_codex_noise_stripping_rules() {
    assert_eq!(
        strip_claude_jsonl_noise("hello <system-reminder>mcp info</system-reminder> world"),
        "hello  world"
    );
    let code = "```rust\nfn main() {}\n```";
    let fenced = strip_claude_jsonl_noise(&format!("{code}\n<system-reminder>x</system-reminder>"));
    assert!(fenced.contains(code) && !fenced.contains("system-reminder"));
    for id in [
        r#"user: "I prefer Vec<T> over [T]""#,
        "plain text no markers",
    ] {
        assert_eq!(strip_claude_jsonl_noise(id).as_bytes(), id.as_bytes());
    }
    let uni = strip_claude_jsonl_noise("决策 🎯 <system-reminder>x</system-reminder> 完成 ✅");
    assert!(
        uni.contains("决策 🎯") && uni.contains(" 完成 ✅") && !uni.contains("system-reminder")
    );

    assert_eq!(
        strip_codex_rollout_noise("[session 12345 started]\nwork\n[session 12345 ended]"),
        "work\n"
    );
    let pre = strip_codex_rollout_noise(
        "<user_instructions>\nAGENTS.md boilerplate\n</user_instructions>\nreal request\n<environment_context>\n<cwd>/tmp/x</cwd>\n</environment_context>\nmore work",
    );
    for gone in [
        "AGENTS.md boilerplate",
        "user_instructions",
        "environment_context",
        "<cwd>",
    ] {
        assert!(!pre.contains(gone), "{pre}");
    }
    assert!(pre.contains("real request") && pre.contains("more work"));

    for tag in [
        "INSTRUCTIONS",
        "user_instructions",
        "environment_context",
        "recommended_plugins",
        "turn_aborted",
    ] {
        let s = strip_codex_rollout_noise(&format!(
            "before\n<{tag}>\nboilerplate payload\n</{tag}>\nafter"
        ));
        assert!(
            !s.contains("boilerplate payload")
                && !s.contains(tag)
                && s.contains("before")
                && s.contains("after"),
            "{tag}: {s}"
        );
    }
    assert!(
        strip_codex_rollout_noise(
            "<recommended_plugins>\nplugin list here\n</recommended_plugins>"
        )
        .trim()
        .is_empty()
    );
    let cf = strip_codex_rollout_noise(
        "```xml\n<environment_context>sample</environment_context>\n```\ndone",
    );
    assert!(
        cf.contains("<environment_context>sample</environment_context>") && cf.contains("done")
    );
}

#[tokio::test]
async fn test_ingest_markdown_stripped_bytes_reindex_and_cli_no_strip_flag() {
    let (t1, db1) = new_db();
    let md = t1.path().join("doc.md");
    fs::write(
        &md,
        "# Title\n<system-reminder>fake</system-reminder>\nbody",
    )
    .expect("w");
    ingest_one(&db1, &md).await;
    assert!(only_active_content(&db1).contains("<system-reminder>fake</system-reminder>"));

    let (t2, db2) = new_db();
    let cj = t2.path().join("claude.jsonl");
    let msg = format!(
        "before <system-reminder>{}</system-reminder> after",
        "x".repeat(2048)
    );
    fs::write(
        &cj,
        json!({"type": "assistant", "message": msg}).to_string(),
    )
    .expect("w");
    let stats = ingest_one(&db2, &cj).await;
    assert!((2050..=2100).contains(&stats.noise_bytes_stripped.expect("metric")));
    let body = only_active_content(&db2);
    assert!(!body.contains("system-reminder") && body.contains("before  after"));

    let (t3, db3) = new_db();
    let rj = t3.path().join("claude.jsonl");
    fs::write(&rj, json!({"type": "assistant", "message": "old <system-reminder>noise</system-reminder> clean"}).to_string()).expect("w");
    let mut stale = evidence_drawer(
        "drawer_stale_noise",
        "old <system-reminder>noise</system-reminder> clean",
        "noise",
    );
    stale.source_file = Some(rj.to_string_lossy().into());
    stale.source_type = SourceType::Conversation;
    stale.importance = 0;
    stale.normalize_version = 1;
    db3.insert_drawer(&stale).expect("stale");
    let rep = reindex_sources(
        &db3,
        &StubEmbedder::d3(),
        ReindexOptions {
            mode: ReindexMode::Stale,
            dry_run: false,
        },
    )
    .await
    .expect("reindex");
    assert_eq!(rep.processed_sources, 1);
    assert!(!only_active_content(&db3).contains("system-reminder"));
    let ver: u32 = db3
        .conn()
        .query_row(
            "SELECT normalize_version FROM drawers WHERE deleted_at IS NULL",
            [],
            |r| r.get(0),
        )
        .expect("v");
    assert_eq!((ver, CURRENT_NORMALIZE_VERSION), (3, 3));

    let home = CliHome::new();
    home.write_db_config(&home.path().join("palace.db"));
    let src = home.path().join("claude.jsonl");
    fs::write(&src, json!({"type": "assistant", "message": "before <system-reminder>noise</system-reminder> after"}).to_string()).expect("w");
    let stripped_out = home.ok_s(&format!(
        "ingest '{}' --wing mempal --dry-run",
        src.display()
    ));
    let bytes: u64 = stripped_out
        .split_ascii_whitespace()
        .find_map(|p| p.strip_prefix("noise_bytes_stripped="))
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    assert!(bytes > 0, "{stripped_out}");
    assert!(
        home.ok_s(&format!(
            "ingest '{}' --wing mempal --dry-run --no-strip-noise",
            src.display()
        ))
        .contains("noise_bytes_stripped=0")
    );
}
