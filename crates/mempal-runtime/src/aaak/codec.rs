use std::collections::BTreeSet;
use std::sync::OnceLock;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SegKind {
    Ascii,
    Cjk,
}

#[derive(Debug, Clone)]
pub struct AaakCodec {
    max_topics: usize,
}

impl Default for AaakCodec {
    fn default() -> Self {
        Self {
            max_topics: DEFAULT_MAX_TOPICS,
        }
    }
}

impl AaakCodec {
    pub fn encode(&self, text: &str, meta: &AaakMeta) -> EncodeOutput {
        let normalized = normalize_whitespace(text);
        let all_topics = extract_topics(&normalized);
        let topics: Vec<String> = all_topics.iter().take(self.max_topics).cloned().collect();
        let topics_truncated = all_topics.len().saturating_sub(self.max_topics);
        let flags = detect_flags(&normalized);
        let zettel = Zettel {
            id: 0,
            entities: extract_entity_codes(&normalized),
            topics: if topics.is_empty() {
                vec!["note".into()]
            } else {
                topics
            },
            quote: normalized.clone(),
            weight: infer_weight(&flags),
            emotions: detect_emotions(&normalized),
            flags,
        };
        let document = AaakDocument {
            header: AaakHeader {
                version: 1,
                wing: meta.wing.clone(),
                room: meta.room.clone(),
                date: meta.date.clone(),
                source: meta.source.clone(),
            },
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
            .into_iter()
            .map(|z| {
                if z.quote.is_empty() {
                    z.entities.join(" ")
                } else {
                    z.quote
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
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
        .to_string()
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
    for (kind, seg) in text_segments(text) {
        let cands: Vec<String> = match (kind, entities) {
            (SegKind::Ascii, true) => (seg.len() >= 2
                && seg.bytes().next().is_some_and(|b| b.is_ascii_uppercase()))
            .then_some(seg)
            .into_iter()
            .collect(),
            (SegKind::Ascii, false) => {
                let tok = seg.to_lowercase();
                (!tok.is_empty() && !STOP.split('|').any(|s| s == tok))
                    .then_some(tok)
                    .into_iter()
                    .collect()
            }
            (SegKind::Cjk, _) => extract_cjk_words(&seg, entities),
        };
        for c in cands {
            if seen.insert(c.clone()) {
                out.push(c);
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

fn text_segments(text: &str) -> Vec<(SegKind, String)> {
    let mut segs = Vec::new();
    let (mut cur, mut kind) = (String::new(), None);
    for ch in text.chars() {
        let next = if ch.is_ascii_alphanumeric() {
            Some(SegKind::Ascii)
        } else if matches!(ch, '\u{4E00}'..='\u{9FFF}' | '\u{3400}'..='\u{4DBF}' | '\u{F900}'..='\u{FAFF}')
        {
            Some(SegKind::Cjk)
        } else {
            None
        };
        if kind != next {
            if let Some(k) = kind.take()
                && !cur.is_empty()
            {
                segs.push((k, std::mem::take(&mut cur)));
            }
            kind = next;
        }
        if next.is_some() {
            cur.push(ch);
        }
    }
    if let Some(k) = kind
        && !cur.is_empty()
    {
        segs.push((k, cur));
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
