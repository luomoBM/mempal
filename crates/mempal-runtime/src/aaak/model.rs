use std::fmt::{Display, Formatter};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::parse::parse_document;
use crate::dto;

dto! {
    #[derive(PartialEq, Eq, Serialize, Deserialize)]
    struct AaakMeta { wing: String, room: String, date: String, source: String }
    #[derive(PartialEq, Eq, Serialize, Deserialize)]
    struct AaakHeader { version: u8, wing: String, room: String, date: String, source: String }
    #[derive(PartialEq, Eq, Serialize, Deserialize)]
    struct Zettel {
        id: usize, entities: Vec<String>, topics: Vec<String>, quote: String,
        weight: u8, emotions: Vec<String>, flags: Vec<String>,
    }
    #[derive(PartialEq, Eq, Serialize, Deserialize)]
    struct Tunnel { left: usize, right: usize, label: String }
    #[derive(PartialEq, Eq, Serialize, Deserialize)]
    struct ArcLine { emotions: Vec<String> }
    #[derive(PartialEq, Eq, Serialize, Deserialize)]
    struct AaakDocument { header: AaakHeader, body: Vec<AaakLine>, zettels: Vec<Zettel> }
    #[derive(PartialEq, Serialize, Deserialize)]
    struct EncodeReport {
        topics_truncated: usize, key_sentence_truncated: bool,
        coverage: f32, lost_assertions: Vec<String>,
    }
    #[derive(PartialEq, Serialize, Deserialize)]
    struct EncodeOutput { document: AaakDocument, report: EncodeReport }
    #[derive(PartialEq, Serialize, Deserialize)]
    struct RoundtripReport { preserved: Vec<String>, lost: Vec<String>, coverage: f32 }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AaakLine {
    Zettel(Zettel),
    Tunnel(Tunnel),
    Arc(ArcLine),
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
                    let stars = "★".repeat(usize::from(z.weight.max(1)));
                    write!(
                        f,
                        "{}:{}|{}|\"{}\"|{stars}|{}|{}",
                        z.id,
                        z.entities.join("+"),
                        z.topics.join("_"),
                        z.quote.replace('"', "'"),
                        z.emotions.join("+"),
                        z.flags.join("+")
                    )?;
                }
                AaakLine::Tunnel(t) => write!(f, "T:{}<->{}|{}", t.left, t.right, t.label)?,
                AaakLine::Arc(a) => write!(f, "ARC:{}", a.emotions.join("->"))?,
            }
        }
        Ok(())
    }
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
