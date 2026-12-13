//! Heuristic text -> (subject, predicate, object) extraction.

fn trim_punct(word: &str) -> &str {
    word.trim_end_matches(|c: char| ".,;:?!)]\"'".contains(c))
}

fn is_proper_noun(word: &str) -> bool {
    let s = trim_punct(word);
    s.len() >= 3
        && s.bytes().all(|b| b.is_ascii_alphabetic())
        && s.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
}

fn is_lower_word(word: &str) -> bool {
    let s = trim_punct(word);
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_lowercase())
}

pub fn extract_triples(text: &str) -> Vec<(String, String, String)> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut triples = Vec::new();
    for i in 0..words.len() {
        let w = &words[i..];
        for t in [try_possessive(w), try_works_at(w), try_role_of(w)]
            .into_iter()
            .flatten()
        {
            if !triples.contains(&t) {
                triples.push(t);
            }
        }
    }
    triples
}

fn role_triple(subj: &str, role: &str, obj: &str) -> Option<(String, String, String)> {
    (is_proper_noun(subj) && is_proper_noun(obj) && is_lower_word(role)).then(|| {
        (
            trim_punct(subj).into(),
            format!("{}_of", role.to_lowercase()),
            obj.into(),
        )
    })
}

fn try_possessive(w: &[&str]) -> Option<(String, String, String)> {
    let [subj, is_w, poss, role_w, ..] = w else {
        return None;
    };
    let obj = (trim_punct(is_w) == "is").then(|| trim_punct(poss).strip_suffix("'s"))??;
    role_triple(subj, trim_punct(role_w), obj)
}

fn try_works_at(w: &[&str]) -> Option<(String, String, String)> {
    let [subj, verb, prep, obj, ..] = w else {
        return None;
    };
    (is_proper_noun(subj)
        && matches!(trim_punct(verb), "works" | "work")
        && matches!(trim_punct(prep), "at" | "for")
        && is_proper_noun(obj))
    .then(|| {
        (
            trim_punct(subj).into(),
            "works_at".into(),
            trim_punct(obj).into(),
        )
    })
}

fn try_role_of(w: &[&str]) -> Option<(String, String, String)> {
    let [subj, is_w, rest @ ..] = w else {
        return None;
    };
    if w.len() < 5 || trim_punct(is_w) != "is" {
        return None;
    }
    let rest = match rest {
        [art, tail @ ..] if matches!(trim_punct(art), "the" | "a" | "an") => tail,
        _ => rest,
    };
    let [role_w, of_w, obj, ..] = rest else {
        return None;
    };
    (trim_punct(of_w) == "of").then(|| role_triple(subj, trim_punct(role_w), trim_punct(obj)))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_triples_patterns() {
        let cases = [
            (
                "Bob is Alice's brother",
                Some(("Bob", "brother_of", "Alice")),
            ),
            (
                "Bob is Alice's brother.",
                Some(("Bob", "brother_of", "Alice")),
            ),
            ("Alice works at Acme", Some(("Alice", "works_at", "Acme"))),
            ("Alice works for Acme", Some(("Alice", "works_at", "Acme"))),
            (
                "Alice is the founder of Acme",
                Some(("Alice", "founder_of", "Acme")),
            ),
            (
                "Bob is founder of Acme",
                Some(("Bob", "founder_of", "Acme")),
            ),
            ("Bob and Alice went hiking.", None),
            ("", None),
            ("bob is alice's brother", None),
        ];
        for (text, want) in cases {
            let exp: Vec<_> = want
                .map(|(s, p, o)| (s.into(), p.into(), o.into()))
                .into_iter()
                .collect();
            assert_eq!(extract_triples(text), exp, "{text}");
        }
    }
}
