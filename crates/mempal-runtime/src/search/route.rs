use crate::core::{
    types::{RouteDecision, TaxonomyEntry},
    utils::best_taxonomy_match,
};

pub fn route_query(query: &str, taxonomy: &[TaxonomyEntry]) -> RouteDecision {
    let Some((entry, matched)) = best_taxonomy_match(query, None, taxonomy) else {
        return RouteDecision {
            wing: None,
            room: None,
            confidence: 0.0,
            reason: "global search: no taxonomy keyword match".to_string(),
        };
    };
    let room = (!entry.room.is_empty()).then_some(entry.room.clone());
    let confidence = match matched.len() {
        0 => 0.0,
        1 => 0.6,
        2 => 0.8,
        _ => 1.0,
    };
    let reason = format!(
        "taxonomy match: {} / {} via keywords [{}]",
        entry.wing,
        room.as_deref().unwrap_or("default"),
        matched.join(", ")
    );
    RouteDecision {
        wing: Some(entry.wing.clone()),
        room,
        confidence,
        reason,
    }
}
