spec: task
name: "P119: compact read payloads for search, brief, context, resume"
inherits: project
tags: [mcp, payload, token-budget, search, brief, context, resume]
estimate: 1d
---

## Intent

After P118 each result is sent once, but the high-frequency read tools still
spend most of their tokens on noise. Live probe, 2026-12-12 (`mempal serve --mcp`,
real palace):

- `mempal_search` (5 hits): 17,937 chars. Each hit carries `topics`, a raw
  token dump that includes stopwords and fragments (`"to"`, `"s"`, `"by"`,
  `"on"`, `"no"`), a repeated per-hit `route` object (identical for every hit
  of one query), `null` fields (`room`), and a 17-digit `similarity` float.
- `mempal_brief`: 18,778 chars, including `*_count` fields that merely restate
  array lengths.
- Null, empty-array and empty-object fields appear throughout all four tools.

P119 makes compact output the default for `mempal_search`, `mempal_brief`,
`mempal_context` and `mempal_resume`, and keeps the full pre-P119 field set
behind an explicit `verbose=true` request flag. It depends on P118 (single
payload wrapper) and precedes P120 and P121.

This deliberately amends two earlier on-wire contracts, so it is a behavior
change and is called out here:

- P7 ("every search result carries the five AAAK-derived signals") now holds
  only in verbose mode. In compact mode `entities`, `flags`, `emotions` and
  `importance_stars` are present when non-empty; `topics` is dropped.
- P110 ("`tunnel_hints` is always serialized") now holds only in verbose mode.
  Its reason was the outputSchema `required` list, which P118 removed.

## Decisions

- `SearchRequest`, `BriefMcpRequest`, `ContextRequest` and `ResumeRequest` gain
  `verbose: Option<bool>`. Absent or `false` means compact; `true` means the
  exact pre-P119 field set.
- Compaction is one pure post-serialization pass over `serde_json::Value`,
  selected by a payload shape carried by the P118 wrapper (typed DTOs and the
  `*_json_for_test` helpers keep returning the full typed value). Working name:
  `render_payload(value, shape) -> Value`.
- Generic rule, all four tools: recursively remove `null`, empty arrays and
  empty objects from nested values. Top-level keys are never removed, so an
  empty `results: []` or `sections: []` is still an explicit "nothing found".
- Search shape additionally:
  - drop per-hit `topics`;
  - hoist `route` to one top-level `route` (the router output is per query, so
    it is identical across hits); if hits ever disagree, keep per-hit `route`
    for the disagreeing hits;
  - round `similarity` to 3 decimals;
  - never remove `drawer_id` or `source_file` (project citation invariant).
- Brief shape additionally: drop `summary.key_fact_count`, `evidence_count`,
  `card_count`, `unresolved_count`, `uncertainty_count`; keep `narrative`.
- Context and resume shapes use only the generic rule.
- Compact output must remain valid JSON and parseable by the same clients;
  this is pruning, not a new format. A line-oriented text format is an
  evaluated future candidate, not part of P119.
- Test seams: `render_payload` as a pure unit seam; handler-to-contents tests
  for search and brief using the P118 single-content seam.
- Measured goal: for a fixed fixture of 5 hits, compact search text is at most
  60% of the verbose bytes.

## Boundaries

### Allowed Changes
- crates/mempal-mcp-server/src/server.rs
- crates/mempal-mcp-server/src/tools.rs
- crates/mempal-mcp-server/src/output.rs
- crates/mempal-mcp-server/src/compact.rs
- crates/mempal-mcp-protocol/src/lib.rs
- specs/p119-compact-read-payloads.spec.md
- docs/plans/2026-12-12-p119-compact-read-payloads.md
- specs/p110-public-issue-compatibility.spec.md
- AGENTS.md
- CLAUDE.md

### Forbidden
- Do not change search ranking, routing, context assembly, brief organization,
  gates, storage or schema v9; only serialization of the response changes.
- Do not prune `drawer_id`, `source_file`, citation objects or `card_id` in
  either mode.
- Do not change CLI output (`mempal search`, `mempal brief`, ...); only MCP.
- Do not add an LLM dependency, a new wire format, or private compression syntax.
- Do not apply compaction to write/admin tools in this P.

## Acceptance Criteria

Rule: compact-default  Compact is the default and smaller

Scenario: compact search is at most 60% of verbose bytes
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_compact_search_is_at_most_sixty_percent_of_verbose
  Given a fixture palace and a query with 5 hits
  When mempal_search runs once with verbose=false and once with verbose=true
  Then the compact text length is at most 60% of the verbose text length

Scenario: compact search drops topics and hoists route once
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_compact_search_drops_topics_and_hoists_route
  Given a fixture palace and a query with several hits
  When mempal_search runs in compact mode
  Then no hit contains `topics`
  And exactly one top-level `route` object exists
  And no hit contains `route` while all hits share the same route

Scenario: compact search keeps citation fields
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_compact_search_keeps_citation_fields
  Given a fixture palace with hits whose `room` is null
  When mempal_search runs in compact mode
  Then every hit still has `drawer_id` and `source_file`
  And `room` is absent for hits where it was null

Rule: verbose-parity  verbose=true restores the full pre-P119 field set

Scenario: verbose search keeps the five signals and tunnel_hints
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_verbose_search_keeps_signals_and_tunnel_hints
  Given a fixture palace
  When mempal_search runs with verbose=true
  Then every hit contains `entities`, `topics`, `flags`, `emotions`, `importance_stars` and `tunnel_hints`
  And the field set equals the serialized typed DTO

Scenario: verbose brief keeps count fields
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_verbose_brief_keeps_summary_counts
  Given a fixture palace
  When mempal_brief runs with verbose=true
  Then `summary` contains all five `*_count` fields
  And compact mode omits them while keeping `summary.narrative`

Rule: generic-pruning  Pruning is safe and structural

Scenario: pruning removes nested nulls and empties but never top-level keys
  Test:
    Package: mempal-mcp-server
    Filter: server::compact::tests::test_render_payload_prunes_nested_but_keeps_top_level
  Given a value with nested null, empty array and empty object fields and an empty top-level `results`
  When render_payload runs with the generic shape
  Then nested null/empty fields are gone
  And the top-level `results: []` is preserved

Scenario: no-hit search still reports an explicit empty result
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_compact_search_with_no_hits_keeps_empty_results
  Given a palace with no matching drawer
  When mempal_search runs in compact mode
  Then the payload contains `results: []`

Scenario: context and resume accept verbose and prune
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_context_and_resume_compact_vs_verbose
  Given a fixture palace
  When mempal_context and mempal_resume run in both modes
  Then compact output has no nested null/empty fields
  And verbose output equals the typed DTO serialization

Scenario: non-boolean verbose is rejected
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_non_boolean_verbose_is_rejected
  Given a search request with `verbose: "yes"`
  When it is deserialized through the tool request seam
  Then it fails with invalid_params

Scenario: similarity is rounded to three decimals in compact mode only
  Test:
    Package: mempal-mcp-server
    Filter: server::compact::tests::test_search_shape_rounds_similarity_to_three_decimals
  Given a hit with similarity 0.123456789
  When render_payload runs with the search shape in compact mode and in verbose mode
  Then compact shows 0.123 and verbose keeps 0.123456789

Scenario: request DTOs expose the verbose flag
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_read_tool_requests_accept_verbose_flag
  Given search, brief, context and resume requests with `verbose: true`
  When each is deserialized
  Then all four accept the flag and default to compact when it is absent

## Out of Scope

Evaluated and recorded for later, not implemented here:

- Mem-Forever style provenance levels (user verbatim vs model inference):
  `memory_kind` (evidence/knowledge) and `provenance` partly cover this; a
  compact one-glyph marker is a candidate.
- Delete tombstone hints: `mempal_delete` could return a one-line tombstone
  note; needs its own spec.
- A line-oriented text format (`tier | statement | ref`): rejected as default
  for now because it forfeits JSON parseability for existing clients.
- Compaction of other tools (kg, tunnels, fact_check, cowork, phase3).
