//! Peek request/response types + orchestration.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use thiserror::Error;

use crate::cowork::claude::{claude_project_dir, latest_session_file, parse_jsonl_messages};
use crate::cowork::codex::{find_latest_session_for_cwd, parse_codex_jsonl};
use crate::dto;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tool {
    Claude,
    Codex,
    Auto,
}

impl Tool {
    pub fn from_str_ci(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "claude" | "claude-code" | "claude_code" => Some(Tool::Claude),
            "codex" | "codex-cli" | "codex_cli" | "codex-tui" | "codex-mcp-client" => {
                Some(Tool::Codex)
            }
            "auto" => Some(Tool::Auto),
            _ => None,
        }
    }
    pub fn from_target_str(s: &str) -> Option<Self> {
        Self::from_str_ci(s).filter(|t| *t != Tool::Auto)
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Tool::Claude => "claude",
            Tool::Codex => "codex",
            Tool::Auto => "auto",
        }
    }
    pub fn dir_name(self) -> &'static str {
        self.as_str()
    }
    pub fn partner(self) -> Option<Self> {
        match self {
            Tool::Claude => Some(Tool::Codex),
            Tool::Codex => Some(Tool::Claude),
            Tool::Auto => None,
        }
    }
}

dto! {
    struct PeekRequest {
        tool: Tool, limit: usize, since: Option<String>, cwd: PathBuf,
        caller_tool: Option<Tool>, home_override: Option<PathBuf>,
    }
    #[derive(Serialize, Deserialize)]
    struct PeekMessage { role: String, at: String, text: String }
    #[derive(Serialize, Deserialize)]
    struct PeekResponse {
        partner_tool: Tool, session_path: Option<String>, session_mtime: Option<String>,
        partner_active: bool, messages: Vec<PeekMessage>, truncated: bool,
    }
}

#[derive(Debug, Error)]
pub enum PeekError {
    #[error(
        "cannot infer partner; pass `tool` explicitly (client_info.name was missing or unrecognized)"
    )]
    CannotInferPartner,
    #[error("cannot peek your own session")]
    SelfPeek,
    #[error("I/O error reading session: {0}")]
    Io(#[from] std::io::Error),
    #[error("failed to parse session file: {0}")]
    Parse(String),
}

const ACTIVE_WINDOW: Duration = Duration::from_secs(30 * 60);

pub fn is_active(mtime: SystemTime) -> bool {
    let now = SystemTime::now();
    now.duration_since(mtime).is_ok_and(|d| d <= ACTIVE_WINDOW) || mtime > now
}

pub fn infer_partner(requested: Tool, caller_tool: Option<Tool>) -> Result<Tool, PeekError> {
    match requested {
        Tool::Claude | Tool::Codex => Ok(requested),
        Tool::Auto => caller_tool
            .and_then(Tool::partner)
            .ok_or(PeekError::CannotInferPartner),
    }
}

pub fn format_rfc3339(t: SystemTime) -> String {
    let secs = t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (y, m, d) = days_to_ymd((secs / 86400) as i64);
    let r = secs % 86400;
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        r / 3600,
        (r / 60) % 60,
        r % 60
    )
}

/// Howard Hinnant's civil_from_days: days since 1970-01-01 -> (year, month, day).
pub fn days_to_ymd(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (
        yoe as i64 + era * 400 + i64::from(m <= 2),
        m as u32,
        d as u32,
    )
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64;
    let m = u64::from(m);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + u64::from(d) - 1;
    era * 146_097 + (yoe * 365 + yoe / 4 - yoe / 100 + doy) as i64 - 719_468
}

pub(crate) fn parse_rfc3339(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 20 || [b[4], b[7], b[10], b[13], b[16]] != *b"--T::" {
        return None;
    }
    let u = |a, e| s.get(a..e)?.parse::<u32>().ok();
    let (year, month, day, hour, min, sec) = (
        s.get(0..4)?.parse::<i64>().ok()?,
        u(5, 7)?,
        u(8, 10)?,
        u(11, 13)?,
        u(14, 16)?,
        u(17, 19)?,
    );
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || min > 59 || sec > 60 {
        return None;
    }
    let mut i = 19;
    if b.get(i) == Some(&b'.') {
        i += 1;
        let start = i;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        if i == start {
            return None;
        }
    }
    let off: i64 = match *b.get(i)? {
        b'Z' if i + 1 == b.len() => 0,
        sign @ (b'+' | b'-') if i + 6 == b.len() && b[i + 3] == b':' => {
            let (oh, om) = (u(i + 1, i + 3)?, u(i + 4, i + 6)?);
            if oh > 23 || om > 59 {
                return None;
            }
            (if sign == b'+' { 1 } else { -1 }) * (oh as i64 * 3600 + om as i64 * 60)
        }
        _ => return None,
    };
    let days = days_from_civil(year, month, day);
    (days_to_ymd(days) == (year, month, day))
        .then_some(days * 86400 + hour as i64 * 3600 + min as i64 * 60 + sec as i64 - off)
}

pub(crate) fn make_peek_msg(val: &Value, role: &str, text: String) -> Option<PeekMessage> {
    (!text.is_empty()).then(|| PeekMessage {
        role: role.into(),
        at: val
            .get("timestamp")
            .and_then(Value::as_str)
            .unwrap_or("")
            .into(),
        text,
    })
}

pub(crate) fn parse_session_jsonl(
    path: &Path,
    since: Option<&str>,
    limit: usize,
    extract: fn(&Value) -> Option<PeekMessage>,
) -> Result<(Vec<PeekMessage>, bool), PeekError> {
    let cutoff = since
        .map(|raw| {
            parse_rfc3339(raw).ok_or_else(|| {
                PeekError::Parse(format!("invalid `since` RFC3339 timestamp: {raw}"))
            })
        })
        .transpose()?;
    let mut all = Vec::new();
    for line in BufReader::new(fs::File::open(path)?).lines() {
        let line = line?;
        if let Some(msg) = serde_json::from_str::<Value>(line.trim())
            .ok()
            .and_then(|val| extract(&val))
        {
            if !cutoff.is_some_and(|c| parse_rfc3339(&msg.at).is_some_and(|ts| ts <= c)) {
                all.push(msg);
            }
        }
    }
    let total = all.len();
    Ok((all.split_off(total.saturating_sub(limit)), total > limit))
}

pub fn peek_partner(req: PeekRequest) -> Result<PeekResponse, PeekError> {
    let target = infer_partner(req.tool, req.caller_tool)?;
    if req.caller_tool == Some(target) {
        return Err(PeekError::SelfPeek);
    }
    let home = req.home_override.map(Ok).unwrap_or_else(|| {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or_else(|| PeekError::Parse("HOME environment variable not set".into()))
    })?;
    type ParseFn = fn(&Path, Option<&str>, usize) -> Result<(Vec<PeekMessage>, bool), PeekError>;
    let (found, parse): (Option<(PathBuf, SystemTime)>, ParseFn) = match target {
        Tool::Claude => (
            latest_session_file(&claude_project_dir(&home, &req.cwd)),
            parse_jsonl_messages,
        ),
        Tool::Codex => (
            find_latest_session_for_cwd(&home.join(".codex/sessions"), &req.cwd.to_string_lossy())?,
            parse_codex_jsonl,
        ),
        Tool::Auto => unreachable!(),
    };
    let Some((path, mtime)) = found else {
        return Ok(PeekResponse {
            partner_tool: target,
            session_path: None,
            session_mtime: None,
            partner_active: false,
            messages: vec![],
            truncated: false,
        });
    };
    let (messages, truncated) = parse(&path, req.since.as_deref(), req.limit)?;
    Ok(PeekResponse {
        partner_tool: target,
        session_path: Some(path.to_string_lossy().into_owned()),
        session_mtime: Some(format_rfc3339(mtime)),
        partner_active: is_active(mtime),
        messages,
        truncated,
    })
}

#[cfg(test)]
pub(crate) fn cowork_fixture_path(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/cowork")
        .join(rel)
}

#[cfg(test)]
mod tests {
    use super::*;
    use Tool::{Auto, Claude, Codex};

    #[test]
    fn tool_parsing_partner_active_and_serialization() {
        for (items, ci, tgt) in [
            (
                "claude|claude-code| claude-code ",
                Some(Claude),
                Some(Claude),
            ),
            (
                "Codex|codex-cli|codex-tui|codex-mcp-client|Codex-MCP-Client|CODEX-MCP-CLIENT|\tcodex-mcp-client\n",
                Some(Codex),
                Some(Codex),
            ),
            ("AUTO|  AUTO  |auto|Auto", Some(Auto), None),
            ("other|bogus||   ", None, None),
        ] {
            for s in items.split('|') {
                assert_eq!(
                    (Tool::from_str_ci(s), Tool::from_target_str(s)),
                    (ci, tgt),
                    "{s}"
                );
            }
        }
        assert_eq!(infer_partner(Auto, Some(Claude)).unwrap(), Codex);
        assert_eq!(infer_partner(Auto, Some(Codex)).unwrap(), Claude);
        assert_eq!(infer_partner(Claude, Some(Codex)).unwrap(), Claude);
        let mk = |tool, caller_tool| PeekRequest {
            tool,
            limit: 30,
            since: None,
            cwd: PathBuf::from("/tmp"),
            caller_tool,
            home_override: None,
        };
        assert!(matches!(
            peek_partner(mk(Codex, Some(Codex))),
            Err(PeekError::SelfPeek)
        ));
        assert!(matches!(
            peek_partner(mk(Auto, None)),
            Err(PeekError::CannotInferPartner)
        ));
        let now = SystemTime::now();
        assert!(
            is_active(now - Duration::from_secs(600))
                && !is_active(now - Duration::from_secs(2700))
        );

        let json = serde_json::to_string(&PeekResponse {
            partner_tool: Codex,
            session_path: Some("/tmp/x.jsonl".into()),
            session_mtime: Some("2026-04-13T12:00:00Z".into()),
            partner_active: true,
            messages: vec![],
            truncated: false,
        })
        .unwrap();
        for n in [
            "partner_tool",
            "session_path",
            "partner_active",
            r#""partner_tool":"codex""#,
        ] {
            assert!(json.contains(n), "{n}");
        }
    }

    #[test]
    fn rfc3339_parsing_and_validation() {
        let utc = parse_rfc3339("2026-04-13T02:00:00Z").unwrap();
        let mid = parse_rfc3339("2026-04-13T02:30:00Z").unwrap();
        assert!(mid > utc && parse_rfc3339("2026-04-13T05:00:00Z").unwrap() > mid);
        let eqs = "2026-04-13T10:00:00+08:00|2026-04-12T21:00:00-05:00|2026-04-13T02:00:00.000Z|2026-04-13T02:00:00.999Z";
        for eq in eqs.split('|') {
            assert_eq!(parse_rfc3339(eq).unwrap(), utc, "{eq}");
        }
        let goods =
            "2024-02-29T00:00:00Z|2000-02-29T00:00:00Z|2025-04-30T00:00:00Z|2025-12-31T00:00:00Z";
        for good in goods.split('|') {
            assert!(parse_rfc3339(good).is_some(), "{good}");
        }
        let bads = "2026-02-31T00:00:00Z|2025-04-31T00:00:00Z|2025-06-31T00:00:00Z|2025-02-29T00:00:00Z|\
            1900-02-29T00:00:00Z||2026-04-13|2026-04-13T02:00:00|2026-04-13 02:00:00Z|\
            2026-04-13T02:00:00ZZ|2026-13-01T02:00:00Z|2026-04-13T25:00:00Z|2026-04-13T02:00:00.Z|\
            2026-04-13T02:00:00+0800";
        for bad in bads.split('|') {
            assert!(parse_rfc3339(bad).is_none(), "{bad}");
        }
    }
}
