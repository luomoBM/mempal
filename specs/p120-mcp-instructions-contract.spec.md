spec: task
name: "P120: short MCP instructions contract"
inherits: project
tags: [mcp, instructions, protocol, token-budget, agent-contract]
estimate: 0.5d
---

## Intent

`ServerInfo.instructions` is injected into the system prompt of most MCP
clients at connection time. Today it is the entire `MEMORY_PROTOCOL`: 21,915
chars (17 rules, tool catalogue, examples). It is paid on every session of
every client, and long prose makes agents skim, mis-call, or re-probe.

P120 replaces what is sent as `instructions` with a short, high-determinism
contract of at most 3,000 chars in plain `WHEN -> CALL -> VERIFY / WRITE_GATE`
lines that every model understands natively. The full `MEMORY_PROTOCOL` stays
as the reference text (returned by `mempal_status` and used by CLI paths), so no
rule is deleted; it is only no longer pushed into every system prompt.

It deliberately uses no private compression syntax (iLang/IML or similar):
the five mixed clients (Claude Code, Codex, Gemini, Cursor, Antigravity) must
need zero decoding setup. P120 depends on P118 conceptually (series order
P118 -> P119 -> P120 -> P121) but touches different code and can land
independently. P121 later rewrites tool names inside this contract.

## Decisions

- Add `MCP_INSTRUCTIONS: &str` to the `mempal-mcp-protocol` crate next to
  `MEMORY_PROTOCOL`. `get_info().with_instructions(...)` uses it.
  `MEMORY_PROTOCOL` and its existing tests are unchanged.
- Hard budget: `MCP_INSTRUCTIONS.len() <= 3000` (about 86% below the 21,915
  baseline).
- Format: a header line, then one rule per line:
  `WHEN <trigger> -> CALL <tool(args)> -> VERIFY|WRITE_GATE <check>`.
  English, ASCII-friendly, no tables, no examples blocks.
- Required coverage, one line each:
  1. Project question or past decision -> `mempal_search` before guessing or
     grepping -> cite `drawer_id` and `source_file`.
  2. Task start or resume -> `mempal_context` (and `mempal_brief` for a
     citation-first summary) -> treat `trigger_hints` as bias only, never auto-run.
  3. Decision or finding worth keeping -> `mempal_ingest` -> evidence only;
     knowledge-tier fields belong to the knowledge pipeline (P107 boundary).
  4. Promoting knowledge -> `mempal_knowledge_distill` ->
     `mempal_knowledge_gate` -> `mempal_knowledge_promote` -> WRITE_GATE:
     never promote without a passing gate and a human/reviewer decision (P80);
     never auto-promote.
  5. Partner agent state -> `mempal_peek_partner` / `mempal_session_peek`
     (read-only), handoff -> cowork tools.
  6. Unsure about any rule -> `mempal_status` returns the full protocol.
- The contract states the invariant, not the catalogue: details live in tool
  descriptions and in the full protocol.
- Test seam: constants in `mempal-mcp-protocol` plus the server `get_info()`
  result; no handler involved.

## Boundaries

### Allowed Changes
- crates/mempal-mcp-protocol/src/lib.rs
- crates/mempal-mcp-server/src/server.rs
- src/core/protocol.rs
- specs/p120-mcp-instructions-contract.spec.md
- docs/plans/2026-12-12-p120-mcp-instructions-contract.md
- AGENTS.md
- CLAUDE.md

### Forbidden
- Do not delete or edit rules in `MEMORY_PROTOCOL`; the full text must still be
  returned by `mempal_status`.
- Do not rename or remove tools (P121).
- Do not use private syntax (iLang/IML), base64, abbreviations that need a
  decoder, or non-English-only content.
- Do not change search/context/gate behavior or add an LLM dependency.
- Do not change `.claude`/hook text in this P.

## Acceptance Criteria

Rule: instructions-budget  Pushed instructions stay short

Scenario: MCP_INSTRUCTIONS is within budget
  Test:
    Package: mempal-mcp-protocol
    Filter: tests::test_mcp_instructions_within_budget
  Given the MCP_INSTRUCTIONS constant
  When its length is measured
  Then it is at most 3000 chars

Scenario: server advertises the short contract, not the full protocol
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_get_info_advertises_short_instructions
  Given a stub server
  When get_info() is called
  Then `instructions` equals MCP_INSTRUCTIONS
  And its length is below 3001

Rule: instructions-coverage  The contract covers the required behaviors

Scenario: contract names every required tool
  Test:
    Package: mempal-mcp-protocol
    Filter: tests::test_mcp_instructions_cover_required_tools
  Given MCP_INSTRUCTIONS
  When it is searched
  Then it names mempal_search, mempal_context, mempal_brief, mempal_ingest, mempal_knowledge_distill, mempal_knowledge_gate, mempal_knowledge_promote, mempal_peek_partner and mempal_status

Scenario: contract has WHEN/CALL lines and an explicit write gate
  Test:
    Package: mempal-mcp-protocol
    Filter: tests::test_mcp_instructions_use_when_call_contract_lines
  Given MCP_INSTRUCTIONS
  When its lines are parsed
  Then every rule line contains `WHEN` and `CALL`
  And at least one line contains `WRITE_GATE`
  And the text instructs citing `drawer_id` and `source_file`
  And the text states that promotion is never automatic

Rule: protocol-preserved  The full protocol is still available

Scenario: mempal_status still returns the full MEMORY_PROTOCOL
  Test:
    Package: mempal-mcp-server
    Filter: server::tests::test_status_still_returns_full_memory_protocol
  Given a stub server
  When mempal_status runs
  Then `memory_protocol` equals MEMORY_PROTOCOL
  And the existing Rule 8/9 and tool-mention protocol tests still pass

## Out of Scope

- Slimming `MEMORY_PROTOCOL` itself or the skill/rule files shipped to users.
- Tool-name changes inside the contract (P121 rewrites them).
- Per-client instruction variants.
