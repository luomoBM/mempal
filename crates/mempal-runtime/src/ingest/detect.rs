use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    ClaudeJsonl,
    ChatGptJson,
    CodexJsonl,
    SlackJson,
    PlainText,
}

pub fn detect_format(content: &str) -> Format {
    if is_claude_jsonl(content) {
        Format::ClaudeJsonl
    } else if is_codex_jsonl(content) {
        Format::CodexJsonl
    } else if is_slack_json(content) {
        Format::SlackJson
    } else if is_chatgpt_json(content) {
        Format::ChatGptJson
    } else {
        Format::PlainText
    }
}

fn parse_jsonl(content: &str) -> Option<Vec<Value>> {
    let mut vals = Vec::new();
    for line in content.lines().map(str::trim).filter(|l| !l.is_empty()) {
        vals.push(serde_json::from_str(line).ok()?);
    }
    (!vals.is_empty()).then_some(vals)
}

fn is_codex_jsonl(content: &str) -> bool {
    let Some(vals) = parse_jsonl(content) else {
        return false;
    };
    let (mut has_meta, mut has_msg) = (false, false);
    for v in &vals {
        match v.get("type").and_then(Value::as_str) {
            Some("session_meta") => has_meta = true,
            Some("event_msg" | "response_item") => has_msg = true,
            Some(_) => {}
            None => return false,
        }
    }
    has_meta && has_msg
}

fn is_slack_json(content: &str) -> bool {
    let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(content) else {
        return false;
    };
    arr.iter().take(5).any(|m| {
        m.get("type").and_then(Value::as_str) == Some("message")
            && (m.get("user").is_some() || m.get("username").is_some())
            && m.get("text").is_some()
    })
}

fn is_claude_jsonl(content: &str) -> bool {
    parse_jsonl(content).is_some_and(|vals| {
        vals.iter().all(|v| {
            v.get("type").and_then(Value::as_str).is_some() && extract_message_text(v).is_some()
        })
    })
}

fn is_chatgpt_json(content: &str) -> bool {
    serde_json::from_str::<Value>(content)
        .is_ok_and(|v| v.is_array() || v.get("messages").is_some() || v.get("mapping").is_some())
}

pub(crate) fn extract_message_text(v: &Value) -> Option<String> {
    v.get("message")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| v.get("content").and_then(extract_content_text))
}

pub(crate) fn extract_content_text(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Array(items) => Some(
            items
                .iter()
                .filter_map(|i| i.as_str().or_else(|| i.get("text").and_then(Value::as_str)))
                .collect::<Vec<_>>()
                .join("\n"),
        ),
        Value::Object(map) => map
            .get("parts")
            .and_then(Value::as_array)
            .map(|ps| {
                ps.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .filter(|s| !s.is_empty()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{Format, detect_format};

    #[test]
    fn codex_rollout_detection() {
        let no_msg = r#"{"timestamp":"2026-07-26T10:00:00.000Z","type":"session_meta","payload":{"cwd":"/tmp/project"}}
{"timestamp":"2026-07-26T10:00:00.100Z","type":"turn_context","payload":{"cwd":"/tmp/project"}}
{"timestamp":"2026-07-26T10:00:00.200Z","type":"compacted","payload":{"summary":"trimmed"}}"#;
        let with_msg = r#"{"timestamp":"2026-04-19T10:37:36.000Z","type":"session_meta","payload":{"cwd":"/tmp/project"}}
{"timestamp":"2026-04-19T10:37:36.100Z","type":"turn_context","payload":{"cwd":"/tmp/project"}}
{"timestamp":"2026-04-19T10:37:36.200Z","type":"response_item","payload":{"type":"message","role":"developer","content":[{"type":"input_text","text":"instructions"}]}}
{"timestamp":"2026-04-19T10:37:36.300Z","type":"compacted","payload":{"summary":"trimmed"}}
{"timestamp":"2026-04-19T10:37:36.400Z","type":"event_msg","payload":{"type":"token_count"}}"#;
        assert_eq!(detect_format(no_msg), Format::PlainText);
        assert_eq!(detect_format(with_msg), Format::CodexJsonl);
    }
}
