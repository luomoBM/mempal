# Changelog

All notable changes to this project are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and
the project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html)
(pre-1.0: MINOR bumps introduce new features, PATCH bumps are bug-fix only).

## [0.10.0] — 2026-12-12

**Breaking release: the Online MCP Surface shrinks from 26 tools down to 6
fast-path tools (P118–P122), separating online session memory from offline CLI
governance.** All 24 removed historical and intermediate MCP tool names are
dropped outright with no aliases and no legacy profile—update agent rules,
prompts, and client allow-lists that reference them. Every offline governance
capability (`knowledge`, `knowledge-card`, `kg`, `tunnels`, `fact-check`,
`phase3`, multi-agent `cowork-*` bus, `taxonomy`, `field-taxonomy`), runtime
crate, and SQLite schema (v9) remains intact on the `mempal` CLI with zero DB
migration.

Measured on a live `mempal serve --mcp` probe: `tools/list` drops from 83,024
chars (v0.9.1) and 14,033 chars (P121) to at most 6,500 compact chars (>= 92%
reduction), `initialize.instructions` (`MCP_INSTRUCTIONS`) drops from 21,915 to
at most 2,000 chars, and default `mempal_admin(action="status")` drops from
~30,104 chars to ~1 KB (`include_protocol=true` opt-in).

### Added

- **Offline provenance backfill CLI (`mempal provenance backfill`, P124, schema v9).**
  Added `mempal provenance backfill [--dry-run | --execute] [--all-manual]`
  (default `--dry-run`) to update legacy `manual` evidence drawers in place from
  `provenance='human'` to `'runtime'` while preserving `drawer_id`, foreign
  keys, vectors, and FTS5 entries. Default scope targets agent/hook/synthetic
  `source_file` patterns; `--all-manual` extends to all manual evidence rows,
  and `--execute` appends a summary record to `~/.mempal/audit.jsonl`.

### Changed

- **Single text payload, no `outputSchema` (P118).** Every tool result is one
  compact JSON text content block; `structuredContent` is no longer sent and the
  tools advertise no `outputSchema`. Input schemas are compressed. Tool results
  were previously sent twice (text + structured).
- **Compact read payloads by default (P119, P123, schema v9).** `mempal_search`,
  `mempal_context` (including `mode=brief`), `mempal_resume`, and
  `mempal_admin(action="status")` prune `null`, empty arrays, and empty objects,
  round `similarity` to 3 decimals, hoist the per-query `route` to the top
  level, and shrink response overhead. Pass `verbose=true` to retrieve full
  untruncated DTOs and metadata:
  - **`mempal_admin(action="status")` wing-map JSON:** collapses `scopes` into
    lossless wing-grouped counts (`"wing": N` or `"wing": {"": N, "room": M}`
    with empty string `""` for unroomed drawers); pass `verbose=true` for the
    full `StatusResponse` DTO.
  - **`mempal_resume()` tabular project list:** omitting `query` returns a
    compact tabular JSON array (`columns` + `projects`, omitting redundant
    `evidence = total - knowledge`); pass `verbose=true` for full
    `ProjectSummary` objects (`Ambiguous` candidates stay unchanged).
  - **`mempal_context(mode="brief")` deduplication & de-bloat:** folds
    `unresolved_items` already present in `key_facts`/`evidence`/`cards` into
    `{"drawer_id", "snippet"}`, replaces `uncertainty[*].citations` with
    `drawer_ids`, omits noisy `entities` in compact mode, suppresses empty-card
    `"no_cards"` uncertainty and card-creation boilerplate when no cards exist,
    and emits compact query-window excerpts (`truncated: true`) for long
    `brief.evidence` items, hoisting uniform anchor metadata onto top-level
    `anchor` when all citations share one anchor.
  - **`mempal_search` lazy AAAK signals & query-window excerpting:** the P7
    AAAK-derived signals (`entities` / `topics` / `flags` / `emotions` /
    `importance_stars`, including `jieba-rs` segmentation) are now computed
    lazily only when `verbose=true` (skipping tokenization in default compact
    mode); oversized drawers (`> 1,200` chars, e.g. UTC-day diary rollups) emit
    highest-overlap query-window excerpts with `truncated: true` (`verbose=true`
    returns full verbatim text and full metadata; non-empty `tunnel_hints` are
    preserved in compact mode).
  - **`mempal_context` evidence backfill quality:** `mode="pack"` applies a
    relevance floor and per-source chunk cap on evidence backfill to prevent
    low-similarity filler and single-file chunk flooding, drops empty
    `distill_suggestions`, hoists uniform anchor metadata, and excerpts
    oversized evidence drawers (`truncated: true`).
  - `drawer_id` and `source_file` are never removed.
- **Provenance closure (P124, zero-migration schema v9).** MCP `mempal_ingest`
  and CLI `cowork capture` unconditionally stamp `Provenance::Runtime` with
  zero new MCP parameters (`+0` schema chars), keeping `human` for conversation
  imports/direct human records and `research` for project/research sources.
  `SearchResult`, `ContextItem`, and `BriefCitation` expose optional
  `provenance`; compact MCP reads omit default `"runtime"` and highlight scarce
  `"human"` / `"research"` entries as `"prov"` (`verbose=true` returns full
  `"provenance"`).
- **Default search safety (P125-v9, zero-migration schema v9).** MCP
  `mempal_search` and default CLI `mempal search` now exclude `demoted` and
  `retired` knowledge drawers unless `--status` is explicitly passed on the CLI.
- **Short instructions contract & slim default `status` (P120, P122).** MCP
  `initialize.instructions` (`MCP_INSTRUCTIONS`) is now at most 2,000 chars of
  `WHEN -> CALL -> VERIFY / WRITE_GATE` rules referencing only the 6 online MCP
  tools. Default `mempal_admin(action="status")` omits `memory_protocol` and
  `aaak_spec` (~1 KB payload); pass `include_protocol=true` to retrieve both
  full strings on demand. `MEMORY_PROTOCOL` also drops the pre-ingest
  `fact_check` mandate (former Rule 11).
- **Empirical MCP pruning to 6 online tools + offline CLI governance boundary
  (P121–P122, ADR 0001).** `mempal_knowledge`, `mempal_graph`, `mempal_phase3`,
  the 20 `cowork_bus` actions, `taxonomy_list` / `taxonomy_edit` /
  `field_taxonomy`, and the 6 mind-model governance filters on `mempal_search`
  are removed from MCP and served exclusively via the `mempal` CLI:
  - `mempal_search` exposes 6 parameters (`query`, `wing`, `room`, `top_k`,
    `with_neighbors`, `verbose`).
  - **Unblinded `mempal_context` (7 parameters: `query`, `mode` [`pack|brief`],
    `cwd`, `include_evidence`, `include_cards`, `max_items`, `verbose`).** On
    MCP, both `pack` and `brief` match drawers and active cards across all
    `field` values (fixing the `WHERE field = 'general'` blindness while
    preserving CLI `mempal context --field <f>` explicit filtering), `pack`
    defaults `include_evidence=true` so cold-start projects return relevant
    evidence instead of empty `sections: []` (pass `include_evidence=false` for
    knowledge/cards only), and `distill_suggestions` is disabled on MCP.
  - `mempal_resume` exposes 4 parameters (`query`, `evidence_limit`,
    `candidate_limit`, `verbose`); omit `query` to list all projects.
  - **Evidence-only `mempal_ingest` (8 parameters: `content`, `wing`, `room`,
    `source`, `importance`, `diary_rollup`, `dry_run`, `cwd`).** All 16
    mind-model governance and anchor fields are removed from the MCP schema;
    legacy callers passing stray governance fields (`status`, `memory_kind`,
    `statement`, `tier`, etc.) silently deserialize and write a standard
    `evidence` drawer (`memory_kind="evidence"`, `domain="project"`,
    `field="general"`). Governed knowledge creation runs via CLI
    `mempal knowledge distill`.
  - **Pair-focused `mempal_cowork` with third-party client `push` (3 actions:
    `peek_partner`, `session_peek`, `push`; 7 parameters).** Claude Code and
    Codex clients keep automatic partner inference and self-push rejection;
    other MCP clients (Antigravity, Alma, Magpie bridge) can now push to Claude
    or Codex inboxes when `target_tool` (`"claude"` or `"codex"`) is explicit,
    recording sanitized `ClientInfo.name` (fallback `"mcp-client"`) as `from`
    and returning a receipt `message_id`.
  - **3-action `mempal_admin` (`status` default, `doctor`, `delete`; 4
    parameters: `action`, `drawer_id`, `include_protocol`, `verbose`).**
    `status` returns compact wing-grouped scopes by default (`verbose=true` for
    the full DTO; `include_protocol=true` for full `MEMORY_PROTOCOL` +
    `aaak_spec`); `doctor` reports the 6 online MCP tools and pruned 3-action
    `cowork` / `admin` surfaces.
- Workspace crates and internal path dependencies bumped to 0.10.0.

### Migration: 0.9.x (and intermediate P121) -> 0.10.0 surface

| Old MCP tool | 0.10.0 surface (Online MCP or Offline CLI) | Action / parameter / flags |
|--------------|--------------------------------------------|----------------------------|
| `mempal_search` | MCP `mempal_search` | 6 params (`query`, `wing`, `room`, `top_k`, `with_neighbors`, `verbose`); mind-model filters use CLI `mempal search` |
| `mempal_ingest` | MCP `mempal_ingest` | 8 params (raw `evidence` / `diary_rollup` only; stray governance fields ignored) |
| `mempal_context` | MCP `mempal_context` | `mode=pack` (default; matches all `field`s, `include_evidence=true` default); explicit `--field` on CLI `mempal context` |
| `mempal_brief` | MCP `mempal_context` | `mode=brief` (matches all `field`s) or CLI `mempal brief` |
| `mempal_resume` | MCP `mempal_resume` | `query` resolves a project |
| `mempal_projects` | MCP `mempal_resume` | omit `query` (or CLI `mempal projects`) |
| `mempal_peek_partner` | MCP `mempal_cowork` | `action=peek_partner` (optional `cwd`) |
| `mempal_session_peek` | MCP `mempal_cowork` | `action=session_peek` (`tool` + `cwd`) |
| `mempal_cowork_push` | MCP `mempal_cowork` | `action=push` (`target_tool` optional for Claude/Codex, required for third-party MCP clients) |
| `mempal_status` | MCP `mempal_admin` | `action=status` (default; compact wing-map summary, `verbose=true` for full DTO, `include_protocol=true` for full `MEMORY_PROTOCOL` + `aaak_spec`) |
| `mempal_doctor` | MCP `mempal_admin` | `action=doctor` (or CLI `mempal doctor`) |
| `mempal_delete` | MCP `mempal_admin` | `action=delete` (`drawer_id`) |
| `mempal_knowledge_distill` / `mempal_knowledge` (`distill`) | CLI `mempal knowledge distill` | `--tier`, `--statement`, `--supporting-ref`, ... |
| `mempal_knowledge_gate` / `mempal_knowledge` (`gate`) | CLI `mempal knowledge gate` | `<DRAWER_ID> [--target-status ...] [--format json]` |
| `mempal_knowledge_policy` / `mempal_knowledge` (`policy`) | CLI `mempal knowledge policy` | `[--format json]` |
| `mempal_knowledge_promote` / `mempal_knowledge` (`promote`) | CLI `mempal knowledge promote` | `<DRAWER_ID> --status ... --verification-ref ...` |
| `mempal_knowledge_demote` / `mempal_knowledge` (`demote`) | CLI `mempal knowledge demote` | `<DRAWER_ID> --status ... --evidence-ref ...` |
| `mempal_knowledge_publish_anchor` / `mempal_knowledge` (`publish_anchor`) | CLI `mempal knowledge publish-anchor` | `<DRAWER_ID> --to <repo\|global> --reason ...` |
| `mempal_knowledge_cards` / `mempal_knowledge` (`card_*`) | CLI `mempal knowledge-card` | `list` / `get` / `retrieve` / `events` / `gate` / `promote` / `demote` |
| `mempal_kg` / `mempal_graph` (`kg_*`) | CLI `mempal kg` | `add` / `query` / `invalidate` / `timeline` / `stats` |
| `mempal_tunnels` / `mempal_graph` (`tunnel_*`) | CLI `mempal tunnels` | discover (default) / `list` / `add` / `delete` / `follow` |
| `mempal_fact_check` / `mempal_graph` (`fact_check`) | CLI `mempal fact-check` | `[PATH\|-] [--wing W] [--room R]` |
| `mempal_phase3` | CLI `mempal phase3` | `adoption` / `gate` / `readiness` / `default-proposal` / `default-control` / `rollback-control` / `evaluator` / `research-*` |
| `mempal_cowork_bus` / `mempal_cowork` (20 bus actions) | CLI `mempal cowork-*` | `cowork-register`, `cowork-agents`, `cowork-send`, `cowork-broadcast`, `cowork-agent-drain`, `cowork-events`, `cowork-deliveries`, `cowork-ack`, `cowork-heartbeat`, `cowork-channel-*`, `cowork-tmux-peek`, `cowork-doctor`, `cowork-session-*`, `cowork-handoff`, `cowork-capture` |
| `mempal_taxonomy` / `mempal_admin` (`taxonomy_*`) | CLI `mempal taxonomy` | `list` / `edit <WING> <ROOM> --keywords ...` |
| `mempal_field_taxonomy` / `mempal_admin` (`field_taxonomy`) | CLI `mempal field-taxonomy` | `[--format json]` |

Online MCP result (6 tools): `mempal_search`, `mempal_context`, `mempal_resume`,
`mempal_ingest`, `mempal_cowork`, `mempal_admin`. Restart MCP clients after
upgrading so they respawn the server and re-read `tools/list`.

## [0.8.0] — 2026-07-08

Feature release covering the post-0.7.0 public compatibility and agent runtime
work: P110, P111, P112, plus configurable external embedding dimensions.

### Added

- **Project ignore rules (P111).** `mempal init <DIR>` and directory-mode
  `mempal ingest <DIR>` now respect the target project's ignore configuration
  by default: `.gitignore`, `.git/info/exclude`, global Git excludes, and
  root-level `.mempalignore`. Add one-off ignore files with `--ignore-file`;
  disable defaults with `--no-gitignore` or `--no-mempalignore`.
- **Explicit MCP session peek (P112).** New `mempal_session_peek` MCP tool reads
  a concrete Claude/Codex local session by `tool + cwd`, including same-tool
  cross-project reads that `mempal_peek_partner` correctly rejects as self-peek.

### Changed

- **Public issue compatibility fixes (P110).** Drawer identity is source-aware
  with 12-hex ids; same-batch ingest duplicate handling is stable; Windows `~/`
  config expansion works; MCP schemas stay strict-client compatible; tunnel hints
  are consistently present on-wire.
- **External embedding API dimensions are configurable.** Set
  `embed.dimensions` for non-default embedding backends; omitted values preserve
  the prior default behavior.
- README and usage docs now show crates.io install commands for the latest
  release and the correct source-checkout install path for the single-crate
  layout.

## [0.7.0] — 2026-06-22

New capability. **P109: list and resume any project from any directory.**

mempal already keeps every project's memory in one global `palace.db` keyed by
`wing`, with each project's absolute worktree path in its `worktree://` anchor.
P109 surfaces that so "continue the xxx project" works without already knowing
its wing slug or path:

- `mempal projects` / `mempal_projects` — list every known project: name,
  absolute worktree path, drawer counts, last activity (newest first).
- `mempal resume <fuzzy-name>` / `mempal_resume` — resolve a name fragment
  against wings and worktree-path basenames; on a unique match return the
  project's path, recent decisions, in-flight candidate knowledge, and a
  concrete next step; otherwise return candidates (ambiguous) or the available
  projects (not found).
- MEMORY_PROTOCOL Rule 3a documents the resume flow.

Read-only and embedder-free: no LLM, no writes, no new schema. mempal returns
the path to cd into; moving into the repo stays the agent's job. Surfaced by the
question "from any directory, can I just say 'continue project xxx'?".

## [0.6.2] — 2026-06-17

Capability completion (backward-compatible). **P108: peek a partner agent's
LIVE session for any project, not just the MCP server's own.**

- `mempal_peek_partner` gains an optional `cwd` — pass it to read a partner
  session in another project; omitting it preserves the prior
  `std::env::current_dir()` behavior.
- New CLI `mempal cowork-peek --tool <claude|codex> --cwd <path>
  [--limit N] [--since RFC3339] [--format plain|json]` for no-tmux,
  shell-level cross-project live reading. Runs in the cowork graceful-degrade
  path (no palace.db required).

The cowork layer's `peek_partner` already resolved sessions by `cwd`; both
runtime entrypoints just never exposed it. Surfaced by Codex while diagnosing
how to read a partner's live session per-project without tmux. No change to
session resolution, self-peek, or storage.

## [0.6.1] — 2026-06-09

Quality / discoverability patch. **P107: make the evidence-vs-knowledge ingest
boundary discoverable before failure.** No schema, behavior, or validation
change — only the surfaces a first-time agent reads before calling.

- `mempal_ingest` tool description now states it writes a raw **evidence**
  drawer by default and that knowledge-only fields belong to
  `mempal_knowledge_distill`, not a default ingest.
- The `IngestRequest` knowledge-only fields (`memory_kind`, `statement`,
  `tier`, `status`, `supporting_refs`, `counterexample_refs`, `teaching_refs`,
  `verification_refs`, `scope_constraints`, `trigger_hints`) carry doc comments,
  so the derived MCP JSON schema marks them knowledge-only and steers to
  distill.
- The `evidence drawer does not allow knowledge-only fields` rejection is now
  remedial: it names the fields and tells the caller to omit them or use
  `mempal_knowledge_distill`.
- The embedded MEMORY_PROTOCOL (Rule 4) documents the evidence-vs-knowledge
  entrypoint split.

Motivated by a real Codex miscall: it passed a distilled `statement` +
`supporting_refs` through `mempal_ingest` (which defaults to evidence) and hit
the rejection with no next-step guidance. A drawer storing the lesson is
pull-based; a first-time agent never searches it, so the contract had to move to
push-based surfaces (tool description, schema docs, error text, protocol).

## [0.6.0] — 2026-06-05

Feature release. **P106: a read-only "distill signal" in mind-model context.**

### Added

- **`mempal context` / `mempal_context` now carry `distill_suggestions`** — a
  read-only, deterministic signal that flags fields worth crystallizing into
  knowledge. The detector groups active drawers by `field` and surfaces a
  suggestion for each field with at least 5 active evidence drawers AND zero
  active promoted-or-canonical knowledge. It returns at most 3 suggestions
  (descending evidence count, then ascending field); each carries `field`,
  `evidence_count`, up to 3 `sample_evidence_drawer_ids`, and
  `suggested_tier="dao_ren"`. This is the "detector" layer of agent-driven
  mind-model construction: it makes "this is worth distilling" a client-agnostic,
  pull-based signal that appears where agents already look.
- On by default; disable per call with the CLI `--no-distill-suggestions` flag
  or the MCP `include_distill_suggestions=false` request field. `mempal brief`
  does not carry the signal.

### Notes

- Purely observational: the detector performs no database write, no LLM call, no
  auto-distill, and no auto-promotion. Acting on a suggestion stays the agent's
  explicit `mempal_knowledge_distill` plus the deterministic gate (governance per
  P77/P80 unchanged). It never alters the assembled tier sections.

## [0.5.4] — 2026-05-30

Bug-fix release. **`purge_deleted` could silently drop triple provenance when a
hard delete was blocked by another foreign key** (a non-atomic edge case left by
0.5.3's FK fix).

### Fixed

- **`purge_deleted` is now atomic.** 0.5.3 cleared `triples.source_drawer` before
  hard-deleting a drawer, but `purge_deleted` ran each statement outside a
  transaction. If the subsequent `DELETE FROM drawers` was blocked by another
  `RESTRICT` foreign key — e.g. `knowledge_evidence_links.evidence_drawer_id`,
  which protects a card's evidence — the `source_drawer = NULL` had already
  committed, silently dropping KG provenance for a drawer that was never purged.
  The purge loop is now wrapped in `BEGIN IMMEDIATE` / `COMMIT` / `ROLLBACK`, so
  a blocked delete rolls back the NULL too. The reindex replace path was already
  transactional and unaffected. Adds a regression test that blocks a purge with
  an evidence link and asserts the triple provenance survives.

## [0.5.3] — 2026-05-29

Bug-fix release. **Reindex/purge crashed when deleting a drawer referenced by a
KG triple** (surfaced while self-healing the 0.5.2 duplicate cleanup).

### Fixed

- **Hard-deleting a drawer that a KG triple references no longer fails with
  `FOREIGN KEY constraint failed`.** `triples.source_drawer` is a `RESTRICT`
  FK to `drawers(id)` and mempal opens connections with `foreign_keys=ON`, so
  the across-rooms reindex replace (and `purge_deleted`) errored out and rolled
  back when a stale drawer was referenced by a triple. Both hard-delete paths
  now clear the dangling `source_drawer` pointer (`UPDATE triples SET
  source_drawer = NULL`) before deleting the drawer — the KG fact is kept, only
  its stale provenance link is dropped. Adds a regression test. Without this,
  `mempal reindex --stale` could not finish cleaning the 0.5.2-era duplicates.

## [0.5.2] — 2026-05-29

Bug-fix release. **`reindex` left duplicate drawers when a source re-routed to
a different room.**

### Fixed

- **`reindex --stale` / `--force` no longer leave stale drawers behind when a
  source auto-routes to a new room.** Re-ingesting a source replaced its prior
  drawers only within the freshly resolved room
  (`replace_active_source_drawers` is keyed on `(source_file, wing, room)`). If
  taxonomy routing now sent the source to a different room than its existing
  drawers occupied, the old-room drawers were never deleted and coexisted with
  the new ones as duplicates — and their stale `normalize_version` could never
  be cleared. Reindex now deletes a source's prior drawers across **all** rooms
  via the new `Database::replace_active_source_drawers_across_rooms`, gated by a
  `replace_across_rooms` ingest option (reindex-only; normal ingest keeps
  room-scoped replace). Adds regression tests covering both the across-rooms
  delete and the room-scoped contrast. After upgrading, run `mempal reindex
  --stale` once to self-heal any duplicates left by an earlier version.

## [0.5.1] — 2026-05-29

Bug-fix release. **0.5.0's MCP tool list failed to load in strict clients.**

### Fixed

- **MCP tool list now loads in Claude Code (and other strict clients).** The
  `mempal_phase3` tool's `metadata` and `report` inputs are free-form JSON
  (`serde_json::Value`), for which schemars emits a boolean `true` property
  schema. Claude Code's Zod-based validator rejects a boolean property schema
  and then refuses the **entire** tool list (`tools[..].inputSchema.properties.
  {metadata,report}: Invalid input`), so all 23 tools silently disappeared in
  0.5.0. Both fields now advertise a concrete `{"type": "object"}` schema via a
  `schema_with` helper, and a regression test asserts they never revert to a
  boolean schema. CLI behavior is unchanged.

## [0.5.0] — 2026-05-29

Large feature release covering P10–P105: the mind-model knowledge layer,
Phase-2 knowledge cards, Phase-3 runtime adoption evidence, the multi-agent
cowork bus, release/ops tooling, and the first Chinese mdBook. Schema advances
to **v9**. No breaking CLI removals; existing commands keep their semantics.

### Added

- **Mind-model knowledge layer (P12–P29).** Typed drawers with `dao_tian /
  dao_ren / shu / qi / evidence` tiers and `global / repo / worktree` anchors;
  `mempal context` / `mempal_context` runtime context assembler; knowledge
  lifecycle CLI/MCP (`distill`, `gate`, `promote`, `demote`, `publish-anchor`);
  read-only promotion policy and field-taxonomy surfaces.
- **Phase-2 knowledge cards (P30–P48).** Schema v8 `knowledge_cards` /
  `knowledge_evidence_links` / `knowledge_events`; card core API, CLI, MCP
  read + gate/promote/demote/retrieve; Stage-1 → card backfill; card-aware
  context (`--include-cards`, opt-in).
- **Phase-3 runtime adoption evidence (P49–P82).** Schema v9
  `runtime_adoption_events`; `mempal phase3` (record/list/stats/gate/review/
  analytics/readiness/default-proposal/default-control/rollback-control),
  checked records, capture helpers, opt-in instrumentation wrapper, evaluator
  advisory API, research validate/ingest planning.
- **Cognitive brief (P83, P102).** `mempal brief` / `mempal_brief` —
  deterministic citation-first brief; no LLM, no DB writes.
- **Multi-agent cowork bus (P84–P96, P101).** Concrete `agent_id` registry +
  per-agent inbox, events log, delivery ack/status, presence/heartbeat,
  threads/channels, tmux transport + live peek, sessions, handoff summary, and
  explicit handoff-to-evidence capture; `mempal_cowork_bus` MCP surface.
- **Release & ops tooling (P97–P104).** `mempal doctor` / `mempal_doctor`,
  `mempal release-readiness`, `mempal maintenance guided-run`, maintenance &
  cowork runbooks, adoption analytics.
- **Chinese mdBook (P105).** `books/zh-CN` — preface + 10 chapters + appendix,
  Mermaid via committed local JS assets. Excluded from the published crate.

### Changed

- Storage schema advances to **v9**; `reindex --stale` migrates drawers behind
  the current `normalize_version`.
- `mempal_search` results carry AAAK-derived structured signals (`entities`,
  `topics`, `flags`, `emotions`, `importance_stars`); `content` stays raw.
- Published crate now also excludes `books/**` (mdBook manuscript + local
  Mermaid asset) alongside the existing `specs/**` and `docs/plans/**`.

### Notes

- Governance boundaries are deliberate: no silent promotion, evaluator stays
  advisory, research cannot define `dao` directly, and cowork runtime logs do
  not enter durable memory without explicit capture.

## [0.4.0] — 2026-04-20

First release with **write-safety** + **content-sanity** guarantees for the
Claude Code ↔ Codex cowork pair. Closes P9 (`specs/p9-fact-checker.spec.md` and
`specs/p9-ingest-lock.spec.md`).

### Added

- **`mempal_fact_check` MCP tool** (10th tool) and `mempal fact-check` CLI
  subcommand. Offline contradiction detection against the KG `triples` table
  and the AAAK entity registry. Flags three issue kinds:
  - `SimilarNameConflict` — mentioned name is ≤2 edit-distance from a known
    entity and not identical (typo / confusable).
  - `RelationContradiction` — text asserts a predicate that's in the
    incompatibility dictionary versus an existing KG triple with the same
    `(subject, object)` endpoints.
  - `StaleFact` — text asserts a triple whose KG row has `valid_to <
    now_unix_secs`.
  Pure read, zero LLM, zero network, deterministic.
- **Protocol Rule 11 "VERIFY BEFORE INGEST"** embedded in
  `mempal_status.memory_protocol`. Guides agents to call `mempal_fact_check`
  before ingesting decisions that assert entity relationships.
- **Per-source ingest lock** (advisory `flock` on Unix). Eliminates the
  TOCTOU race between concurrent `mempal_ingest` calls targeting the same
  source (Claude Code + Codex writing the same drawer simultaneously). Lock
  file lives at `~/.mempal/locks/<16-hex>.lock`; guard releases on drop.
- **`IngestStats.lock_wait_ms` / `IngestResponse.lock_wait_ms`** — optional
  field reporting how long the ingest call waited for the per-source lock.
  Non-zero values indicate observed concurrency with a peer agent. Omitted
  in dry-run and when the write path was bypassed.
- `IngestError::Lock` variant wrapping `ingest::lock::LockError`
  (`Timeout { path, timeout }` / `Io { path, source }` / `InvalidSourceKey`).

### Changed

- `MEMORY_PROTOCOL` tool list grew 9 → 10 entries; rule count 10 → 11.
- `src/aaak/mod.rs`: widened `codec` from `mod codec` to
  `pub(crate) mod codec` so the `factcheck` module can reuse
  `extract_entities` without duplicating logic. No external API change.

### Fixed

- Concurrent same-source ingest no longer produces duplicate drawers or
  mismatched `drawer_vectors` rows. Verified by the cross-thread
  `test_concurrent_ingest_same_source_single_drawer` integration test.

### Platform notes

- Linux and macOS have full lock enforcement via `flock(LOCK_EX | LOCK_NB)`
  implemented with inline `extern "C"` (no `libc` crate dependency).
- Windows currently runs a no-op fallback for the lock path — concurrent
  ingest on Windows is **not** race-protected in 0.4.0. Follow-up work will
  adopt `LockFileEx`.

### Compatibility

- Schema version unchanged (still `4`). Existing `~/.mempal/palace.db` files
  open without migration.
- No new runtime or dev-dependency in `Cargo.toml`.
- `mempal_ingest` response adds `lock_wait_ms` with
  `#[serde(skip_serializing_if = "Option::is_none")]`, so existing JSON
  consumers that ignore unknown fields see no change. Consumers that
  destructure the struct need to accept the new field.

### Internal

- New modules: `src/factcheck/{mod,names,relations,contradictions}.rs`,
  `src/ingest/lock.rs`.
- Tests added: 24 unit tests (18 factcheck + 6 ingest lock) and 18
  integration tests (10 `tests/fact_check.rs` + 8 `tests/ingest_lock.rs`),
  including a cross-thread concurrent-ingest race gate.
- Project spec index (`CLAUDE.md`) promoted `p9-fact-checker.spec.md` and
  `p9-ingest-lock.spec.md` to "completed" and registered five new draft
  specs (P10 explicit tunnels, P10 normalize_version, P11 diary daily
  rollup, P11 chunk neighbors, P11 transcript noise strip).

---

## [0.3.1] — 2026-04-16

### Fixed

- `mempal_cowork_push` now recognizes `codex-mcp-client` as a valid Codex
  MCP client identity (the actual string Codex sends per
  `codex-rs/codex-mcp/src/mcp_connection_manager.rs`). Previously, pushes
  from Codex were rejected with "cannot infer caller tool" even when
  Codex was correctly connected.

---

## [0.3.0] — 2026-04-14

First release shipping the full **Claude ↔ Codex cowork** stack (P6 + P7 +
P8) on top of hybrid search and the knowledge graph.

### Added

- **P6 — `mempal_peek_partner` MCP tool**: read the partner agent's live
  session log (Claude `.jsonl` transcripts, Codex rollout files) in place,
  without ingesting or mutating anything. Use for "what is the other agent
  doing right now" across Claude Code and Codex.
- **P6 — Memory Protocol Rules 8 & 9**: "PARTNER AWARENESS" and
  "DECISION CAPTURE" guidance embedded in `mempal_status`.
- **P7 — Structured AAAK-derived signals in search results**: every
  `mempal_search` hit now carries `entities`, `topics`, `flags`,
  `emotions`, `importance_stars` alongside raw `content`. Agents can
  filter by `DECISION` / `TECHNICAL` flags and rank by stars without
  parsing AAAK text.
- **P8 — `mempal_cowork_push` MCP tool**: send a short ephemeral handoff
  (≤ 8 KB, up to 16 pending / 32 KB per inbox) to the partner agent's
  inbox. Delivery is at-next-UserPromptSubmit, not real-time.
- **P8 — CLI commands**:
  - `mempal cowork-drain --target <claude|codex>` — drain inbox from a
    hook; exits 0 on any failure (graceful degrade).
  - `mempal cowork-status --cwd <PATH>` — read-only inbox inspection.
  - `mempal cowork-install-hooks [--global-codex]` — one-shot installer
    for the symmetric UserPromptSubmit hook on both Claude Code and
    Codex, idempotent and self-healing.
- **P8 — Memory Protocol Rule 10 "COWORK PUSH"**.
- Crate exclude list for `cargo package` — `.claude/**`, `.mcp.json`,
  `AGENTS.md`, `CLAUDE.md`, `hooks/**`, `specs/**`, `docs/plans/**` now
  stay out of the published tarball.

### Known limitations (see README)

- Codex `codex_hooks` feature flag must be enabled (`codex features
  enable codex_hooks`); `install-hooks` detects and warns.
- Codex TUI caches config at startup; restart after enabling the flag or
  re-running `install-hooks`.
- Claude Code spawns the mempal MCP server at client startup — restart
  Claude Code after upgrading the mempal binary so newly added tools
  (e.g. `mempal_cowork_push`, `mempal_fact_check` in 0.4.0) are visible.
- `mempal_cowork_push` requires the MCP client to identify as Claude or
  Codex via `ClientInfo.name` (by design for the Claude ↔ Codex pair).

---

## Earlier versions

Earlier releases (0.1.x, 0.2.x) are tracked only in Git history. Run
`git log --oneline` on the repository to inspect them.

[0.8.0]: https://github.com/ZhangHanDong/mempal/releases/tag/v0.8.0
[0.7.0]: https://github.com/ZhangHanDong/mempal/releases/tag/v0.7.0
[0.6.2]: https://github.com/ZhangHanDong/mempal/releases/tag/v0.6.2
[0.6.1]: https://github.com/ZhangHanDong/mempal/releases/tag/v0.6.1
[0.6.0]: https://github.com/ZhangHanDong/mempal/releases/tag/v0.6.0
[0.5.4]: https://github.com/ZhangHanDong/mempal/releases/tag/v0.5.4
[0.5.3]: https://github.com/ZhangHanDong/mempal/releases/tag/v0.5.3
[0.5.2]: https://github.com/ZhangHanDong/mempal/releases/tag/v0.5.2
[0.5.1]: https://github.com/ZhangHanDong/mempal/releases/tag/v0.5.1
[0.5.0]: https://github.com/ZhangHanDong/mempal/releases/tag/v0.5.0
[0.4.0]: https://github.com/ZhangHanDong/mempal/releases/tag/v0.4.0
[0.3.1]: https://github.com/ZhangHanDong/mempal/releases/tag/v0.3.1
[0.3.0]: https://github.com/ZhangHanDong/mempal/releases/tag/v0.3.0
