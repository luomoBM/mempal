# P122 实现计划 — 实证 MCP 裁剪与在线/离线分层（6 工具）

日期：2026-12-12
Spec：`specs/p122-empirical-mcp-pruning.spec.md`
领域文档：`GLOSSARY.md`、`docs/adr/0001-online-mcp-vs-offline-cli-boundary.md`
前置：P118–P121（`9586d51`，9 域工具，`tools/list` = 14,033 chars，`instructions` = 1,806 chars）
里程碑：并入未发布的 `0.10.0`（最新 tag 为 `v0.9.1`，不跳 `0.11.0`；SQLite schema v9 与全部 CLI 子命令不动）

## 实证基线（2026-04-13 ~ 2026-12-12，6,077 会话 / 3,506 次 MCP 调用 + `palace.db`）

- 99%+ 有效调用集中在 `ingest` / `search` / `status` / `resume+projects` / `peek` / `context`。
- `phase3`（0 次）、`kg`/`tunnels`（0 次）、`fact_check`（264 次全空转，0/250 扫到三元组）、`knowledge*`（仅 2 个探索会话 9 次）、`cowork_bus`（8 次，0 条发信）、`taxonomy*`（0–1 次）在在线 MCP 面无实际产出。
- `mempal_ingest` 146 次报错中 ~65% 由 16 个知识治理参数引发；`mempal_search` 6 个治理过滤参数使用率 **0 / 313**；`mempal_context` 默认 `WHERE field = 'general'` 漏掉全库 33.5% 非 default `field` 抽屉（含 `mempal` 唯一已晋升规则），且 `include_evidence=false` 导致 30/66 返回空壳；`mempal_admin(status)` 每次返回 30,104 chars 重复大协议；`mempal_cowork(push)` 拒绝 Antigravity/Alma/Magpie 客户端。

## 目标 6 工具映射（预算 `tools/list` ≤ 6,500 chars，`instructions` ≤ 2,000 chars）

| 工具 | 动作 / 模式 | 暴露参数（MCP Schema） |
|------|-------------|------------------------|
| `mempal_search` | 单动作 | `query`, `wing`, `room`, `top_k`, `with_neighbors`, `verbose`（6 个） |
| `mempal_context` | `mode: pack\|brief`（默认 `pack`） | `query`, `mode`, `cwd`, `include_evidence`（默认 `true`）, `include_cards`, `max_items`, `verbose`（7 个；MCP 全 `field` 匹配、关闭 `distill_suggestions`） |
| `mempal_resume` | 省略 `query` 列项目 | `query`, `evidence_limit`, `candidate_limit`, `verbose`（4 个，不变） |
| `mempal_ingest` | 纯 Evidence / Diary Rollup | `content`, `wing`, `room`, `source`, `importance`, `diary_rollup`, `dry_run`, `cwd`（8 个；未知治理字段静默忽略并写为 Evidence） |
| `mempal_cowork` | `peek_partner`, `session_peek`, `push` | `action`, `tool`, `target_tool`, `cwd`, `content`, `limit`, `since`（7 个；非 Claude/Codex 传显式 `target_tool` 放行） |
| `mempal_admin` | `status`（默认）, `doctor`, `delete` | `action`, `drawer_id`, `include_protocol`（默认 `false`，3 个） |

## 步骤

1. **RED（先写失败测试）**
   - `crates/mempal-mcp-server/src/server.rs` tests：
     - `test_tool_surface_is_exactly_six_online_tools` 与 `test_mcp_surface_budget`（≤ 6,500 chars、0 `outputSchema`、各工具精确参数集合、描述 ≤ 350 / 参数 ≤ 100）；
     - `test_mcp_context_matches_all_fields_and_defaults_evidence`、`test_mcp_context_respects_explicit_include_evidence_false`；
     - `test_mcp_ingest_ignores_stray_governance_fields_as_evidence`；
     - `test_cowork_push_allows_non_pair_client_with_explicit_target`、`test_cowork_push_rejects_unknown_client_without_target_tool`、`test_cowork_rejects_self_push_and_removed_bus_actions`；
     - `test_admin_status_omits_protocol_by_default_and_supports_opt_in`、`test_admin_rejects_removed_taxonomy_actions`；
     - 更新 `test_mcp_doctor_reports_runtime_tools`。
   - `tests/context_assembler.rs`：`test_context_assembler_explicit_field_still_filters`（显式 `--field` vs `"*"`）。
   - `crates/mempal-mcp-protocol/src/lib.rs` & `src/core/protocol.rs`：`MCP_INSTRUCTIONS` ≤ 2,000、仅包含 6 工具名、无 `fact_check` 强制规则。
   - `tests/workspace_crates.rs`：`REMOVED_TOOL_NAMES` 新增 `mempal_knowledge` / `mempal_graph` / `mempal_phase3`，纳入 `GLOSSARY.md` 扫描。
2. **GREEN（最小实现）**
   - **Runtime（不破坏 CLI）**：
     - `crates/mempal-runtime/src/context.rs`：`search_context_candidates` 将空串或 `"*"` 的 `field` 视为 `filters.field = None`，保留 CLI 显式 `--field` 过滤；
     - `crates/mempal-runtime/src/cowork/inbox.rs`：新增 `push_from_client_with_receipt` 支持非 Claude/Codex 发件人标签（显式 `target_tool`）同时保留 `push_with_receipt` 与同端 `SelfPush` 校验；
     - `crates/mempal-runtime/src/doctor.rs`：更新 `REQUIRED_MCP_TOOLS`（6 个）、`COWORK_ACTIONS`（3 个）、`ADMIN_ACTIONS`（3 个）。
   - **MCP Server**：
     - 移除 `mempal_knowledge`、`mempal_graph`、`mempal_phase3` 的 `#[tool]` 注册（保留内部方法供历史单元测试编译）；
     - 为 MCP `SearchToolRequest`（6 参）、`ContextToolRequest`（7 参，MCP 传 `field = "*"`、`include_evidence.unwrap_or(true)`、`include_distill_suggestions = false`）、`IngestToolRequest`（8 参，serde 默认忽略多余字段并写为纯 Evidence）、`CoworkToolRequest`（3 动作 7 参）、`AdminToolRequest`（3 动作 3 参）瘦身；
     - `StatusResponse` 的 `aaak_spec` 与 `memory_protocol` 改为 `Option<String>`（`skip_serializing_if = "Option::is_none"`），仅 `include_protocol == Some(true)` 时填充。
   - **Protocol & Docs**：
     - 更新 `MCP_INSTRUCTIONS`（≤ 2,000 chars，引导完整协议走 `mempal_admin(action="status", include_protocol=true)`）与 `MEMORY_PROTOCOL`（删除 Rule 11 `fact_check`，离线治理改引 `mempal` CLI）；
     - 同步更新 `AGENTS.md` / `CLAUDE.md`（6 工具表，保持逐字节一致）、`README.md`、`README_zh.md`、`docs/usage.md`、`docs/COWORK-RUNBOOK.md`、`docs/MAINTENANCE-RUNBOOK.md`、`hooks/*.sh`、`.claude/skills/run-mempal/*`、`CHANGELOG.md`（更新 `0.10.0` 迁移表与 P122 说明）。
3. **验证**
   - `cargo test --workspace`、`cargo clippy --no-deps -p mempal-mcp-server -p mempal-mcp-protocol -p mempal --all-targets -- -D warnings`、`cargo fmt --check`；
   - `agent-spec lint specs/p122-empirical-mcp-pruning.spec.md --min-score 0.7`；
   - `cargo build --release` + `probe.py` 实测 `tools/list`（基线 83,024 / P121 14,033 → ≤ 6,500）、`instructions`（≤ 2,000）、默认 `mempal_admin(status)`（30,104 → ~1,000）、`mempal_context` 跨 `field` 命中实库已晋升规则；
   - 运行 `.claude/skills/run-mempal/smoke.sh` 与 `/code-review`。
4. **收尾**：`AGENTS.md` / `CLAUDE.md` 移入已完成表与实现计划列表、本计划状态改为 `已完成`、本地 `cargo install --path . --force` 与提交。

## 风险与回滚

- 旧客户端若仍向 `mempal_ingest` 传 `status`/`memory_kind`：serde 静默忽略并落为 Evidence，不再报错；如需强制创建 Knowledge，走 CLI `mempal knowledge distill`。
- `mempal_context` 在 MCP 侧改全 `field` 匹配后，CLI 侧 `mempal context --field <f>` 行为不变，由单测回归保护。
- 若未来需要重新暴露某离线域到 MCP，因底层 runtime/CLI/handler 均未删除，重新挂回 `#[tool]` 即可，零数据迁移成本。

## 状态

已完成
