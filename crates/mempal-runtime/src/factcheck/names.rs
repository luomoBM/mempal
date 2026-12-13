//! Name candidate extraction + Levenshtein-based similar-name detection.

use std::collections::HashSet;

use crate::core::db::{Database, DbError};

use super::FactIssue;

pub fn edit_distance(a: &str, b: &str) -> usize {
    let (a, b) = if a.len() < b.len() { (b, a) } else { (a, b) };
    let (ab, bb) = (a.as_bytes(), b.as_bytes());
    if bb.is_empty() {
        return ab.len();
    }
    let mut prev: Vec<usize> = (0..=bb.len()).collect();
    let mut curr = vec![0usize; bb.len() + 1];
    for (i, ac) in ab.iter().enumerate() {
        curr[0] = i + 1;
        for (j, bc) in bb.iter().enumerate() {
            curr[j + 1] = (prev[j + 1] + 1)
                .min(curr[j] + 1)
                .min(prev[j] + usize::from(ac != bc));
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[bb.len()]
}

pub fn candidates_from_text(text: &str) -> Vec<String> {
    crate::aaak::codec::extract_entities(text)
        .into_iter()
        .filter(|s| s.len() >= 3)
        .collect()
}

pub fn query_known_entities(
    db: &Database,
    scope: Option<(&str, Option<&str>)>,
) -> Result<Vec<String>, DbError> {
    let mut seen: HashSet<String> = HashSet::new();
    for t in db.query_triples(None, None, None, false)? {
        seen.extend(
            [t.subject, t.object]
                .into_iter()
                .filter(|v| is_name_like(v)),
        );
    }
    for d in db.top_drawers(50)? {
        if let Some((w, r)) = scope
            && (d.wing != w || r.is_some_and(|room| d.room.as_deref() != Some(room)))
        {
            continue;
        }
        seen.extend(
            crate::aaak::codec::extract_entities(&d.content)
                .into_iter()
                .filter(|e| e.len() >= 3),
        );
    }
    Ok(seen.into_iter().collect())
}

fn is_name_like(v: &str) -> bool {
    v.len() >= 3
        && v.bytes().next().is_some_and(|b| b.is_ascii_uppercase())
        && v.bytes().all(|b| b.is_ascii_alphabetic())
}

pub fn detect_similar_name_conflicts(text_names: &[String], known: &[String]) -> Vec<FactIssue> {
    let mut issues = Vec::new();
    for mentioned in text_names {
        let mut best: Option<(&String, usize)> = None;
        for k in known {
            if k == mentioned {
                best = None;
                break;
            }
            let d = edit_distance(mentioned, k);
            if d <= 2 && best.is_none_or(|(_, bd)| d < bd) {
                best = Some((k, d));
            }
        }
        if let Some((known_entity, edit_distance)) = best {
            issues.push(FactIssue::SimilarNameConflict {
                mentioned: mentioned.clone(),
                known_entity: known_entity.clone(),
                edit_distance,
            });
        }
    }
    issues
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_edit_distance_and_similar_names() {
        for (a, b, d) in [
            ("Alice", "Alice", 0),
            ("", "", 0),
            ("Bob", "Bop", 1),
            ("Bob", "Bobby", 2),
            ("", "Alice", 5),
            ("Alice", "", 5),
        ] {
            assert_eq!(edit_distance(a, b), d);
        }
        let found =
            detect_similar_name_conflicts(&["Bobby".into()], &["Bob".into(), "Alice".into()]);
        assert_eq!(
            found,
            [FactIssue::SimilarNameConflict {
                mentioned: "Bobby".into(),
                known_entity: "Bob".into(),
                edit_distance: 2
            }]
        );
        assert!(
            detect_similar_name_conflicts(&["Alice".into()], &["Alice".into(), "Alicia".into()])
                .is_empty()
        );
        assert!(is_name_like("Alice"));
        for bad in ["alice", "Al", "Acme Inc", "Co3"] {
            assert!(!is_name_like(bad));
        }
    }
}
