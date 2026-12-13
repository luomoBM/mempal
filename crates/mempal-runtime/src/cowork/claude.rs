//! Claude Code session reader.

use crate::cowork::peek::{PeekError, PeekMessage, parse_session_jsonl};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub fn encode_cwd(cwd: &Path) -> String {
    cwd.to_string_lossy().replace('/', "-")
}

pub fn claude_project_dir(home: &Path, cwd: &Path) -> PathBuf {
    home.join(".claude/projects").join(encode_cwd(cwd))
}

pub fn latest_session_file(project_dir: &Path) -> Option<(PathBuf, SystemTime)> {
    fs::read_dir(project_dir)
        .ok()?
        .filter_map(Result::ok)
        .filter(|e| e.path().extension().is_some_and(|x| x == "jsonl"))
        .filter_map(|e| Some((e.path(), e.metadata().ok()?.modified().ok()?)))
        .max_by_key(|(_, m)| *m)
}

pub fn parse_jsonl_messages(
    path: &Path,
    since: Option<&str>,
    limit: usize,
) -> Result<(Vec<PeekMessage>, bool), PeekError> {
    parse_session_jsonl(path, since, limit, extract_message)
}

fn extract_message(val: &Value) -> Option<PeekMessage> {
    if !matches!(
        val.get("type").and_then(Value::as_str),
        Some("user" | "assistant")
    ) || val.get("isMeta").and_then(Value::as_bool).unwrap_or(false)
    {
        return None;
    }
    let msg = val.get("message")?;
    let role = msg
        .get("role")
        .and_then(Value::as_str)
        .filter(|r| matches!(*r, "user" | "assistant"))?;
    let text = match msg.get("content")? {
        Value::String(s) => s.trim().to_string(),
        Value::Array(bs) => bs
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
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
    fn claude_session_parsing_filters_and_encoding() {
        assert_eq!(encode_cwd(Path::new("/Users/foo/bar")), "-Users-foo-bar");
        assert_eq!(encode_cwd(Path::new("/a")), "-a");
        let parse = |rel, since, lim| parse_jsonl_messages(&fixture(rel), since, lim).unwrap();
        let (msgs, trunc) = parse("claude/session.jsonl", None, 30);
        assert!(
            msgs.len() == 4 && msgs[0].role == "user" && msgs[0].text == "Hello from user turn 1"
        );
        assert!(msgs[1].role == "assistant" && msgs[1].text == "Hello from assistant turn 1");
        assert!(msgs[3].text == "Second assistant reply" && msgs[0].at <= msgs[3].at && !trunc);

        let (tools, _) = parse("claude/session_with_tools.jsonl", None, 30);
        assert!(
            tools
                .iter()
                .all(|m| matches!(m.role.as_str(), "user" | "assistant")
                    && !m.text.is_empty()
                    && !m.text.contains("tool_use")
                    && !m.text.contains("tool_result"))
        );
        assert_eq!(
            tools.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(),
            [
                "User turn with tool",
                "Let me check",
                "Here is the listing",
                "Follow-up question"
            ]
        );

        let (tail, trunc2) = parse("claude/session.jsonl", None, 2);
        assert!(
            trunc2
                && tail.iter().map(|m| m.text.as_str()).collect::<Vec<_>>()
                    == ["Second user message", "Second assistant reply"]
        );

        let (since, _) = parse(
            "claude_since/session.jsonl",
            Some("2026-04-13T10:00:00+08:00"),
            30,
        );
        assert!(
            since.len() == 2
                && since.iter().any(|m| m.text.contains("02:30"))
                && since.iter().any(|m| m.text.contains("05:00"))
                && !since.iter().any(|m| m.text.contains("01:00"))
        );
    }
}
