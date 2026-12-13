use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use bimap::BiBTreeMap;
use jieba_rs::Jieba;

use super::model::{
    AaakDocument, AaakHeader, AaakLine, AaakMeta, EncodeOutput, EncodeReport, RoundtripReport,
    Zettel,
};

fn jieba() -> &'static Jieba {
    static INSTANCE: OnceLock<Jieba> = OnceLock::new();
    INSTANCE.get_or_init(Jieba::new)
}

const DEFAULT_MAX_TOPICS: usize = 3;
const DEFAULT_EMOTION: &str = "determ";
const DEFAULT_ENTITY_CODE: &str = "UNK";

pub(crate) const EMOTION_TABLE: &str = "\
determ:decided|determined|\u{51b3}\u{5b9a}|\u{786e}\u{5b9a}
convict:prefer|confident
anx:worried|anxious|concern|\u{62c5}\u{5fc3}|\u{7126}\u{8651}
excite:excited|\u{5174}\u{594b}
frust:frustrated|\u{6cae}\u{4e27}
confuse:confused|\u{56f0}\u{60d1}
love:love|\u{7231}
rage:hate|\u{6068}
hope:hope|\u{5e0c}\u{671b}
fear:fear|\u{6050}\u{60e7}|\u{5bb3}\u{6015}|\u{6016}\u{60e7}
trust:trust|\u{4fe1}\u{4efb}
joy:happy|joy|\u{5f00}\u{5fc3}|\u{9ad8}\u{5174}
grief:sad|grief|disappoint|\u{60b2}\u{4f24}|\u{5931}\u{671b}
surpr:surprised|\u{60ca}\u{8bb6}
grat:grateful|\u{611f}\u{6069}|\u{611f}\u{8c22}
curious:curious|\u{597d}\u{5947}
wonder:wonder
relief:relieved|\u{8f7b}\u{677e}|\u{653e}\u{5fc3}
satis:satisf|\u{6ee1}\u{610f}
vul:vulnerable
tender:tender
raw:honest
doubt:doubt|\u{6000}\u{7591}
exhaust:exhaust|\u{75b2}\u{60eb}
warmth:warm
humor:humor|funny
peace:peace|\u{5e73}\u{9759}
despair:despair|\u{7edd}\u{671b}
passion:passion|\u{70ed}\u{60c5}";

pub(crate) const FLAG_TABLE: &str = "\
DECISION:decid|chose|switch|migrat|replace|recommend|because|\u{51b3}\u{5b9a}|\u{9009}\u{62e9}|\u{5207}\u{6362}|\u{8fc1}\u{79fb}|\u{66ff}\u{6362}|\u{63a8}\u{8350}|\u{56e0}\u{4e3a}
ORIGIN:found|create|start|born|launch|first time|\u{521b}\u{5efa}|\u{521b}\u{7acb}|\u{5f00}\u{59cb}|\u{7b2c}\u{4e00}\u{6b21}
CORE:core|fundamental|essential|principle|belief|always|\u{6838}\u{5fc3}|\u{57fa}\u{672c}|\u{539f}\u{5219}|\u{4fe1}\u{5ff5}
PIVOT:turning point|changed everything|realized|breakthrough|epiphany|\u{8f6c}\u{6298}|\u{7a81}\u{7834}|\u{987f}\u{609f}
TECHNICAL:api|database|architecture|deploy|infrastructure|framework|server|config|auth|\u{63a5}\u{53e3}|\u{6570}\u{636e}\u{5e93}|\u{67b6}\u{6784}|\u{90e8}\u{7f72}|\u{6846}\u{67b6}|\u{670d}\u{52a1}\u{5668}|\u{914d}\u{7f6e}|\u{8ba4}\u{8bc1}
SENSITIVE:token|password|secret|credential|private|sensitive|pii|\u{5bc6}\u{7801}|\u{5bc6}\u{94a5}|\u{51ed}\u{8bc1}|\u{9690}\u{79c1}";

#[derive(Debug, Clone)]
pub struct AaakCodec {
    entity_map: BiBTreeMap<String, String>,
    max_topics: usize,
}

impl Default for AaakCodec {
    fn default() -> Self {
        Self {
            entity_map: BiBTreeMap::new(),
            max_topics: DEFAULT_MAX_TOPICS,
        }
    }
}

impl AaakCodec {
    pub fn with_entity_aliases(aliases: BTreeMap<String, String>) -> Self {
        let entity_map = aliases
            .into_iter()
            .filter(|(name, code)| !name.is_empty() && !code.is_empty())
            .collect();
        Self {
            entity_map,
            max_topics: DEFAULT_MAX_TOPICS,
        }
    }

    pub fn encode(&self, text: &str, meta: &AaakMeta) -> EncodeOutput {
        let norm = normalize_whitespace(text);
        let all_topics = extract_topics(&norm);
        let topics: Vec<String> = all_topics.iter().take(self.max_topics).cloned().collect();
        let topics_truncated = all_topics.len().saturating_sub(self.max_topics);
        let mut seen_codes = BTreeSet::new();
        let mut entities = Vec::new();
        for (name, code) in &self.entity_map {
            if norm.contains(name.as_str()) && seen_codes.insert(code.clone()) {
                entities.push(code.clone());
            }
        }
        for entity in extract_entities(&norm) {
            let code = self.entity_code(&entity);
            if seen_codes.insert(code.clone()) {
                entities.push(code);
            }
        }
        if entities.is_empty() {
            entities.push(DEFAULT_ENTITY_CODE.into());
        }
        let flags = detect_flags(&norm);
        let zettel = Zettel {
            id: 0,
            entities,
            topics: if topics.is_empty() {
                vec!["note".into()]
            } else {
                topics
            },
            quote: norm.clone(),
            weight: infer_weight(&flags),
            emotions: detect_emotions(&norm),
            flags,
        };
        let header = AaakHeader {
            version: 1,
            wing: meta.wing.clone(),
            room: meta.room.clone(),
            date: meta.date.clone(),
            source: meta.source.clone(),
        };
        let document = AaakDocument {
            header,
            body: vec![AaakLine::Zettel(zettel.clone())],
            zettels: vec![zettel],
        };
        let rt = self.verify_roundtrip(text, &document);
        EncodeOutput {
            document,
            report: EncodeReport {
                topics_truncated,
                key_sentence_truncated: false,
                coverage: rt.coverage,
                lost_assertions: rt.lost,
            },
        }
    }

    pub fn decode(&self, document: &AaakDocument) -> String {
        document
            .zettel_lines()
            .iter()
            .map(|z| self.decode_zettel(z))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn decode_zettel(&self, zettel: &Zettel) -> String {
        if zettel.quote.is_empty() {
            return zettel
                .entities
                .iter()
                .map(|entity| {
                    self.entity_map
                        .get_by_right(entity)
                        .map(String::as_str)
                        .unwrap_or(entity.as_str())
                })
                .collect::<Vec<_>>()
                .join(" ");
        }
        let replacements: BTreeMap<&str, &str> = zettel
            .entities
            .iter()
            .filter_map(|entity| {
                self.entity_map
                    .get_by_right(entity)
                    .map(|name| (entity.as_str(), name.as_str()))
            })
            .collect();
        if replacements.is_empty() {
            return zettel.quote.clone();
        }
        replace_codes(&zettel.quote, &replacements)
    }

    fn entity_code(&self, entity: &str) -> String {
        self.entity_map
            .get_by_left(entity)
            .cloned()
            .unwrap_or_else(|| default_entity_code(entity))
    }

    pub fn verify_roundtrip(&self, original: &str, document: &AaakDocument) -> RoundtripReport {
        let decoded = normalize_whitespace(&self.decode(document)).to_lowercase();
        let assertions: Vec<String> = original
            .split([
                '.', '!', '?', ';', '\u{3002}', '\u{FF01}', '\u{FF1F}', '\u{FF1B}', '\u{FF0C}',
            ])
            .map(normalize_whitespace)
            .filter(|s| !s.is_empty())
            .collect();
        if assertions.is_empty() {
            return RoundtripReport {
                preserved: vec![],
                lost: vec![],
                coverage: 1.0,
            };
        }
        let (preserved, lost): (Vec<_>, Vec<_>) = assertions
            .into_iter()
            .partition(|a| decoded.contains(&a.to_lowercase()));
        let coverage = preserved.len() as f32 / (preserved.len() + lost.len()) as f32;
        RoundtripReport {
            preserved,
            lost,
            coverage,
        }
    }
}

pub(crate) fn normalize_whitespace(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace('"', "'")
        .trim()
        .into()
}

pub(crate) fn extract_entity_codes(normalized: &str) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut codes: Vec<String> = extract_entities(normalized)
        .into_iter()
        .map(|e| default_entity_code(&e))
        .filter(|c| seen.insert(c.clone()))
        .collect();
    if codes.is_empty() {
        codes.push(DEFAULT_ENTITY_CODE.into());
    }
    codes
}

pub(crate) fn extract_entities(text: &str) -> Vec<String> {
    extract_tokens(text, true)
}

pub(crate) fn extract_topics(text: &str) -> Vec<String> {
    extract_tokens(text, false)
}

fn extract_tokens(text: &str, entities: bool) -> Vec<String> {
    const STOP: &str = "the|and|for|with|over|based|this|that|was|use|why";
    let (mut seen, mut out) = (BTreeSet::new(), Vec::new());
    let mut push = |tok: String| {
        if seen.insert(tok.clone()) {
            out.push(tok);
        }
    };
    for (is_cjk, seg) in text_segments(text) {
        if is_cjk {
            extract_cjk_words(&seg, entities)
                .into_iter()
                .for_each(&mut push);
        } else if entities {
            if seg.len() >= 2 && seg.bytes().next().is_some_and(|b| b.is_ascii_uppercase()) {
                push(seg);
            }
        } else {
            let tok = seg.to_lowercase();
            if !tok.is_empty() && !STOP.split('|').any(|s| s == tok) {
                push(tok);
            }
        }
    }
    out
}

pub(crate) fn detect_flags(text: &str) -> Vec<String> {
    detect_signals(text, FLAG_TABLE, "CORE")
}

pub(crate) fn detect_emotions(text: &str) -> Vec<String> {
    detect_signals(text, EMOTION_TABLE, DEFAULT_EMOTION)
}

fn detect_signals(text: &str, table: &str, default: &str) -> Vec<String> {
    let lower = text.to_lowercase();
    let mut out: Vec<String> = table
        .lines()
        .filter_map(|l| l.split_once(':'))
        .filter(|(_, needles)| needles.split('|').any(|n| lower.contains(n)))
        .map(|(code, _)| code.into())
        .collect();
    if out.is_empty() {
        out.push(default.into());
    }
    out
}

pub(crate) fn infer_weight(flags: &[String]) -> u8 {
    if flags.iter().any(|f| f == "DECISION" || f == "PIVOT") {
        4
    } else if flags.iter().any(|f| f == "TECHNICAL") {
        3
    } else {
        2
    }
}

fn default_entity_code(entity: &str) -> String {
    let ascii: String = entity
        .chars()
        .filter(char::is_ascii_alphabetic)
        .take(3)
        .collect::<String>()
        .to_uppercase();
    if ascii.len() >= 3 {
        return ascii;
    }
    let h = entity.bytes().fold(0u64, |acc, b| {
        acc.wrapping_mul(31).wrapping_add(u64::from(b))
    });
    (0..3u64)
        .map(|i| (b'A' + (((h >> (i * 5)) & 0x1F) as u8) % 26) as char)
        .collect()
}

fn text_segments(text: &str) -> Vec<(bool, String)> {
    let (mut segs, mut cur, mut kind) = (Vec::new(), String::new(), None::<bool>);
    for ch in text.chars() {
        let next = if ch.is_ascii_alphanumeric() {
            Some(false)
        } else if matches!(ch, '\u{4E00}'..='\u{9FFF}' | '\u{3400}'..='\u{4DBF}' | '\u{F900}'..='\u{FAFF}')
        {
            Some(true)
        } else {
            None
        };
        if kind != next {
            if let Some(k) = kind.take() {
                if !cur.is_empty() {
                    segs.push((k, std::mem::take(&mut cur)));
                }
            }
            kind = next;
        }
        if next.is_some() {
            cur.push(ch);
        }
    }
    if let Some(k) = kind {
        if !cur.is_empty() {
            segs.push((k, cur));
        }
    }
    segs
}

fn extract_cjk_words(segment: &str, proper_nouns: bool) -> Vec<String> {
    const CJK_STOP: &str = "\u{6211}\u{4eec}|\u{4f60}\u{4eec}|\u{4ed6}\u{4eec}|\u{5979}\u{4eec}|\u{5b83}\u{4eec}|\u{8fd9}\u{4e2a}|\u{90a3}\u{4e2a}|\u{8fd9}\u{4e9b}|\u{90a3}\u{4e9b}|\u{4e3a}\u{4ec0}\u{4e48}|\u{600e}\u{4e48}|\u{4ec0}\u{4e48}|\u{56e0}\u{4e3a}|\u{6240}\u{4ee5}|\u{4f46}\u{662f}";
    let (mut seen, mut out) = (BTreeSet::new(), Vec::new());
    for tag in jieba().tag(segment, true) {
        let proper = tag.tag.starts_with("nr") || matches!(tag.tag, "ns" | "nt" | "nz");
        let keep = if proper_nouns {
            proper
        } else {
            !proper
                && matches!(tag.tag.as_bytes().first(), Some(b'n' | b'v' | b'a'))
                && !CJK_STOP.split('|').any(|s| s == tag.word)
        };
        if keep && tag.word.chars().count() >= 2 && seen.insert(tag.word.to_string()) {
            out.push(tag.word.to_string());
        }
    }
    out
}

fn replace_codes(quote: &str, replacements: &BTreeMap<&str, &str>) -> String {
    let mut replaced = String::with_capacity(quote.len());
    let mut token = String::new();
    for ch in quote.chars() {
        if ch.is_ascii_alphanumeric() {
            token.push(ch);
            continue;
        }
        flush_token(&mut replaced, &mut token, replacements);
        replaced.push(ch);
    }
    flush_token(&mut replaced, &mut token, replacements);
    replaced
}

fn flush_token(output: &mut String, token: &mut String, replacements: &BTreeMap<&str, &str>) {
    if token.is_empty() {
        return;
    }
    output.push_str(
        replacements
            .get(token.as_str())
            .copied()
            .unwrap_or(token.as_str()),
    );
    token.clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entity_aliases_encode_decode_and_preserve_superstrings() {
        let codec = AaakCodec::with_entity_aliases(BTreeMap::from([
            ("Kai".into(), "KAI".into()),
            ("PostgreSQL".into(), "PGS".into()),
            ("\u{5f20}\u{660e}".into(), "ZHM".into()),
        ]));
        let meta = AaakMeta {
            wing: "proj".into(),
            room: "arch".into(),
            date: "2026-12-13".into(),
            source: "test".into(),
        };

        let out = codec.encode(
            "Kai and Alice chose PostgreSQL for \u{5f20}\u{660e}.",
            &meta,
        );
        assert_eq!(
            out.document.zettels[0].entities,
            ["KAI", "PGS", "ZHM", "ALI"]
        );
        assert_eq!(
            codec.decode(&out.document),
            "Kai and Alice chose PostgreSQL for \u{5f20}\u{660e}."
        );

        let coded_doc = AaakDocument {
            header: out.document.header.clone(),
            body: vec![
                AaakLine::Zettel(Zettel {
                    id: 0,
                    entities: vec!["KAI".into(), "PGS".into()],
                    topics: vec!["db".into()],
                    quote: "KAI picked PGS over PGSDB.".into(),
                    weight: 4,
                    emotions: vec!["determ".into()],
                    flags: vec!["DECISION".into()],
                }),
                AaakLine::Zettel(Zettel {
                    id: 1,
                    entities: vec!["KAI".into(), "ZHM".into(), "UNK".into()],
                    topics: vec!["note".into()],
                    quote: String::new(),
                    weight: 2,
                    emotions: vec!["determ".into()],
                    flags: vec!["CORE".into()],
                }),
            ],
            zettels: Vec::new(),
        };
        assert_eq!(
            codec.decode(&coded_doc),
            "Kai picked PostgreSQL over PGSDB.\nKai \u{5f20}\u{660e} UNK"
        );
    }

    #[test]
    fn entity_aliases_avoid_chained_corruption_cjk_boundaries_and_empty_entries() {
        let codec = AaakCodec::with_entity_aliases(BTreeMap::from([
            ("PGS Engine".into(), "ENG".into()),
            ("PostgreSQL".into(), "PGS".into()),
            ("\u{5f20}\u{660e}".into(), "ZHM".into()),
            ("".into(), "BAD".into()),
            ("EmptyCode".into(), "".into()),
        ]));
        let meta = AaakMeta {
            wing: "proj".into(),
            room: "arch".into(),
            date: "2026-12-13".into(),
            source: "test".into(),
        };

        // Empty alias key must not spuriously match arbitrary lowercase text.
        let plain = codec.encode("plain lowercase note", &meta);
        assert_eq!(plain.document.zettels[0].entities, ["UNK"]);
        // Empty alias code must not break AAAK parsing.
        let empty_code_doc = codec.encode("EmptyCode note", &meta);
        assert!(AaakDocument::parse(&empty_code_doc.document.to_string()).is_ok());

        // Overlapping/chained aliases must decode in a single pass regardless of entity order.
        for entities in [
            vec!["ENG".into(), "PGS".into(), "ZHM".into()],
            vec!["PGS".into(), "ENG".into(), "ZHM".into()],
        ] {
            let doc = AaakDocument {
                header: plain.document.header.clone(),
                body: vec![AaakLine::Zettel(Zettel {
                    id: 0,
                    entities,
                    topics: vec!["db".into()],
                    quote: "ENG uses PGS\u{ff0c}ZHM\u{9009}\u{62e9}\u{4e86}PGS\u{3002}".into(),
                    weight: 3,
                    emotions: vec!["determ".into()],
                    flags: vec!["TECHNICAL".into()],
                })],
                zettels: Vec::new(),
            };
            assert_eq!(
                codec.decode(&doc),
                "PGS Engine uses PostgreSQL\u{ff0c}\u{5f20}\u{660e}\u{9009}\u{62e9}\u{4e86}PostgreSQL\u{3002}"
            );
        }
    }
}
