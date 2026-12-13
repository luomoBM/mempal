use std::collections::BTreeSet;

use super::model::{AaakDocument, AaakHeader, AaakLine, ArcLine, ParseError, Tunnel, Zettel};

pub(crate) const ALLOWED_FLAGS: &[&str] = &[
    "DECISION",
    "ORIGIN",
    "CORE",
    "PIVOT",
    "TECHNICAL",
    "SENSITIVE",
];

pub fn parse_document(input: &str) -> Result<AaakDocument, ParseError> {
    let mut lines = input.lines().filter(|l| !l.trim().is_empty());
    let header = parse_header(lines.next().ok_or(ParseError::MissingHeader)?)?;
    let (mut body, mut zettels, mut zids) = (Vec::new(), Vec::new(), BTreeSet::new());
    for line in lines {
        let parsed = if let Some(rest) = line.strip_prefix("T:") {
            parse_tunnel(rest).map(AaakLine::Tunnel)
        } else if let Some(rest) = line.strip_prefix("ARC:") {
            parse_arc(rest).map(AaakLine::Arc)
        } else {
            parse_zettel(line).and_then(|z| {
                zids.insert(z.id).then(|| {
                    zettels.push(z.clone());
                    AaakLine::Zettel(z)
                })
            })
        }
        .ok_or_else(|| ParseError::InvalidZettel(line.into()))?;
        body.push(parsed);
    }
    for line in &body {
        if let AaakLine::Tunnel(t) = line {
            if !zids.contains(&t.left) || !zids.contains(&t.right) {
                return Err(ParseError::InvalidZettel(format!(
                    "T:{}<->{}|{}",
                    t.left, t.right, t.label
                )));
            }
        }
    }
    Ok(AaakDocument {
        header,
        body,
        zettels,
    })
}

fn parse_header(line: &str) -> Result<AaakHeader, ParseError> {
    let parts: Vec<&str> = line.split('|').collect();
    let [ver, wing, room, date, source] = parts.as_slice() else {
        return Err(ParseError::InvalidHeader);
    };
    let version = ver
        .strip_prefix('V')
        .and_then(|v| v.parse::<u8>().ok())
        .ok_or(ParseError::InvalidVersion)?;
    Ok(AaakHeader {
        version,
        wing: (*wing).into(),
        room: (*room).into(),
        date: (*date).into(),
        source: (*source).into(),
    })
}

fn parse_zettel(line: &str) -> Option<Zettel> {
    let (id, rest) = line.split_once(':')?;
    let id = id.parse::<usize>().ok()?;
    let parts: Vec<&str> = rest.split('|').collect();
    let [ent, top, quo, wgt, emo, flg] = parts.as_slice() else {
        return None;
    };
    let (entities, topics, emotions, flags) = (
        split_field(ent, '+'),
        split_field(top, '_'),
        split_field(emo, '+'),
        split_field(flg, '+'),
    );
    let quote = quo.strip_prefix('"')?.strip_suffix('"')?.to_string();
    let stars = wgt.chars().count();
    let valid = !entities.is_empty()
        && entities
            .iter()
            .all(|e| e.len() == 3 && e.bytes().all(|b| b.is_ascii_uppercase()))
        && !topics.is_empty()
        && wgt.chars().all(|c| c == '★')
        && (1..=5).contains(&stars)
        && !emotions.is_empty()
        && emotions.iter().all(|e| is_emotion_code(e))
        && !flags.is_empty()
        && flags.iter().all(|f| ALLOWED_FLAGS.contains(&f.as_str()));
    valid.then_some(Zettel {
        id,
        entities,
        topics,
        quote,
        weight: stars as u8,
        emotions,
        flags,
    })
}

fn parse_tunnel(rest: &str) -> Option<Tunnel> {
    let (pair, label) = rest.split_once('|')?;
    let (l, r) = (!label.trim().is_empty()).then(|| pair.split_once("<->"))??;
    Some(Tunnel {
        left: l.parse().ok()?,
        right: r.parse().ok()?,
        label: label.into(),
    })
}

fn parse_arc(rest: &str) -> Option<ArcLine> {
    let emotions: Vec<String> =
        (!rest.is_empty()).then(|| rest.split("->").map(str::to_string).collect())?;
    (!emotions.is_empty() && emotions.iter().all(|e| is_emotion_code(e)))
        .then_some(ArcLine { emotions })
}

fn split_field(raw: &str, sep: char) -> Vec<String> {
    raw.split(sep)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn is_emotion_code(raw: &str) -> bool {
    (3..=7).contains(&raw.len()) && raw.bytes().all(|b| b.is_ascii_lowercase())
}
