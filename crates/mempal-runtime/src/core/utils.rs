use std::collections::BTreeSet;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Context;
use sha2::{Digest, Sha256};

pub use super::db::{current_timestamp, format_tunnel_endpoint};
use super::{
    anchor,
    db::Database,
    types::{
        AnchorKind, BootstrapIdentityParts, KnowledgeTier, MemoryDomain, MemoryKind, Provenance,
        SourceType, TaxonomyEntry,
    },
};

pub const DEFAULT_ROOM: &str = "default";

pub(crate) fn sha256_hex_joined(parts: &[&str], hex_len: usize) -> String {
    let mut h = Sha256::new();
    for (i, part) in parts.iter().enumerate() {
        if i > 0 {
            h.update([0]);
        }
        h.update(part.as_bytes());
    }
    format!("{:x}", h.finalize())[..hex_len].to_string()
}

pub(crate) fn hashed_id(prefix: &str, hex_len: usize, parts: &[&str]) -> String {
    format!("{prefix}_{}", sha256_hex_joined(parts, hex_len))
}

fn format_drawer_id(wing: &str, room: Option<&str>, hex: &str) -> String {
    format!(
        "drawer_{}_{}_{hex}",
        sanitize_component(wing),
        sanitize_component(room.unwrap_or(DEFAULT_ROOM))
    )
}

pub fn build_drawer_id(wing: &str, room: Option<&str>, content: &str) -> String {
    format_drawer_id(wing, room, &sha256_hex_joined(&[content], 8))
}

fn hash_bootstrap_id(
    wing: &str,
    room: Option<&str>,
    content: &str,
    p: BootstrapIdentityParts<'_>,
    source_file: Option<Option<&str>>,
) -> String {
    let mut h = Sha256::new();
    let kv = |h: &mut Sha256, k: &str, v: &str| {
        h.update([0]);
        h.update(k.as_bytes());
        h.update(b"=");
        h.update(v.as_bytes());
    };
    let kv_sorted = |h: &mut Sha256, k: &str, vals: &[String]| {
        let mut out: Vec<&str> = vals
            .iter()
            .map(|v| v.trim())
            .filter(|v| !v.is_empty())
            .collect();
        out.sort_unstable();
        kv(h, k, &out.join(","));
    };
    h.update(content.as_bytes());
    for (k, v) in [
        ("memory_kind", p.memory_kind.as_str()),
        ("domain", p.domain.as_str()),
        ("field", p.field),
        ("anchor_kind", p.anchor_kind.as_str()),
        ("anchor_id", p.anchor_id),
        ("parent_anchor_id", p.parent_anchor_id.unwrap_or("")),
        ("provenance", p.provenance.map_or("", Provenance::as_str)),
        ("statement", p.statement.unwrap_or("")),
        ("tier", p.tier.map_or("", KnowledgeTier::as_str)),
        ("status", p.status.map_or("", |s| s.as_str())),
        ("scope_constraints", p.scope_constraints.unwrap_or("")),
    ] {
        kv(&mut h, k, v);
    }
    for (k, v) in [
        ("supporting_refs", p.supporting_refs),
        ("counterexample_refs", p.counterexample_refs),
        ("teaching_refs", p.teaching_refs),
        ("verification_refs", p.verification_refs),
    ] {
        kv_sorted(&mut h, k, v);
    }
    if let Some(hints) = p.trigger_hints {
        for (k, v) in [
            ("intent_tags", &hints.intent_tags),
            ("workflow_bias", &hints.workflow_bias),
            ("tool_needs", &hints.tool_needs),
        ] {
            kv_sorted(&mut h, k, v);
        }
    }
    if let Some(sf) = source_file {
        let sf = sf.map(str::trim).filter(|v| !v.is_empty()).unwrap_or("");
        kv(&mut h, "source_file", sf);
    }
    format_drawer_id(wing, room, &format!("{:x}", h.finalize())[..12])
}

pub(crate) fn evidence_identity_parts<'a>(
    field: &'a str,
    anchor_kind: &'a AnchorKind,
    anchor_id: &'a str,
    parent_anchor_id: Option<&'a str>,
    provenance: &'a Provenance,
) -> BootstrapIdentityParts<'a> {
    BootstrapIdentityParts {
        memory_kind: &MemoryKind::Evidence,
        domain: &MemoryDomain::Project,
        field,
        anchor_kind,
        anchor_id,
        parent_anchor_id,
        provenance: Some(provenance),
        statement: None,
        tier: None,
        status: None,
        supporting_refs: &[],
        counterexample_refs: &[],
        teaching_refs: &[],
        verification_refs: &[],
        scope_constraints: None,
        trigger_hints: None,
    }
}

pub fn build_bootstrap_drawer_id_from_parts(
    wing: &str,
    room: Option<&str>,
    content: &str,
    parts: BootstrapIdentityParts<'_>,
) -> String {
    hash_bootstrap_id(wing, room, content, parts, None)
}

pub fn build_bootstrap_drawer_id_from_parts_with_source_file(
    wing: &str,
    room: Option<&str>,
    content: &str,
    parts: BootstrapIdentityParts<'_>,
    source_file: Option<&str>,
) -> String {
    hash_bootstrap_id(wing, room, content, parts, Some(source_file))
}

pub fn build_bootstrap_evidence_drawer_id(
    wing: &str,
    room: Option<&str>,
    content: &str,
    source_type: &SourceType,
    source_file: Option<&str>,
) -> String {
    let d = anchor::bootstrap_defaults(source_type);
    let parts = evidence_identity_parts(
        &d.field,
        &d.anchor_kind,
        &d.anchor_id,
        d.parent_anchor_id.as_deref(),
        &d.provenance,
    );
    hash_bootstrap_id(wing, room, content, parts, Some(source_file))
}

pub fn build_triple_id(subject: &str, predicate: &str, object: &str) -> String {
    let pref = |v: &str| {
        let p: String = sanitize_component(v).chars().take(8).collect();
        if p.is_empty() { "x".into() } else { p }
    };
    format!(
        "triple_{}_{}_{}",
        pref(subject),
        pref(predicate),
        sha256_hex_joined(&[subject, predicate, object], 8)
    )
}

pub(crate) fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

pub(crate) fn current_unix_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos())
}

pub fn knowledge_source_file(
    domain: &MemoryDomain,
    field: &str,
    tier: &KnowledgeTier,
    statement: &str,
) -> String {
    format!(
        "knowledge://{}/{}/{}/{}",
        domain.as_str().replace('_', "-"),
        slugify(field),
        tier.as_str(),
        slugify(statement)
    )
}

pub fn source_file_or_synthetic(drawer_id: &str, source_file: Option<&str>) -> String {
    source_file
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("mempal://drawer/{drawer_id}"))
}

pub(crate) fn best_taxonomy_match<'a>(
    text: &str,
    wing: Option<&str>,
    taxonomy: &'a [TaxonomyEntry],
) -> Option<(&'a TaxonomyEntry, Vec<String>)> {
    let norm = text.to_lowercase();
    let terms: BTreeSet<&str> = norm
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();
    taxonomy
        .iter()
        .filter(|e| wing.is_none_or(|w| e.wing == w))
        .filter_map(|e| {
            let m: Vec<String> = e
                .keywords
                .iter()
                .map(|k| k.trim().to_lowercase())
                .filter(|k| {
                    !k.is_empty() && (terms.contains(k.as_str()) || norm.contains(k.as_str()))
                })
                .collect();
            (!m.is_empty()).then_some((e, m))
        })
        .max_by(|(le, lm), (re, rm)| {
            let sum = |v: &[String]| v.iter().map(String::len).sum::<usize>();
            lm.len()
                .cmp(&rm.len())
                .then_with(|| sum(lm).cmp(&sum(rm)))
                .then_with(|| le.keywords.len().cmp(&re.keywords.len()))
        })
}

pub fn route_room_from_taxonomy(content: &str, wing: &str, taxonomy: &[TaxonomyEntry]) -> String {
    best_taxonomy_match(content, Some(wing), taxonomy)
        .map(|(e, _)| e.room.as_str())
        .filter(|r| !r.trim().is_empty())
        .unwrap_or(DEFAULT_ROOM)
        .to_string()
}

pub(crate) fn trim_non_empty(values: &[String]) -> Vec<String> {
    values
        .iter()
        .map(|v| v.trim())
        .filter(|v| !v.is_empty())
        .map(str::to_string)
        .collect()
}

fn sanitize_component(value: &str) -> String {
    value
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect()
}

pub fn append_audit_json(db: &Database, entry: &serde_json::Value) -> anyhow::Result<()> {
    let path = db
        .path()
        .parent()
        .map_or_else(|| PathBuf::from("audit.jsonl"), |p| p.join("audit.jsonl"));
    let mut line = serde_json::to_string(entry).context("failed to serialize audit log entry")?;
    line.push('\n');
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| format!("failed to open audit log {}", path.display()))?;
    file.write_all(line.as_bytes())
        .with_context(|| format!("failed to write audit log {}", path.display()))
}

pub fn append_audit_entry(
    db: &Database,
    ts_key: &str,
    command: &str,
    details: &serde_json::Value,
) -> anyhow::Result<()> {
    append_audit_json(
        db,
        &serde_json::json!({
            ts_key: current_timestamp(),
            "command": command,
            "details": details,
        }),
    )
}

fn slugify(value: &str) -> String {
    let (mut slug, mut prev_dash) = (String::new(), false);
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash {
            slug.push('-');
            prev_dash = true;
        }
    }
    let t = slug.trim_matches('-');
    if t.is_empty() { "x".into() } else { t.into() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn append_audit_preserves_ts_timestamp_and_raw_shapes() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("palace.db")).unwrap();
        append_audit_entry(
            &db,
            "ts",
            "knowledge_distill",
            &serde_json::json!({"id": "d1"}),
        )
        .unwrap();
        append_audit_entry(
            &db,
            "timestamp",
            "delete",
            &serde_json::json!({"drawer_id": "d1"}),
        )
        .unwrap();
        append_audit_json(
            &db,
            &serde_json::json!({"timestamp": "123", "command": "ingest", "wing": "w"}),
        )
        .unwrap();

        let raw = std::fs::read_to_string(dir.path().join("audit.jsonl")).unwrap();
        let rows: Vec<serde_json::Value> = raw
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(rows.len(), 3);
        assert!(rows[0].get("ts").is_some() && rows[0].get("timestamp").is_none());
        assert_eq!(rows[0]["command"], "knowledge_distill");
        assert_eq!(rows[0]["details"]["id"], "d1");
        assert!(rows[1].get("timestamp").is_some() && rows[1].get("ts").is_none());
        assert_eq!(rows[1]["command"], "delete");
        assert_eq!(rows[1]["details"]["drawer_id"], "d1");
        assert_eq!(rows[2]["command"], "ingest");
        assert_eq!(rows[2]["wing"], "w");
    }

    #[test]
    fn append_audit_json_does_not_corrupt_jsonl_under_concurrency() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("palace.db");
        let _init = Database::open(&db_path).unwrap();
        let threads = 6usize;
        let per_thread = 60usize;
        std::thread::scope(|s| {
            for t in 0..threads {
                let p = db_path.clone();
                s.spawn(move || {
                    let db = Database::open(&p).unwrap();
                    for i in 0..per_thread {
                        append_audit_entry(
                            &db,
                            "timestamp",
                            "concurrent_test",
                            &serde_json::json!({
                                "thread": t,
                                "seq": i,
                                "payload": "0123456789abcdef0123456789abcdef",
                            }),
                        )
                        .unwrap();
                    }
                });
            }
        });
        let raw = std::fs::read_to_string(dir.path().join("audit.jsonl")).unwrap();
        let lines: Vec<&str> = raw.lines().collect();
        assert_eq!(lines.len(), threads * per_thread);
        for (idx, line) in lines.iter().enumerate() {
            let parsed: serde_json::Value = serde_json::from_str(line)
                .unwrap_or_else(|e| panic!("corrupted audit.jsonl line {idx}: {e}: {line:?}"));
            assert_eq!(parsed["command"], "concurrent_test");
        }
    }
}
