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
    let markers: Vec<_> = tags
        .iter()
        .map(|t| (format!("<{t}>"), format!("</{t}>")))
        .collect();
    let (mut out, mut in_code, mut skipping) =
        (String::with_capacity(content.len()), false, None::<usize>);
    for line in content.split_inclusive('\n') {
        let fence = skipping.is_none() && line.trim_start().starts_with("```");
        if fence {
            in_code = !in_code;
        }
        if fence || in_code {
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
            let next = markers
                .iter()
                .enumerate()
                .filter_map(|(i, (o, _))| rem.find(o.as_str()).map(|p| (p, i)))
                .min();
            let Some((start, idx)) = next else {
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
    let (mut out, mut in_code, mut banner) = (String::with_capacity(content.len()), false, false);
    for line in content.split_inclusive('\n') {
        let t = line.strip_suffix('\n').unwrap_or(line).trim();
        let fence = line.trim_start().starts_with("```");
        if fence {
            in_code = !in_code;
        }
        if fence || in_code {
            out.push_str(line);
        } else if banner {
            banner = !t.is_empty();
        } else if claude
            && (t.starts_with("=== DORA SKILLS LOADED ===")
                || t.starts_with("=== RUST SKILLS Loaded ==="))
        {
            banner = true;
        } else {
            let is_tool_ids = |s: &str| {
                matches!(
                    serde_json::from_str::<Value>(s),
                    Ok(Value::Array(items)) if !items.is_empty() && items.iter().all(|i| i.get("type").and_then(Value::as_str) == Some("tool_use_id"))
                )
            };
            let drop = (claude
                && ((t.starts_with("<command-name>") && t.ends_with("</command-name>"))
                    || is_tool_ids(t)))
                || (t.starts_with("[session ")
                    && (t.ends_with(" started]") || t.ends_with(" ended]")));
            if !drop {
                out.push_str(line);
            }
        }
    }
    out
}
