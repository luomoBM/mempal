#![forbid(unsafe_code)]
#![warn(clippy::all)]

use std::collections::HashMap;

pub const DEFAULT_RRF_K: f64 = 60.0;

#[derive(Debug, Clone, PartialEq)]
pub struct RankedHit<T> {
    pub key: String,
    pub item: T,
    pub score: f64,
}

pub fn reciprocal_rank_fusion<T>(
    ranked_lists: Vec<Vec<(String, T)>>,
    limit: usize,
    k: f64,
) -> Vec<RankedHit<T>> {
    if limit == 0 {
        return Vec::new();
    }

    let mut entries: HashMap<String, (f64, T)> = HashMap::new();
    for ranked_list in ranked_lists {
        for (rank, (key, item)) in ranked_list.into_iter().enumerate() {
            let delta = 1.0 / (k + rank as f64 + 1.0);
            entries
                .entry(key)
                .and_modify(|(score, _)| *score += delta)
                .or_insert((delta, item));
        }
    }

    let mut merged: Vec<_> = entries
        .into_iter()
        .map(|(key, (score, item))| RankedHit { key, item, score })
        .collect();
    merged.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.key.cmp(&b.key)));
    merged.truncate(limit);
    merged
}

pub fn build_fts_match_query(query: &str) -> Option<String> {
    let terms: Vec<_> = query
        .split_whitespace()
        .map(|term| format!("\"{}\"", term.replace('"', "\"\"")))
        .collect();
    (!terms.is_empty()).then(|| terms.join(" AND "))
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT_RRF_K, build_fts_match_query, reciprocal_rank_fusion};

    #[test]
    fn rrf_merges_ranked_lists_by_shared_keys() {
        let fused = reciprocal_rank_fusion(
            vec![
                vec![("a".into(), "vector-a"), ("b".into(), "vector-b")],
                vec![("b".into(), "fts-b"), ("c".into(), "fts-c")],
            ],
            3,
            DEFAULT_RRF_K,
        );
        let keys: Vec<_> = fused.iter().map(|h| h.key.as_str()).collect();
        assert_eq!(keys, vec!["b", "a", "c"]);
        assert_eq!(fused[0].item, "vector-b");
    }

    #[test]
    fn fts_query_quotes_terms_and_escapes_quotes() {
        assert_eq!(
            build_fts_match_query(r#"alpha "beta""#).as_deref(),
            Some(r#""alpha" AND """beta""""#)
        );
        assert_eq!(build_fts_match_query("  "), None);
    }
}
