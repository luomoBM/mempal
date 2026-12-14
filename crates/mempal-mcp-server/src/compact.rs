//! P119 / P123 / P124 compact rendering for read tools.
//!
//! One pure pass over the serialized `serde_json::Value`. The typed DTOs keep
//! their full field set; only the wire text is pruned. `verbose = true` returns
//! the value untouched (the exact pre-P119 field set).

use std::collections::{BTreeMap, HashSet};

use mempal_runtime::brief::{DEFAULT_BRIEF_NEXT_ACTION, NO_CARDS_NEXT_ACTION, UNRESOLVED_CUES};
use serde_json::{Map, Value, json};

const SEARCH_EXCERPT_MAX_CHARS: usize = 1_200;
const PACK_EXCERPT_MAX_CHARS: usize = 1_200;
const BRIEF_EVIDENCE_MAX_CHARS: usize = 600;
const UNRESOLVED_SNIPPET_RADIUS: usize = 60;

/// Which tool-specific rules apply on top of the generic pruning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PayloadShape {
    Generic,
    Status,
    Projects,
    Search,
    Pack,
    Brief,
}

/// Optional contextual metadata used by compact wire renderers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct RenderOptions {
    pub(crate) query: Option<String>,
    pub(crate) suppress_no_cards: bool,
}

/// Render a serialized payload for the wire using default options.
#[cfg(test)]
pub(crate) fn render_payload(value: Value, shape: PayloadShape, verbose: bool) -> Value {
    render_payload_with_options(value, shape, verbose, &RenderOptions::default())
}

/// Render a serialized payload for the wire with explicit rendering options.
pub(crate) fn render_payload_with_options(
    mut value: Value,
    shape: PayloadShape,
    verbose: bool,
    options: &RenderOptions,
) -> Value {
    if verbose {
        return value;
    }
    match shape {
        PayloadShape::Generic => {}
        PayloadShape::Status => shape_status(&mut value),
        PayloadShape::Projects => shape_projects(&mut value),
        PayloadShape::Search => shape_search(&mut value, options.query.as_deref()),
        PayloadShape::Pack => shape_pack(&mut value, options.query.as_deref()),
        PayloadShape::Brief => shape_brief(&mut value, options),
    }
    prune(&mut value, true);
    value
}

/// Carbon P124 inverted compact rule: omit default `"runtime"` (and `null`) provenance,
/// and only emit `"prov"` for scarce non-runtime values (`"human"`, `"research"`).
fn compact_provenance(map: &mut Map<String, Value>) {
    if let Some(Value::String(p)) = map.remove("provenance") {
        if !p.is_empty() && p != "runtime" {
            map.insert("prov".into(), Value::String(p));
        }
    }
}

/// Collapse `scopes: [{wing, room, drawer_count}]` into lossless wing-grouped JSON.
/// Unroomed drawers use `""` (empty string) instead of `"_"` to avoid colliding with a
/// literal `"_"` room: `"wing": N` when only unroomed, else `"wing": {"": N, "room": M}`.
fn shape_status(value: &mut Value) {
    let Some(root) = value.as_object_mut() else {
        return;
    };
    let Some(scopes) = root.get("scopes").and_then(Value::as_array) else {
        return;
    };

    let mut grouped: BTreeMap<String, (Option<i64>, BTreeMap<String, i64>)> = BTreeMap::new();
    for entry in scopes.iter().filter_map(Value::as_object) {
        let Some(wing) = entry.get("wing").and_then(Value::as_str) else {
            continue;
        };
        let count = entry
            .get("drawer_count")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let slot = grouped
            .entry(wing.to_string())
            .or_insert_with(|| (None, BTreeMap::new()));
        match entry.get("room").and_then(Value::as_str) {
            None => {
                *slot.0.get_or_insert(0) += count;
            }
            Some(room) => {
                *slot.1.entry(room.to_string()).or_insert(0) += count;
            }
        }
    }

    let mut collapsed = Map::new();
    for (wing, (unroomed, rooms)) in grouped {
        if rooms.is_empty() {
            collapsed.insert(wing, json!(unroomed.unwrap_or(0)));
        } else {
            let mut inner = Map::new();
            if let Some(n) = unroomed {
                inner.insert(String::new(), json!(n));
            }
            for (room, n) in rooms {
                if room.is_empty() {
                    let prev = inner.get("").and_then(Value::as_i64).unwrap_or(0);
                    inner.insert(room, json!(prev + n));
                } else {
                    inner.insert(room, json!(n));
                }
            }
            collapsed.insert(wing, Value::Object(inner));
        }
    }
    root.insert("scopes".into(), Value::Object(collapsed));
}

/// Collapse `projects: [ProjectSummary]` into tabular JSON, dropping redundant `evidence`.
fn shape_projects(value: &mut Value) {
    let Some(root) = value.as_object_mut() else {
        return;
    };
    let Some(projects) = root.get("projects").and_then(Value::as_array) else {
        return;
    };

    let rows: Vec<Value> = projects
        .iter()
        .filter_map(Value::as_object)
        .map(|p| {
            Value::Array(vec![
                p.get("wing").cloned().unwrap_or(Value::Null),
                p.get("total").cloned().unwrap_or(Value::Null),
                p.get("knowledge").cloned().unwrap_or(Value::Null),
                p.get("last_activity").cloned().unwrap_or(Value::Null),
                p.get("path").cloned().unwrap_or(Value::Null),
            ])
        })
        .collect();

    root.insert(
        "columns".into(),
        json!(["wing", "total", "knowledge", "last_activity", "path"]),
    );
    root.insert("projects".into(), Value::Array(rows));
}

fn shape_search(value: &mut Value, query: Option<&str>) {
    let Some(root) = value.as_object_mut() else {
        return;
    };
    let query_str = query.unwrap_or("");
    let mut hoisted: Option<Value> = None;
    if let Some(hits) = root.get_mut("results").and_then(Value::as_array_mut) {
        for hit in hits.iter_mut().filter_map(Value::as_object_mut) {
            for key in [
                "topics",
                "entities",
                "emotions",
                "importance_stars",
                "anchor_kind",
                "anchor_id",
                "parent_anchor_id",
            ] {
                hit.remove(key);
            }
            if hit
                .get("flags")
                .and_then(Value::as_array)
                .is_some_and(|a| a.len() == 1 && a[0].as_str() == Some("CORE"))
            {
                hit.remove("flags");
            }
            if hit.get("domain").and_then(Value::as_str) == Some("project") {
                hit.remove("domain");
            }
            if hit.get("field").and_then(Value::as_str) == Some("general") {
                hit.remove("field");
            }
            if hit.get("memory_kind").and_then(Value::as_str) == Some("evidence") {
                hit.remove("memory_kind");
            }
            compact_provenance(hit);

            if let Some(n) = hit
                .get("similarity")
                .and_then(Value::as_f64)
                .and_then(|sim| serde_json::Number::from_f64((sim * 1000.0).round() / 1000.0))
            {
                hit.insert("similarity".into(), Value::Number(n));
            }
            if let Some(route) = hit.get("route").filter(|r| !r.is_null()) {
                match &hoisted {
                    None => hoisted = Some(route.clone()),
                    Some(first) if first == route => {}
                    Some(_) => {
                        maybe_excerpt_field(hit, "content", query_str, SEARCH_EXCERPT_MAX_CHARS);
                        continue;
                    }
                }
                hit.remove("route");
            }
            maybe_excerpt_field(hit, "content", query_str, SEARCH_EXCERPT_MAX_CHARS);
        }
    }
    if let Some(route) = hoisted {
        root.entry("route").or_insert(route);
    }
}

fn shape_pack(value: &mut Value, query_opt: Option<&str>) {
    let Some(root) = value.as_object_mut() else {
        return;
    };
    let query = query_opt
        .map(str::to_string)
        .or_else(|| {
            root.get("query")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_default();

    if root
        .get("distill_suggestions")
        .and_then(Value::as_array)
        .is_some_and(Vec::is_empty)
    {
        root.remove("distill_suggestions");
    }

    // Check whether ALL items across all sections share the exact same (anchor_kind, anchor_id).
    let shared_anchor = find_shared_anchor(
        root.get("sections")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|s| s.get("items").and_then(Value::as_array))
            .flatten()
            .filter_map(Value::as_object),
    );

    if let Some(sections) = root.get_mut("sections").and_then(Value::as_array_mut) {
        for section in sections.iter_mut().filter_map(Value::as_object_mut) {
            let is_evidence = section.get("name").and_then(Value::as_str) == Some("evidence");
            if let Some(items) = section.get_mut("items").and_then(Value::as_array_mut) {
                for item in items.iter_mut().filter_map(Value::as_object_mut) {
                    compact_provenance(item);
                    if shared_anchor.is_some() {
                        item.remove("anchor_kind");
                        item.remove("anchor_id");
                    }
                    if is_evidence {
                        maybe_excerpt_field(item, "text", &query, PACK_EXCERPT_MAX_CHARS);
                    }
                }
            }
        }
    }

    if let Some((kind, id)) = shared_anchor {
        root.insert(
            "anchor".into(),
            json!({ "anchor_kind": kind, "anchor_id": id }),
        );
    }
}

fn shape_brief(value: &mut Value, options: &RenderOptions) {
    let Some(root) = value.as_object_mut() else {
        return;
    };
    let query = options
        .query
        .clone()
        .or_else(|| {
            root.get("query")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_default();

    if let Some(summary) = root.get_mut("summary").and_then(Value::as_object_mut) {
        for key in [
            "key_fact_count",
            "evidence_count",
            "card_count",
            "unresolved_count",
            "uncertainty_count",
        ] {
            summary.remove(key);
        }
    }

    // Drop heuristic entities in compact mode; LLM has the raw cited text.
    root.remove("entities");

    let mut seen_drawer_ids: HashSet<String> = HashSet::new();
    for section_key in ["key_facts", "evidence", "cards"] {
        let is_evidence = section_key == "evidence";
        if let Some(items) = root.get_mut(section_key).and_then(Value::as_array_mut) {
            for item in items.iter_mut().filter_map(Value::as_object_mut) {
                if let Some(cit) = item.get_mut("citation").and_then(Value::as_object_mut) {
                    if let Some(id) = cit.get("drawer_id").and_then(Value::as_str) {
                        if !id.is_empty() {
                            seen_drawer_ids.insert(id.to_string());
                        }
                    }
                    compact_provenance(cit);
                }
                if is_evidence {
                    maybe_excerpt_field(item, "text", &query, BRIEF_EVIDENCE_MAX_CHARS);
                }
            }
        }
    }

    // Deduplicate unresolved_items whose drawer_id already appeared in key_facts/evidence/cards.
    if let Some(unresolved) = root
        .get_mut("unresolved_items")
        .and_then(Value::as_array_mut)
    {
        for entry in unresolved.iter_mut() {
            let dedup_id = entry
                .get("citation")
                .and_then(|c| c.get("drawer_id"))
                .and_then(Value::as_str)
                .filter(|id| seen_drawer_ids.contains(*id))
                .map(str::to_string);
            if let Some(drawer_id) = dedup_id {
                let text = entry.get("text").and_then(Value::as_str).unwrap_or("");
                let snippet =
                    snippet_around_first_cue(text, UNRESOLVED_CUES, UNRESOLVED_SNIPPET_RADIUS);
                *entry = json!({
                    "drawer_id": drawer_id,
                    "snippet": snippet,
                });
            } else if let Some(cit) = entry.get_mut("citation").and_then(Value::as_object_mut) {
                compact_provenance(cit);
            }
        }
    }

    let cards_empty = root
        .get("cards")
        .and_then(Value::as_array)
        .is_none_or(Vec::is_empty);
    let suppress_no_cards = options.suppress_no_cards && cards_empty;

    // Replace uncertainty[*].citations with compact drawer_ids: [str], and optionally suppress no_cards.
    let mut removed_no_cards_counts: Option<(usize, usize)> = None;
    if let Some(uncertainties) = root.get_mut("uncertainty").and_then(Value::as_array_mut) {
        if suppress_no_cards {
            let before = uncertainties.len();
            uncertainties.retain(|u| u.get("kind").and_then(Value::as_str) != Some("no_cards"));
            if uncertainties.len() < before {
                removed_no_cards_counts = Some((before, uncertainties.len()));
            }
        }
        for u in uncertainties.iter_mut().filter_map(Value::as_object_mut) {
            if let Some(Value::Array(cits)) = u.remove("citations") {
                let mut seen = HashSet::new();
                let mut drawer_ids: Vec<Value> = Vec::new();
                for cit in cits {
                    if let Some(id) = cit
                        .get("drawer_id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        if seen.insert(id.to_string()) {
                            drawer_ids.push(Value::String(id.to_string()));
                        }
                    }
                }
                if !drawer_ids.is_empty() {
                    u.insert("drawer_ids".into(), Value::Array(drawer_ids));
                }
            }
        }
    }

    if let Some((before_uc, after_uc)) = removed_no_cards_counts {
        if let Some(narrative) = root
            .get("summary")
            .and_then(Value::as_object)
            .and_then(|s| s.get("narrative"))
            .and_then(Value::as_str)
            .map(str::to_string)
        {
            let old_phrase = format!("{before_uc} uncertainty signals");
            let new_phrase = format!("{after_uc} uncertainty signals");
            if narrative.contains(&old_phrase) {
                if let Some(summary) = root.get_mut("summary").and_then(Value::as_object_mut) {
                    summary.insert(
                        "narrative".into(),
                        Value::String(narrative.replacen(&old_phrase, &new_phrase, 1)),
                    );
                }
            }
        }
    }

    if suppress_no_cards {
        if let Some(actions) = root.get_mut("next_actions").and_then(Value::as_array_mut) {
            let before = actions.len();
            actions.retain(|a| a.as_str() != Some(NO_CARDS_NEXT_ACTION));
            if actions.is_empty() && before > 0 {
                actions.push(Value::String(DEFAULT_BRIEF_NEXT_ACTION.into()));
            }
        }
    }

    // Hoist (anchor_kind, anchor_id) once when ALL remaining citations share the exact same anchor.
    let shared_anchor = find_shared_anchor(
        ["key_facts", "evidence", "cards", "unresolved_items"]
            .into_iter()
            .filter_map(|k| root.get(k).and_then(Value::as_array))
            .flatten()
            .filter_map(|item| item.get("citation").and_then(Value::as_object)),
    );
    if let Some((kind, id)) = shared_anchor {
        for section_key in ["key_facts", "evidence", "cards", "unresolved_items"] {
            if let Some(items) = root.get_mut(section_key).and_then(Value::as_array_mut) {
                for item in items.iter_mut().filter_map(Value::as_object_mut) {
                    if let Some(cit) = item.get_mut("citation").and_then(Value::as_object_mut) {
                        cit.remove("anchor_kind");
                        cit.remove("anchor_id");
                    }
                }
            }
        }
        root.insert(
            "anchor".into(),
            json!({ "anchor_kind": kind, "anchor_id": id }),
        );
    }
}

fn find_shared_anchor<'a>(
    objects: impl Iterator<Item = &'a Map<String, Value>>,
) -> Option<(Value, Value)> {
    let mut shared: Option<(Value, Value)> = None;
    let mut count = 0usize;
    for obj in objects {
        count += 1;
        let kind = obj.get("anchor_kind").filter(|v| !v.is_null())?;
        let id = obj.get("anchor_id").filter(|v| !v.is_null())?;
        match &shared {
            None => shared = Some((kind.clone(), id.clone())),
            Some((sk, sid)) if sk == kind && sid == id => {}
            Some(_) => return None,
        }
    }
    if count > 0 { shared } else { None }
}

fn maybe_excerpt_field(map: &mut Map<String, Value>, field: &str, query: &str, max_chars: usize) {
    let Some(text) = map.get(field).and_then(Value::as_str) else {
        return;
    };
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        return;
    }
    let (excerpt, truncated) = excerpt_for_query(trimmed, query, max_chars);
    map.insert(field.into(), Value::String(excerpt));
    if truncated {
        map.insert("truncated".into(), Value::Bool(true));
    }
}

/// Extract lowercase query terms (Latin/digit words + CJK bigrams/chars) for window scoring.
fn extract_query_terms(query: &str) -> Vec<String> {
    let mut terms: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut push = |term: String| {
        if !term.is_empty() && seen.insert(term.clone()) {
            terms.push(term);
        }
    };

    let mut ascii_buf = String::new();
    let mut cjk_buf: Vec<char> = Vec::new();

    let flush_ascii = |buf: &mut String, push: &mut dyn FnMut(String)| {
        if buf.chars().count() >= 2 {
            push(buf.to_lowercase());
        }
        buf.clear();
    };
    let flush_cjk = |buf: &mut Vec<char>, push: &mut dyn FnMut(String)| {
        if buf.len() == 1 {
            push(buf[0].to_string());
        } else if buf.len() >= 2 {
            for pair in buf.windows(2) {
                let mut s = String::new();
                s.push(pair[0]);
                s.push(pair[1]);
                push(s);
            }
        }
        buf.clear();
    };

    for ch in query.chars() {
        if is_cjk_char(ch) {
            flush_ascii(&mut ascii_buf, &mut push);
            cjk_buf.push(ch);
        } else if ch.is_alphanumeric() {
            flush_cjk(&mut cjk_buf, &mut push);
            ascii_buf.push(ch);
        } else {
            flush_ascii(&mut ascii_buf, &mut push);
            flush_cjk(&mut cjk_buf, &mut push);
        }
    }
    flush_ascii(&mut ascii_buf, &mut push);
    flush_cjk(&mut cjk_buf, &mut push);
    drop(push);

    // Fallback: if query only had 1-char Latin tokens, keep them.
    if terms.is_empty() {
        for tok in query.split_whitespace() {
            let lower = tok.to_lowercase();
            if !lower.is_empty() && seen.insert(lower.clone()) {
                terms.push(lower);
            }
        }
    }
    terms
}

fn is_cjk_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{3040}'..='\u{30FF}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{AC00}'..='\u{D7AF}'
            | '\u{F900}'..='\u{FAFF}'
    )
}

fn score_segment(seg: &str, terms: &[String]) -> (usize, usize) {
    if terms.is_empty() {
        return (0, 0);
    }
    let lower = seg.to_lowercase();
    let mut unique_hits = 0usize;
    let mut total_hits = 0usize;
    for term in terms {
        let count = lower.matches(term.as_str()).count();
        if count > 0 {
            unique_hits += 1;
            total_hits += count.min(5);
        }
    }
    (unique_hits, total_hits)
}

/// Extract the highest-query-term-overlap section, paragraph window, or char window
/// within `max_chars` (strictly UTF-8 char-boundary safe). Returns `(excerpt, truncated)`
/// where `truncated` is true only when meaningful content was actually dropped.
fn excerpt_for_query(text: &str, query: &str, max_chars: usize) -> (String, bool) {
    if text.chars().count() <= max_chars {
        return (text.to_string(), false);
    }
    let terms = extract_query_terms(query);

    // 1. Rollup-aware: split `agent-diary` / multi-entry rollups on `\n\n---\n\n`.
    if text.contains("\n\n---\n\n") {
        let sections: Vec<&str> = text.split("\n\n---\n\n").collect();
        let mut scored: Vec<(usize, (usize, usize))> = sections
            .iter()
            .enumerate()
            .map(|(idx, sec)| (idx, score_segment(sec, &terms)))
            .collect();
        scored.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

        if let Some(&(best_idx, _)) = scored.first() {
            let best_sec = sections[best_idx];
            if best_sec.chars().count() > max_chars {
                let (inner, inner_trunc) =
                    excerpt_paragraphs_or_window(best_sec, &terms, max_chars);
                return (inner, inner_trunc || sections.len() > 1);
            }
            // Include additional matching sections (unique_hits > 0) while staying within max_chars.
            let mut chosen = vec![best_idx];
            let mut used_chars = best_sec.chars().count();
            let sep_chars = "\n\n---\n\n".chars().count();
            for &(idx, score) in scored.iter().skip(1) {
                if score.0 == 0 {
                    break;
                }
                let sec_chars = sections[idx].chars().count();
                if used_chars + sep_chars + sec_chars <= max_chars {
                    chosen.push(idx);
                    used_chars += sep_chars + sec_chars;
                }
            }
            chosen.sort_unstable();
            let dropped = chosen.len() < sections.len();
            return (
                chosen
                    .into_iter()
                    .map(|i| sections[i])
                    .collect::<Vec<_>>()
                    .join("\n\n---\n\n"),
                dropped,
            );
        }
    }

    excerpt_paragraphs_or_window(text, &terms, max_chars)
}

fn excerpt_paragraphs_or_window(text: &str, terms: &[String], max_chars: usize) -> (String, bool) {
    if text.chars().count() <= max_chars {
        return (text.to_string(), false);
    }

    let paragraphs: Vec<&str> = text
        .split("\n\n")
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    if paragraphs.len() > 1 {
        let scores: Vec<(usize, usize)> =
            paragraphs.iter().map(|p| score_segment(p, terms)).collect();
        let best_idx = scores
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(&a.0)))
            .map_or(0, |(i, _)| i);

        let best_len = paragraphs[best_idx].chars().count();
        // Leave up to 6 chars for leading/trailing "..." markers.
        let budget = max_chars.saturating_sub(6);
        if best_len <= budget {
            let mut lo = best_idx;
            let mut hi = best_idx;
            let mut used = best_len;
            loop {
                let prev_cand = (lo > 0).then(|| {
                    let idx = lo - 1;
                    (idx, paragraphs[idx].chars().count() + 2, scores[idx])
                });
                let next_cand = (hi + 1 < paragraphs.len()).then(|| {
                    let idx = hi + 1;
                    (idx, paragraphs[idx].chars().count() + 2, scores[idx])
                });
                let pick_next = match (prev_cand, next_cand) {
                    (Some((_, plen, psc)), Some((_, nlen, nsc))) => {
                        let p_fits = used + plen <= budget;
                        let n_fits = used + nlen <= budget;
                        match (p_fits, n_fits) {
                            (true, true) => Some(nsc >= psc),
                            (true, false) => Some(false),
                            (false, true) => Some(true),
                            (false, false) => None,
                        }
                    }
                    (Some((_, plen, _)), None) if used + plen <= budget => Some(false),
                    (None, Some((_, nlen, _))) if used + nlen <= budget => Some(true),
                    _ => None,
                };
                match pick_next {
                    Some(true) => {
                        hi += 1;
                        used += paragraphs[hi].chars().count() + 2;
                    }
                    Some(false) => {
                        lo -= 1;
                        used += paragraphs[lo].chars().count() + 2;
                    }
                    None => break,
                }
            }
            let joined = paragraphs[lo..=hi].join("\n\n");
            let truncated = lo > 0 || hi + 1 < paragraphs.len();
            let mut out = String::new();
            if lo > 0 {
                out.push_str("...");
            }
            out.push_str(&joined);
            if hi + 1 < paragraphs.len() {
                out.push_str("...");
            }
            return (out, truncated);
        }
        // Single best paragraph itself exceeds max_chars -> char-window inside it.
        let (window, inner_trunc) = excerpt_char_window(paragraphs[best_idx], terms, max_chars);
        return (window, inner_trunc || paragraphs.len() > 1);
    }

    excerpt_char_window(text, terms, max_chars)
}

fn excerpt_char_window(text: &str, terms: &[String], max_chars: usize) -> (String, bool) {
    let char_offsets: Vec<usize> = text
        .char_indices()
        .map(|(i, _)| i)
        .chain(std::iter::once(text.len()))
        .collect();
    let total = char_offsets.len().saturating_sub(1);
    if total <= max_chars {
        return (text.to_string(), false);
    }

    let window_chars = max_chars.saturating_sub(6).max(1);
    let step = (window_chars / 4).max(50);

    let mut best_start = 0usize;
    let mut best_score = (0usize, 0usize);

    if !terms.is_empty() {
        let mut starts: Vec<usize> = (0..total.saturating_sub(window_chars))
            .step_by(step)
            .collect();
        starts.push(total.saturating_sub(window_chars));
        for start in starts {
            let end = (start + window_chars).min(total);
            let slice = &text[char_offsets[start]..char_offsets[end]];
            let score = score_segment(slice, terms);
            if score > best_score {
                best_score = score;
                best_start = start;
            }
        }
    }

    let mut start = best_start;
    let mut end = (start + window_chars).min(total);

    // Snap boundaries gently to whitespace within 40 chars so words are not split mid-token.
    if start > 0 {
        let snap_limit = (start + 40).min(end);
        let head = &text[char_offsets[start]..char_offsets[snap_limit]];
        if let Some(ws_pos) = head.find(char::is_whitespace) {
            let extra_chars = head[..ws_pos].chars().count() + 1;
            if start + extra_chars < end {
                start += extra_chars;
            }
        }
    }
    if end < total {
        let snap_floor = end.saturating_sub(40).max(start);
        let tail = &text[char_offsets[snap_floor]..char_offsets[end]];
        if let Some(ws_pos) = tail.rfind(char::is_whitespace) {
            let keep_chars = tail[..ws_pos].chars().count();
            if snap_floor + keep_chars > start {
                end = snap_floor + keep_chars;
            }
        }
    }

    let mut out = String::new();
    if start > 0 {
        out.push_str("...");
    }
    out.push_str(text[char_offsets[start]..char_offsets[end]].trim());
    if end < total {
        out.push_str("...");
    }
    (out, start > 0 || end < total)
}

/// Extract a UTF-8 char-boundary-safe `±radius` character snippet around the first
/// matching ASCII cue (case-insensitive).
fn snippet_around_first_cue(text: &str, cues: &[&str], radius: usize) -> String {
    let char_offsets: Vec<usize> = text
        .char_indices()
        .map(|(i, _)| i)
        .chain(std::iter::once(text.len()))
        .collect();
    let total = char_offsets.len().saturating_sub(1);
    if total == 0 {
        return String::new();
    }

    let bytes = text.as_bytes();
    let mut matched: Option<(usize, usize)> = None;
    for (char_idx, &byte_idx) in char_offsets.iter().take(total).enumerate() {
        for &cue in cues {
            let clen = cue.len();
            if bytes.len().saturating_sub(byte_idx) >= clen
                && bytes[byte_idx..byte_idx + clen].eq_ignore_ascii_case(cue.as_bytes())
            {
                matched = Some((char_idx, clen));
                break;
            }
        }
        if matched.is_some() {
            break;
        }
    }

    let (start, end) = match matched {
        Some((pos, cue_chars)) => (
            pos.saturating_sub(radius),
            (pos + cue_chars + radius).min(total),
        ),
        None => (0, (radius * 2).min(total)),
    };

    let mut out = String::new();
    if start > 0 {
        out.push_str("...");
    }
    out.push_str(text[char_offsets[start]..char_offsets[end]].trim());
    if end < total {
        out.push_str("...");
    }
    out
}

/// Prune nested null / empty array / empty object fields while keeping top-level keys
/// and citation anchors (`drawer_id`, `source_file`, non-null `card_id`).
fn prune(value: &mut Value, keep_root: bool) {
    match value {
        Value::Object(map) => {
            map.values_mut().for_each(|v| prune(v, false));
            if !keep_root {
                map.retain(|k, v| {
                    matches!(k.as_str(), "drawer_id" | "source_file")
                        || (k == "card_id" && !v.is_null())
                        || !matches!(v, Value::Null)
                            && !matches!(v, Value::Array(a) if a.is_empty())
                            && !matches!(v, Value::Object(o) if o.is_empty())
                });
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|v| prune(v, false)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_render_payload_prunes_nested_but_keeps_top_level() {
        let value = json!({
            "results": [],
            "note": null,
            "items": [{"a": 1, "b": null, "c": [], "d": {}, "e": {"f": null}}],
        });
        let rendered = render_payload(value, PayloadShape::Generic, false);
        assert_eq!(
            rendered,
            json!({"results": [], "note": null, "items": [{"a": 1}]})
        );
    }

    #[test]
    fn test_verbose_returns_value_unchanged() {
        let value = json!({"results": [{"a": null, "topics": ["x"], "provenance": "runtime"}]});
        assert_eq!(
            render_payload(value.clone(), PayloadShape::Search, true),
            value
        );
    }

    #[test]
    fn test_status_shape_collapses_wings_and_preserves_literal_underscore_room() {
        let value = json!({
            "schema_version": 9,
            "drawer_count": 30,
            "scopes": [
                {"wing": "solo", "room": null, "drawer_count": 10},
                {"wing": "rooms_only", "room": "ops", "drawer_count": 4},
                {"wing": "mixed", "room": null, "drawer_count": 5},
                {"wing": "mixed", "room": "_", "drawer_count": 3},
                {"wing": "mixed", "room": "mcp", "drawer_count": 8}
            ]
        });
        let compact = render_payload(value.clone(), PayloadShape::Status, false);
        assert_eq!(
            compact["scopes"],
            json!({
                "solo": 10,
                "rooms_only": {"ops": 4},
                "mixed": {"": 5, "_": 3, "mcp": 8}
            })
        );
        let verbose = render_payload(value.clone(), PayloadShape::Status, true);
        assert_eq!(verbose, value);
    }

    #[test]
    fn test_projects_shape_emits_tabular_json_and_keeps_null_path() {
        let value = json!({
            "projects": [
                {
                    "wing": "mempal",
                    "path": "/Volumes/Disk/cli/mempal",
                    "last_activity": "2026-12-13",
                    "total": 42,
                    "evidence": 40,
                    "knowledge": 2
                },
                {
                    "wing": "notes",
                    "path": null,
                    "last_activity": "2026-12-12",
                    "total": 5,
                    "evidence": 5,
                    "knowledge": 0
                }
            ]
        });
        let compact = render_payload(value.clone(), PayloadShape::Projects, false);
        assert_eq!(
            compact,
            json!({
                "columns": ["wing", "total", "knowledge", "last_activity", "path"],
                "projects": [
                    ["mempal", 42, 2, "2026-12-13", "/Volumes/Disk/cli/mempal"],
                    ["notes", 5, 0, "2026-12-12", null]
                ]
            })
        );
        let verbose = render_payload(value.clone(), PayloadShape::Projects, true);
        assert_eq!(verbose, value);
    }

    #[test]
    fn test_search_shape_prunes_defaults_aaak_and_applies_inverted_provenance() {
        let value = json!({
            "results": [
                {
                    "drawer_id": "d_rt",
                    "content": "agent note",
                    "wing": "mempal",
                    "room": null,
                    "source_file": "/a.md",
                    "similarity": 0.123456,
                    "entities": ["ARC"],
                    "topics": ["state"],
                    "flags": ["CORE"],
                    "emotions": ["determ"],
                    "importance_stars": 2,
                    "memory_kind": "evidence",
                    "domain": "project",
                    "field": "general",
                    "anchor_kind": "repo",
                    "anchor_id": "repo://mempal",
                    "parent_anchor_id": "repo://parent",
                    "provenance": "runtime"
                },
                {
                    "drawer_id": "d_hu",
                    "content": "verbatim user quote",
                    "wing": "mempal",
                    "source_file": "/b.md",
                    "similarity": 0.9,
                    "entities": ["USR"],
                    "flags": ["DECISION"],
                    "emotions": ["determ"],
                    "importance_stars": 4,
                    "memory_kind": "knowledge",
                    "domain": "global",
                    "field": "architecture",
                    "tier": "shu",
                    "status": "promoted",
                    "anchor_kind": "global",
                    "anchor_id": "global://default",
                    "provenance": "human"
                },
                {
                    "drawer_id": "d_res",
                    "content": "research doc",
                    "wing": "mempal",
                    "source_file": "/c.md",
                    "similarity": 0.8,
                    "memory_kind": "evidence",
                    "domain": "project",
                    "field": "general",
                    "provenance": "research"
                }
            ]
        });
        let compact = render_payload(value.clone(), PayloadShape::Search, false);

        let rt = &compact["results"][0];
        assert_eq!(rt["drawer_id"], "d_rt");
        assert_eq!(rt["source_file"], "/a.md");
        assert_eq!(rt["similarity"], json!(0.123));
        for dropped in [
            "entities",
            "topics",
            "flags",
            "emotions",
            "importance_stars",
            "memory_kind",
            "domain",
            "field",
            "anchor_kind",
            "anchor_id",
            "parent_anchor_id",
            "provenance",
            "prov",
        ] {
            assert!(
                rt.get(dropped).is_none(),
                "runtime hit should omit {dropped}"
            );
        }

        let hu = &compact["results"][1];
        assert_eq!(hu["memory_kind"], "knowledge");
        assert_eq!(hu["domain"], "global");
        assert_eq!(hu["field"], "architecture");
        assert_eq!(hu["tier"], "shu");
        assert_eq!(hu["status"], "promoted");
        assert_eq!(hu["flags"], json!(["DECISION"]));
        assert_eq!(hu["prov"], "human");
        assert!(hu.get("provenance").is_none());

        let res = &compact["results"][2];
        assert_eq!(res["prov"], "research");
        assert!(res.get("provenance").is_none());

        let verbose = render_payload(value.clone(), PayloadShape::Search, true);
        assert_eq!(verbose["results"][0]["provenance"], "runtime");
        assert_eq!(verbose["results"][0]["similarity"], json!(0.123456));
    }

    #[test]
    fn test_search_shape_excerpts_oversized_rollup_and_cjk_safely() {
        let filler_a = "Unrelated diary task alpha. ".repeat(40);
        let target = "TARGET_ENTRY: We fixed sqlite-vec lock contention using advisory flock on reindex atomic swaps.";
        let filler_b = "无关日志记录🚀中文测试内容。".repeat(80);
        let rollup = format!("{filler_a}\n\n---\n\n{target}\n\n---\n\n{filler_b}");
        assert!(rollup.chars().count() > 1200);

        let value = json!({
            "results": [{
                "drawer_id": "diary_1",
                "source_file": "agent-diary://claude/2026-12-13",
                "content": rollup,
                "provenance": "runtime"
            }]
        });
        let compact = render_payload_with_options(
            value.clone(),
            PayloadShape::Search,
            false,
            &RenderOptions {
                query: Some("reindex atomic flock".to_string()),
                suppress_no_cards: false,
            },
        );
        let hit = &compact["results"][0];
        let excerpt = hit["content"].as_str().expect("excerpt");
        assert_eq!(hit["truncated"], json!(true));
        assert!(excerpt.contains("TARGET_ENTRY"));
        assert!(excerpt.chars().count() <= 1200);
        assert_eq!(hit["drawer_id"], "diary_1");
        assert_eq!(hit["source_file"], "agent-diary://claude/2026-12-13");

        // CJK monolithic wall-of-text > 1200 chars must excerpt safely on UTF-8 boundaries.
        let cjk_wall = format!(
            "{}关键决定：采用共享内存机制避免状态漂移🚀{}",
            "前置背景填充内容。".repeat(120),
            "后续无关文本内容。".repeat(120),
        );
        let cjk_val = json!({
            "results": [{
                "drawer_id": "cjk_1",
                "source_file": "/cjk.md",
                "content": cjk_wall
            }]
        });
        let cjk_compact = render_payload_with_options(
            cjk_val,
            PayloadShape::Search,
            false,
            &RenderOptions {
                query: Some("状态漂移 共享内存".to_string()),
                suppress_no_cards: false,
            },
        );
        let cjk_excerpt = cjk_compact["results"][0]["content"]
            .as_str()
            .expect("cjk excerpt");
        assert_eq!(cjk_compact["results"][0]["truncated"], json!(true));
        assert!(cjk_excerpt.contains("状态漂移"));
        assert!(cjk_excerpt.chars().count() <= 1200);
    }

    #[test]
    fn test_search_shape_hoists_shared_route_and_keeps_disagreeing_ones() {
        let route = json!({"wing": null, "room": null, "confidence": 0.5, "reason": "default"});
        let other = json!({"wing": "w", "room": null, "confidence": 0.9, "reason": "x"});
        let value = json!({"results": [
            {"drawer_id": "a", "source_file": "s", "topics": ["t"], "route": route},
            {"drawer_id": "b", "source_file": "s", "topics": [], "route": route},
            {"drawer_id": "c", "source_file": "s", "route": other},
        ]});
        let compact = render_payload(value, PayloadShape::Search, false);
        assert_eq!(
            compact["route"],
            json!({"confidence": 0.5, "reason": "default"})
        );
        assert!(compact["results"][0].get("route").is_none());
        assert!(compact["results"][1].get("route").is_none());
        assert_eq!(
            compact["results"][2]["route"],
            json!({"wing": "w", "confidence": 0.9, "reason": "x"})
        );
        assert!(compact["results"][0].get("topics").is_none());
    }

    #[test]
    fn test_pack_shape_hoists_uniform_anchor_keeps_mixed_drops_empty_distill_and_excerpts() {
        let long_ev = format!(
            "{}\n\nRelevant evidence paragraph about delivery receipts.\n\n{}",
            "Background filler sentence. ".repeat(40),
            "Trailing filler sentence. ".repeat(40)
        );
        let uniform = json!({
            "query": "delivery receipts",
            "distill_suggestions": [],
            "sections": [
                {
                    "name": "shu",
                    "items": [{
                        "drawer_id": "k1",
                        "source_file": "/k.md",
                        "text": "Short rule",
                        "anchor_kind": "repo",
                        "anchor_id": "repo://mempal"
                    }]
                },
                {
                    "name": "evidence",
                    "items": [{
                        "drawer_id": "e1",
                        "source_file": "/e.md",
                        "text": long_ev,
                        "anchor_kind": "repo",
                        "anchor_id": "repo://mempal",
                        "provenance": "runtime"
                    }, {
                        "drawer_id": "e2",
                        "source_file": "/e2.md",
                        "text": "Human note",
                        "anchor_kind": "repo",
                        "anchor_id": "repo://mempal",
                        "provenance": "human"
                    }]
                }
            ]
        });
        let compact = render_payload(uniform, PayloadShape::Pack, false);
        assert!(compact.get("distill_suggestions").is_none());
        assert_eq!(
            compact["anchor"],
            json!({"anchor_kind": "repo", "anchor_id": "repo://mempal"})
        );
        assert!(
            compact["sections"][0]["items"][0]
                .get("anchor_kind")
                .is_none()
        );
        let ev0 = &compact["sections"][1]["items"][0];
        assert_eq!(ev0["truncated"], json!(true));
        assert!(
            ev0["text"]
                .as_str()
                .expect("text")
                .contains("delivery receipts")
        );
        assert!(ev0["text"].as_str().expect("text").chars().count() <= 1200);
        assert!(ev0.get("prov").is_none() && ev0.get("provenance").is_none());
        assert_eq!(compact["sections"][1]["items"][1]["prov"], "human");

        // Mixed anchors must stay self-contained on every item (NO index indirection).
        let mixed = json!({
            "query": "q",
            "distill_suggestions": [],
            "sections": [{
                "name": "evidence",
                "items": [
                    {"drawer_id": "a", "source_file": "/a", "text": "a", "anchor_kind": "worktree", "anchor_id": "wt://1"},
                    {"drawer_id": "b", "source_file": "/b", "text": "b", "anchor_kind": "global", "anchor_id": "global://default"}
                ]
            }]
        });
        let compact_mixed = render_payload(mixed, PayloadShape::Pack, false);
        assert!(compact_mixed.get("anchor").is_none());
        assert_eq!(
            compact_mixed["sections"][0]["items"][0]["anchor_kind"],
            "worktree"
        );
        assert_eq!(
            compact_mixed["sections"][0]["items"][1]["anchor_kind"],
            "global"
        );
    }

    #[test]
    fn test_protected_citation_keys_survive_pruning() {
        let value = json!({
            "results": [
                {"drawer_id": null, "source_file": "", "card_id": "card_1"},
                {"drawer_id": "d2", "source_file": "s2", "card_id": null}
            ]
        });
        let compact = render_payload(value, PayloadShape::Generic, false);
        let card_hit = &compact["results"][0];
        assert!(card_hit.get("drawer_id").is_some());
        assert!(card_hit.get("source_file").is_some());
        assert_eq!(card_hit.get("card_id"), Some(&json!("card_1")));
        let non_card_hit = &compact["results"][1];
        assert_eq!(non_card_hit.get("drawer_id"), Some(&json!("d2")));
        assert_eq!(non_card_hit.get("source_file"), Some(&json!("s2")));
        assert!(
            non_card_hit.get("card_id").is_none(),
            "null card_id on non-card citations must be pruned in compact mode"
        );
    }

    #[test]
    fn test_brief_shape_dedup_uncertainty_entities_no_cards_and_excerpt() {
        let long_text = format!(
            "{} TODO: resolve schema v10 migration blocker after 15 demoted samples. {}",
            "Intro context sentence. ".repeat(20),
            "Closing context sentence. ".repeat(20),
        );
        assert!(long_text.chars().count() > 600);
        let value = json!({
            "query": "schema migration blocker",
            "summary": {
                "narrative": "n",
                "key_fact_count": 0,
                "evidence_count": 1,
                "card_count": 0,
                "unresolved_count": 1,
                "uncertainty_count": 2
            },
            "key_facts": [],
            "evidence": [{
                "text": long_text,
                "citation": {
                    "drawer_id": "d_ev_1",
                    "source_file": "/ev.md",
                    "anchor_kind": "repo",
                    "anchor_id": "repo://mempal",
                    "card_id": null,
                    "provenance": "research"
                }
            }],
            "cards": [],
            "entities": ["TODO", "Intro", "Closing"],
            "unresolved_items": [{
                "text": long_text,
                "citation": {
                    "drawer_id": "d_ev_1",
                    "source_file": "/ev.md",
                    "anchor_kind": "repo",
                    "anchor_id": "repo://mempal",
                    "card_id": null,
                    "provenance": "research"
                }
            }],
            "uncertainty": [
                {
                    "kind": "no_cards",
                    "message": "No active knowledge card was found for this query.",
                    "citations": []
                },
                {
                    "kind": "unresolved_items",
                    "message": "1 cited item(s) mention unresolved work or follow-up.",
                    "citations": [{
                        "drawer_id": "d_ev_1",
                        "source_file": "/ev.md",
                        "anchor_kind": "repo",
                        "anchor_id": "repo://mempal",
                        "card_id": null
                    }]
                }
            ],
            "next_actions": [
                "Create or retrieve a knowledge card if this topic recurs.",
                "Review and resolve the cited unresolved items."
            ]
        });

        let compact = render_payload_with_options(
            value.clone(),
            PayloadShape::Brief,
            false,
            &RenderOptions {
                query: Some("schema migration blocker".to_string()),
                suppress_no_cards: true,
            },
        );
        assert_eq!(compact["summary"], json!({"narrative": "n"}));
        assert!(compact.get("entities").is_none());
        assert_eq!(compact["evidence"][0]["truncated"], json!(true));
        assert!(
            compact["evidence"][0]["text"]
                .as_str()
                .expect("ev text")
                .chars()
                .count()
                <= 600
        );
        assert_eq!(compact["evidence"][0]["citation"]["prov"], "research");
        assert!(
            compact["evidence"][0]["citation"]
                .get("provenance")
                .is_none()
        );
        assert_eq!(
            compact["anchor"],
            json!({"anchor_kind": "repo", "anchor_id": "repo://mempal"})
        );
        assert!(
            compact["evidence"][0]["citation"]
                .get("anchor_kind")
                .is_none()
        );

        // Deduplicated unresolved item becomes {drawer_id, snippet}.
        let u0 = &compact["unresolved_items"][0];
        assert_eq!(u0["drawer_id"], "d_ev_1");
        assert!(u0["snippet"].as_str().expect("snippet").contains("TODO"));
        assert!(u0.get("citation").is_none());

        // no_cards suppressed, uncertainty citations collapsed to drawer_ids.
        let uncs = compact["uncertainty"].as_array().expect("uncertainty");
        assert_eq!(uncs.len(), 1);
        assert_eq!(uncs[0]["kind"], "unresolved_items");
        assert_eq!(uncs[0]["drawer_ids"], json!(["d_ev_1"]));
        assert!(uncs[0].get("citations").is_none());
        assert_eq!(
            compact["next_actions"],
            json!(["Review and resolve the cited unresolved items."])
        );

        // When DB has cards (suppress_no_cards=false), no_cards stays.
        let with_db_cards = render_payload_with_options(
            value,
            PayloadShape::Brief,
            false,
            &RenderOptions {
                query: Some("schema migration blocker".to_string()),
                suppress_no_cards: false,
            },
        );
        assert!(
            with_db_cards["uncertainty"]
                .as_array()
                .expect("uncs")
                .iter()
                .any(|u| u["kind"] == "no_cards")
        );
    }

    #[test]
    fn shape_status_accumulates_unroomed_and_empty_room_counts() {
        let value = json!({
            "scopes": [
                { "wing": "mempal", "room": null, "drawer_count": 3 },
                { "wing": "mempal", "room": "", "drawer_count": 2 },
                { "wing": "mempal", "room": "docs", "drawer_count": 5 }
            ]
        });
        let compact = render_payload(value, PayloadShape::Status, false);
        assert_eq!(compact["scopes"]["mempal"], json!({ "": 5, "docs": 5 }));
    }

    #[test]
    fn shape_brief_suppress_no_cards_updates_narrative_and_preserves_next_action_fallback() {
        let value = json!({
            "query": "auth",
            "summary": {
                "narrative": "Brief assembled from 1 cited key facts, 1 evidence items, and 0 cards; 0 unresolved cues and 1 uncertainty signals require review.",
                "key_fact_count": 1,
                "evidence_count": 1,
                "card_count": 0,
                "unresolved_count": 0,
                "uncertainty_count": 1
            },
            "key_facts": [],
            "evidence": [],
            "cards": [],
            "unresolved_items": [],
            "uncertainty": [
                { "kind": "no_cards", "message": "No active knowledge card was found for this query." }
            ],
            "next_actions": [
                "Create or retrieve a knowledge card if this topic recurs."
            ]
        });
        let compact = render_payload_with_options(
            value,
            PayloadShape::Brief,
            false,
            &RenderOptions {
                query: Some("auth".to_string()),
                suppress_no_cards: true,
            },
        );
        assert_eq!(compact["uncertainty"], json!([]));
        assert_eq!(
            compact["summary"]["narrative"],
            "Brief assembled from 1 cited key facts, 1 evidence items, and 0 cards; 0 unresolved cues and 0 uncertainty signals require review."
        );
        assert_eq!(compact["next_actions"], json!([DEFAULT_BRIEF_NEXT_ACTION]));
    }

    #[test]
    fn maybe_excerpt_field_does_not_flag_whitespace_only_padding_as_truncated() {
        let padded = format!(
            "First paragraph about schema.\n\n{}\n\nSecond paragraph about search.",
            "\n\n".repeat(400)
        );
        let value = json!({
            "results": [{
                "drawer_id": "d1",
                "content": padded,
                "wing": "mempal",
                "source_file": "notes.md",
                "similarity": 0.9
            }]
        });
        let compact = render_payload_with_options(
            value,
            PayloadShape::Search,
            false,
            &RenderOptions {
                query: Some("schema search".to_string()),
                suppress_no_cards: false,
            },
        );
        let hit = &compact["results"][0];
        assert!(hit.get("truncated").is_none());
        assert!(
            hit["content"]
                .as_str()
                .expect("c")
                .contains("First paragraph")
        );
        assert!(
            hit["content"]
                .as_str()
                .expect("c")
                .contains("Second paragraph")
        );
    }
}
