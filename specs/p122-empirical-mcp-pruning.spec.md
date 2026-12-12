spec: task
name: "P122: empirical MCP surface pruning and online/offline boundary (6 tools)"
inherits: project
tags: [mcp, pruning, token-budget, domain-model, ingest, context, cowork, admin]
estimate: 2d
---

## Intent

P118–P121 shrank the MCP handshake from 104,939 chars to 15,839 chars (26 tools
to 9 domain tools) without removing any capability from MCP. An 8-month
empirical audit (2026-04-13 to 2026-12-12) across 6,077 real coding-agent
sessions (766 calling mempal, 3,506 real MCP calls across Claude Code, Codex,
Antigravity, and Alma) plus inspection of `~/.mempal/palace.db` revealed deeper
surface mismatches:

- 1,848 of 1,852 drawers are raw `evidence`; `triples`, `tunnels`, `taxonomy`,
  `knowledge_cards`, `knowledge_evidence_links`, `knowledge_events`, and
  `runtime_adoption_events` all contain 0 rows.
- `mempal_phase3` had 0 calls; `mempal_graph` had 0 `kg`/`tunnels` calls and
  264 hollow `fact_check` calls mandated by protocol Rule 11 (0/250 Codex calls
  scanned any triple; 100 returned edit-distance false positives);
  `mempal_knowledge` had 9 calls total (all in 2 exploratory Alma threads);
  `cowork_bus` had 8 calls (0 messages sent); `taxonomy*` had 0–1 calls.
- `mempal_ingest` had 146 failures (~65% caused by LLMs hallucinating values for
  the 16 mind-model governance fields exposed in the MCP schema, such as
  `status: "active"` or `memory_kind: "decision"`).
- `mempal_search` never used its 6 mind-model filter fields (0/313 audited
  payloads; callers used only `query`, `top_k`, `wing`, `room`, `with_neighbors`).
- `mempal_context` defaulted `field` to `"general"` and applied SQL
  `WHERE field = 'general'`, silently blinding 616 non-`general` drawers (33.5%
  of the palace, including mempal's own promoted `dao_ren` MCP schema rule in
  `field = "software-engineering"`), and defaulted `include_evidence = false`,
  causing 30/66 Codex calls to return empty `sections: []`.
- `mempal_cowork(action="push")` rejected non-Claude/Codex MCP clients
  (Antigravity, Alma, Magpie bridge) with `cannot infer caller tool` even when
  `target_tool` was explicit.
- `mempal_admin(action="status")` returned ~30,104 chars on every call (759
  historical calls) by repeating the 22KB `MEMORY_PROTOCOL` and `aaak_spec`
  already replaced in handshake by P120 `MCP_INSTRUCTIONS`.

P122 enforces the domain boundary captured in `GLOSSARY.md` and
`docs/adr/0001-online-mcp-vs-offline-cli-boundary.md`: the **Online MCP
Surface** shrinks from 9 to 6 fast-path tools dedicated to raw **Evidence**,
hybrid retrieval, **Context Pack** / **Cognitive Brief**, project resume,
**Partner Peek**, **Pair Handoff**, and lightweight diagnostics, while all
**Offline Governance Surface** capabilities remain intact in the `mempal` CLI,
runtime crates, and unchanged SQLite schema v9. Because `0.10.0` is unreleased
(latest tag is `v0.9.1`), P122 folds into the unreleased `0.10.0` milestone.

## Decisions

### 1. Six-tool Online MCP Surface (CLI & schema v9 untouched)

Remove `mempal_knowledge`, `mempal_graph`, and `mempal_phase3` from the MCP
`ToolRouter` (existing internal handler methods and CLI subcommands remain
intact). Exactly 6 tools are advertised:

- `mempal_search`: MCP request schema exposes only the 6 empirically used fields
  (`query`, `wing`, `room`, `top_k`, `with_neighbors`, `verbose`). The 6
  mind-model filter fields (`memory_kind`, `domain`, `field`, `tier`, `status`,
  `anchor_kind`) are removed from the advertised MCP schema; underlying Rust
  `SearchFilters` and CLI `mempal search` flags are unchanged.
- `mempal_context`: MCP request schema exposes 7 fields (`query`, `mode`
  [`"pack" | "brief"`, default `"pack"`], `cwd`, `include_evidence`,
  `include_cards`, `max_items`, `verbose`), dropping `field`, `domain`,
  `dao_tian_limit`, and `include_distill_suggestions` from the MCP schema.
  - On the MCP path (both `pack` and `brief`), `field` is unfiltered so drawers
    across all `field` values (`"general"`, `"software-engineering"`,
    `"debugging"`, etc.) are eligible. In `crates/mempal-runtime/src/context.rs`,
    `search_context_candidates` treats an empty or `"*"` `ContextRequest.field`
    as `filters.field = None` (keeping `ContextRequest.field: String` and CLI
    `mempal context --field <f>` explicit filtering unchanged). MCP passes `"*"`.
  - On the MCP `pack` path, `include_evidence` defaults to `true` (explicit
    `include_evidence: false` still restricts to knowledge/cards only), ensuring
    cold-start projects without promoted knowledge still return relevant
    evidence rather than empty `sections: []`.
  - On the MCP path, `include_distill_suggestions` is always `false` so
    responses never nudge coding agents toward removed MCP knowledge tools.
- `mempal_resume`: unchanged (4 fields: `query`, `evidence_limit`,
  `candidate_limit`, `verbose`; omit `query` to list all projects).
- `mempal_ingest`: MCP request schema exposes only the 8 **Evidence** /
  **Diary Rollup** fields (`content`, `wing`, `room`, `source`, `importance`,
  `diary_rollup`, `dry_run`, `cwd`). All 16 mind-model governance and anchor
  fields are removed from the MCP request struct. Because `serde` does not use
  `deny_unknown_fields`, legacy callers passing stray fields (such as
  `status: "active"` or `memory_kind: "decision"`) silently deserialize and
  write a standard **Evidence** drawer (`memory_kind = "evidence"`,
  `domain = "project"`, `field = "general"`). Governed knowledge creation
  remains exclusively on the CLI (`mempal knowledge distill`); internal Rust
  test helpers for typed knowledge fixtures may use a separate internal struct.
- `mempal_cowork`: pruned from 23 actions / 31 params down to 3 actions
  (`peek_partner`, `session_peek`, `push`) and 7 params (`action`, `tool`,
  `target_tool`, `cwd`, `content`, `limit`, `since`). The 20 `cowork_bus`
  actions remain in the CLI (`mempal cowork-*`).
  - For `action = "push"`: when MCP `ClientInfo.name` resolves to `Tool::Claude`
    or `Tool::Codex`, partner inference (when `target_tool` omitted) and
    same-tool self-push rejection (`SelfPush`) behave identically to P8/P116.
  - When `ClientInfo.name` is unrecognized or absent (e.g. Antigravity, Alma,
    Magpie bridge), `push` succeeds if `target_tool` (`"claude"` or `"codex"`)
    is explicitly provided, recording the sanitized `ClientInfo.name` (falling
    back to `"mcp-client"` when absent/blank) as `InboxMessage.from` and receipt
    `from` via a new additive runtime helper `push_from_client_with_receipt` in
    `crates/mempal-runtime/src/cowork/inbox.rs` (keeping `push_with_receipt`
    unchanged). If `ClientInfo.name` cannot be mapped to Claude/Codex AND
    `target_tool` is omitted, `push` fails with `invalid_params`.
- `mempal_admin`: pruned from 6 actions / 5 params down to 3 actions (`status`
  [default when `action` omitted], `doctor`, `delete`) and 3 params (`action`,
  `drawer_id`, `include_protocol`). `taxonomy_list`, `taxonomy_edit`, and
  `field_taxonomy` remain in the CLI.
  - `include_protocol: Option<bool>` defaults to `false`. When `false` or
    omitted, `StatusResponse` omits `memory_protocol` and `aaak_spec`
    (`Option<String>` with `skip_serializing_if = "Option::is_none"`), reducing
    default `status` payloads from ~30KB to ~1KB. When `include_protocol = true`,
    both full strings are included.

### 2. Surface & Instructions Budgets

- `tools/list` compact JSON for the 6 tools must be at most **6,500 chars**
  (ratcheted down from P121's 15,000; >= 92% below the 83,024 baseline). Every
  tool description is at most 350 chars; every parameter description is at most
  100 chars; 0 tools carry `outputSchema`.
- `MCP_INSTRUCTIONS` must be at most **2,000 chars** (ratcheted down from
  P120's 3,000), using plain English `WHEN -> CALL -> VERIFY / WRITE_GATE`
  lines referencing only the 6 advertised MCP tools, removing MCP knowledge
  promotion and `fact_check` rules, and pointing full protocol lookup to
  `mempal_admin(action="status", include_protocol=true)`.

### 3. Protocol, Doctor, Docs, and Test Seams

- `MEMORY_PROTOCOL` drops the `fact_check` mandate (Rule 11) and rewrites any
  references to pruned MCP domains (`knowledge`, `graph`, `phase3`, `cowork_bus`,
  `taxonomy`) as CLI commands (`mempal knowledge ...`, `mempal kg ...`, etc.)
  so every `mempal_*` token in both `MCP_INSTRUCTIONS` and `MEMORY_PROTOCOL`
  belongs strictly to the 6 advertised MCP tools.
- `crates/mempal-runtime/src/doctor.rs`: `REQUIRED_MCP_TOOLS` becomes the 6
  advertised MCP tools (`mempal_search`, `mempal_context`, `mempal_resume`,
  `mempal_ingest`, `mempal_cowork`, `mempal_admin`); `COWORK_ACTIONS` becomes
  `["peek_partner", "session_peek", "push"]`; `ADMIN_ACTIONS` becomes
  `["status", "doctor", "delete"]`; `DoctorMcpDto` drops the removed MCP action
  lists (`knowledge_actions`, `graph_actions`, `phase3_actions`,
  `cowork_bus_actions`).
- Update live docs (`AGENTS.md`, `CLAUDE.md` [9-tool table -> 6-tool table,
  identical except line 3], `README.md`, `README_zh.md`, `docs/usage.md`,
  `docs/COWORK-RUNBOOK.md`, `docs/MAINTENANCE-RUNBOOK.md`, `hooks/*.sh`,
  `.claude/skills/run-mempal/*`, and the unreleased `0.10.0` `CHANGELOG.md`
  migration table).
- `tests/workspace_crates.rs`: add `"mempal_knowledge"`, `"mempal_graph"`, and
  `"mempal_phase3"` to `REMOVED_TOOL_NAMES`, include `GLOSSARY.md` in scanned
  live docs, and skip `- \`specs/` history/draft lines in `AGENTS.md`/`CLAUDE.md`.
- Test seams: `tool_router.list_all()` for tool set, exact parameter sets, and
  6,500-char budget; handler/runtime tests for context all-field + default
  evidence + no distill suggestions, ingest unknown-field tolerance, cowork
  third-party client push + error paths, and admin status opt-in protocol.

## Boundaries

### Allowed Changes
- GLOSSARY.md
- docs/adr/0001-online-mcp-vs-offline-cli-boundary.md
- crates/mempal-mcp-server/src/server.rs
- crates/mempal-mcp-server/src/tools.rs
- crates/mempal-mcp-server/src/compact.rs
- crates/mempal-mcp-server/src/output.rs
- crates/mempal-mcp-protocol/src/lib.rs
- crates/mempal-runtime/src/context.rs
- crates/mempal-runtime/src/doctor.rs
- crates/mempal-runtime/src/cowork/inbox.rs
- src/core/protocol.rs
- src/main.rs
- tests/workspace_crates.rs
- tests/context_assembler.rs
- tests/cognitive_brief.rs
- tests/cowork_inbox.rs
- tests/cowork_receipts.rs
- tests/cowork_peek.rs
- tests/cowork_bus.rs
- tests/fact_check.rs
- tests/knowledge_card_retrieval.rs
- tests/mind_model_bootstrap.rs
- tests/tunnels_explicit.rs
- tests/phase3_runtime.rs
- hooks/mempal_save_hook.sh
- hooks/mempal_precompact_hook.sh
- .claude/skills/run-mempal/SKILL.md
- .claude/skills/run-mempal/smoke.sh
- docs/COWORK-RUNBOOK.md
- docs/MAINTENANCE-RUNBOOK.md
- docs/usage.md
- README.md
- README_zh.md
- CHANGELOG.md
- AGENTS.md
- CLAUDE.md
- specs/p122-empirical-mcp-pruning.spec.md
- docs/specs/2026-12-12-p122-empirical-mcp-pruning.md
- docs/plans/2026-12-12-p122-empirical-mcp-pruning.md

### Forbidden
- Do not delete or break any CLI subcommand (`mempal knowledge`, `mempal knowledge-card`,
  `mempal phase3`, `mempal kg`, `mempal tunnels`, `mempal fact-check`,
  `mempal taxonomy`, `mempal cowork-*`) or SQLite schema v9.
- Do not change explicit CLI `mempal context --field <field>` filtering behavior.
- Do not allow MCP `mempal_ingest` to create `MemoryKind::Knowledge` drawers.
- Do not add `outputSchema`, `structuredContent`, an LLM dependency, or private
  compression syntax.
- Do not edit historical completed specs/plans (P0–P121) to rename tools.
- Do not bump the workspace version past `0.10.0` (unreleased milestone).

## Acceptance Criteria

Rule: six-tool-surface  MCP advertises only the 6 fast-path tools within budget

Scenario: tool surface is exactly the six online MCP tools
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_tool_surface_is_exactly_six_online_tools
  Given the registered tool router
  When list_all() names are collected
  Then they equal mempal_search, mempal_context, mempal_resume, mempal_ingest, mempal_cowork, mempal_admin
  And mempal_knowledge, mempal_graph, and mempal_phase3 are absent

Scenario: tools/list stays within the 6500-char budget and parameter limits
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_mcp_surface_budget
  Given the registered tool router
  When the compact JSON of list_all() and each tool inputSchema are inspected
  Then total compact JSON length is at most 6500 chars
  And 0 tools have an outputSchema
  And every tool description is at most 350 chars and every parameter description is at most 100 chars
  And mempal_search exposes only query, wing, room, top_k, with_neighbors, verbose
  And mempal_ingest exposes only content, wing, room, source, importance, diary_rollup, dry_run, cwd
  And mempal_context exposes only query, mode, cwd, include_evidence, include_cards, max_items, verbose
  And mempal_cowork exposes only action, tool, target_tool, cwd, content, limit, since
  And mempal_admin exposes only action, drawer_id, include_protocol

Rule: context-unblinded  MCP context matches all fields and defaults to evidence fallback

Scenario: mempal_context returns promoted knowledge and evidence across non-general fields
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_mcp_context_matches_all_fields_and_defaults_evidence
  Given a fixture palace containing a promoted knowledge drawer with field="software-engineering" and an evidence drawer with field="debugging"
  When mempal_context runs with only query and cwd (both mode=pack and mode=brief)
  Then mode=pack returns both the promoted knowledge drawer and evidence by default
  And mode=pack returns empty distill_suggestions
  And mode=brief includes the promoted knowledge drawer across fields

Scenario: mempal_context respects explicit include_evidence=false
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_mcp_context_respects_explicit_include_evidence_false
  Given a fixture palace with only evidence drawers and zero knowledge drawers
  When mempal_context runs with include_evidence=false
  Then sections is empty

Scenario: CLI explicit field filter semantics remain intact
  Test:
    Package: mempal
    Filter: --test context_assembler test_context_assembler_explicit_field_still_filters
  Given drawers in field="general" and field="debugging"
  When assemble_context_with_vector runs with explicit field="debugging" vs wildcard field="*"
  Then explicit field="debugging" returns only debugging drawers and field="*" returns both

Rule: evidence-only-ingest  MCP ingest ignores stray governance fields and always writes evidence

Scenario: mempal_ingest silently ignores legacy governance fields and stores evidence
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_mcp_ingest_ignores_stray_governance_fields_as_evidence
  Given a JSON request to mempal_ingest containing content, wing, plus stray status="active", memory_kind="knowledge", statement="ignored", tier="dao_ren"
  When mempal_ingest deserializes and executes it
  Then it succeeds without invalid_params
  And the stored drawer has memory_kind="evidence", domain="project", field="general", and statement=None

Rule: cowork-pair-only  MCP cowork supports only peek_partner, session_peek, and push across all clients

Scenario: non-Claude/Codex MCP client can push when target_tool is explicit
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_cowork_push_allows_non_pair_client_with_explicit_target
  Given a stub server whose MCP ClientInfo.name is "antigravity"
  When mempal_cowork runs action="push" with target_tool="claude", cwd, and content
  Then it succeeds, returns a receipt message_id, and records from="antigravity" in the claude inbox and queued receipt

Scenario: non-Claude/Codex client push without target_tool is rejected
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_cowork_push_rejects_unknown_client_without_target_tool
  Given a stub server whose MCP ClientInfo.name is "antigravity"
  When mempal_cowork runs action="push" without target_tool
  Then it fails with invalid_params naming target_tool

Scenario: Claude-to-Claude self-push is still rejected and removed bus actions fail
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_cowork_rejects_self_push_and_removed_bus_actions
  Given a stub server whose MCP ClientInfo.name is "claude-code"
  When mempal_cowork runs action="push" with target_tool="claude" and when it runs action="register"
  Then self-push fails with invalid_params
  And action="register" fails with invalid_params listing only peek_partner, session_peek, push

Rule: admin-slim-status  Admin status omits bulky protocol unless requested

Scenario: mempal_admin status omits protocol by default and returns it on opt-in
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_admin_status_omits_protocol_by_default_and_supports_opt_in
  Given a stub server
  When mempal_admin runs with no arguments (default status) and again with include_protocol=true
  Then the default JSON payload omits `memory_protocol` and `aaak_spec` and is under 4096 chars
  And the include_protocol=true payload contains full MEMORY_PROTOCOL and aaak_spec

Scenario: mempal_admin rejects removed taxonomy actions
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_admin_rejects_removed_taxonomy_actions
  Given a stub server
  When mempal_admin runs action="taxonomy_list"
  Then it fails with invalid_params listing only status, doctor, delete

Rule: protocol-doctor-docs  Protocol, doctor, and live docs match the 6-tool surface

Scenario: doctor reports the six online tools and pruned action lists
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_mcp_doctor_reports_runtime_tools
  Given a stub server
  When mempal_admin action="doctor" runs
  Then required_tools lists all 6 online MCP tools as advertised
  And cowork_actions equals peek_partner, session_peek, push
  And admin_actions equals status, doctor, delete

Scenario: MCP_INSTRUCTIONS is at most 2000 chars and protocol names only the 6 tools
  Test:
    Package: mempal-mcp-protocol
    Filter: tests::test_protocol_and_instructions_name_only_advertised_tools
  Given MEMORY_PROTOCOL and MCP_INSTRUCTIONS
  When their lengths and `mempal_*` tokens are checked
  Then MCP_INSTRUCTIONS is at most 2000 chars
  And every `mempal_*` token in both constants is one of the 6 advertised tool names
  And MEMORY_PROTOCOL does not mandate calling fact_check

Scenario: live docs and glossary contain no removed tool names
  Test:
    Package: mempal
    Filter: --test workspace_crates test_live_docs_use_only_new_tool_names
  Given README.md, README_zh.md, AGENTS.md, CLAUDE.md, GLOSSARY.md, docs/usage.md, both runbooks, hooks, and the run-mempal skill
  When they are scanned for all 24 removed tool names (including mempal_knowledge, mempal_graph, mempal_phase3)
  Then none is found outside CHANGELOG.md and historical specs/plans

## Out of Scope

- Removing CLI subcommands, runtime crates, or database tables for pruned MCP domains.
- Backfilling existing `field` or `anchor_id = "worktree:///"` rows in `~/.mempal/palace.db`.
- Changing `mempal_resume` behavior or compact/verbose payload shapes beyond `StatusResponse` opt-in fields.
