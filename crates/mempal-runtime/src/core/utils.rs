use std::collections::BTreeSet;
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use super::{
    anchor,
    slugs::{
        anchor_kind_slug, domain_slug, memory_kind_slug, provenance_slug, status_slug, tier_slug,
    },
    types::{
        AnchorKind, BootstrapIdentityParts, KnowledgeTier, MemoryDomain, MemoryKind, Provenance,
        SourceType, TaxonomyEntry, TunnelEndpoint,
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

pub fn build_drawer_id(wing: &str, room: Option<&str>, content: &str) -> String {
    format!(
        "drawer_{}_{}_{}",
        sanitize_component(wing),
        sanitize_component(room.unwrap_or(DEFAULT_ROOM)),
        sha256_hex_joined(&[content], 8)
    )
}

fn hash_bootstrap_id(
    wing: &str,
    room: Option<&str>,
    content: &str,
    p: BootstrapIdentityParts<'_>,
    source_file: Option<Option<&str>>,
) -> String {
    fn kv(h: &mut Sha256, k: &str, v: &str) {
        h.update([0]);
        h.update(k.as_bytes());
        h.update(b"=");
        h.update(v.as_bytes());
    }
    fn kv_sorted(h: &mut Sha256, k: &str, vals: &[String]) {
        let mut out: Vec<&str> = vals
            .iter()
            .map(|v| v.trim())
            .filter(|v| !v.is_empty())
            .collect();
        out.sort_unstable();
        kv(h, k, &out.join(","));
    }
    let mut h = Sha256::new();
    h.update(content.as_bytes());
    for (k, v) in [
        ("memory_kind", memory_kind_slug(p.memory_kind)),
        ("domain", domain_slug(p.domain)),
        ("field", p.field),
        ("anchor_kind", anchor_kind_slug(p.anchor_kind)),
        ("anchor_id", p.anchor_id),
        ("parent_anchor_id", p.parent_anchor_id.unwrap_or("")),
        (
            "provenance",
            p.provenance.map(provenance_slug).unwrap_or(""),
        ),
        ("statement", p.statement.unwrap_or("")),
        ("tier", p.tier.map(tier_slug).unwrap_or("")),
        ("status", p.status.map(status_slug).unwrap_or("")),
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
        kv_sorted(&mut h, "intent_tags", &hints.intent_tags);
        kv_sorted(&mut h, "workflow_bias", &hints.workflow_bias);
        kv_sorted(&mut h, "tool_needs", &hints.tool_needs);
    }
    if let Some(sf) = source_file {
        kv(
            &mut h,
            "source_file",
            sf.map(str::trim).filter(|v| !v.is_empty()).unwrap_or(""),
        );
    }
    format!(
        "drawer_{}_{}_{}",
        sanitize_component(wing),
        sanitize_component(room.unwrap_or(DEFAULT_ROOM)),
        &format!("{:x}", h.finalize())[..12]
    )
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

pub fn format_tunnel_endpoint(ep: &TunnelEndpoint) -> String {
    match ep.room.as_deref() {
        Some(room) if !room.is_empty() => format!("{}:{room}", ep.wing),
        _ => ep.wing.clone(),
    }
}

pub(crate) fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

pub fn current_timestamp() -> String {
    current_unix_secs().to_string()
}

pub fn knowledge_source_file(
    domain: &MemoryDomain,
    field: &str,
    tier: &KnowledgeTier,
    statement: &str,
) -> String {
    format!(
        "knowledge://{}/{}/{}/{}",
        domain_slug(domain).replace('_', "-"),
        slugify(field),
        tier_slug(tier),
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
