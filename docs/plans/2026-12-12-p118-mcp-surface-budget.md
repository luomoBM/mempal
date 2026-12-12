# P118 实现计划 — MCP surface budget 与单份 payload

日期：2026-12-12
Spec：`specs/p118-mcp-surface-budget.spec.md`
系列：P118 → P119 → P120 → P121（MCP 高熵密度与精简优化）
背景：handoff `handoff-mempal-mcp-optimization-20261212.md`。实测基线（`mempal serve --mcp`，2026-12-12）：

| 指标 | 数值 |
|------|------|
| tools/list（26 个工具，紧凑 JSON） | 83,024 chars |
| 其中 outputSchema | 49,592 chars（60%） |
| instructions | 21,915 chars（P120 处理） |
| search 响应（text + structured） | 17,937 + 18,252 chars |
| brief 响应（text + structured） | 18,778 + 18,823 chars |

最重工具：phase3 15,392、cowork_bus 10,991、knowledge_cards 5,799、ingest 5,439、search 4,969。

## 步骤

1. **RED（先写失败测试）** — `crates/mempal-mcp-server/src/server.rs` 的 `tests` 模块：
   - `test_mcp_surface_budget`：`list_all()` 紧凑 JSON ≤ 30,000 chars，并打印每工具体积表；
   - `test_no_tool_advertises_output_schema`；
   - `test_tool_results_emit_single_text_content`：search/brief/status/doctor 的结果只有 1 个 text content、无 structured_content，且文本等于 DTO 序列化；
   - `test_compressed_input_schemas_preserve_required_and_enums`：对比压缩后与 schemars 原始 schema 的 `required` 与 enum；
   - `test_requests_with_explicit_nulls_still_deserialize`；
   - 保留 `test_all_tool_schemas_avoid_unsigned_integer_formats`。
2. **GREEN（最小实现）**
   - 新增 `output.rs`：`McpOut<T>(pub T)`，实现 rmcp `IntoContents`，单个紧凑 JSON text content。名字不能叫 `Json`（rmcp-macros 1.3 按返回类型最后一段是否为 `Json` 决定是否生成 outputSchema）。
   - 26 个 handler 的返回类型 `Json<T>` → `McpOut<T>`；`*_json_for_test` 继续 `.0`。
   - 路由构造处加一次通用 schema 压缩 pass（`ToolRouter.map[..].attr.input_schema` 是 pub）：去 `$schema`/`title`/`default: null`/整数 `format`，折叠 `type:[X,"null"]` 与 `anyOf:[S,null]`，递归 `properties`/`items`/`$defs`/`oneOf`/`anyOf`/`allOf`。
   - 不改校验语义：`required` 与 enum 不变；显式 `null` 仍可反序列化（服务端靠 `Option<T>`）。
3. **验证**
   - `cargo test --workspace`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`；
   - `cargo install --path . --force` 后用会话探针脚本重测 tools/list 与 search/brief 载荷，对比上表基线；
   - 手测一次真实客户端（Claude Code 或 Codex）握手与 `mempal_search` 调用正常。
4. **收尾**：AGENTS.md / CLAUDE.md 的 spec 与 plan inventory（草稿 → 完成）；commit → PR；`mempal_ingest` 记录决策（evidence）。

## 风险与回滚

- 个别客户端若依赖 `structuredContent`：本计划已检索仓库内无依赖（仅测试），外部客户端以 text 为准；出问题时回滚只需把返回类型改回 `Json<T>`。
- schema 压缩 pass 出错会让客户端校验过严/过松：由 `required`/enum 对照测试兜底。

## 状态

已完成
