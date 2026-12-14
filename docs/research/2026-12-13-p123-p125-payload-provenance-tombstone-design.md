# MemPal 下一轮演进深度设计调研：P123 读载荷减重、P124 Provenance 闭环与 P125 Tombstone 护栏

- **调研日期**：2026-12-13
- **代码基线**：`mempal-mine` `HEAD = 28bfbce`（v0.10.0，`mempal-mcp-server` 经 Wave-2 重构已精简至 2,604 行；`tools/list` = **6,157 / 6,500 chars**，`MCP_INSTRUCTIONS` = **1,831 / 2,000 chars**；`PRAGMA user_version = 9`）
- **前序研究**：`docs/research/2026-12-13-ilang-mem-forever-vs-mempal-mcp-optimization.md`
- **调研方法**：3 路并行只读溯源（源码逐行审计 + 真实 `~/.mempal/palace.db` URI 只读统计 + `~/.cargo/bin/mempal serve --mcp` 实时 JSON-RPC 探针 + `Mem-Forever/tools/brain.py` 一手源码对照），全程零写库、零改跟踪文件。

---

## 执行摘要（TL;DR）

P118–P122 已将 MCP 握手开销压至 **7,988 chars（-92.4%）**，下一轮优化应将重心从“Schema 瘦身”转向**“运行期高频读载荷提纯 + 可信元语义闭环”**。三线联合交叉核验得出三项关键工程结论：

1. **三线总 Schema 成本仍严守 `<= 6,500 chars` 硬预算**：当前剩余预算 **343 chars**；P123 新增 `mempal_admin.verbose`（`+95c`）+ P124 零新增 MCP 参数（`+0c`）+ P125 新增 `mempal_admin(delete)` 的 `reason`/`superseded_by`（`+177c`）= **~6,429 / 6,500 chars（仍留 71 chars 余量）**，且**不应**引入跨工具 `format="lines"` 参数（单这一项就会超预算且对正文主导型响应边际收益极低）。
2. **推荐分两阶段落地，将 Schema 迁移风险隔离在最后一步**：
   - **第一阶段（Schema v9 零迁移）：P123 + P124**。P123 靠紧凑 JSON 与源头去重将 `status` 压降 **-66.8%**、`resume` 列表压降 **-50.4%**、`brief` 压降 **-18%～-25%**（非正文开销降 57%–60%）、`search` 压降 **-14%～-17%**；P124 直接复用已存在的 `Provenance::Runtime` 绕开 SQLite v5 `CHECK` 约束的 27 列重建风险，同时杜绝 LLM 自证 `verbatim: true` 的幻觉污染，并以离线 CLI `mempal provenance backfill` 处理 1,844 条历史记录。
   - **第二阶段（增量 Schema v10）：P125**。利用 `drawer_vectors` 在软删除后**仍完整保留全部 1,852 条向量**的既有特性，仅需 3 个可空列 + 1 个部分索引（纯 `ALTER TABLE ADD COLUMN`，无需重建表），即可在 `mempal_search` 与 `mempal_context` 中将 `demoted`/`retired` 及带原因软删除条目隔离输出到独立的 `tombstones[]` 数组，以原始余弦相似度门槛（`sim >= 0.60`）防止 RRF 误报。

---

## 一、跨线全局约束与预算总账

### 1.1 MCP `tools/list` 字符预算（硬红线 `SURFACE_BUDGET_CHARS = 6,500`，`server.rs:2052`）

| 阶段 | 新增 MCP 参数 / 描述改动 | 估算增幅 | 累计 `tools/list` | 剩余余量 |
|---|---|---:|---:|---:|
| 基线（`28bfbce`） | 6 工具，0 `outputSchema` | 0 | **6,157 chars** | 343 chars |
| **P123** | `AdminToolRequest.verbose: Option<bool>` | ~+95 chars | ~6,252 chars | ~248 chars |
| **P124** | **0 新增参数**（MCP `mempal_ingest` 固定写 `Runtime`） | **+0 chars** | ~6,252 chars | ~248 chars |
| **P125** | `AdminToolRequest.{reason, superseded_by}` + 描述微调 | ~+177 chars | **~6,429 chars** | **~71 chars** |
| *(否决项)* | 若为 4 个读工具加 `format="lines"` 参数 | ~+400 chars | ~6,829 chars (**超标**) | -329 chars |

### 1.2 SQLite Schema 与架构不变量护栏

- **Schema 版本**：P123 与 P124 均保持 **`CURRENT_SCHEMA_VERSION = 9`**；仅 P125 推荐升至 **`v10`**（纯增量 `ALTER TABLE ADD COLUMN` + 部分索引，旧 v9 二进制会由 `doctor.rs:64-70, 99` 的 `UnsupportedSchemaVersion` 明确拒绝而非静默损坏）。
- **架构测试硬约束（`tests/architecture_invariants.rs`）**：
  - `architecture_invariants.rs:183-217` 冻结了 `mempal-runtime` 的裸 SQLite（`.conn()`/`rusqlite`）白名单（仅允许 `{doctor, knowledge_card_backfill, knowledge_card_lifecycle, projects, search/mod}.rs`）；P124/P125 新增 SQL 必须放在 `mempal-store-sqlite` 或 `search/mod.rs`。
  - `architecture_invariants.rs:136` 与 `tests/workspace_crates.rs:135, 169` 硬编码 `CURRENT_SCHEMA_VERSION == 9`，P125 升 v10 时须同步更新。
  - `crates/mempal-mcp-server/src/server.rs:2185` 硬编码 `mempal_admin` 的 `expected_props`（`&["action", "drawer_id", "include_protocol"]`），P123/P125 增参时须同步更新。
- **前序遗留确认**：首轮报告提及的旧 `server.rs:4574` 过时 `<= 3,000` 注释已在 Wave-2 重构（`33deab8`）中自然清除，当前 `server.rs:2123` 与 `crates/mempal-mcp-protocol/src/lib.rs:260,365` 已统一对齐 `<= 2,000`。

---

## 二、P123 深度设计：五大高频读载荷减重与去重

基于 `~/.cargo/bin/mempal serve --mcp` 的真实只读探针（`Q1 = "mcp tool schema"`、`Q2 = "cowork bus delivery receipts"`、`Q3 = "reindex atomic"`，另加 `mempal_admin({})` 与 `mempal_resume({})`），所有紧凑渲染均收口于 `crates/mempal-mcp-server/src/compact.rs`，**不改任何内部 typed DTO 契约**，`verbose = true` 完整绕过压缩层保持向后兼容。

### 2.1 实测与模拟降幅总表（真实 1,852 抽屉 / 123 scopes / 67 项目库）

| 工具 / 模式 | 当前实测（compact） | 推荐 P123 方案后（模拟） | 降幅 | 说明 |
|---|---:|---:|---:|---|
| `mempal_admin(status)` | **7,025 B** | **2,333 B** | **-66.8%** | Wing 分组紧凑 JSON，**反而小于行式文本（2,427 B）** |
| `mempal_resume()`（项目列表） | **7,856 B** | **3,895 B**（表格式） / 3,356 B（管道串） | **-50.4%** / -57.3% | 67 项目去重复键，零信息损失 |
| `mempal_context(mode="brief")` | **19.7 / 30.7 / 29.1 KB** | **14.9 / 25.1 / 22.3 KB** | **-18.3% ～ -24.5%** | 非正文开销直降 **57%–60%** |
| `mempal_context(mode="pack")` | **14.5 / 24.7 / 21.6 KB** | **13.7 / 24.1 / 21.0 KB** | **-2.3% ～ -5.6%** | 77%–85% 为无损原文；元字段开销降 15%–25% |
| `mempal_search(top_k=10)` | **16.4 / 22.5 / 18.9 KB** | **13.8 / 19.4 / 15.6 KB** | **-13.5% ～ -17.4%** | 非正文开销直降 **49%–56%** |

### 2.2 逐面根因与落地细节

1. **`mempal_admin(action="status")`（7,025 B → 2,333 B，-66.8%）**
   - **根因**：`server.rs:763-812` 返回 `McpOut::plain(StatusResponse)` 绕过了 `compact.rs`；`AdminToolRequest`（`tools.rs:311-321`）无 `verbose` 字段；123 条 `ScopeCount`（67 wing，64 条 `room: null`）独占 6,854 B（97.6%）。
   - **方案**：在 `AdminToolRequest` 增加 `verbose: Option<bool>`（+95c），将 `mempal_status` 切换为 `McpOut::rendered(..., PayloadShape::Status, verbose)`。`PayloadShape::Status` 将 `scopes` 折叠为无损的 Wing 分组对象：仅含无 room 抽屉的 wing 记为 `"wing": N`，含 room 的 wing 记为 `"wing": {"_": N, "room_a": M}`。
   - **数据证明**：Wing-map JSON（**2,333 B**）优于 slug 数组（`2,774 B`）甚至优于纯行式文本（`2,427 B`），同时保持 100% 标准 JSON 结构。

2. **`mempal_resume()` 无 `query` 项目列表（7,856 B → 3,895 B，-50.4%）**
   - **根因**：`server.rs:472-480` 走 `PayloadShape::Generic`，仅剪掉了 31/67 条 null `path`。实测字段占比：`last_activity` 1,943 B、`path` 1,766 B、`wing` 1,440 B、`knowledge` 938 B（64/67 都是 `0`）、`evidence` 911 B（64/67 等于 `total`）、`total` 710 B。
   - **方案**：为 `query: None` 分支新增 `PayloadShape::Projects`（`verbose=true` 保留原 `ProjectSummary` 对象数组）。推荐**表格式 JSON**：
     ```json
     {"columns":["wing","total","knowledge","last_activity","path"],"projects":[["mempal",42,2,"2026-12-13","/Volumes/Disk/cli/mempal"],...]}
     ```
     （无损、保类型、**3,895 B / -50.4%**；若追求极致可采用管道串数组 `3,356 B / -57.3%`）。

3. **`mempal_context(mode="brief")`（-18.3% ～ -24.5%，非正文开销 -57% ～ -60%）**
   - **根因（`crates/mempal-runtime/src/brief.rs`）**：
     - `brief.rs:123-132`：`unresolved_items` 把已在 `evidence`/`key_facts`/`cards` 中的 `item.text` 和完整 `BriefCitation` **100% 整段克隆**（Q1/Q2/Q3 分别 3/3、1/1、2/2 全部重复，白耗 **3,929 / 2,955 / 3,605 B**）。
     - `brief.rs:184-202`：`uncertainty` 为 `unresolved_items` 与 `conflict_cue` 再次克隆整份 `BriefCitation`（**672 / 972 / 1,734 B**）。
     - `brief.rs:136-147`：内联实体提取仅过滤 7 个停用词（`The|This|That|No|Brief|Use|Review`）且无上限 `BTreeSet`，实测抓出 **90 / 231 / 218** 个高噪词（`AFFECTED`, `ALL`, `AND`, `Also`, `Avoid`, `BUG`，占 **892 / 2,253 / 2,283 B**）。
     - 每条 `citation` 均重复 `anchor_kind`/`anchor_id`。
   - **方案**：
     - **源头治理（CLI + MCP 共益，`brief.rs:136-147`）**：补齐封闭类英文停用词表、剔除全大写普通英文词（`>5` 字母）、按频次截断上限 `<= 20`。
     - **紧凑层（`PayloadShape::Brief`）**：① `drawer_id` 已出现在 `key_facts`/`evidence`/`cards` 的 `unresolved_items` 折叠为 `{"drawer_id", "snippet"}`（命中关键词前后 `±60` 字符）；② `uncertainty[*].citations` 改为 `drawer_ids: [str]`；③ 将 `(anchor_kind, anchor_id)` 提升到顶层 `anchors[]`，每条 citation 仅留 `"anchor": idx`（完整保留 `drawer_id`、`source_file` 及非空 `card_id`）。

4. **`mempal_context(mode="pack")`（-2.3% ～ -5.6%）**
   - **根因**：`server.rs:724-728` 走 `PayloadShape::Generic`，每条 `ContextItem`（`context.rs:65-74`）重复顶层 `anchors[]` 已列出的 `anchor_kind`/`anchor_id`/`parent_anchor_id`（**924 / 672 / 672 B**），并残留空数组 `distill_suggestions: []`（`server.rs:756`）；其余 77%–85% 均为无损原文。
   - **方案**：新增 `PayloadShape::Pack`——item 以 `"anchor": idx` 引用顶层 `anchors[]`、省去已在顶层出现的 `parent_anchor_id`、剪掉空的 `distill_suggestions`，严格保留 `text`、`drawer_id`、`source_file`、`trigger_hints`。

5. **`mempal_search`（-13.5% ～ -17.4%，非正文开销 -49% ～ -56%）**
   - **根因（`crates/mempal-runtime/src/aaak/codec.rs:228-324`）**：`extract_tokens(text, true)`（`codec.rs:249-274`）**仅在 `else`（`topics`）分支过滤 `STOP`，实体分支完全没过滤停用词且无上限**！随后 `default_entity_code`（`codec.rs:308-324`）截前 3 字母（`"Implement*" → "IMP"`, `"The" → "THE"`）或把两字母词（`"In"`, `"To"`）哈希成随机 3 字母伪实体（`"LKC"`, `"YPC"`），单条命中最高吐出 33 个无意义代码！此外 `emotions` 固定默认 `["determ"]`、`flags` 默认 `["CORE"]`、`importance_stars` 键名开销比达 20:1。
   - **方案**：
     - **源头修补（`codec.rs:249-274`）**：在实体提取分支同样过滤封闭类英语停用词（冠词/代词/介词/助动词/常见副词，**保留** `"Arc"`/`"Decision"`/`"Alice"` 及中文实体以免影响 `codec.rs:426-429`、`signals.rs:51-62`、`tools.rs:429`、`factcheck/names.rs:30` 既有单测）。
     - **紧凑层（`PayloadShape::Search`，`compact.rs:43-71`）**：在 `!verbose` 下剪除 `entities`、`emotions`、`importance_stars`、默认值 `flags == ["CORE"]`、`domain == "project"`、`field == "general"`、`memory_kind == "evidence"` 以及 `anchor_kind`/`anchor_id`/`parent_anchor_id`；`verbose = true` 100% 维持 P119 前全字段契约。

### 2.3 为何否决 `format="lines"` 参数

1. **预算硬碰撞**：4 个读工具各加 `format` 约耗 ~400 chars，直接击穿 `6,500` 上限。
2. **收益边际极低**：`status` 的 Wing-map JSON（2,333 B）已比行式文本（2,427 B）更小；`resume` 表格/管道串 JSON 已吃掉行式收益的 85%–97%；`pack`/`search`/`brief` 中 77%–88% 为原文，换掉 JSON 仅省 5%–7% 却破坏所有 `JSON.parse()` 下游。

### 2.4 P123 测试影响面（极小）

所有内部 typed DTO 及 `*_json_for_test`（`server.rs:195-211`）均不受影响；仅需有意识更新 `server.rs` 中 3 处测试（`server.rs:2185` `mempal_admin` 的 `expected_props` 加 `"verbose"`、`server.rs:2385` `assert_wire_matches_dto` 传 `verbose=Some(true)` 并补 compact 断言、`server.rs:2551` 同步 `PayloadShape::Projects` 断言），并更新 `server.rs:389` `mempal_search` 工具描述（注明 `verbose=true` 返回 AAAK 信号）及补充多 wing/room `status` 压缩率单测。

---

## 三、P124 深度设计：Provenance 出处闭环（Schema v9 零迁移）

### 3.1 全仓写路径审计与 99.8% `human` 失真根因

| 写入入口 | 代码位置 | 当前 `SourceType` | 当前 `provenance` | 合理归属 |
|---|---|---|---|---|
| MCP `mempal_ingest`（标准） | `server.rs:546,558,595,605` | `Manual` | **`Human`（失真根源）** | **`Runtime`** |
| MCP / CLI `diary_rollup` | `ingest/diary.rs:118-139` | `Manual` | `Runtime`（已正确） | `Runtime` |
| CLI `cowork capture --execute` | `cowork/bus.rs:855-877` | `Manual` | **`Human`（顺手修复）** | **`Runtime`** |
| CLI `mempal ingest <file\|dir>` / `reindex` | `ingest/mod.rs:177-239`, `reindex.rs:104` | `Project` / `Conversation` | `Research` / `Human` | 不变 |
| CLI `phase3 research ingest` | `src/main.rs:2285-2305` | `Project` | `Research` | 不变 |
| REST `POST /ingest` | `src/api.rs:146-171` | `Manual` | `Human` | 不变（或显式可选） |
| CLI `knowledge distill` | `knowledge_distill.rs:125,155,166` | `Manual` (`Knowledge`) | `NULL` | 不变（由 `tier`+`status` 表达权威） |

实库只读统计（`1,852` 行）：`1,844` `manual/human/evidence`、`4` `manual/NULL/knowledge`、`3` `manual/runtime/evidence`（`agent-diary://`）、`1` `project/research/evidence`（`decision.md`）。几乎所有记忆均通过 MCP `mempal_ingest` 写入，而 `anchor::bootstrap_provenance`（`crates/mempal-agent-memory/src/anchor.rs:56-61`）将 `SourceType::Manual` 硬映射为 `Provenance::Human`。

### 3.2 SQLite `CHECK` 约束与 v9 零迁移关键决策

- **硬约束发现**：Migration v5（`crates/mempal-store-sqlite/src/lib.rs:1472`，实库 `sqlite_master` 已核实）建有：
  ```sql
  provenance TEXT CHECK(provenance IN ('runtime','research','human'))
  ```
- **若强行引入新枚举（如 `'agent'` / `'user_verbatim'`）**：SQLite 不支持原地修改 `CHECK`，必须做**Schema v10 + 27 列 `drawers` 全表重建**（`PRAGMA foreign_keys = OFF` 处理 `triples.source_drawer` 与 `knowledge_evidence_links.evidence_drawer_id` 外键，并重建 4 个索引 + 2 个 FTS5 触发器），且旧版 v0.10.0 二进制直接拒库。
- **推荐方案（零迁移，Schema v9 完全兼容）**：直接复用既有三元枚举中的 **`Provenance::Runtime`** 承担全部“Agent / 运行时经手写入”（`mempal_ingest`、`diary_rollup`、`cowork::capture`），保留 `Provenance::Human` 给真实对话导入（`Conversation`）与人工直写，保留 `Provenance::Research` 给项目文件与调研报告。
- **ID 哈希耦合提醒**：`hash_bootstrap_id`（`crates/mempal-runtime/src/core/utils.rs:80`）把 `provenance` 纳入 `drawer_id` 哈希。`mempal_ingest` 从 `Human` 改为 `Runtime` 后，相同文本将生成新 ID（不会静默覆盖历史行，`check_semantic_duplicate` 仍会拦截语义重复）。

### 3.3 MCP `mempal_ingest` 零新增参数原则（对照 `Mem-Forever` `brain.py`）

审计 `https://raw.githubusercontent.com/ilang-ai/Mem-Forever/main/tools/brain.py:2299-2300,3701-3714,3801-3803,3868-3871` 确认，其 `SOURCES` 体系最核心的一条硬安全边界是：**Agent 不能在无外部转录/Owner 佐证下自证 `owner_verbatim`**。

- **否决增加 `verbatim: Option<bool>`（+91c）或 `provenance` 枚举（+110c～+126c）**：因为 `IngestRequest.content`（`tools.rs:239`）描述已写着 `"Verbatim decision..."`，LLM 极易给自己的归纳顺手填 `verbatim: true`，重演 99.8% 错标，且违背 P122 清除治理参数的初衷。
- **采纳方案（+0 chars，预算 6,157 不变）**：MCP `mempal_ingest` 无条件落盘 `Provenance::Runtime`，在 `tools/list` 零增重的前提下天然建立可信边界（真正的人类原话由离线对话导入 / CLI 人工通道承载，高阶规则由 `knowledge_gate` 人工审批晋升）。

### 3.4 读侧紧凑透出设计

（注：`HEAD = 28bfbce` 已无 `ContextItemDto`/`BriefCitationDto`，`mempal_context` 直接序列化 `ContextPack`/`CognitiveBrief`。）

- **需扩展结构体**（全部 `#[serde(skip_serializing_if = "Option::is_none")]`）：
  1. `SearchResult`（`types.rs:360-387`）+ `search/mod.rs:26-28,277,324-352`（`DRAWER_SELECT_COLS` 补 `provenance`，注意距离列索引 `15 → 16`）→ `SearchResultDto`（`tools.rs:54-90,117-158`）；
  2. `ContextItem`（`context.rs:65-74,210-222,400-412`，卡片为 `None`）；
  3. `BriefCitation`（`brief.rs:59-62,97-103`）；
  4. 可选：`ResumeEvidence`（`projects.rs:17-20,142-153`）。
- **紧凑键名与不省略默认值**：
  - 在 `compact.rs` `!verbose` 模式下将 `"provenance"` 缩写为 `"prov"`（`,"prov":"runtime"` = **17 B**，比全称省 6 B/条）；
  - **非空时必须输出，不要省略 `"runtime"`**：因为 `MemoryKind::Knowledge` 的 `provenance` 为 `None`（会被 `compact.rs` 剪成 0 B），若同时省略 `"runtime"`，下游无法区分“运行时证据”与“由 `tier`+`status` 表达权威的知识条目”。

### 3.5 1,844 条历史数据的处置：离线可选 `backfill` 而非自动迁移

对真实 `~/.mempal/palace.db` 1,844 条 `manual/human/evidence` 抽屉做 `source_file` 分布统计：
- 明确 Agent/Hook 标签（`codex*`、`claude*`、`stop hook` 等）：**1,319 条（71.5%）**
- 自由文本标签：**167 条（9.1%）**
- 会话标签（`conversation`、`session*`、`grilling`）：**166 条（9.0%）**
- 文件路径引用（`/abs/path`、`*.md` 等）：**150 条（8.1%）**（抽检正文均为 Agent 写的 `Decision: ...` 引用某文件，并非 CLI 文件导入）
- 合成 `mempal://drawer/...`（`source: None`）：**41 条（2.2%）**；URL：**1 条（0.1%）**

**决策**：禁止在 SQLite migration 中静默改写老数据；但也不能永远放任老 Agent 总结顶着 `human`（否则会产生“老总结比新总结更权威”的信任倒挂）。应提供**离线显式 CLI**：
`mempal provenance backfill [--dry-run | --execute] [--all-manual]`
默认仅将匹配 Agent/Hook/合成标签的 **1,360 条** 原地更新为 `provenance = 'runtime'`（加 `--all-manual` 覆盖全部 1,844 条），保持 `id`、外键、向量与 FTS 不变，并写一条汇总日志到 `audit.jsonl`。

---

## 四、P125 深度设计：Tombstone 墓碑与防复发护栏（增量 Schema v10）

### 4.1 存储与生命周期硬约束审计（实库实测）

1. **`knowledge_events` 无法承接 Stage-1 抽屉降级事件**：
   - `crates/mempal-store-sqlite/src/lib.rs:1522-1539` 定义了 `FOREIGN KEY(card_id) REFERENCES knowledge_cards(id) ON DELETE RESTRICT` 且开启了 `PRAGMA foreign_keys = ON`（`lib.rs:167`）与 append-only 触发器。强塞 Stage-1 drawer ID 会触发外键报错。
   - `demote_knowledge`（`knowledge_lifecycle.rs:117-134`）调用 `update_knowledge_lifecycle` 仅更新 `status`/`verification_refs`/`counterexample_refs`，校验过的 `reason_type`（`contradicted|obsolete|superseded|out_of_scope|unsafe`）与 `reason` **只落盘在 `~/.mempal/audit.jsonl`**（实库第 11 行：`drawer_christmas_dance_knowledge_6fdb1d00ac8e`，`reason_type=contradicted`，`reason` 180 chars）。
2. **`soft_delete_drawer` 对两套索引的行为差异（重大架构利好）**：
   - **`drawers_fts`**：触发器 `drawers_au_softdelete`（`lib.rs:1458-1461`）会在软删除时立刻将行移出 FTS5（实库 `drawers_fts_docsize = 1,841`，`0/11` 软删行在 FTS 中；`1/1` demoted 知识仍在 FTS 中）。
   - **`drawer_vectors`（`vec0`）**：**软删除完全不删向量！** 实库 `drawer_vectors_rowids = 1,852`（`11/11` 软删 + `1/1` demoted 全部保留在向量索引中）。这意味着基于向量的墓碑召回**零额外嵌入、零额外向量存储成本**。
3. **审计日志缺口**：CLI `delete_command`（`src/main.rs:2323-2333`）仅记 `{"drawer_id"}`，而 MCP `mempal_admin(delete)`（`server.rs:688-707`）**完全不写 `audit.jsonl`**。
4. **`purge_deleted` 与 P117 `reindex` 交互**：
   - `purge_deleted`（`lib.rs:911-928`）会连同 `drawer_vectors` 一起硬删软删行（除非被 `knowledge_evidence_links` `ON DELETE RESTRICT` 保护）。P125 中 `purge` 默认应跳过带 `tombstone_reason IS NOT NULL` 的行（仅 `--force` 硬清）。
   - `reindex_sources`（`lib.rs:437-534`）过滤 `deleted_at IS NULL` 不动软删行，并已通过 `source_knowledge_reference_summary` 保护含 `demoted`/`retired` 在内的 `counterexample_refs`。

### 4.2 Schema v9 vs Schema v10 决策矩阵

| 维度 | 方案 A：Schema v9（零迁移） | 方案 B：Schema v10（**强烈推荐**） |
|---|---|---|
| 底层实现 | 扫 `audit.jsonl` 拼 `demoted` 原因；`delete` 无法存原因 | `drawers` 增量加 3 个可空列 + 1 个部分索引 |
| `demote` 原因可靠性 | 脆弱：`O(文件)` 扫描，日志轮转/换机即丢 | SQLite 原生列，`DRAWER_SELECT_COLS` O(1) 读取 |
| `mempal_admin(delete)` 墓碑 | **不可实现** | 原子写入 `tombstone_reason` + `superseded_by` + 补写 `audit.jsonl` |
| 迁移复杂度 | 0 | **纯 `ALTER TABLE ADD COLUMN`**（`apply_migration_atomic`），无表重建风险 |
| 旧二进制行为 | 兼容 | `doctor` / `Database::open` 报 `UnsupportedSchemaVersion(10 > 9)` 安全拒绝 |

**推荐 v10 增量 DDL**：
```sql
ALTER TABLE drawers ADD COLUMN tombstone_reason TEXT;
ALTER TABLE drawers ADD COLUMN tombstone_reason_type TEXT
  CHECK(tombstone_reason_type IN ('contradicted','obsolete','superseded','out_of_scope','unsafe'));
ALTER TABLE drawers ADD COLUMN superseded_by TEXT;
CREATE INDEX IF NOT EXISTS idx_drawers_tombstone ON drawers(status, deleted_at)
  WHERE deleted_at IS NOT NULL OR status IN ('demoted','retired');
```

### 4.3 检索隔离与防污染设计（借鉴 `Mem-Forever` `::EXCLUDE{}` 思路）

从 `Mem-Forever/tools/brain.py:1381, 1837-1838, 2211-2220` 仅借鉴“结构化反驳元组（被废止项 + 原因类型 + 简短反驳/替代引用）”，彻底摒弃其文本标记语法。

1. **修复当前高危泄露（`search/filter.rs:5-16` & `search/mod.rs`）**：
   - 当 `filters.status.is_none()`（即全部 MCP `mempal_search` 与默认 CLI 搜索）时，将 `status IN ('demoted','retired')` 从活跃 `results[]` 中排除，防止 Agent 把已废止规则当作有效事实引用；
   - 当 CLI 显式传 `--status demoted|retired`（`tests/mind_model_bootstrap.rs:950-954`）时，保持原样返回。
2. **严格相似度门禁（绝不能用 RRF 排名！）**：
   - 复用查询向量对 `d.status IN ('demoted','retired') OR (d.deleted_at IS NOT NULL AND d.tombstone_reason IS NOT NULL)` 执行单次 vec0 KNN 查询（小库 `<4096` 时调大 `knn_k` 避免遗漏）。
   - **硬门槛**：原始向量余弦相似度 **`sim >= 0.60`**（或同时命中 FTS 且 `sim >= 0.45`），上限 **`max_tombstones = 2`**。绝不按 RRF 排名放行（单条 `demoted` 抽屉在空集合里永远 RRF 第 1，`1/61 = 0.016`，会导致无关查询频频弹墓碑噪声）。
3. **零空载开销的紧凑载荷**：
   - 在 `SearchResponse`、`ContextPack`、`CognitiveBrief` 顶层增加 `#[serde(skip_serializing_if = "Vec::is_empty", default)] pub tombstones: Vec<TombstoneDto>`——**无命中时 0 字节开销**。
   - `mempal_context` 的 `sections[]` 严格维持 `[Canonical, Promoted]`（保障 `tests/context_assembler.rs:263-288` 与 `tests/knowledge_lifecycle.rs:321-329` 全绿）；高相关墓碑（含已降级/退役卡片）仅出现在顶层 `tombstones[]`（并在 `brief.uncertainty` 追加 `kind = "tombstone_match"` 提示）。
   - 单条紧凑墓碑（经 `compact.rs` 去空后 ~105 chars）：
     ```json
     {"drawer_id":"drawer_...","status":"demoted","label":"<=72c","reason_type":"contradicted","reason":"<=100c","superseded_by":"drawer_..."}
     ```
4. **MCP `mempal_admin(action="delete")` 可选扩展**：
   - 新增两个可选字段：`reason: Option<String>`（`/// Why deleted (keeps tombstone).`）与 `superseded_by: Option<String>`（`/// Replacement drawer_id.`），共增 ~177 chars，仍在 `6,500` 硬预算内；不传 `reason` 的普通软删除仍完全静默，不制造垃圾墓碑。

---

## 五、推荐实施顺序与待拍板决策清单

| 顺序 | 编号 | 核心范围 | Schema | `tools/list` 变化 | 风险级别 |
|---:|---|---|---|---|---|
| 1 | **P123** | `status`/`resume`/`brief`/`pack`/`search` 紧凑去重 + `aaak/codec.rs` & `brief.rs` 实体停用词治理 | **v9 不变** | `6,157 → ~6,252` | 低（仅 `compact.rs` + 2 处提取器 + 3 处单测） |
| 2 | **P124** | `mempal_ingest` & `cowork::capture` 写 `Provenance::Runtime` + 读侧紧凑 `prov` 透出 + 离线 `provenance backfill` CLI | **v9 不变** | **+0（~6,252）** | 低（零迁移，注意 `hash_bootstrap_id` 单测对齐） |
| 3 | **P125** | 增量 Schema v10（3 可空列 + 部分索引）+ `demoted`/`retired` 从 `search.results` 剥离至 `tombstones[]` + `sim >= 0.60` 门槛 + `delete` 可选 `reason`/`superseded_by` | **v9 → v10** | `~6,252 → ~6,429`（≤ 6,500） | 中（涉及 `CURRENT_SCHEMA_VERSION` 升版，旧二进制拒库） |

### 动手前需你确认的 3 个决策点

1. **是否按 `P123 → P124 → P125` 顺序推进，还是先落零迁移的 `P123 + P124` 观察效果再决定 `P125` 的 Schema v10？**
2. **P123 的 `mempal_resume()` 项目列表格式**：选**表格式 JSON**（`-50.4%`，强类型）还是**管道串 JSON 数组**（`-57.3%`，更短但需字符串拆分）？
3. **P125 升 Schema v10 是否需要同步做 `P124` 的枚举扩展**（若你满意用既有 `runtime`/`human`/`research`，则无需在 v10 重建 27 列 `drawers` 表，v10 保持纯 `ALTER TABLE ADD COLUMN` 最安全）？

---

## 六、未决事项与引用来源

- **残余主要 Token 占比**：P123 治理掉 50%–67% 的结构与噪声开销后，`pack`/`search`/`brief` 剩余体积的 77%–88% 为原始抽屉正文（11–21 KB）。这是“原文无损可引用”的固有成本，未来若需再压需引入显式 `max_chars` 摘录截断参数而非继续压缩 JSON 语法。
- **一手代码与外部引用**：
  - 本地源码（`HEAD = 28bfbce`）：`crates/mempal-mcp-server/src/{server.rs,tools.rs,compact.rs,output.rs}`、`crates/mempal-runtime/src/{brief.rs,context.rs,projects.rs,doctor.rs,knowledge_lifecycle.rs,knowledge_card_lifecycle.rs,knowledge_distill.rs,knowledge_gate.rs}`、`crates/mempal-runtime/src/aaak/{codec.rs,signals.rs}`、`crates/mempal-runtime/src/search/{mod.rs,filter.rs}`、`crates/mempal-runtime/src/ingest/{mod.rs,diary.rs,reindex.rs}`、`crates/mempal-runtime/src/cowork/bus.rs`、`crates/mempal-agent-memory/src/{types.rs,anchor.rs}`、`crates/mempal-store-sqlite/src/lib.rs`、`src/{main.rs,api.rs}`、`tests/{architecture_invariants.rs,workspace_crates.rs,context_assembler.rs,knowledge_lifecycle.rs,mind_model_bootstrap.rs,normalize_version.rs}`。
  - 外部一手源码：`https://github.com/ilang-ai/Mem-Forever`（`tools/brain.py:1381,1837-1838,2211-2220,2299-2300,3701-3714,3801-3803,3868-3871`）。
  - 实测探针：`sqlite3 'file:~/.mempal/palace.db?mode=ro'`、`~/.mempal/audit.jsonl`、`~/.cargo/bin/mempal serve --mcp`。
