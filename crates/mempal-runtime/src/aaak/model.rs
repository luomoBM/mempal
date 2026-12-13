use std::fmt::{Display, Formatter};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::parse::parse_document;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AaakMeta {
    pub wing: String,
    pub room: String,
    pub date: String,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AaakHeader {
    pub version: u8,
    pub wing: String,
    pub room: String,
    pub date: String,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Zettel {
    pub id: usize,
    pub entities: Vec<String>,
    pub topics: Vec<String>,
    pub quote: String,
    pub weight: u8,
    pub emotions: Vec<String>,
    pub flags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tunnel {
    pub left: usize,
    pub right: usize,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArcLine {
    pub emotions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AaakLine {
    Zettel(Zettel),
    Tunnel(Tunnel),
    Arc(ArcLine),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AaakDocument {
    pub header: AaakHeader,
    pub body: Vec<AaakLine>,
    pub zettels: Vec<Zettel>,
}

impl AaakDocument {
    pub fn parse(input: &str) -> Result<Self, ParseError> {
        parse_document(input)
    }

    pub fn zettel_lines(&self) -> Vec<Zettel> {
        if self.body.is_empty() {
            return self.zettels.clone();
        }
        self.body
            .iter()
            .filter_map(|l| match l {
                AaakLine::Zettel(z) => Some(z.clone()),
                _ => None,
            })
            .collect()
    }
}

impl Display for AaakDocument {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        let h = &self.header;
        writeln!(
            f,
            "V{}|{}|{}|{}|{}",
            h.version, h.wing, h.room, h.date, h.source
        )?;
        let fallback: Vec<AaakLine>;
        let lines: &[AaakLine] = if self.body.is_empty() {
            fallback = self.zettels.iter().cloned().map(AaakLine::Zettel).collect();
            &fallback
        } else {
            &self.body
        };
        for (i, line) in lines.iter().enumerate() {
            if i > 0 {
                writeln!(f)?;
            }
            match line {
                AaakLine::Zettel(z) => {
                    let (ent, top, q, stars, emo, flg) = (
                        z.entities.join("+"),
                        z.topics.join("_"),
                        z.quote.replace('"', "'"),
                        "★".repeat(usize::from(z.weight.max(1))),
                        z.emotions.join("+"),
                        z.flags.join("+"),
                    );
                    write!(f, "{}:{ent}|{top}|\"{q}\"|{stars}|{emo}|{flg}", z.id)?;
                }
                AaakLine::Tunnel(t) => write!(f, "T:{}<->{}|{}", t.left, t.right, t.label)?,
                AaakLine::Arc(a) => write!(f, "ARC:{}", a.emotions.join("->"))?,
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EncodeReport {
    pub topics_truncated: usize,
    pub key_sentence_truncated: bool,
    pub coverage: f32,
    pub lost_assertions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EncodeOutput {
    pub document: AaakDocument,
    pub report: EncodeReport,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoundtripReport {
    pub preserved: Vec<String>,
    pub lost: Vec<String>,
    pub coverage: f32,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ParseError {
    #[error("missing AAAK header")]
    MissingHeader,
    #[error("invalid AAAK header")]
    InvalidHeader,
    #[error("invalid version marker")]
    InvalidVersion,
    #[error("invalid zettel line: {0}")]
    InvalidZettel(String),
}
