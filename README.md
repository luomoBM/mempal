# mempal

[![Crates.io](https://img.shields.io/crates/v/mempal.svg)](https://crates.io/crates/mempal)
[![Downloads](https://img.shields.io/crates/d/mempal.svg)](https://crates.io/crates/mempal)
[![docs.rs](https://docs.rs/mempal/badge.svg)](https://docs.rs/mempal)
[![CI](https://github.com/ZhangHanDong/mempal/actions/workflows/ci.yml/badge.svg)](https://github.com/ZhangHanDong/mempal/actions/workflows/ci.yml)
[![Release](https://github.com/ZhangHanDong/mempal/actions/workflows/release.yml/badge.svg)](https://github.com/ZhangHanDong/mempal/actions/workflows/release.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

Project memory for coding agents. Single binary, `cargo install mempal`, find past decisions with citations in seconds.

Latest release: **v0.10.0** (2026-12-12).

## What It Does

```
Agent writes code → commits → mempal saves the decision context
Next session (any agent) → mempal search → finds the decision with source citation
```

- **Hybrid search**: BM25 keyword matching + vector semantic search, merged via Reciprocal Rank Fusion
- **Knowledge graph**: subject-predicate-object triples with temporal validity (valid_from/valid_to)
- **Cross-project tunnels**: automatic discovery when the same room appears in multiple wings
- **Self-describing protocol**: short `MCP_INSTRUCTIONS` contract embedded in MCP `ServerInfo.instructions` teaches any agent how to use mempal without system prompt configuration; full `MEMORY_PROTOCOL` is available on demand via `mempal_admin(action="status", include_protocol=true)`
- **Multilingual**: model2vec-rs (BGE-M3 distilled) as default embedder, zero native dependencies
- **Single file**: everything lives in `~/.mempal/palace.db` (SQLite + sqlite-vec)

## Quick Start

```bash
cargo install mempal --version 0.10.0 --locked

mempal init ~/code/myapp
mempal ingest ~/code/myapp --wing myapp
mempal search "auth decision clerk"
mempal wake-up
```

With REST support:

```bash
cargo install mempal --version 0.10.0 --locked --features rest
```

From a source checkout:

```bash
cargo install --path . --locked
```

## Configuration

Config at `~/.mempal/config.toml` (optional, defaults work without it):

```toml
db_path = "~/.mempal/palace.db"

[embed]
backend = "model2vec"                          # default, zero native deps
# model = "minishlab/potion-multilingual-128M" # default multilingual model (1024d)
```

Other backends:

```toml
# Local ONNX (requires --features onnx)
[embed]
backend = "onnx"

# External API
[embed]
backend = "api"
api_endpoint = "http://localhost:11434/api/embeddings"
api_model = "nomic-embed-text"
dimensions = 768  # optional; defaults to 384 when omitted
```

## Commands

| Command | Purpose |
|---------|---------|
| `mempal init <DIR> [--dry-run]` | Infer wing/rooms from project tree |
| `mempal ingest <DIR> --wing <W> [--dry-run]` | Chunk, embed, and store |
| `mempal search <QUERY> [--wing W] [--room R] [--json]` | Hybrid search (BM25 + vector + RRF) |
| `mempal wake-up [--format aaak]` | Context refresh, sorted by importance |
| `mempal compress <TEXT>` | AAAK format output |
| `mempal delete <DRAWER_ID>` | Soft-delete a drawer |
| `mempal purge [--before TIMESTAMP]` | Permanently remove soft-deleted drawers |
| `mempal kg add <S> <P> <O>` | Add a knowledge graph triple |
| `mempal kg query [--subject S] [--predicate P]` | Query triples |
| `mempal kg invalidate <TRIPLE_ID> [--valid-to <UNIX_SECS>]` | Invalidate a triple (now or at Unix epoch seconds) |
| `mempal kg timeline <ENTITY>` | Chronological view of an entity |
| `mempal kg stats` | Knowledge graph statistics |
| `mempal tunnels` | Cross-wing room links |
| `mempal taxonomy list / edit` | Manage routing keywords |
| `mempal reindex` | Re-embed all drawers after model change |
| `mempal provenance backfill [--dry-run \| --execute] [--all-manual]` | Offline backfill of legacy manual evidence drawers from `human` to `runtime` provenance (default `--dry-run`) |
| `mempal status` | DB stats, schema version, scopes |
| `mempal serve [--mcp]` | MCP server (+ REST with feature) |
| `mempal cowork-install-hooks [--global-codex]` | Install UserPromptSubmit hooks for Claude Code (+ optional Codex merge) |
| `mempal cowork-drain --target <claude\|codex>` | Drain inbox messages (for hook use; exits 0 on any failure) |
| `mempal cowork-status --cwd <PATH>` | Read-only view of both inboxes at `<PATH>` |
| `mempal fact-check [PATH\|-] [--wing W] [--room R] [--now <UNIX_SECS>]` | Offline contradiction check against KG triples + known entities |
| `mempal bench longmemeval <FILE>` | LongMemEval retrieval benchmark |

### Project ignore rules

`mempal init <DIR>` and directory-mode `mempal ingest <DIR>` use the target
project's ignore rules by default. They respect `.gitignore`, `.git/info/exclude`,
global Git excludes, and a root-level `.mempalignore`. Built artifacts that should
never become project memory can be listed in `.mempalignore` without changing the
project's Git behavior.

Use `--ignore-file <PATH>` to add one or more extra ignore files for a run. Use
`--no-gitignore` or `--no-mempalignore` to disable either default source. Explicit
file ingest remains explicit: `mempal ingest path/to/file --wing <W>` still ingests
that file even if the project ignore rules would skip it during directory traversal.

## MCP Server (6 tools)

`mempal serve --mcp` exposes six online fast-path tools via Model Context Protocol (`tools/list` ≤ 6,500 compact chars). Multi-action tools take an `action` field (`mode` on `mempal_context`); each result is a single compact JSON text payload (pass `verbose=true` to `mempal_search` / `mempal_context` / `mempal_resume` / `mempal_admin` for full untruncated payloads and metadata).

| Tool | Purpose |
|------|---------|
| `mempal_search` | 6 params (`query`, `wing`, `room`, `top_k`, `with_neighbors`, `verbose`): hybrid search (BM25 + vector + RRF) with citations; excludes `demoted`/`retired` knowledge by default, excerpts oversized drawers (`truncated: true`), highlights non-runtime `prov`, and computes AAAK signals lazily on `verbose=true` (along with full text and full metadata) |
| `mempal_context` | 7 params (`query`, `mode`, `cwd`, `include_evidence`, `include_cards`, `max_items`, `verbose`): matches across all `field` values; Context Pack (`mode=pack`, default, `include_evidence=true`, with relevance-floor evidence backfill) or compact citation-first Cognitive Brief (`mode=brief`, deduplicated `unresolved_items`/`uncertainty` and compact excerpts) |
| `mempal_resume` | 4 params (`query`, `evidence_limit`, `candidate_limit`, `verbose`): resolve a project by fuzzy name and return path + recent decisions + next steps; omit `query` for a compact tabular project list (`verbose=true` for full objects) |
| `mempal_ingest` | 8 params (`content`, `wing`, `room`, `source`, `importance`, `diary_rollup`, `dry_run`, `cwd`): store raw Evidence (stamped `provenance=runtime`) or Diary Rollup drawers (silently ignoring stray legacy governance fields); reports `lock_wait_ms` on contention |
| `mempal_cowork` | 3 actions (`peek_partner`, `session_peek`, `push`), 7 params: live partner transcript peek, explicit local session peek, and receipt-tracked Pair Handoff (`push` auto-infers Claude↔Codex or accepts explicit `target_tool` from third-party MCP clients) |
| `mempal_admin` | 3 actions (`status` default, `doctor`, `delete`), 4 params (`action`, `drawer_id`, `include_protocol`, `verbose`): compact wing-map status by default (`verbose=true` for full scope DTO, `include_protocol=true` for full `MEMORY_PROTOCOL` + `aaak_spec`), runtime doctor, and audited soft-delete |

Offline governance workflows run via the `mempal` CLI rather than MCP: governed knowledge distillation/gates/promotion and cards (`mempal knowledge`, `mempal knowledge-card`), knowledge graph, tunnels, and offline fact-checking (`mempal kg`, `mempal tunnels`, `mempal fact-check`), provenance backfill (`mempal provenance backfill`), Phase-3 adoption evidence (`mempal phase3`), the multi-agent cowork bus (`mempal cowork-*`), and routing/field taxonomy (`mempal taxonomy`, `mempal field-taxonomy`).

The server sends a short `WHEN -> CALL -> VERIFY / WRITE_GATE` contract (`MCP_INSTRUCTIONS`, at most 2,000 chars) in MCP `initialize.instructions`; the full `MEMORY_PROTOCOL` and `aaak_spec` are returned on demand via `mempal_admin(action="status", include_protocol=true)`. Upgrading from 0.9.x? See the migration table in [CHANGELOG.md](CHANGELOG.md).

## Memory Protocol

mempal teaches agents these rules through self-description:

0. **FIRST-TIME SETUP** — call `mempal_admin` (status) to discover wings before filtering
1. **WAKE UP** — different clients have different pre-load mechanisms
2. **VERIFY BEFORE ASSERTING** — search before stating project facts
3. **QUERY WHEN UNCERTAIN** — search on "why did we...", "last time we..."
3c. **TRANSLATE TO ENGLISH** — translate non-English queries before searching
4. **SAVE AFTER DECISIONS** — persist rationale as raw evidence, not just outcomes
5. **CITE EVERYTHING** — reference drawer_id and source_file
5a. **KEEP A DIARY** — record behavioral observations in wing="agent-diary"
8. **PARTNER AWARENESS** — use `mempal_cowork` action `peek_partner` for live partner-agent session, action `session_peek` for explicit same-tool/cross-project local sessions, and mempal search only for crystallized drawers
9. **DECISION CAPTURE** — `mempal_ingest` is for firm evidence decisions only; include partner input when peek informed the call
10. **COWORK PUSH** — use `mempal_cowork` action `push` as the SEND primitive in the SEND/READ/PERSIST triad; at-next-submit delivery, not real-time

## Agent Cowork (P6 peek + P8 push)

Two coding agents (Claude Code and Codex) can collaborate on the same repo through a per-project inbox + hook-driven injection channel, on top of `mempal_cowork` actions `peek_partner` (read live partner session), `session_peek` (read an explicit local session by concrete tool + cwd), and `push` (send ephemeral handoff).

Install hooks once per repo (run at the repo root):

```bash
mempal cowork-install-hooks --global-codex
```

This writes:

- `.claude/hooks/user-prompt-submit.sh` + merges a registration entry into `.claude/settings.json` so Claude Code fires the hook on every user prompt.
- `~/.codex/hooks.json` UserPromptSubmit entry so Codex fires the same drain on every user prompt.

The `--global-codex` part is optional. The re-run is idempotent and self-heals stale/wrong drain entries — re-installing after a mempal upgrade is always safe.

Delivery is **at-next-UserPromptSubmit**, not real-time: a push from Claude to Codex becomes visible only when the Codex user submits their next prompt, at which point the hook drains the inbox and prepends the message as `additionalContext` on that turn.

Check inbox state at any time without draining:

```bash
mempal cowork-status --cwd "$PWD"
```

### Known limitations

- **Codex feature flag dependency**: Codex's hooks runtime is gated behind the `codex_hooks` feature flag (currently "under development" in shipped `codex-cli`). If the flag is off, Codex silently ignores `~/.codex/hooks.json`. `install-hooks` detects this and prints a warning with the activation command: `codex features enable codex_hooks`.
- **Two Claude-side artifacts**: Claude Code does not auto-discover hook scripts by filename. Both `.claude/hooks/user-prompt-submit.sh` and the matching entry in `.claude/settings.json` are required. `install-hooks` writes both; do not remove either by hand.
- **TUI restart needed after config changes on the Codex side**: Codex reads `config.toml` + `hooks.json` at process startup only. After enabling the feature flag or running `install-hooks`, fully quit and relaunch the Codex TUI before expecting hooks to fire.
- **MCP server re-spawn**: Claude Code spawns the mempal MCP server at client startup. After upgrading the mempal binary (`cargo install ...`), restart Claude Code so the MCP server respawns with the updated 6-tool surface and actions like `mempal_cowork` `push`.
- **Target inference vs. third-party clients**: `mempal_cowork` action `push` auto-infers the partner inbox and rejects same-tool self-push when the MCP client identifies as `claude-code` or `codex` (or their aliases). Other MCP clients (such as Antigravity or Alma) can push to either inbox by passing an explicit `target_tool` (`"claude"` or `"codex"`), recording their sanitized client name as `from`.

## Concurrent Ingest Safety (P9-B)

Two agents writing to the same source simultaneously used to be a TOCTOU race: both would pass the dedup check, both would insert, producing duplicate drawers or mismatched vectors. Since 0.4.0, `mempal_ingest` and `ingest_file_with_options` acquire a per-source advisory lock before entering the dedup + insert critical section.

- Lock files live at `~/.mempal/locks/<16-hex>.lock`, created lazily, released on guard drop.
- 5 s timeout, 50 ms retry + jitter; `LockError::Timeout` surfaces as an `ingest` error.
- Every non-dry-run response carries `lock_wait_ms: Option<u64>` so agents can detect contention.
- Dry-run does not acquire the lock (no writes, no race).
- Unix only in 0.4.0. On Windows the lock path is a no-op fallback; `LockFileEx` support is tracked for a follow-up.

## Offline Fact Checking (P9-A)

The CLI command `mempal fact-check` compares a text blob against the existing KG `triples` + the entity registry derived from recent drawers. It flags three issue classes, all deterministic and zero-LLM:

| Issue | Trigger |
|-------|---------|
| `SimilarNameConflict` | Text mentions a name within Levenshtein distance ≤ 2 of a known entity, and the names are not equal. |
| `RelationContradiction` | Text asserts a predicate (e.g. `brother_of`) that's in the incompatibility dictionary against an existing KG triple with the same `(subject, object)` endpoints. |
| `StaleFact` | Text asserts a triple whose KG row has `valid_to < now` (Unix seconds). |

Extracted triples today cover three narrow patterns: "X is Y's ROLE", "X works at / for Y", and "X is [the|a|an] ROLE of Y". Unknown sentence shapes are silently ignored, so the tool errs toward under-reporting rather than false positives.

Fact checking runs on the offline CLI governance surface when curating KG triples and project decisions.

## Search Architecture

```
query → BM25 (FTS5)     → ranked by keyword match
      → Vector (sqlite-vec) → ranked by semantic similarity
      → RRF Fusion (k=60)   → merged ranking
      → Wing/Room filter     → scoped results
      → Tunnel hints         → cross-project references
```

## Knowledge Graph

```bash
mempal kg add "Kai" "recommends" "Clerk"
mempal kg add "Clerk" "replaced" "Auth0" --source-drawer drawer_xxx
mempal kg timeline "Kai"
mempal kg stats
```

Triples support temporal validity — relationships can be invalidated when they expire.

## Agent Diary

Cross-session behavioral learning — agents record observations, lessons, and patterns:

```bash
# Search diary entries
mempal search "lesson" --wing agent-diary
mempal search "pattern" --wing agent-diary --room claude
```

Diary entries use the existing `mempal_ingest` tool with `wing="agent-diary"` and `room=agent-name`. MEMORY_PROTOCOL Rule 5a teaches agents to write diary entries. Integrates with Claude Code's auto-dream for automatic memory consolidation.

## Ingest Formats (5)

| Format | Auto-detected by |
|--------|-----------------|
| Claude Code JSONL | `type` + `message` fields |
| ChatGPT JSON | Array or `mapping` tree |
| Codex CLI JSONL | `session_meta` + `event_msg` entries |
| Slack DM JSON | `type: "message"` + `user` + `text` |
| Plain text | Fallback |

## AAAK Compression

Output-only format readable by any LLM without decoding:

```bash
mempal compress "Kai recommended Clerk over Auth0 based on pricing and DX"
# V1|manual|compress|1744156800|cli
# 0:KAI+CLK+AUT|kai_clerk_auth0|"Kai recommended Clerk over Auth0..."|★★★★|determ|DECISION
```

Chinese text uses jieba-rs POS tagging for proper word segmentation.

## Architecture

| Crate | Responsibility |
|-------|---------------|
| `mempal` | Installable CLI package, REST entrypoint, and legacy facade paths |
| `mempal-embed` | Public `Embedder` / `EmbedderFactory` traits, API embedder, model2vec and ONNX implementations |
| `mempal-search-core` | Public FTS5 query escaping and RRF rank-fusion primitives |
| `mempal-agent-memory` | Public agent-memory domain types and anchor helpers |
| `mempal-mcp-protocol` | Public self-describing `MEMORY_PROTOCOL` text |
| `mempal-store-sqlite` | Public SQLite storage layer: schema, migrations, `Database`, FTS5, sqlite-vec, KG, tunnels, cards, adoption tables |
| `mempal-runtime` | Public runtime workflows: ingest, search orchestration, context, brief, knowledge, factcheck, projects, cowork, doctor, AAAK |
| `mempal-mcp-server` | Public MCP server adapter and tool wiring for the runtime |

Key design choices:
- **model2vec-rs** default embedder — zero native deps, multilingual (BGE-M3 distilled)
- **ort (ONNX)** available behind `onnx` feature flag for max quality
- **FTS5** for BM25 keyword search — synced via SQLite triggers
- **Soft-delete** with audit trail — `mempal delete` + `mempal purge`
- **Importance ranking** — drawers have 0-5 importance, wake-up sorts by importance
- **Semantic dedup** — ingest warns (doesn't block) when similar content exists
- **Public workspace crates** — reusable libraries are maintained in this repo and
  published as versioned crates while `cargo install mempal` remains the CLI path.
  P114 keeps the split coarse: storage, runtime, and MCP server are separate
  crates, but feature families such as knowledge, cowork, and context remain in
  `mempal-runtime`.

## Development

```bash
cargo test --workspace
cargo test --workspace --all-features
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo fmt --all --check
```

After changing the embedding model or dimensions, re-embed existing drawers:

```bash
mempal reindex
```

## Docs

- Usage guide: [`docs/usage.md`](docs/usage.md)
- AAAK dialect: [`docs/aaak-dialect.md`](docs/aaak-dialect.md)
- Benchmark: [`benchmarks/longmemeval_s_summary.md`](benchmarks/longmemeval_s_summary.md) — includes the older 384d baseline and the newer model2vec 256d run

## Book: MemPalace — Reforging Memory in Rust

mempal 的设计分析和完整技术叙事，收录在《MemPalace: AI 记忆的第一性原理》Part 10（第 26-30 章）：

- [中文版](https://zhanghandong.github.io/mempalace-book/ch26-why-rewrite-in-rust.html)
- [English](https://zhanghandong.github.io/mempalace-book/en/ch26-why-rewrite-in-rust.html)

| 章节 | 内容 |
|------|------|
| 第 26 章 | 为什么用 Rust 重铸 — 触发点、重写判断、语言选择 |
| 第 27 章 | 保留了什么、改变了什么 — 5 维度对比 + 架构图 |
| 第 28 章 | 自描述协议 — MEMORY_PROTOCOL、7 条规则、agent 生命周期 |
| 第 29 章 | 多 Agent 协作 — Claude↔Codex 接力、反模式发现、agent 日记 |
| 第 30 章 | 诚实的差距 — benchmark 数据、6 个 gap |
