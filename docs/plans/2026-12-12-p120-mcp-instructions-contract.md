# P120 实现计划 — MCP instructions 契约化

日期：2026-12-12
Spec：`specs/p120-mcp-instructions-contract.spec.md`
背景：`instructions` 当前直接是完整 `MEMORY_PROTOCOL`（21,915 chars，17 条规则），每个会话、每个客户端都要付费。目标 ≤ 3,000 chars 的 `WHEN -> CALL -> VERIFY/WRITE_GATE` 短契约；完整协议保留在 `mempal_status`。

## 步骤

1. **RED**
   - `mempal-mcp-protocol` tests：`test_mcp_instructions_within_budget`（≤3000）、`test_mcp_instructions_cover_required_tools`、`test_mcp_instructions_use_when_call_contract_lines`（每条规则含 WHEN/CALL，至少一行 WRITE_GATE，提到 `drawer_id`/`source_file`，声明晋升不自动）；
   - `mempal-mcp-server` tests：`test_get_info_advertises_short_instructions`、`test_status_still_returns_full_memory_protocol`。
2. **GREEN**
   - `mempal-mcp-protocol/src/lib.rs` 新增 `MCP_INSTRUCTIONS`（用 `writing-for-agents` skill 起草；英文、无表格、一行一规则）：
     1. 项目问题/历史决策 → `mempal_search` → 引用 `drawer_id` + `source_file`；
     2. 任务开始/续做 → `mempal_context`（需要带引用摘要用 `mempal_brief`）→ `trigger_hints` 仅作偏置；
     3. 决策/发现 → `mempal_ingest` → 仅 evidence，knowledge 字段走知识管线（P107）；
     4. 知识晋升 `distill → gate → promote` → WRITE_GATE：无通过的 gate 与人工/reviewer 决定不得晋升，不自动晋升（P80）；
     5. partner 状态 → `mempal_peek_partner` / `mempal_session_peek`（只读）；
     6. 不确定 → `mempal_status` 取完整协议。
   - `server.rs` 的 `get_info()` 改用 `MCP_INSTRUCTIONS`；`MEMORY_PROTOCOL` 与既有测试保持不动。
3. **验证**：workspace `cargo test`/`clippy -D warnings`/`fmt --check`；重装后用探针确认 `initialize.instructions` 长度 ≤ 3,000；用至少 Claude Code 与 Codex 各做一次真实会话冒烟（搜索 → 引用 → ingest 的行为是否保持）。
4. **收尾**：AGENTS.md / CLAUDE.md 中「17 条规则嵌入 ServerInfo.instructions」改为「短契约 + 完整协议经 status 获取」；inventory；commit → PR；`mempal_ingest` 记录决策。

## 风险与回滚

- 短契约后 agent 漏调工具：保留「不确定 → status」兜底；可通过 P54+ adoption 事件对比采用率；回滚仅需 `get_info()` 改回 `MEMORY_PROTOCOL`。

## 状态

已完成
