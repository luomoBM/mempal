//! P119 compact rendering for read tools.
//!
//! One pure pass over the serialized `serde_json::Value`. The typed DTOs keep
//! their full field set; only the wire text is pruned. `verbose = true` returns
//! the value untouched (the exact pre-P119 field set).

use serde_json::{Map, Value};

/// Which tool-specific rules apply on top of the generic pruning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PayloadShape {
    /// Generic nested pruning only (context, resume, everything else).
    Generic,
    /// `mempal_search`: drop `topics`, hoist `route`, round `similarity`.
    Search,
    /// `mempal_context mode=brief`: drop `summary.*_count`.
    Brief,
}

/// Keys that are citation anchors and must survive pruning even when empty.
const ALWAYS_PROTECTED_KEYS: [&str; 2] = ["drawer_id", "source_file"];

fn is_protected_citation(key: &str, child: &Value) -> bool {
    ALWAYS_PROTECTED_KEYS.contains(&key) || (key == "card_id" && !child.is_null())
}

const BRIEF_SUMMARY_COUNT_KEYS: [&str; 5] = [
    "key_fact_count",
    "evidence_count",
    "card_count",
    "unresolved_count",
    "uncertainty_count",
];

/// Render a serialized payload for the wire.
pub(crate) fn render_payload(mut value: Value, shape: PayloadShape, verbose: bool) -> Value {
    if verbose {
        return value;
    }
    match shape {
        PayloadShape::Generic => {}
        PayloadShape::Search => shape_search(&mut value),
        PayloadShape::Brief => shape_brief(&mut value),
    }
    prune_top_level(&mut value);
    value
}

fn shape_search(value: &mut Value) {
    let Some(root) = value.as_object_mut() else {
        return;
    };
    let mut hoisted: Option<Value> = None;
    if let Some(Value::Array(hits)) = root.get_mut("results") {
        for hit in hits.iter_mut() {
            let Some(hit) = hit.as_object_mut() else {
                continue;
            };
            hit.remove("topics");
            if let Some(similarity) = hit.get("similarity").and_then(Value::as_f64)
                && let Some(rounded) =
                    serde_json::Number::from_f64((similarity * 1000.0).round() / 1000.0)
            {
                hit.insert("similarity".to_string(), Value::Number(rounded));
            }
            if let Some(route) = hit.get("route").filter(|route| !route.is_null()) {
                match &hoisted {
                    None => hoisted = Some(route.clone()),
                    Some(first) if first == route => {}
                    Some(_) => continue,
                }
                hit.remove("route");
            }
        }
    }
    if let Some(route) = hoisted
        && !root.contains_key("route")
    {
        root.insert("route".to_string(), route);
    }
}

fn shape_brief(value: &mut Value) {
    if let Some(Value::Object(summary)) = value.get_mut("summary") {
        for key in BRIEF_SUMMARY_COUNT_KEYS {
            summary.remove(key);
        }
    }
}

/// Prune nested null / empty array / empty object fields, keeping every
/// top-level key so an empty `results: []` still reads as "nothing found".
fn prune_top_level(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for child in map.values_mut() {
                prune_nested(child);
            }
        }
        other => prune_nested(other),
    }
}

fn prune_nested(value: &mut Value) {
    match value {
        Value::Object(map) => prune_map(map),
        Value::Array(items) => {
            for item in items.iter_mut() {
                prune_nested(item);
            }
        }
        _ => {}
    }
}

fn prune_map(map: &mut Map<String, Value>) {
    for child in map.values_mut() {
        prune_nested(child);
    }
    map.retain(|key, child| is_protected_citation(key, child) || !is_empty_value(child));
}

fn is_empty_value(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Array(items) => items.is_empty(),
        Value::Object(map) => map.is_empty(),
        _ => false,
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
        let value = json!({"results": [{"a": null, "topics": ["x"]}]});
        assert_eq!(
            render_payload(value.clone(), PayloadShape::Search, true),
            value
        );
    }

    #[test]
    fn test_search_shape_rounds_similarity_to_three_decimals() {
        let hit = json!({"drawer_id": "d1", "source_file": "f", "similarity": 0.123456789});
        let value = json!({"results": [hit]});
        let compact = render_payload(value.clone(), PayloadShape::Search, false);
        assert_eq!(compact["results"][0]["similarity"], json!(0.123));
        let verbose = render_payload(value, PayloadShape::Search, true);
        assert_eq!(verbose["results"][0]["similarity"], json!(0.123456789));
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
    fn test_brief_shape_drops_summary_counts_but_keeps_narrative() {
        let value = json!({"summary": {
            "narrative": "n", "key_fact_count": 1, "evidence_count": 2,
            "card_count": 0, "unresolved_count": 0, "uncertainty_count": 3
        }, "key_facts": []});
        let compact = render_payload(value, PayloadShape::Brief, false);
        assert_eq!(compact["summary"], json!({"narrative": "n"}));
        assert_eq!(compact["key_facts"], json!([]));
    }
}
