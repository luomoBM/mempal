# P119 实现计划 — 读工具紧凑载荷

日期：2026-12-12
Spec：`specs/p119-compact-read-payloads.spec.md`
前置：P118（`McpOut<T>` 单份 payload）
背景：search 5 条命中 17,937 chars，其中 `topics` 分词噪声（含 "to"/"s"/"by"）、每条重复的 `route`、`null` 字段、17 位 `similarity`；brief 18,778 chars 含可由数组长度推出的 `*_count`。

## 修订的既有契约（需在 spec 与 CHANGELOG 明示）

- P7「每条结果带 5 个信号」→ 仅 verbose 模式保证；
- P110「`tunnel_hints` 永远上线」→ 仅 verbose 模式保证（原因是 outputSchema required，P118 已移除）。

## 步骤

1. **RED**
   - `compact.rs` 内 `tests`：`test_render_payload_prunes_nested_but_keeps_top_level`；
   - `server::tests`：compact ≤ 60% verbose、drop topics + hoist route、保留 `drawer_id`/`source_file`、verbose 保留 5 信号与 `tunnel_hints`、verbose brief 保留 count、无命中仍有 `results: []`、context/resume 两种模式。
2. **GREEN**
   - 新增 `compact.rs`：`render_payload(value, shape)`；shape = Search / Brief / Generic。
   - `McpOut` 增加 shape 标记（P118 已有 wrapper，改为携带 shape + verbose）。
   - 4 个请求 DTO 加 `verbose: Option<bool>`；4 个 handler 按请求选 shape。
   - 规则：递归去 null/空数组/空对象（顶层 key 不删）；search 去 `topics`、`route` 提到顶层（命中间不一致时保留逐条）、`similarity` 取 3 位小数；brief 去 `summary.*_count`。
   - 同步更新 `specs/p110-...` 中 tunnel_hints 条款的注释（指向 P119）。
3. **验证**：workspace `cargo test`/`clippy -D warnings`/`fmt --check`；重装二进制后用探针对同一查询对比 P118 后 vs P119 后的 search/brief/context/resume 字节数；人工抽检 compact 输出仍能让 agent 引用 `drawer_id`/`source_file`。
4. **收尾**：AGENTS.md / CLAUDE.md inventory；CHANGELOG 记录行为变更；commit → PR；`mempal_ingest` 记录决策。

## 风险与回滚

- 有客户端依赖 `topics`/逐条 `route`：用 `verbose=true` 恢复；默认值回滚只需改一个常量。
- 过度剪枝丢失语义（空数组≠缺失）：只剪嵌套，顶层保留，并有专门测试。

## 状态

已完成
