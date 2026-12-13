use serde_json::Value;

const CODEX_WRAPPER_TAGS: &[&str] = &[
    "INSTRUCTIONS",
    "user_instructions",
    "environment_context",
    "recommended_plugins",
    "turn_aborted",
];

pub fn strip_claude_jsonl_noise(content: &str) -> String {
    strip_noise_lines(&strip_marker_blocks(content, &["system-reminder"]), true)
}

pub fn strip_codex_rollout_noise(content: &str) -> String {
    strip_noise_lines(&strip_marker_blocks(content, CODEX_WRAPPER_TAGS), false)
}

fn strip_marker_blocks(content: &str, tags: &[&str]) -> String {
    let markers: Vec<(String, String)> = tags
        .iter()
        .map(|t| (format!("<{t}>"), format!("</{t}>")))
        .collect();
    let mut out = String::with_capacity(content.len());
    let (mut in_code, mut skipping) = (false, None::<usize>);
    for line in content.split_inclusive('\n') {
        let no_nl = line.strip_suffix('\n').unwrap_or(line);
        if skipping.is_none() && no_nl.trim_start().starts_with("```") {
            in_code = !in_code;
            out.push_str(line);
            continue;
        }
        if in_code {
            out.push_str(line);
            continue;
        }
        let mut rem = line;
        loop {
            if let Some(i) = skipping {
                let close = markers[i].1.as_str();
                let Some(end) = rem.find(close) else { break };
                rem = &rem[end + close.len()..];
                skipping = None;
            }
            let Some((start, idx)) = markers
                .iter()
                .enumerate()
                .filter_map(|(i, (o, _))| rem.find(o.as_str()).map(|p| (p, i)))
                .min()
            else {
                out.push_str(rem);
                break;
            };
            out.push_str(&rem[..start]);
            let (open, close) = &markers[idx];
            let after = &rem[start + open.len()..];
            if let Some(end) = after.find(close.as_str()) {
                rem = &after[end + close.len()..];
            } else {
                skipping = Some(idx);
                break;
            }
        }
    }
    out
}

fn strip_noise_lines(content: &str, claude: bool) -> String {
    let mut out = String::with_capacity(content.len());
    let (mut in_code, mut banner) = (false, false);
    for line in content.split_inclusive('\n') {
        let no_nl = line.strip_suffix('\n').unwrap_or(line);
        let t = no_nl.trim();
        if no_nl.trim_start().starts_with("```") {
            in_code = !in_code;
            out.push_str(line);
            continue;
        }
        if in_code {
            out.push_str(line);
            continue;
        }
        if banner {
            banner = !t.is_empty();
            continue;
        }
        if claude
            && matches!(t, s if s.starts_with("=== DORA SKILLS LOADED ===") || s.starts_with("=== RUST SKILLS Loaded ==="))
        {
            banner = true;
            continue;
        }
        let drop = (claude
            && ((t.starts_with("<command-name>") && t.ends_with("</command-name>"))
                || matches!(serde_json::from_str::<Value>(t), Ok(Value::Array(items)) if !items.is_empty() && items.iter().all(|i| i.get("type").and_then(Value::as_str) == Some("tool_use_id")))))
            || (t.starts_with("[session ") && (t.ends_with(" started]") || t.ends_with(" ended]")));
        if !drop {
            out.push_str(line);
        }
    }
    out
}
