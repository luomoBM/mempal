//! Codex session reader.

use crate::core::utils::current_unix_secs;
use crate::cowork::peek::{PeekError, PeekMessage, days_to_ymd, parse_session_jsonl};
use serde_json::Value;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub fn read_session_cwd(path: &Path) -> Option<String> {
    let mut line = String::new();
    BufReader::new(fs::File::open(path).ok()?)
        .read_line(&mut line)
        .ok()?;
    let val: Value = serde_json::from_str(line.trim()).ok()?;
    (val.get("type").and_then(Value::as_str) == Some("session_meta"))
        .then(|| val.get("payload")?.get("cwd")?.as_str().map(str::to_string))
        .flatten()
}

pub fn find_latest_session_for_cwd(
    base: &Path,
    target_cwd: &str,
) -> Result<Option<(PathBuf, SystemTime)>, PeekError> {
    find_latest_session_for_cwd_at(base, target_cwd, current_unix_secs() as i64)
}

pub(crate) fn find_latest_session_for_cwd_at(
    base: &Path,
    target_cwd: &str,
    now_epoch_secs: i64,
) -> Result<Option<(PathBuf, SystemTime)>, PeekError> {
    let today = now_epoch_secs.div_euclid(86400);
    let mut candidates = Vec::new();
    for offset in -1i64..=7i64 {
        let (y, m, d) = days_to_ymd(today - offset);
        let Ok(entries) = fs::read_dir(base.join(format!("{y:04}/{m:02}/{d:02}"))) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            let p = entry.path();
            if p.is_file()
                && p.extension().and_then(|s| s.to_str()) == Some("jsonl")
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("rollout-"))
                && read_session_cwd(&p).as_deref() == Some(target_cwd)
                && let Ok(mtime) = entry.metadata().and_then(|m| m.modified())
            {
                candidates.push((p, mtime));
            }
        }
    }
    Ok(candidates.into_iter().max_by_key(|(_, m)| *m))
}

pub fn parse_codex_jsonl(
    path: &Path,
    since: Option<&str>,
    limit: usize,
) -> Result<(Vec<PeekMessage>, bool), PeekError> {
    parse_session_jsonl(path, since, limit, extract_codex_message)
}

fn extract_codex_message(val: &Value) -> Option<PeekMessage> {
    let payload = (val.get("type").and_then(Value::as_str) == Some("response_item"))
        .then(|| val.get("payload"))??;
    let role = (payload.get("type").and_then(Value::as_str) == Some("message"))
        .then(|| payload.get("role")?.as_str())?
        .filter(|r| matches!(*r, "user" | "assistant"))?;
    let text = match payload.get("content")? {
        Value::Array(bs) => bs
            .iter()
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        Value::String(s) => s.clone(),
        _ => return None,
    };
    (!text.is_empty()).then(|| PeekMessage {
        role: role.into(),
        at: val
            .get("timestamp")
            .and_then(Value::as_str)
            .unwrap_or("")
            .into(),
        text,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cowork::peek::cowork_fixture_path as fixture;

    #[test]
    fn codex_session_parsing_and_discovery() {
        let rollout = fixture("codex/2026/04/13/rollout-2026-04-13T12-00-00-fake.jsonl");
        assert_eq!(
            read_session_cwd(&rollout).as_deref(),
            Some("/tmp/fake-project")
        );
        let (msgs, trunc) = parse_codex_jsonl(&rollout, None, 30).unwrap();
        assert_eq!(
            msgs.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(),
            [
                "codex: hello",
                "codex: hi back",
                "codex: continue",
                "codex: continuing"
            ]
        );
        assert!(msgs[0].at < msgs[3].at && !trunc);

        let (tail, trunc2) = parse_codex_jsonl(&rollout, None, 2).unwrap();
        assert!(
            trunc2
                && tail.iter().map(|m| m.text.as_str()).collect::<Vec<_>>()
                    == ["codex: continue", "codex: continuing"]
        );

        let find = |ts| {
            find_latest_session_for_cwd_at(&fixture("codex"), "/tmp/fake-project", ts).unwrap()
        };
        let ps = find(20556 * 86400 + 12 * 3600)
            .unwrap()
            .0
            .to_string_lossy()
            .into_owned();
        assert!(
            ps.contains("rollout-2026-04-13T12-00-00-fake.jsonl") && !ps.contains("otherproject")
        );
        assert!(
            find(20555 * 86400 + 21 * 3600)
                .unwrap()
                .0
                .to_string_lossy()
                .contains("2026/04/13")
        );
        assert!(find(20565 * 86400).is_none());
    }
}
