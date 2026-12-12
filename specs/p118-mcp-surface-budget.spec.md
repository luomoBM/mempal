spec: task
name: "P118: MCP surface budget and single-payload tool results"
inherits: project
tags: [mcp, schema, token-budget, rmcp, observability]
estimate: 1d
---

## Intent

Every MCP client pays a fixed handshake cost before the first useful call:
`tools/list` plus server `instructions`. A live probe of the installed
`mempal serve --mcp` on 2026-12-12 measured about 105K chars (~26K tokens):

- `tools/list`: 83,024 compact chars for 26 tools.
- `instructions`: 21,915 chars (P120 addresses this).
- `outputSchema` alone is 49,592 chars, 60% of `tools/list`, present on all 26
  tools. `mempal_phase3` is 15,392 chars (12,512 of them outputSchema) and
  `mempal_cowork_bus` is 10,991 (6,597 outputSchema).
- Every tool result is sent twice. rmcp's `Json<T>` return wrapper emits both a
  text content block and `structuredContent`, e.g. `mempal_search` 17,937 +
  18,252 chars and `mempal_brief` 18,778 + 18,823 chars for the same data.
- The outputSchema/structuredContent pair is also a recurring bug source
  (commit 0185e47 had to stop requiring skip-when-empty fields in the
  `mempal_resume` outputSchema; P110 added `tunnel_hints` always-on-wire only to
  satisfy a required list).

P118 is the non-breaking first step of the MCP optimization series
(P118 -> P119 -> P120 -> P121). It changes no tool name, no request field, and
no response field. It only changes how results are framed and how input schemas
are serialized, and adds a budget test that locks the gain in.

## Decisions

- Add a crate-local tuple wrapper in `mempal-mcp-server` (working name
  `McpOut<T>(pub T)`; it must NOT be named `Json`). It implements rmcp
  `IntoContents` and yields exactly one text `Content` holding compact
  `serde_json::to_string(&T)`. It produces no `structuredContent`.
- All 26 tool handlers return `McpOut<T>` instead of `rmcp::Json<T>`. rmcp
  1.3's `#[tool]` macro only derives an `outputSchema` when the return type's
  last path segment is `Json`, so every `outputSchema` disappears without any
  per-tool schema code. `*_json_for_test` helpers keep returning the typed DTO
  via `.0`.
- Input schemas are compressed once, when the tool router is constructed, by
  post-processing the public `ToolRouter.map[..].attr.input_schema`:
  - remove `$schema`, `title`, `default: null`, and integer `format` values;
  - collapse `type: [X, "null"]` to `X` and `anyOf: [S, {type: null}]` to `S`;
    optionality is already expressed by the `required` list;
  - recurse into `properties`, `items`, `$defs`/`definitions`, `oneOf`, `anyOf`
    and `allOf`.
- Compression must not change validation semantics: the same fields stay
  `required`, enum value sets are unchanged, and previously valid requests
  (including explicit `null` for an optional field) remain accepted. Rejecting
  `null` is NOT part of this change, because the server deserializes into
  `Option<T>` fields regardless of what the advertised schema says.
- The existing P110 intent stays in force: no `uint*` formats appear in any
  advertised schema.
- Budget: with no `outputSchema` and compressed inputs, the compact JSON of
  `tool_router.list_all()` must be at most 30,000 chars (at least 60% below the
  83,024 baseline). The budget test prints a per-tool size table under
  `--nocapture` so later P-specs can ratchet the number down.
- P110's "`tunnel_hints` is always serialized" rule is unaffected here: the DTO
  still serializes it. P119 later scopes that rule to verbose mode.
- Test seams: reuse the existing `tool_router.list_all()` seam for schema
  assertions; add one seam that converts a handler result into rmcp contents
  and asserts the framing. No new public API is added for tests beyond the
  wrapper itself.

## Boundaries

### Allowed Changes
- crates/mempal-mcp-server/src/server.rs
- crates/mempal-mcp-server/src/tools.rs
- crates/mempal-mcp-server/src/lib.rs
- crates/mempal-mcp-server/src/output.rs
- specs/p118-mcp-surface-budget.spec.md
- docs/plans/2026-12-12-p118-mcp-surface-budget.md
- AGENTS.md
- CLAUDE.md

### Forbidden
- Do not rename, add, or remove any MCP tool.
- Do not change any request or response field, field value, or action name.
- Do not change `instructions` / `MEMORY_PROTOCOL` (P120).
- Do not touch the deterministic engines: search ranking, context assembly,
  knowledge gates, storage, schema v9.
- Do not add an LLM dependency or adopt any private compression syntax
  (iLang/IML).
- Do not hand-edit generated schemas per tool; compression is one generic pass.

## Acceptance Criteria

Rule: single-payload  A tool result carries its data exactly once

Scenario: tool results emit exactly one text content and no structured content
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_tool_results_emit_single_text_content
  Given a stub server with at least one drawer
  When mempal_search, mempal_brief, mempal_status and mempal_doctor results are converted to rmcp tool results
  Then each result has exactly one text content block
  And `structured_content` is absent
  And the text parses as the same JSON the typed DTO serializes to

Scenario: no tool advertises an outputSchema
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_no_tool_advertises_output_schema
  Given the registered tool router
  When every tool from list_all() is inspected
  Then none has an `output_schema`

Rule: schema-budget  The advertised tool surface stays inside a fixed budget

Scenario: tools/list stays within the budget
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_mcp_surface_budget
  Given the registered tool router
  When the compact JSON of list_all() is measured
  Then its length is at most 30000 chars
  And the per-tool size table is printed for review

Rule: schema-semantics  Compression preserves validation semantics

Scenario: compression keeps required fields and enums
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_compressed_input_schemas_preserve_required_and_enums
  Given the compressed input schema of every tool and the schema schemars generates for its request type
  When their `required` lists and enum value sets are compared
  Then they are identical for every tool

Scenario: requests valid before compression remain valid
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_requests_with_explicit_nulls_still_deserialize
  Given a search request with `wing: null` and `room: null`
  When it is deserialized and executed through the search seam
  Then it succeeds exactly as before

Scenario: signed-compatible schemas still hold
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_all_tool_schemas_avoid_unsigned_integer_formats
  Given the compressed input schemas
  When they are serialized
  Then none contains a `uint` format

Scenario: invalid requests are still rejected after compression
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_invalid_requests_still_rejected_with_invalid_params
  Given a search request missing the required `query` and a request with a wrong-typed `top_k`
  When each is deserialized through the tool request seam
  Then both fail with invalid_params as before

## Out of Scope

- Payload content shrinking (P119), instructions (P120), tool consolidation (P121).
- Per-client tool filtering or a `tool_profile` switch.
