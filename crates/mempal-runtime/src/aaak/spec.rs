use super::codec::{AaakCodec, EMOTION_TABLE};
use super::model::AaakMeta;
use super::parse::ALLOWED_FLAGS;

pub fn generate_spec() -> String {
    let emotions = EMOTION_TABLE
        .lines()
        .filter_map(|l| l.split_once(':').map(|(c, _)| c))
        .collect::<Vec<_>>()
        .join(", ");
    let flags = ALLOWED_FLAGS.join(", ");
    let example = AaakCodec::default()
        .encode(
            "Kai recommended Clerk over Auth0 based on pricing and DX.",
            &AaakMeta {
                wing: "myapp".into(),
                room: "auth".into(),
                date: "2026-04-08".into(),
                source: "readme".into(),
            },
        )
        .document;
    format!(
        "AAAK: compressed memory format (V1). Readable by any LLM without decoding.\n\n\
         FORMAT:\n  Header: V{{version}}|{{wing}}|{{room}}|{{date}}|{{source}}\n\
         \x20 Zettel: {{id}}:{{ENTITIES}}|{{topics}}|\"{{quote}}\"|{{stars}}|{{emotions}}|{{FLAGS}}\n\
         \x20 Tunnel: T:{{left}}<->{{right}}|{{label}}\n\
         \x20 Arc:    ARC:{{emo1}}->{{emo2}}->{{emo3}}\n\n\
         ENTITIES: 3-letter uppercase codes (KAI=Kai, CLK=Clerk).\n\
         STARS: \u{2605} to \u{2605}\u{2605}\u{2605}\u{2605}\u{2605} (1-5 importance).\n\
         EMOTIONS: {emotions}\nFLAGS: {flags}\n\nEXAMPLE:\n{example}\n\n\
         Read naturally: expand codes, stars=importance, emotions=mindset, flags=category."
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aaak::{AaakDocument, codec::FLAG_TABLE};

    #[test]
    fn test_generate_spec_contents_and_flags() {
        let spec = generate_spec();
        for flag in ALLOWED_FLAGS {
            assert!(spec.contains(flag), "missing flag {flag}");
            assert!(
                FLAG_TABLE
                    .lines()
                    .any(|l| l.starts_with(&format!("{flag}:"))),
                "missing dynamic flag {flag}"
            );
        }
        for code in ["determ", "anx", "joy"] {
            assert!(spec.contains(code));
        }
        let start = spec.find("V1|myapp|auth|").expect("example header");
        let end = spec[start..].find("\n\n").map_or(spec.len(), |p| start + p);
        AaakDocument::parse(&spec[start..end]).expect("valid AAAK example");
    }
}
