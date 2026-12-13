//! Public analysis layer extracted from AaakCodec internals.

use serde::{Deserialize, Serialize};

use super::codec::{
    detect_emotions, detect_flags, extract_entity_codes, extract_topics, infer_weight,
    normalize_whitespace,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AaakSignals {
    pub entities: Vec<String>,
    pub topics: Vec<String>,
    pub flags: Vec<String>,
    pub emotions: Vec<String>,
    pub importance_stars: u8,
}

pub fn analyze(text: &str) -> AaakSignals {
    let norm = normalize_whitespace(text);
    let flags = detect_flags(&norm);
    AaakSignals {
        entities: extract_entity_codes(&norm),
        topics: extract_topics(&norm),
        importance_stars: infer_weight(&flags),
        flags,
        emotions: detect_emotions(&norm),
    }
}

#[cfg(test)]
mod tests {
    use super::analyze;

    #[test]
    fn test_analyze_defaults_and_entity_codes() {
        let s = analyze("weather update today");
        assert_eq!(s.importance_stars, 2);
        assert!(s.flags.iter().any(|f| f == "CORE") && !s.flags.iter().any(|f| f == "DECISION"));
        for empty in ["", "   \t\n  "] {
            let s = analyze(empty);
            assert!(s.entities == ["UNK"] && s.flags == ["CORE"] && s.emotions == ["determ"]);
            assert!(s.topics.is_empty() && s.importance_stars == 2);
        }
        for text in [
            "",
            "   \t\n  ",
            "12345",
            "just a boring sentence",
            "Decision: use Arc<Mutex<>>",
        ] {
            let first = analyze(text)
                .entities
                .into_iter()
                .next()
                .expect("non-empty entities");
            assert!(
                (3..=4).contains(&first.chars().count())
                    && first.chars().all(|c| c.is_ascii_uppercase())
            );
        }
    }
}
