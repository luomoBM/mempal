# P121 实现计划 — MCP 工具面聚合（26 → 9，0.10.0 破坏性发布）

日期：2026-12-12
Spec：`specs/p121-mcp-tool-consolidation.spec.md`
前置：P118（无 outputSchema + schema 压缩）、P119（紧凑载荷）、P120（短 instructions）
决策来源：与用户对齐——直接破坏性合并，不保留旧名别名/legacy profile，版本升到 0.10.0。

## 工具映射（共 9 个）

| 新工具 | 来源 | actions |
|--------|------|---------|
| `mempal_search` | search | 不变 |
| `mempal_ingest` | ingest | 不变 |
| `mempal_phase3` | phase3 | 不变（18 个 action） |
| `mempal_context` | context + brief | `mode: pack\|brief`，默认 pack |
| `mempal_resume` | resume + projects | `query` 可省，省略即项目列表 |
| `mempal_knowledge` | distill/gate/policy/promote/demote/publish_anchor + knowledge_cards | `distill gate policy promote demote publish_anchor card_list card_get card_retrieve card_events card_gate card_promote card_demote` |
| `mempal_graph` | kg + tunnels + fact_check | `kg_add kg_query kg_invalidate kg_timeline kg_stats tunnel_discover tunnel_list tunnel_add tunnel_delete tunnel_follow fact_check` |
| `mempal_cowork` | cowork_bus + cowork_push + peek_partner + session_peek | bus 原 20 个 action 名不变，另加 `push peek_partner session_peek` |
| `mempal_admin` | status + doctor + taxonomy + field_taxonomy + delete | `status`（默认）`doctor taxonomy_list taxonomy_edit field_taxonomy delete` |

## 步骤

1. **RED**（`crates/mempal-mcp-server/src/server.rs` tests 与 `tests/`）
   - `test_tool_surface_is_exactly_nine_domain_tools`、`test_mcp_surface_budget`（≤15,000；工具描述 ≤400；参数描述 ≤100）；
   - 每个聚合工具一组分发测试：context mode、resume 无 query、knowledge、graph、cowork（含 push/peek）、admin 默认 status；
   - 校验测试：缺字段报 `"<tool> action=<a> requires: x, y"`、未知 action 列出合法值、promote/card_promote 仍被 gate 拦截；
   - doctor 测试更新；`test_protocol_and_instructions_name_only_advertised_tools`；`workspace_crates` 中文档扫描与版本测试。
   - 既有集成测试（`tests/phase3_runtime.rs`、`cowork_*`、`projects_resume`、`tunnels_explicit`、`knowledge_*` 等）里直接用旧工具名的地方先改成新名，保持红。
2. **GREEN**
   - 为 9 个工具定义新请求 DTO（`action` + 扁平可选字段，参照 phase3/cowork_bus）；
   - 每个 action：`to_value` → 去掉 `action` → `from_value::<OldRequest>` → 调用现有 handler 方法；旧 handler 去掉 `#[tool]` 成为内部方法，既有 handler 测试继续编译；
   - 校验错误格式化与未知 action 提示；
   - `doctor.rs`：`REQUIRED_MCP_TOOLS` 改新名，扩充 action 列表；
   - `MEMORY_PROTOCOL` 与 `MCP_INSTRUCTIONS` 的工具名改新名，更新两处协议测试；
   - 文档与文本：AGENTS.md/CLAUDE.md（25 工具表 → 9）、README/README_zh、两份 runbook 与对应 CLI 文本、`hooks/*.sh`、cowork drain hook 文本、`run-mempal` skill/smoke.sh；
   - CHANGELOG 迁移表（旧工具 → 新工具 + action）；
   - 所有 crate 版本 0.9.1 → 0.10.0（含 path 依赖版本）；schema 保持 v9。
3. **验证**
   - `cargo test --workspace`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`；
   - 重装二进制，用会话探针重测：tools/list 字符数（基线 83,024 → ≤15,000）、instructions（21,915 → ≤3,000）、search/brief 载荷；
   - 真实客户端冒烟：Claude Code、Codex 各跑一轮 search → context → ingest → knowledge gate → cowork peek；
   - `.claude/skills/run-mempal/smoke.sh` 通过。
4. **收尾**：AGENTS.md / CLAUDE.md inventory（P118–P121 草稿 → 完成）；commit → PR；发布说明强调破坏性变更；`mempal_ingest` 记录决策；提醒用户更新自己全局规则里引用的旧工具名（`mempal_brief`、`mempal_projects`、`mempal_kg` 等）。

## 风险与回滚

- 15,000 chars 预算是目标上限：若 P118 实测后发现合并字段并集过大，需在评审时调整预算数字，而不是牺牲校验精度。
- 用户外部规则/技能引用旧名：只能靠迁移表与发布说明；无别名。
- 合并后单工具权限粒度变粗（如客户端按工具授权）：工具描述中标注只读/写入 action；写入 gate 逻辑不变。
- 回滚：整体 revert 该 PR；P118–P120 独立可用。

## 状态

已完成
