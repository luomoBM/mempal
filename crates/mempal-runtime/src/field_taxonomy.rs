#![warn(clippy::all)]

use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct FieldTaxonomyEntry {
    pub field: &'static str,
    pub domains: &'static [&'static str],
    pub description: &'static str,
    pub examples: &'static [&'static str],
}

macro_rules! taxonomy {
    ($(($field:literal, [$($dom:literal),+], $desc:literal, [$($ex:literal),+])),+ $(,)?) => {
        &[$(FieldTaxonomyEntry { field: $field, domains: &[$($dom),+], description: $desc, examples: &[$($ex),+] }),+]
    };
}

const FIELD_TAXONOMY: &[FieldTaxonomyEntry] = taxonomy![
    (
        "general",
        ["project", "agent", "skill", "global"],
        "Default fallback when no narrower field is known.",
        ["project decision", "miscellaneous operational note"]
    ),
    (
        "epistemics",
        ["global"],
        "Cross-domain reasoning rules about evidence, uncertainty, and belief updates.",
        [
            "evidence precedes assertion",
            "distinguish observation from inference"
        ]
    ),
    (
        "software-engineering",
        ["project", "skill"],
        "General software construction principles and project engineering constraints.",
        [
            "prefer executable feedback",
            "avoid changing unrelated behavior"
        ]
    ),
    (
        "debugging",
        ["project", "skill"],
        "Fault isolation, reproduction, diagnostics, and verification workflows.",
        [
            "reproduce before patching",
            "verify the specific failure path"
        ]
    ),
    (
        "tooling",
        ["project", "agent", "skill"],
        "Concrete tool behavior, CLI usage, environment constraints, and version notes.",
        ["cargo clippy invocation", "MCP client startup behavior"]
    ),
    (
        "research",
        ["project", "agent", "global"],
        "External information gathering, source evaluation, and evidence organization.",
        ["research-rs workflow", "source-backed literature summary"]
    ),
    (
        "writing",
        ["project", "skill"],
        "Technical writing, documentation structure, and explanation style.",
        ["design doc structure", "concise PR summary"]
    ),
    (
        "diary",
        ["agent"],
        "Agent diary rollups and session-level behavior memory.",
        ["daily agent rollup", "session handoff note"]
    ),
];

pub fn field_taxonomy() -> Vec<FieldTaxonomyEntry> {
    FIELD_TAXONOMY.to_vec()
}
