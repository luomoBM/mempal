spec: task
name: "P121: consolidate 26 MCP tools into 9 domain tools (0.10.0)"
inherits: project
tags: [mcp, breaking-change, tool-consolidation, token-budget, release]
estimate: 3d
---

## Intent

After P118-P120 the handshake is dominated by tool count: 26 tools each repeat
their own name, description, and request schema, and the project already has
two precedents for one-tool-many-actions routing (`mempal_phase3`, 18 actions;
`mempal_cowork_bus`, 20 actions; P85 states the reason explicitly). Related
tools are scattered: seven knowledge-pipeline tools, three overlapping cowork
read/push tools, six tiny meta/diagnostic tools.

P121 consolidates the 26 tools into 9 domain tools and releases it as a
deliberate breaking change in version 0.10.0 (no legacy profile; decided with
the user). It is the last step of the series P118 -> P119 -> P120 -> P121 and
depends on all three: no outputSchema (P118), compact payloads (P119), and a
short instructions contract whose tool names this P rewrites (P120).

Baseline (live probe, 2026-12-12): 26 tools, 83,024 compact chars in
`tools/list`. Target after P118 + P121: at most 15,000 chars for 9 tools.

## Decisions

### Tool map

Names of high-frequency tools are kept on purpose because users' global agent
rules reference them: `mempal_search`, `mempal_context`, `mempal_ingest`,
`mempal_resume`, `mempal_phase3`.

- `mempal_search` <- `mempal_search` (unchanged).
- `mempal_ingest` <- `mempal_ingest` (unchanged).
- `mempal_phase3` <- `mempal_phase3` (unchanged, 18 existing actions).
- `mempal_context` <- `mempal_context` + `mempal_brief`. New field
  `mode: "pack" | "brief"`, default `pack`.
- `mempal_resume` <- `mempal_resume` + `mempal_projects`. `query` becomes
  optional; omitting it returns the project list.
- `mempal_knowledge` <- `mempal_knowledge_distill`, `_gate`, `_policy`,
  `_promote`, `_demote`, `_publish_anchor`, and `mempal_knowledge_cards`.
  Actions: `distill`, `gate`, `policy`, `promote`, `demote`, `publish_anchor`,
  `card_list`, `card_get`, `card_retrieve`, `card_events`, `card_gate`,
  `card_promote`, `card_demote`. The `card_` prefix resolves the name clash
  between the Stage-1 drawer lifecycle and the Phase-2 card lifecycle.
- `mempal_graph` <- `mempal_kg`, `mempal_tunnels`, `mempal_fact_check`.
  Actions: `kg_add`, `kg_query`, `kg_invalidate`, `kg_timeline`, `kg_stats`,
  `tunnel_discover`, `tunnel_list`, `tunnel_add`, `tunnel_delete`,
  `tunnel_follow`, `fact_check`.
- `mempal_cowork` <- `mempal_cowork_bus` (all 20 actions keep their names:
  `register`, `list`, `send`, `broadcast`, `drain`, `events`, `deliveries`,
  `ack`, `heartbeat`, `channel_set`, `channel_list`, `channel_send`,
  `tmux_peek`, `doctor`, `session_create`, `session_list`, `session_status`,
  `session_close`, `handoff`, `capture`) + `mempal_cowork_push` (`push`) +
  `mempal_peek_partner` (`peek_partner`) + `mempal_session_peek`
  (`session_peek`).
- `mempal_admin` <- `mempal_status` (`status`, the default action when
  `action` is omitted), `mempal_doctor` (`doctor`), `mempal_taxonomy`
  (`taxonomy_list`, `taxonomy_edit`), `mempal_field_taxonomy`
  (`field_taxonomy`), `mempal_delete` (`delete`).

Result: exactly 9 tools: `mempal_search`, `mempal_context`, `mempal_resume`,
`mempal_ingest`, `mempal_knowledge`, `mempal_graph`, `mempal_cowork`,
`mempal_phase3`, `mempal_admin`. Old names are removed, not aliased.

### Request shape and validation

- Follows the existing phase3 / cowork_bus precedent: an `action` string enum
  plus a flat union of optional fields. Parameter descriptions are at most 100
  chars each; tool descriptions at most 400 chars.
- Each action validates server-side by converting the request to the
  existing per-tool request struct (serialize to `Value`, drop `action`,
  `from_value::<OldRequest>`). Existing handler logic, DTOs, and gates are
  reused, not reimplemented. The old handler methods lose their `#[tool]`
  attribute and stay as internal methods, so existing handler tests keep
  compiling.
- Missing or invalid fields return `invalid_params` with a message of the
  exact form `"<tool> action=<action> requires: <field>, <field>"`. An unknown
  action returns `invalid_params` listing the valid actions of that tool.
- Write-gate semantics are unchanged: `promote`/`card_promote` still require
  the gate to pass; `demote` still requires evidence refs; dry-run defaults of
  distill, publish_anchor, capture and phase3 `execute` are unchanged.
- Read-only vs mutating actions are listed per tool in its description (one
  short phrase), so clients with per-tool approval policies can reason about
  the new coarse tools.

### Budget

- `tools/list` compact JSON for the 9 tools is at most 15,000 chars, with no
  outputSchema (P118). The budget test replaces P118's 30,000 limit.

### Doctor, protocol, and docs

- `crates/mempal-runtime/src/doctor.rs`: `REQUIRED_MCP_TOOLS` becomes the new
  names (`mempal_context`, `mempal_phase3`, `mempal_cowork`); `COWORK_BUS_ACTIONS`
  gains `push`, `peek_partner`, `session_peek`; add action lists for knowledge,
  graph, admin, and context modes. `mempal_admin action=doctor` reports them.
- Tool names in `MEMORY_PROTOCOL` and `MCP_INSTRUCTIONS` are rewritten to the
  new surface; the protocol tests in `mempal-mcp-protocol` and
  `src/core/protocol.rs` are updated accordingly. P120's budget and coverage
  tests keep passing with new names.
- Update tool inventories and examples in AGENTS.md / CLAUDE.md (table of 25
  tools becomes 9), README.md, README_zh.md, docs/COWORK-RUNBOOK.md,
  docs/MAINTENANCE-RUNBOOK.md, the `cowork-runbook` / `maintenance-runbook`
  CLI text, `hooks/*.sh`, the cowork drain hook text, and
  `.claude/skills/run-mempal`, wherever a removed tool name appears.
- CHANGELOG gets a migration table: every old tool -> new tool + action.
- Bump the workspace version 0.9.1 -> 0.10.0 for all member crates and the
  internal path-dependency versions. Schema stays v9; no DB migration.

### Test seams

- `tool_router.list_all()`: exact name set, budget, per-tool description and
  parameter-description length limits.
- One router-level dispatch test per aggregated tool and action family,
  calling the same `*_json_for_test`-style seam used today.
- Doctor `required_tools` test and `cowork-runbook`/`maintenance-runbook`
  text tests.

## Boundaries

### Allowed Changes
- crates/mempal-mcp-server/src/server.rs
- crates/mempal-mcp-server/src/tools.rs
- crates/mempal-mcp-server/src/output.rs
- crates/mempal-mcp-server/src/lib.rs
- crates/mempal-mcp-protocol/src/lib.rs
- crates/mempal-runtime/src/doctor.rs
- crates/mempal-runtime/src/cowork/mod.rs
- crates/mempal-runtime/src/cowork/peek.rs
- crates/mempal-runtime/src/cowork/inbox.rs
- src/core/protocol.rs
- src/main.rs
- Cargo.toml
- crates/*/Cargo.toml
- Cargo.lock
- tests/phase3_runtime.rs
- tests/cowork_bus.rs
- tests/cowork_peek.rs
- tests/cowork_receipts.rs
- tests/projects_resume.rs
- tests/tunnels_explicit.rs
- tests/knowledge_lifecycle.rs
- tests/knowledge_card_core.rs
- tests/knowledge_card_retrieval.rs
- tests/fact_check.rs
- tests/context_assembler.rs
- tests/cognitive_brief.rs
- tests/workspace_crates.rs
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
- specs/p121-mcp-tool-consolidation.spec.md
- docs/plans/2026-12-12-p121-mcp-tool-consolidation.md

### Forbidden
- Do not keep old tool names as aliases or add a legacy profile switch; the
  break is intentional and versioned.
- Do not change engine behavior: search ranking, context/brief assembly,
  gate thresholds, lifecycle rules, storage, schema v9, cowork delivery
  semantics, or phase3 action semantics.
- Do not add an LLM dependency or adopt iLang/IML syntax.
- Do not weaken write gates: no action may promote knowledge, write a card
  lifecycle change, or capture cowork state without the checks the old tool
  enforced.
- Do not edit historical completed specs/plans (P0-P117) to rename tools; they
  describe history. Only live docs and runtime text are updated.

## Acceptance Criteria

Rule: tool-surface  The server advertises exactly the 9 domain tools

Scenario: tool name set is exactly the nine domain tools
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_tool_surface_is_exactly_nine_domain_tools
  Given the registered tool router
  When list_all() names are collected
  Then they equal mempal_search, mempal_context, mempal_resume, mempal_ingest, mempal_knowledge, mempal_graph, mempal_cowork, mempal_phase3, mempal_admin
  And no `mempal_brief`, `mempal_kg`, `mempal_cowork_bus` or other removed name is present

Scenario: tools/list stays within the final budget
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_mcp_surface_budget
  Given the registered tool router
  When the compact JSON of list_all() is measured
  Then its length is at most 15000 chars
  And every tool description is at most 400 chars
  And every parameter description is at most 100 chars

Rule: dispatch-parity  Each aggregated action behaves like its old tool

Scenario: context mode brief matches the old brief output
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_context_mode_brief_matches_old_brief
  Given a fixture palace
  When mempal_context runs with mode=brief and mode omitted
  Then mode=brief returns the brief response and the default returns the context pack

Scenario: resume without a query lists projects
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_resume_without_query_lists_projects
  Given a fixture palace with two projects
  When mempal_resume runs with no query
  Then it returns the project list the old mempal_projects returned

Scenario: knowledge actions dispatch to the existing pipeline
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_knowledge_actions_dispatch_to_existing_handlers
  Given a fixture palace with evidence drawers
  When mempal_knowledge runs distill, gate, policy, promote, demote, publish_anchor and the card_* actions
  Then each returns the same response shape and side effects as the corresponding old tool

Scenario: graph actions dispatch to kg, tunnels and fact_check
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_graph_actions_dispatch_to_existing_handlers
  Given a fixture palace
  When mempal_graph runs kg_add, kg_query, kg_timeline, kg_stats, tunnel_add, tunnel_list, tunnel_follow, tunnel_delete and fact_check
  Then each matches the corresponding old tool behavior

Scenario: cowork actions include push, peek_partner and session_peek
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_cowork_actions_include_push_and_peeks
  Given a stub server and a temporary cowork home
  When mempal_cowork runs register, send, drain, push, peek_partner and session_peek
  Then each matches the old tool behavior including no-side-effect peeks

Scenario: admin defaults to status and covers meta actions
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_admin_defaults_to_status_and_covers_meta_actions
  Given a fixture palace
  When mempal_admin runs with no action, doctor, taxonomy_list, taxonomy_edit, field_taxonomy and delete
  Then the no-action call returns the status response
  And the others match the old tool behavior

Rule: validation  Errors are specific and gates stay intact

Scenario: missing fields yield a named-requirement error
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_missing_fields_report_action_requirements
  Given mempal_knowledge with action=promote and no drawer_id
  When the call is made
  Then it fails with invalid_params whose message is "mempal_knowledge action=promote requires: drawer_id, ..." naming every missing field

Scenario: unknown action lists valid actions
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_unknown_action_lists_valid_actions
  Given mempal_graph with action=bogus
  When the call is made
  Then it fails with invalid_params listing the eleven valid graph actions

Scenario: promote still requires a passing gate
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_knowledge_promote_still_gate_enforced
  Given a candidate knowledge drawer that fails the gate
  When mempal_knowledge action=promote and action=card_promote run
  Then both are rejected exactly as the old promote tools were

Rule: runtime-text  Doctor, protocol, docs, and version match the new surface

Scenario: doctor reports the new required tools and action lists
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_mcp_doctor_reports_runtime_tools
  Given a stub server
  When mempal_admin action=doctor runs
  Then required_tools lists mempal_context, mempal_phase3 and mempal_cowork as advertised
  And cowork actions include push, peek_partner and session_peek

Scenario: protocol and instructions name only existing tools
  Test:
    Package: mempal-mcp-protocol
    Filter: tests::test_protocol_and_instructions_name_only_advertised_tools
  Given MEMORY_PROTOCOL and MCP_INSTRUCTIONS
  When every `mempal_*` token is extracted
  Then each is one of the nine advertised tool names
  And MCP_INSTRUCTIONS is still at most 3000 chars

Scenario: live docs and hooks contain no removed tool names
  Test:
    Package: mempal
    Filter: --test workspace_crates test_live_docs_use_only_new_tool_names
  Given README.md, README_zh.md, AGENTS.md, CLAUDE.md, docs/usage.md, the two runbooks, hooks and the run-mempal skill
  When they are scanned for removed tool names
  Then none is found outside CHANGELOG.md and historical specs/plans

Scenario: workspace version is 0.10.0
  Test:
    Package: mempal
    Filter: --test workspace_crates test_workspace_members_share_release_version
  Given the root and all member Cargo.toml files
  When their versions and internal dependency versions are read
  Then all are 0.10.0

## Out of Scope

- Legacy profile, aliases, or deprecation period for removed names.
- Compaction of tools other than the four from P119.
- Per-client tool filtering, dynamic tool loading, or MCP prompts/resources.
- Any change to CLI subcommands (only MCP surface and its text change).
