use serde_json::Value;
use thiserror::Error;

use super::detect::{Format, extract_content_text, extract_message_text};
use super::noise::{strip_claude_jsonl_noise, strip_codex_rollout_noise};

pub const CURRENT_NORMALIZE_VERSION: u32 = 3;
pub type Result<T> = std::result::Result<T, NormalizeError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NormalizeOptions {
    pub strip_noise: bool,
}

impl Default for NormalizeOptions {
    fn default() -> Self {
        Self { strip_noise: true }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizeOutput {
    pub content: String,
    pub noise_bytes_stripped: Option<u64>,
}

#[derive(Debug, Error)]
pub enum NormalizeError {
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("unsupported ChatGPT JSON shape")]
    UnsupportedChatGptShape,
}

pub fn normalize_content_with_options(
    content: &str,
    format: Format,
    opts: NormalizeOptions,
) -> Result<NormalizeOutput> {
    let plain = |c: String| NormalizeOutput {
        content: c,
        noise_bytes_stripped: None,
    };
    match format {
        Format::PlainText => Ok(plain(content.trim().into())),
        Format::ClaudeJsonl => normalize_claude_jsonl(content, opts.strip_noise),
        Format::ChatGptJson => Ok(plain(normalize_chatgpt_json(content)?)),
        Format::CodexJsonl => normalize_codex_jsonl(content, opts.strip_noise),
        Format::SlackJson => Ok(plain(normalize_slack_json(content)?)),
    }
}

fn normalize_claude_jsonl(content: &str, strip_noise: bool) -> Result<NormalizeOutput> {
    let (mut pairs, mut stripped) = (Vec::new(), 0u64);
    for raw in content.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let val: Value = serde_json::from_str(raw)?;
        let role = val
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("assistant")
            .to_string();
        let msg = extract_message_text(&val).unwrap_or_default();
        let msg = msg.trim();
        let text = if strip_noise {
            let cleaned = strip_claude_jsonl_noise(msg);
            stripped += msg.len().saturating_sub(cleaned.len()) as u64;
            cleaned
        } else {
            msg.to_string()
        };
        pairs.push((role, text));
    }
    Ok(NormalizeOutput {
        content: render_transcript(pairs),
        noise_bytes_stripped: strip_noise.then_some(stripped),
    })
}

fn normalize_chatgpt_json(content: &str) -> Result<String> {
    let val: Value = serde_json::from_str(content)?;
    if let Some(msgs) = val
        .as_array()
        .or_else(|| val.get("messages").and_then(Value::as_array))
    {
        return Ok(render_transcript(msgs.iter().filter_map(|m| {
            Some((
                m.get("role").and_then(Value::as_str)?.into(),
                m.get("content").and_then(extract_content_text)?,
            ))
        })));
    }
    let mapping = val
        .get("mapping")
        .and_then(Value::as_object)
        .ok_or(NormalizeError::UnsupportedChatGptShape)?;
    let mut ordered = Vec::new();
    if let Some((root_id, _)) = mapping.iter().find(|(_, n)| {
        n.get("parent")
            .is_none_or(|p| p.is_null() || p.as_str() == Some(""))
    }) {
        collect_messages_dfs(mapping, root_id, &mut ordered);
    }
    Ok(render_transcript(ordered))
}

fn collect_messages_dfs(
    mapping: &serde_json::Map<String, Value>,
    id: &str,
    out: &mut Vec<(String, String)>,
) {
    let Some(node) = mapping.get(id) else { return };
    if let Some(msg) = node.get("message")
        && let (Some(role), Some(c)) = (
            msg.get("author")
                .and_then(|a| a.get("role"))
                .and_then(Value::as_str),
            msg.get("content").and_then(extract_content_text),
        )
    {
        out.push((role.into(), c));
    }
    if let Some(kids) = node.get("children").and_then(Value::as_array) {
        for kid in kids.iter().filter_map(Value::as_str) {
            collect_messages_dfs(mapping, kid, out);
        }
    }
}

fn normalize_codex_jsonl(content: &str, strip_noise: bool) -> Result<NormalizeOutput> {
    let (mut items, mut legacy) = (Vec::new(), Vec::new());
    for line in content.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let val: Value = serde_json::from_str(line)?;
        let Some(p) = val.get("payload") else {
            continue;
        };
        match val.get("type").and_then(Value::as_str) {
            Some("response_item") if p.get("type").and_then(Value::as_str) == Some("message") => {
                if let Some(role) = p
                    .get("role")
                    .and_then(Value::as_str)
                    .filter(|r| matches!(*r, "user" | "assistant"))
                    && let Some(m) = p
                        .get("content")
                        .and_then(extract_content_text)
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                {
                    items.push((role.to_string(), m));
                }
            }
            Some("event_msg") => {
                let m = p
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if !m.is_empty() {
                    match p.get("type").and_then(Value::as_str) {
                        Some("user_message") => legacy.push(("user".into(), m.into())),
                        Some("agent_message") => legacy.push(("assistant".into(), m.into())),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    let mut pairs = if items.is_empty() { legacy } else { items };
    let mut stripped = 0u64;
    if strip_noise {
        for (_, m) in &mut pairs {
            let cleaned = strip_codex_rollout_noise(m);
            stripped += m.len().saturating_sub(cleaned.len()) as u64;
            *m = cleaned;
        }
    }
    Ok(NormalizeOutput {
        content: render_transcript(pairs),
        noise_bytes_stripped: strip_noise.then_some(stripped),
    })
}

fn normalize_slack_json(content: &str) -> Result<String> {
    let val: Value = serde_json::from_str(content)?;
    let msgs = val
        .as_array()
        .ok_or(NormalizeError::UnsupportedChatGptShape)?;
    let (mut first, mut pairs) = (None::<String>, Vec::new());
    for msg in msgs
        .iter()
        .filter(|m| m.get("type").and_then(Value::as_str) == Some("message"))
    {
        let text = msg.get("text").and_then(Value::as_str).unwrap_or("").trim();
        if text.is_empty() {
            continue;
        }
        let spk = msg
            .get("user")
            .or_else(|| msg.get("username"))
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let role = if first.get_or_insert_with(|| spk.into()) == spk {
            "user"
        } else {
            "assistant"
        };
        pairs.push((role.into(), text.into()));
    }
    Ok(render_transcript(pairs))
}

fn render_transcript(items: impl IntoIterator<Item = (String, String)>) -> String {
    items
        .into_iter()
        .filter_map(|(r, c)| {
            let t = c.trim();
            (!t.is_empty()).then(|| {
                if matches!(r.as_str(), "user" | "human") {
                    format!("> {t}")
                } else {
                    t.into()
                }
            })
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::normalize_codex_jsonl;

    #[test]
    fn codex_normalize_response_items_preamble_and_legacy_fallback() {
        let cases = [
            (
                r#"{"timestamp":"2026-04-19T10:37:36.000Z","type":"session_meta","payload":{"cwd":"/tmp/project"}}
{"timestamp":"2026-04-19T10:37:36.050Z","type":"response_item","payload":{"type":"message","role":"developer","content":[{"type":"input_text","text":"developer instructions"}]}}
{"timestamp":"2026-04-19T10:37:36.100Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"first line"},{"type":"input_text","text":"second line"}]}}
{"timestamp":"2026-04-19T10:37:36.150Z","type":"event_msg","payload":{"type":"user_message","message":"duplicate legacy user"}}
{"timestamp":"2026-04-19T10:37:36.200Z","type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"answer"}]}}
{"timestamp":"2026-04-19T10:37:36.250Z","type":"event_msg","payload":{"type":"agent_message","message":"duplicate legacy assistant"}}
{"timestamp":"2026-04-19T10:37:36.300Z","type":"compacted","payload":{"summary":"trimmed"}}"#,
                "> first line\nsecond line\nanswer",
            ),
            (
                r#"{"timestamp":"2026-07-26T10:00:00.000Z","type":"session_meta","payload":{"cwd":"/tmp/project"}}
{"timestamp":"2026-07-26T10:00:00.100Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<user_instructions>\nAGENTS.md content\n</user_instructions>"}]}}
{"timestamp":"2026-07-26T10:00:00.200Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<environment_context>\n<cwd>/tmp/project</cwd>\n</environment_context>\nfix the bug"}]}}
{"timestamp":"2026-07-26T10:00:00.300Z","type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"done"}]}}"#,
                "> fix the bug\ndone",
            ),
            (
                r#"{"timestamp":"2026-04-13T12:00:00Z","type":"session_meta","payload":{"cwd":"/tmp/project"}}
{"timestamp":"2026-04-13T12:00:10Z","type":"event_msg","payload":{"type":"user_message","message":"legacy hello"}}
{"timestamp":"2026-04-13T12:00:20Z","type":"event_msg","payload":{"type":"agent_message","message":"legacy hi"}}"#,
                "> legacy hello\nlegacy hi",
            ),
        ];
        for (raw, want) in cases {
            assert_eq!(normalize_codex_jsonl(raw, true).unwrap().content, want);
        }
    }
}
