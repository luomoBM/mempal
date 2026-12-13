# 一手溯源研究报告：iLang / IML 0.6 / `Mem-Forever 3.4` 对比与 MemPal MCP 优化审计

- **研究日期**：2026-12-13
- **研究基线**：交接文档 `/var/folders/j7/sthfs63d4fb1ts5qn1nzwq040000gn/T/handoff-mempal-mcp-optimization-20261212.md`；MemPal 历史基线 `360769f`（v0.9.1）与当前 `HEAD` `b4440d2`（v0.10.0，SQLite schema v9）
- **核验原则**：全部结论均回溯至一手原文（官方站点、GitHub 规范仓库与实现源码、X 官方 oEmbed、MCP 官方规范与 TypeScript schema、`rmcp 1.3.0` / `rmcp-macros 1.3.0` 本地源码、MemPal 源码与 Git 历史、本机 `~/.cargo/bin/mempal serve --mcp` 只读探针及 `~/.mempal/palace.db` 只读查询）。全程未对真实 `$HOME` 执行任何写操作。

---

## 核心结论摘要

1. **iLang 自身的一手文档明确否认“Token 压缩/高熵编码”定位，且其运行时解码税远高于交接文档估计。** 尽管 `@ilanginc` 在 X 上称用 iLang 封装 MCP 是“合法作弊器，没有人 MCP 的熵密度超过我”，但 `ilang.ai` 与 `ilang-ai/iml-protocol` 官方一手测量证明：iLang 逐行 Token 成本与精炼自然语言持平甚至略高；核心运行时 `ilang-latest.md` 高达 **115,711 bytes（官方标注 31k tokens）**，全量版 `ilang-full.md` 达 **216,091 bytes**；IML 0.6 规则卡需预付 **8,795 bytes（2,654 `cl100k_base` tokens）**，整文编码反而比明文 iLang 消耗更多 Token（5,526 vs 5,246），官方 README 明言 *"the efficiency gate in ROADMAP.md stands unchanged and is not met"*；且其 45 模型一致性评测中位数为 **83% 语法通过率 vs 11% 执行通过率**。
2. **交接文档的核心架构共识完全站得住脚，但对 `Mem-Forever 3.4` 存在明显过度简化。** `Mem-Forever 3.4` 并非“纯文本靠 LLM 自维护”的脆弱脚本，而是一套由 **4,855 行纯标准库 Python 确定性引擎（`tools/brain.py`）** 驱动的 Git 记忆系统，包含写/读双侧 `provenance` 门禁、边界删除必须附带 owner tombstone、缺失事实排除法 `::EXCLUDE{}`、30/90 天自动衰减及机外授权（out-of-repo machine grants）。同时其宣传的“~400 tokens 平坦启动”存在口径滞后：`BRAIN.md` 在 v3.4 已涨至 **2,245 bytes（568 `o200k_base` tokens）**，而 Claude Code / Codex / Antigravity / Cursor 自动加载的 `CLAUDE.md`/`AGENTS.md` 高达 **26,435 bytes**。
3. **MCP 规范与 `rmcp 1.3.0` 源码解释了为何 MemPal v0.9.1 会发生 105K 字符握手膨胀与双倍载荷。** MCP 规范规定 `outputSchema` 为可选字段，但一旦返回 `structuredContent` 则为向后兼容 *SHOULD* 同时在 `content` 中再放一份序列化 JSON；`rmcp-macros 1.3.0` 只要见到返回类型末段为 `Json` 便自动派生 `outputSchema`，`rmcp::Json<T>` 则调用 `CallToolResult::structured` 强制双写。P118 改用 `McpOut<T>: IntoContents` 一举根除了全部 26 个 `outputSchema`（49,592 chars）及所有工具响应的双倍载荷。
4. **交接文档实测基线（33,151 chars）与线上真实基线（83,024 chars）的差值源于 Magpie 缓存剥离了 `outputSchema`。** 经 P118–P122（`9586d51`、`0a066a5`、`2704a1b`、`a735538`、`b4440d2`）改造后，实时只读探针测得 MemPal v0.10.0 的 MCP 握手已从 **104,939 chars** 骤降至 **7,988 chars（`tools/list` 6,157 + `instructions` 1,831，总降幅 -92.4%）**，交接文档三大抓手中的工具面瘦身与指令契约化已超额完成。
5. **剩余真正的优化空间集中在三个已实证缺口：**
   - **载荷膨胀热点转移**：`mempal_admin(status)` 仍达 **7,025 chars**（`scopes` 占 97.6%、JSON 键/语法占 68.4%，且绕过 P119 保留了 64 个 `"room":null`）；`mempal_resume()` 列表达 **7,856 chars**；`mempal_context(mode="pack")` 的 P119 降幅为 **0.0%**（12,727 → 12,727）；`mempal_context(mode="brief")` 仅降 **-2.2%**（16,012 → 15,660），且 `unresolved_items` 整段重复了 1,647 chars 已在 `evidence` 出现的正文。
   - **出处分级（Provenance）断层**：SQLite `drawers.provenance` 列早已存在，但 `mempal_ingest` 默认按 `SourceType::Manual` 写入 `human`，导致真实库 1,848 条 evidence 中 **1,844 条（99.8%）全被标为 `human`**，无法区分用户原话与 Agent 归纳；且 `SearchResult` / `ContextItem` / `BriefCitation` 读链路完全未透出 `provenance`。
   - **删除/废止墓碑提示（Tombstone Hints）缺失**：`soft_delete_drawer` 无原因/替代 ID 且被所有查询静默过滤；`demoted`/`retired` 知识在 `context`/`brief` 中静默消失，在 `search` 中虽返回但缺失仅记录于外部 `audit.jsonl` 的 `reason`/`reason_type`/`counterexample_refs`。

---

## 一、iLang v5.0 / IML 0.6 与 `Mem-Forever 3.4` 一手溯源与核验

### 1.1 触发讨论的 X 原帖核验

通过 X 官方公开 oEmbed 接口（`https://publish.twitter.com/oembed`）直接拉取了交接文档引用的两条帖子原文（发布日期均为 2026-12-03）：

- **原帖 `@JokerMayCry_Jun`**（`https://x.com/JokerMayCry_Jun/status/2128505790998958511`）：
  > 「这是首个全链路AI运营的，是帮服务的公司尝试一种新的运营模式，看看能活多久吧」
- **回复 `@ilanginc`**（`https://x.com/ilanginc/status/2128604475015241858`）：
  > 「我跟你说个捷径吧，MCP这块你用iLang做，你会发现就是合法的作弊器，因为我都是这样做的。没有人MCP的熵密度超过我。」

（注：X 正文互动与图片附件需登录态查看，未绕过任何访问控制；oEmbed 已完整验证交接文档转述的核心引语。）

### 1.2 iLang v5.0 与 IML 0.6 的真实定位、体积与实测表现

拉取 `https://ilang.ai/`、`https://ilang.ai/mcp-vs-a2a/`、`https://ilang.ai/prompt-compression/`、`https://runtime.ilang.app/manifest.json`、`https://github.com/ilang-ai/ilang`、`https://github.com/ilang-ai/iml-protocol` 与 `https://github.com/ilang-ai/ilang-conformance` 后，得到以下与“压缩省 Token”流行印象截然不同的一手事实：

#### （1）官方明确否认 iLang 是压缩格式，且承认逐行不省 Token

- `https://ilang.ai/`（FAQ 原文）：*"iLang is a specification between humans and AI: before the AI acts, it defines what that action is authorized to become; after, code checks whether it was done right. **It is not a prompting technique and not a compression format.**"*
- `https://ilang.ai/mcp-vs-a2a/`（Feature Comparison — Token efficiency）：
  > *"Not its purpose either. A terse request is 58 tokens in English and 55 as a chain (`cl100k_base`); line for line about the same in four public tokenizers. It reduces ambiguity, not tokens; counts on ilang.ai/prompt-compression/"*
- `https://ilang.ai/prompt-compression/`（2026-11-06 在 `cl100k_base` / `o200k_base` / DeepSeek-V3 / Qwen3 四个公开分词器上的逐行实测，单元格格式为 `iLang / 中文 / 英文`）：

| 语句类型 | `cl100k_base` | `o200k_base` | DeepSeek-V3 | Qwen3 |
|---|---:|---:|---:|---:|
| 单条 `::GENE{}` 的 `T:` 行 | 16 / 18 / 16 | 15 / 15 / 16 | 16 / 15 / 16 | 14 / 15 / 16 |
| 单条 `::RULE{}` | 16 / 18 / 12 | 14 / 11 / 12 | 18 / 8 / 12 | 14 / 9 / 12 |
| 单条 `::STATE{}` | 14 / 12 / 9 | 14 / 9 / 9 | 17 / 8 / 9 | 14 / 9 / 9 |
| 四步操作链 | 29 / 24 / 21 | 31 / 19 / 21 | 32 / 21 / 21 | 28 / 21 / 21 |

官方页面给出的根因分析非常坦诚：结构符号（`::`、`=>`、`|`、方括号、`@`）各占 1 个 Token，而下划线拼接短语会被 BPE 切得比空格分隔更碎，因此**精炼英文或中文在 Token 效率上普遍优于 iLang**；所谓“从 169 tokens 降到 55 tokens”仅发生在对比带寒暄废话的口语 prompt 时（去掉寒暄后的精炼英文是 58 tokens，差距仅 3 tokens / 5%）。

#### （2）iLang 运行时与 IML 0.6 引导税的精确测量

| 工件 | 一手来源 | 实测字节数 | 官方测量 Token 数 | 说明 |
|---|---|---:|---:|---|
| iLang Core Runtime (`ilang-latest.md`, v`2026.12.10-9c50c8f0f9c2`) | `https://runtime.ilang.app/manifest.json` + `ilang.ai` | **115,711 B**（2,064 行） | **27,498**（11-27 `cl100k`）→ **31k**（12-10 首页标称） | `ilang.wrap()` 每轮系统提示必带，需依赖 Provider Prompt Caching |
| iLang Full Runtime (`ilang-full.md`) | `https://ilang.ai/runtime/full` | **216,091 B**（2,972 行） | ~55k–60k（估算） | 含完整 `SPEC.md` + `SPEC-v4.0-FINAL.md` + `SPEC-v5.0.md` |
| iLang Media Extension (`ilang-media-latest.md`) | `manifest.json` + `ilang-ai/ilang/README.md` | **64,108 B** | **17,994**（11-27 `cl100k`） | 音视频/图像扩展词汇表 |
| IML 0.6 `RULE-SHEET.md`（v0.6.2） | `github.com/ilang-ai/iml-protocol` | **8,795 B**（8,765 chars） | **2,654**（`cl100k_base` 端口实测，上限 2,700） | 给模型读写 IML 0.6 的最小规则卡，每次会话上下文固定预付 |
| `MEM-FOREVER.ilang.md`（v3.4） | `https://ilang.ai/memory/MEM-FOREVER.ilang.md` | **6,076 B**（46 行） | ~1.8k–2.1k（估算） | iLang 规范的记忆模块声明全文 |
| `Mem-Forever` `BRAIN.md`（v3.4） | `github.com/ilang-ai/Mem-Forever` | **2,245 B**（15 行） | **568**（`o200k_base`, 2026-12-10 文件末尾注释实测） | README 正文仍沿用 2026-11-05 旧版 1,552 B 时的“~400 tokens”表述 |
| `Mem-Forever` `rules/GRAMMAR-CARD.md` | `github.com/ilang-ai/Mem-Forever` | **1,351 B**（13 行） | **381–410**（10 模型）/ **539**（Claude） | 无工具网页对话粘贴用最小记法卡 |
| `Mem-Forever` `AGENTS.md` / `CLAUDE.md` / `GEMINI.md` / `.cursorrules` | `github.com/ilang-ai/Mem-Forever` | **26,435 B**（298 行） | ~6.5k–7.5k（估算） | 编码 Agent 打开仓库时**实际自动注入**的完整规范文件（与 `SKILL.md` 逐字节一致） |

#### （3）IML 0.6 语法特性与实证失败的压缩门禁

依据 `github.com/ilang-ai/iml-protocol` 的 `SPEC-IML-0.6.md` 与 `README.md`：
- **定位**：IML（I-Lang Machine Layer）是 iLang 文档的确定性编解码层（纯 Python stdlib），由固定 canon commit（`d1d4367` / `ilang-spec 5.0.11`）派生出 **88 个动词根、13 个希腊字母别名、49 个修饰符键码、25 个实体标记、50 个双字符声明码**（0.6 相对 0.5 唯一变更是新增 `::EXCLUDE` → `:EX`，并把头部升级为 `#iml/0.6/ba5fde00dd69` 以冻结 0.5 注册表摘要）。
- **示例**：`[READ:@GH|path=readme.md]=>[XLAT|lng=zh]=>[FMT|fmt=md]=>[Ω]` 编译为 `#iml/0.6/ba5fde00dd69 RD@GHpt=readme.md XLln=zh FMfm=md $`；声明块 `::RULE{...}` 编译为 `:RL"..."`，但花括号内的业务文本保持原文不压缩。
- **官方自己发布的实测打脸“压缩神话”**（`iml-protocol/README.md:106-184`）：
  - 在 72 条纯操作链语料上，IML 0.3/0.4 文档形态（1,315 `cl100k` tokens）确实低于 JSON 基线（3,195）和明文 iLang（2,040），但**加上单次规则卡成本后（1,315 + 1,792 = 3,107）立刻超过明文 iLang（2,040）**。
  - 在包含声明层的 20 篇完整文档语料 `corpus/golden-0.5/` 上，**IML 0.5 文档（5,526 `cl100k` / 5,500 `o200k` tokens）本身就比明文 iLang 源码（5,246 / 5,187 tokens）更费 Token**，还不算额外 2,596–2,654 tokens 的规则卡。
  - 官方在 `README.md:110` 与 `README.md:184` 明确声明：**"No token or cost saving."** / **"That is the measurement; the efficiency gate in ROADMAP.md stands unchanged and is not met."**

#### （4）iLang 官方一致性评测与 MCP 实际形态

- **一致性评测（`ilang.ai` 首页 & `github.com/ilang-ai/ilang-conformance/README.md`）**：45 次模型运行（320 用例：120 grammar + 100 exec + 100 judge）显示，32 次可比运行的中位数为 **83% 语法通过率 vs 11% 执行通过率**，最高综合加权分 0.8417（无模型达到 L1）。后续 4.3.0 改写规范把决策交给代码 `f_v5` 后，DeepSeek 免费路由执行通过率才从 10/100 升至 68/100——这反过来印证了**真正提升可靠性的不是私有符号语法，而是把关键判断下沉到确定性代码**。
- **iLang 自身的 MCP 服务器（`https://mcp.ilang.ai/mcp`，见 `ilang-ai/ilang/README.md:23`）**：仅暴露极少工具（`ilang_runtime`、`ilang_full`、`ilang_validate` + prompt `ilang`），本质是把 31k-token 运行时规范按需喂给模型并做语法校验，而非高密度检索数据库。

### 1.3 `Mem-Forever 3.4` 核心机制一手拆解

直接审读 `https://ilang.ai/memory/MEM-FOREVER.ilang.md`（46 行）以及 `github.com/ilang-ai/Mem-Forever` 的 `README.md`（448 行）与 `tools/brain.py`（4,855 行 Python，零外部依赖）后，其核心工程机制可归纳为六大支柱：

1. **存储模型（推导式记忆 $M = R \cup K \cup H$，零代码副本）**：
   - `M ∩ live(S) = ∅`：严禁把文件路径、函数逻辑或服务器实时状态存入记忆（`no_code_memory, HEAD_holds_it`），只存 `HEAD` 无法返回的推理（`R`：`soul/`、`memory/*.md`、`log/`）、门禁账本（`K`：`env/ledger.env` + `env/keys.env`）与里程碑交接单（`H`：`handoff/CURRENT.md`，固定四字段 `::PROGRESS{date|done|next|unverified}`）。
   - 单条记忆单文件，200 行自动折叠最老条目，`memory/MEMORY.md` 保持一行一条索引按需懒加载。
2. **六级显式出处分级与强证据绑定（`brain.py:2299-2300, 3782-4004`）**：
   - 定义 `SOURCES = ("owner_verbatim", "owner_confirmed", "owner_claimed", "agent_inferred", "imported", "legacy")` 与 `OWNER_SOURCES = ("owner_verbatim", "owner_confirmed", "legacy")`。
   - `brain.py evidence add` 默认只给 `owner_claimed`（权限等同 `agent_inferred`），**只有通过 `--transcript` 在用户原始轮次里命中哈希指纹 `q:`，或经主人执行 `evidence confirm <q>` 后，才允许标记 `by:owner_verbatim|q:<id>` 或 `owner_confirmed`**。
   - **权限隔离**：仅 `OWNER_SOURCES` 可创建或保留硬边界 `::BOUNDARY{}` 和反模式 `A:` 行；Agent 或导入文件擅自写入的边界会被 `provenance repair` 自动降级为 `::FACT{...|conf:tentative|note:was_a_boundary_without_owner_evidence}`，并按 `brain.py review` 在 pre-commit **与读时**双重拦截。
3. **墓碑机制（Tombstone，`MEM-FOREVER.ilang.md:38-39`；`brain.py:4032-4040`）**：
   - 任何 `::BOUNDARY{}` 若被删除或改写，除非同文件存在由主人签发的墓碑 `::DECIDE{@OWNER}{what:retire <never>|...|by:owner_verbatim|owner_confirmed}`，`review_text()` 直接以 `exit 1` 拒绝提交（`boundary deleted or rewritten without an owner tombstone`）。
   - Owner 来源的块永不衰减，只能通过显式墓碑退役。
4. **反幻觉补缺：排除法 `::EXCLUDE{}`（v3.2 引入，`brain.py:3816-3834, 4043-4050`）**：
   - 记忆缺口禁止靠模型回忆脑补，必须写出 `::EXCLUDE{id|candidates:...|out:candidate(refuting_constant)|left:...|conf:tentative|by:agent_inferred}`。
   - `review` 拒绝缺少 `out:`（即无反证的纯猜测）、`candidates` 或 `left` 的记录；`verify` 校验反证常量在 brain 中真实可查；`left:none` 允许显式记录“缺口未闭合”；主人 `evidence confirm <id>` 后自动把 `left` 升级为 `::FACT{...|by:owner_confirmed}` 并保留排除轨迹。
5. **时间衰减与三日确认门禁（`brain.py:3874-3900`）**：
   - `agent_inferred` 块必须至少跨越 3 个独立日期（`seen >= 3`）才可升为 `confirmed`，否则被 `review` 降级读作 `tentative`。
   - `tentative` 块超 30 天（`TENTATIVE_TTL`）自动清理；`agent_inferred` 的 `confirmed` 块 90 天未见（`CONFIRMED_AGENT_TTL`）降回 `tentative`，再 30 天移除；无 `why:`/`used_by:` 边的孤儿常量 90 天清理。
6. **三态密钥账本与机外授权（`brain.py:2821-3230`）**：
   - 凭据静态以 `enc1:`（XOR SHA-256 + `env/pepper` 混淆而非加密）存在私有库中，确保“主人永不被锁死”（`ledger decode` 零口令单命令恢复），而 Agent 需同时满足“活跃 `next` 项点名该门 + 本机 `.git/config` 存在 `brain.grant.<DOOR>`（不入库，防克隆/提示注入窃权）+ 顶层高危门需主人一次性 OTP”方可 `unlock`。

### 1.4 复核交接文档三项架构共识：成立点与被忽视的细节

| 交接文档共识 | 一手核验结论 | 补充与修正（交接文档遗漏/过度简化之处） |
|---|---|---|
| **1. 绝不重写 MemPal 本体引擎，不退化成“纯文本/Git+Markdown 靠 LLM 自维护”** | **方向完全正确，但定性过度简化** | MemPal 的 SQLite 混合检索（vector + FTS5 + RRF）、分层 Mind-Model 上下文组装、知识卡片/图谱与实时双端 `cowork` 是 `Mem-Forever`（无向量/BM25 索引、单人单仓文本索引）无法替代的核心壁垒。**但交接文档误把 `Mem-Forever` 描述为“靠 LLM 自维护”**：实际上 `tools/brain.py`（4,855 LOC）拥有非常严密的确定性校验器、pre-commit 门禁、读时重写防御与 94 个自动化测试场景（45 brain + 49 Hermes）。真正不该学的是放弃数据库检索能力，而不是轻视其确定性门禁设计。 |
| **2. 不直接引入 iLang / IML 0.6 私有压缩语法** | **证据比交接文档更充分、结论更铁** | 交接文档估计“数千 token 的解码税”其实偏保守——完整 iLang 核心运行时高达 **27.5K–31K tokens**，IML 0.6 规则卡也要 **2,654 tokens**，且官方实测证明 IML 0.5/0.6 整文不省反增 Token，45 模型执行通过率中位数仅 **11%**。在 MemPal 中引入 iLang/IML 属于负优化。 |
| **3. 学其意不学其形：工具域聚合 + 紧凑输出 + 极简规则契约** | **完全成立，且应补全“确定性元语义”** | 除了协议层瘦身，`Mem-Forever 3.4` 真正领先于当前 MemPal 线上行为的并非语法，而是三条**数据治理语义**：① 区分 `owner_verbatim` vs `agent_inferred` 的出处防污；② 边界/规则退役时保留可检索的 `tombstone`；③ 信息缺失时显式标记未闭合缺口（类似 MemPal `brief` 的 `uncertainty`，但应避免冗余正文重复）。 |

---

## 二、MCP 官方规范与 `rmcp 1.3.0` 一手源码核验

### 2.1 MCP 官方规范要点（`2025-06-18` 与 `2025-11-25`）

直接核对 `github.com/modelcontextprotocol/modelcontextprotocol` 仓中两版规范（`docs/specification/{2025-06-18,2025-11-25}/server/tools.mdx`、`basic/lifecycle.mdx` 及 `schema/{2025-06-18,2025-11-25}/schema.ts`）：

1. **`InitializeResult.instructions`（`schema.ts` L207–212 / L287–292）**：
   - 官方定义为可选字符串，说明为 *"Instructions describing how to use the server and its features... It can be thought of like a 'hint' to the model. For example, this information MAY be added to the system prompt."*
   - 这意味着 `instructions` 越长，每场会话的系统提示固定税越重；它应承载高确定性短契约而非整本操作手册。
2. **`tools/list`、`inputSchema` 与可选的 `outputSchema`（`tools.mdx` L180–190 / L190–211；`schema.ts` L930–968 / L1249–1285）**：
   - 每个 `Tool` 必须提供 `name` 与 `inputSchema`（`type: "object"`，2025-11-25 明确缺省按 JSON Schema 2020-12 解释）；`outputSchema` 是**显式可选**（`outputSchema?: { ... }`）。
   - 一旦声明 `outputSchema`，规范强制要求（`tools.mdx` L311–315 / L337–341）：*"Servers **MUST** provide structured results that conform to this schema. Clients **SHOULD** validate structured results against this schema."*
3. **`structuredContent` 与向后兼容的双写惩罚（`tools.mdx` L296–307 / L322–333）**：
   - 规范明文写出：
     > **"For backwards compatibility, a tool that returns structured content SHOULD also return the serialized JSON in a TextContent block."**
   - 并专门加注说明：`structuredContent` 只是服务端返回数据，与 LLM 的 schema-constrained structured outputs 无关。
   - **工程后果**：对面向 LLM 对话消费的记忆工具而言，开启 `outputSchema` + `structuredContent` 既在 `tools/list` 中支付巨额输出 Schema 税，又在每次 `tools/call` 中把同一份 JSON 在 `content[0].text` 与 `structuredContent` 里发送两遍（且极易因 `skip_serializing_if` 与 `required` 冲突触发严格客户端校验报错，如 MemPal 历史提交 `0185e47` 所修 bug）。
4. **双层错误模型（`tools.mdx` L384–427 / L460–508）**：
   - 协议级错误（JSON-RPC `error`，如未知工具 `-32602`）vs 工具执行错误（`CallToolResult` 内 `isError: true`，用于参数业务校验失败以便 LLM 自我纠正）。

### 2.2 `rmcp 1.3.0` 与 `rmcp-macros 1.3.0` 本地源码级追踪

核验本地 Cargo registry 一手源码（`~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/rmcp-1.3.0` 与 `rmcp-macros-1.3.0`）：

1. **为何返回 `Json<T>` 会自动生成全量 `outputSchema`？**
   - `rmcp-macros-1.3.0/src/tool.rs:307-313`：若 `#[tool]` 未显式指定 `output_schema`，宏会调用 `extract_schema_from_return_type(ret_type)`。
   - `rmcp-macros-1.3.0/src/tool.rs:9-51`：`extract_json_inner_type` 按**路径末段标识符字面量**匹配 `last_segment.ident == "Json"`，支持 `Json<T>` 与 `Result<Json<T>, E>`，一旦命中便自动注入 `rmcp::handler::server::tool::schema_for_output::<#inner_type>()`，并在生成的 `*_tool_attr()` 中调用 `.with_raw_output_schema(...)`（`tool.rs:143-172`）。
2. **为何 `Json<T>` 会造成每次工具调用 2× 线缆载荷？**
   - `rmcp-1.3.0/src/handler/server/wrapper/json.rs:32-55`：`impl<T: Serialize + JsonSchema + 'static> IntoCallToolResult for Json<T>` 序列化为 `serde_json::Value` 后直接调用 `CallToolResult::structured(value)`。
   - `rmcp-1.3.0/src/model.rs:2848-2855`：
     ```rust
     pub fn structured(value: Value) -> Self {
         CallToolResult {
             content: vec![Content::text(value.to_string())],
             structured_content: Some(value),
             is_error: Some(false),
             meta: None,
         }
     }
     ```
     可见 `rmcp` 严格遵循了 MCP 规范的向后兼容 SHOULD 条款，将同一份 JSON 既转成字符串放进 `content[0].text`，又原样放进 `structuredContent`。
3. **为何 `McpOut<T>: IntoContents` 能零入侵同时消除两者？**
   - `rmcp-1.3.0/src/handler/server/tool.rs:82-95`：任意实现 `IntoContents` 的类型自动获得 `impl<T: IntoContents> IntoCallToolResult for T`（返回 `CallToolResult::success(self.into_contents())`，其中 `structured_content: None`，见 `model.rs:2817-2824`）。
   - 同时因为包装类型名 `McpOut` 的末段标识符不是 `"Json"`，`rmcp-macros` 的 `extract_schema_from_return_type` 返回 `None`，`Tool.output_schema` 自然保持 `None`（`model/tool.rs:233`）。
4. **`ToolRouter` 后处理压缩的可行性依据**：
   - `rmcp-1.3.0/src/handler/server/router/tool.rs:299-304`：`ToolRouter<S>` 的 `pub map: HashMap<Cow<'static, str>, ToolRoute<S>>` 为公开字段，因此 MemPal 的 `compress_router()`（`crates/mempal-mcp-server/src/output.rs:92-99`）可以在构造期一次性就地压缩所有 `route.attr.input_schema`，无需 fork `rmcp` 或手写每工具 Schema。

---

## 三、MemPal 基线审计（`360769f` → `b4440d2`）与 P118–P122 落地映射

### 3.1 解密“33,151 chars vs 83,024 chars”基线差异

交接文档记录 2026-12-12 测得 26 个工具总计 **33,151 chars**，而 P118 规范与 `9586d51` 提交日志记录实测 `tools/list` 为 **83,024 chars**。两份数字并非矛盾，核验 Magpie 本地缓存文件（`~/.gemini/antigravity-cli/mcp/magpie/mempal__mempal_search.json`）与 `git show 360769f:crates/mempal-mcp-server/src/server.rs` 与 `git show 8f960f2:specs/p118-mcp-surface-budget.spec.md` 后，差异完全闭合：

- **Magpie 磁盘缓存只落盘输入定义**：每个 `mempal__*.json` 文件仅包含 `{"name":..., "description":..., "parameters": <inputSchema>}` 三个键，**彻底剥离了 `outputSchema`**（也不含 `ServerInfo.instructions`）。
- **真实 MCP 线缆握手（`360769f` v0.9.1）**：26 个 handler 全部返回 `Result<Json<...>, ErrorData>`（`git show 360769f:crates/mempal-mcp-server/src/server.rs` L1057–3765 共 26 个 `#[tool(`），仅 `outputSchema` 就占 **49,592 chars（占 `tools/list` 83,024 chars 的 59.7%）**；余下 **33,432 chars**（与 Magpie 缓存 33,151 chars 仅差 JSON 包装键开销）才是名称、描述与 `inputSchema`。
- 此外，`360769f` 的 `get_info()`（`server.rs:4042-4049`）将整份 `MEMORY_PROTOCOL`（实测精确 **21,915 chars**）塞入 `ServerInfo.instructions`，导致真实握手总成本高达 **104,939 chars（~26.2K tokens）**。

### 3.2 四阶段实测演进对比（`360769f` → `b4440d2`）

以下 v0.10.0（`HEAD` `b4440d2`）数据由本机已安装二进制 `~/.cargo/bin/mempal serve --mcp`（`doctor` 确认 `current_version: "0.10.0"`, `schema_version: 9`）通过只读 stdio JSON-RPC 探针于 2026-12-13 实测获得：

| 指标 | v0.9.1 (`360769f`) | P118–P121 (`9586d51`) | P122 / `HEAD` (`b4440d2` 实时只读探针) | 总变化（vs v0.9.1） |
|---|---:|---:|---:|---:|
| 在线 MCP 工具数 | 26 | 9 | **6** | -76.9% |
| 含 `outputSchema` 工具数 | 26 / 26 (49,592 chars) | 0 / 9 | **0 / 6** | -100% |
| `tools/list` 紧凑 JSON | 83,024 chars | 14,033 chars | **6,157 chars**（`result` 包装 6,167；Magpie 6 文件 6,220 B） | **-92.6%** |
| `initialize.instructions` | 21,915 chars | 1,806 chars | **1,831 chars**（硬预算 `<= 2,000`） | **-91.6%** |
| **MCP 握手总成本** | **104,939 chars** | **15,839 chars** | **7,988 chars**（~2.0K tokens） | **-92.4%** |
| `structuredContent` 双写 | 有（2× 载荷） | 无 | **无（单 `TextContent`）** | 消除 50% 冗余 |
| `mempal_admin(status)` 默认响应 | ~30,104 chars（含全文协议） | 含 `MEMORY_PROTOCOL` | **7,025 chars**（真实库 123 scopes；空库 166 chars；`include_protocol=true` 时 22,991 chars） | **-76.7%**（真实库） |
| `mempal_search`（5 命中）线缆体积 | 35,874 chars（17,937+18,252） | 10,627 chars | **6,166 chars**（文本）/ **6,573 chars**（result wire）（本次查询；verbose 10,675 chars） | **-81.7%**（wire） |

6 个在线工具的实时 Schema 构成（总计 6,157 chars）：
- `mempal_cowork`：1,281 chars（desc 272, inputSchema 953, 7 params）
- `mempal_ingest`：1,177 chars（desc 241, inputSchema 880, 8 params）
- `mempal_context`：1,120 chars（desc 307, inputSchema 756, 7 params）
- `mempal_search`：973 chars（desc 273, inputSchema 644, 6 params）
- `mempal_admin`：806 chars（desc 287, inputSchema 464, 3 params）
- `mempal_resume`：793 chars（desc 198, inputSchema 539, 4 params）

### 3.3 交接文档提案 vs P118–P122 落地状态映射表

| 交接文档提案 | 状态 | 对应提交与源码位置 | 现状说明与剩余缺口 |
|---|---|---|---|
| **抓手 1a**：26 工具收敛至 ~6–10 域聚合工具（或 Profile 开关） | **已超额落地**（无 legacy Profile，采取直接破坏性收敛） | `9586d51` (P121: 26→9)、`0a066a5` (P122: 9→6)、`3617cc2` (ADR 0001) | 基于 6,077 场真实会话实证审计，将在线 MCP 裁剪为 6 个快路径工具，离线治理留在 `mempal` CLI（零库迁移、零能力删除）。 |
| **抓手 1b**：压缩 `schemars` 产物（去 `default: null`、nullable 包装、缩短参数描述） | **已落地** | `9586d51` (`output.rs:92-198` `compress_schema_object`)、`0a066a5` | 通用递归去除 `$schema`/`title`/`default: null`/整数 `format`，折叠 `type: [X,"null"]` 与 nullable `anyOf`，并移除 `outputSchema`；同时精简 `IngestRequest` 至 8 参数。 |
| **抓手 1c**：清理或隐藏 legacy 工具（如 `cowork_push`、`cowork_bus`、重叠 peek） | **已落地** | `9586d51`、`0a066a5`、`2704a1b`、`b4440d2` | 3 个重叠协作工具合并为 `mempal_cowork(peek_partner\|session_peek\|push)`，20 个多智能体 `cowork_bus` 动作下沉至 `mempal cowork-*` CLI；并补齐第三方客户端显式 `target_tool` 与防 `auto` 误路由守卫。 |
| **抓手 2a**：读工具紧凑输出模式（去 `null`/空数组/冗余键，支持超紧凑行式文本） | **部分落地**（仅完成紧凑 JSON 剪枝，**未做行式文本**且 `status`/`resume_list`/`context`/`brief` 仍有显著膨胀） | `9586d51` (`compact.rs:1-225` `render_payload`) | 仅对 `search`/`context`/`brief`/`resume` 做嵌套空值剪枝、`search` 删 `topics`/提权 `route`/3 位小数、`brief` 删 `*_count`。详见第四节逐字段实测。 |
| **抓手 2b**：借鉴 `Mem-Forever` 显式区分出处级别（用户原话 vs 模型推断） | **未落地（开放）** | 仅底层存在 `types.rs:38-42` `Provenance` 与 `drawers.provenance` | 写侧 99.8% 被默标 `human`，读侧 DTO 完全未透出。详见 4.2 节。 |
| **抓手 2c**：借鉴 `Mem-Forever` 删除/废止规则时的墓碑（tombstone）提示 | **未落地（开放）** | `store-sqlite/src/lib.rs:1532`、`knowledge_lifecycle.rs:115`、`context.rs:569` | 软删除无原因且静默消失；`demoted`/`retired` 在 `context`/`brief` 静默消失、在 `search` 缺失原因与反例引用。详见 4.3 节。 |
| **抓手 3**：MCP Server `instructions` 契约化（`WHEN -> CALL -> VERIFY / WRITE_GATE`） | **已落地** | `9586d51` (P120)、`0a066a5` (P122)、`a735538`、`b4440d2` (`crates/mempal-mcp-protocol/src/lib.rs:264-270`) | 压缩至 1,831 chars（6 条 `WHEN -> CALL -> VERIFY/WRITE_GATE` 规则），单测硬守 `<= 2,000` chars 且只引用 6 个在线工具名；完整 `MEMORY_PROTOCOL`（14,689 chars）按需通过 `include_protocol=true` 读取。（顺带发现 `server.rs:4574` 一行注释仍写旧值 `<= 3,000 chars`。） |

---

## 四、未竟缺口深度诊断与下一轮实证分析

### 4.1 剩余 Token 膨胀实测：逐工具、逐字段字节拆解

对本机 `~/.cargo/bin/mempal serve --mcp` 针对真实库（1,841 条未删 drawer / 67 个 wing / 123 个 scope）执行 11 次只读调用，测得每项响应的真实字节构成如下：

| 只读调用 | Compact 文本 | Verbose 文本 | P119 实际降幅 | 行式模拟文本 | 行式相对 Compact 可再省 | 核心膨胀根因 |
|---|---:|---:|---:|---:|---:|---|
| `mempal_admin(status)` | **7,025** chars | *(无 verbose)* | **0.0%**（走 `McpOut::plain`） | **~2,526** chars（scopes 2,355） | **-64.0%** | `scopes`（123 项）占 6,854 chars（97.6%），其中 JSON 键+语法占 **4,802 chars（68.4%）**，且含 64 个 `"room":null` |
| `mempal_resume()`（项目列表） | **7,856** chars | *(未测)* | 极小 | ~3,200 chars | **~-59%** | 67 个项目对象重复 `wing`/`path`/`evidence`/`knowledge`/`total`/`last_activity` 6 个键；10 位时间戳 `last_activity` 独占 1,943 chars（24.7%） |
| `mempal_resume(query="mempal")` | **2,617** chars | — | — | — | — | `recent_evidence` 占 2,093 chars（80.0%），整体已较健康 |
| `mempal_search(top_k=5)` | **6,166** chars | 10,675 chars | **-42.2%** | **4,597** chars | **-25.4%** | P119 靠删 `topics`（3,891 chars, 36.4%）与提权 `route`（515 chars）大获成功；剩余 34.8%（2,148 chars）为元数据与 JSON 键 |
| `mempal_context(mode="pack")` | **12,727** chars | **12,727** chars | **0.0%** | **11,082** chars | **-12.9%** | `ContextItemDto` 字段本身已有 `skip_serializing_if`，P119 未删掉任何 1 字节；**75.5%（9,608 chars）是 12 条完整原始正文** |
| `mempal_context(mode="brief")` | **15,660** chars | 16,012 chars | **-2.2%** | — | **结构去重可直省 >2,400 chars** | `evidence` 占 11,261 chars（71.9%）；**`unresolved_items`（1,989 chars）中 1,647 chars 与 `evidence` 原文 100% 重复**；`entities`（78 个粗糙大写词）占 748 chars |

#### 四个高价值实证发现

1. **盲区一：`status` 与 `resume` 列表才是“重复键 JSON 膨胀”的重灾区。**
   - `mempal_status` 返回 `McpOut::plain(...)`（`crates/mempal-mcp-server/src/server.rs:1641`），根本没有经过 `compact::render_payload`，导致 123 条 `ScopeCount` 中有 64 条携带 `"room":null`，且 `{"wing":"...","room":...,"drawer_count":N}` 的纯 JSON 结构开销高达 **68.4%**。改为按 wing 聚合或行式 `wing/room=N`（或紧凑 map `{"wing": total}` / `["wing:N", "wing/room:N"]`）即可把单次会话首调成本从 7 KB 砍至 ~2.5 KB，且零信息损失。
2. **盲区二：`mempal_context(mode="brief")` 存在严重的内部正文重复与噪声实体。**
   - `crates/mempal-runtime/src/brief.rs:172-177` 只要在某条 `evidence` 或 `key_fact` 中匹配到子串 `"todo"`、`"remain"`、`"blocked"`、`"next step"` 等，就会把**整段 `item.text` 和完整 `BriefCitation` 再拷贝一份**到 `unresolved_items`（实测 2 条即多出 1,647 chars 完全重复的正文），并在 `uncertainty` 中把同样的 `BriefCitation` 再放第三遍！
   - `brief.rs:362-380` 的 `extract_entities()` 按首字母大写做词法切分，实际抽出 78 个高噪词（实测含 `"ACHIEVED"`、`"Also"`、`"Avoid"`、`"BEFORE"`、`"CN"`），占 748 chars（4.8%）。
   - 如果 `unresolved_items` 仅引用 `drawer_id` + 命中句摘录（~120 chars），并限制/精简 `brief.evidence`（或把 `brief` 定位为真正的“高密度摘要视图”而非复制 `pack` 的 11 条全文），`brief` 载荷可立降 40%–60%。
3. **盲区三：`mempal_search` 的剩余元数据仍有 25% 以上的压缩与降噪空间。**
   - 5 条实测命中的非正文开销共 2,148 chars（34.8%）：`entities` 329 chars、`source_file` 294、`drawer_id` 240、`anchor_id` 180、`memory_kind` 125、`emotions` 110、`flags` 110、`anchor_kind` 109、`importance_stars` 105（**数值总长 5 chars，键名与标点占 100 chars，开销比 20:1**）、`similarity` 99、`domain` 95、`wing` 95、`field` 90。
   - 实测首条命中的 AAAK `entities` 为 `["IMP","RAT","CLI","THE","PER","BIN","APP","SKI"]`（从英文句首 `"Implemented"`, `"The"` 等截出的 3 字母伪实体），在紧凑检索中几乎无信息量，却占了单条命中非正文体积的 15%+。
   - 同时需客观评估**行式文本 vs 紧凑 JSON 的收益边界**：在 `context(pack)` 这类由长段正文主导（75.5%）的响应中，单纯把 JSON 换成 `tier | id | ref\ncontent` 行式文本仅省 **12.9%**（1,645 chars），而会破坏依赖 `JSON.parse()` 的程序化客户端；相反，在 `status`（-65.6%）、`resume` 列表（~-59%）与去掉噪声字段后的 `search`（-25%～-35%）上，紧凑格式或可选 `format="text"|"json"` 的边际收益远更可观。
4. **盲区四：`context(pack)` 的 P119 实际收益为 0%，若要真降 Token 必须治理正文长度或重复元字段。**
   - 在 `context(pack)` 中，12 条结果几乎都共享相同 `anchor_kind` / `anchor_id` / `parent_anchor_id`（合占 924 chars），可类似 `search.route` 做顶部提升或通过索引引用顶层 `anchors` 数组；更大的大头则是 11 条未截断的 raw evidence 全文（平均 ~800 chars/条），未来如需进一步提升信息密度，应优先考虑针对 `brief` 的摘录预算或按需 `snippet` 截断，而非把私密压缩语法强加给原文（同时须守住 MemPal “原文无损可引用”的基石，以及参考 `docs/aaak-dialect.md` 已有成熟的无解码税管道格式经验）。

### 4.2 未实现借鉴（a）：显式出处分级（Provenance）的代码与真实库审计

交接文档提出借鉴 `Mem-Forever` “显式区分出处级别（用户原话 vs 模型推断）的展示紧凑化”。审计 MemPal 源码与本机真实库后发现：**数据库列早就建好了，但端到端语义已经失真且读链路彻底断层。**

1. **当前存储层定义**：
   - `crates/mempal-agent-memory/src/types.rs:36-42` 定义了三元枚举：
     ```rust
     pub enum Provenance { Runtime, Research, Human }
     ```
   - `crates/mempal-store-sqlite/src/lib.rs:53,264,295,2499-2507` 在 `drawers.provenance` 列持久化为 `'runtime' | 'research' | 'human'`。
2. **三大真实断层**：
   - **断层 1（写侧语义污染，99.8% 全标为 `human`）**：`crates/mempal-agent-memory/src/anchor.rs:56-61` 的 `bootstrap_provenance` 将 `SourceType::Manual | SourceType::Conversation` 均映射为 `Provenance::Human`。而 `mempal_ingest`（`server.rs:3171, 3249`）固定传入 `SourceType::Manual`，且 P122 从 `IngestRequest`（`tools.rs:1495-1512`）移除了 `provenance` 字段。对真实 `~/.mempal/palace.db` 执行只读 SQL 统计结果如下：

     | `memory_kind` | `status` | `provenance` | 总行数 | 其中已软删除 |
     |---|---|---|---:|---:|
     | `evidence` | `NULL` | `human` | **1,844** | 11 |
     | `evidence` | `NULL` | `runtime` | 3 | 0 |
     | `evidence` | `NULL` | `research` | 1 | 0 |
     | `knowledge` | `promoted` | `NULL` | 2 | 0 |
     | `knowledge` | `candidate` | `NULL` | 1 | 0 |
     | `knowledge` | `demoted` | `NULL` | 1 | 0 |

     即：**几乎所有由 Claude/Codex/Antigravity 自动总结写入的 `mempal_ingest` 决策都被错标成了 `human`**，与真正的用户原话无法区分！（仅 `agent-diary` rollup 在 `diary.rs:139` 显式写了 `Provenance::Runtime`。）
   - **断层 2（读侧完全不可见）**：`SearchResult`（`types.rs:380-404`、`search/mod.rs:470-496`）、`SearchResultDto`（`tools.rs:1432-1468`）、`ContextItem`（`context.rs:96-114`）、`ContextItemDto`（`tools.rs:1404-1422`）及 `BriefCitation`（`brief.rs:92-99`）**均未查询或携带 `provenance`**。
   - **断层 3（知识层与证据层割裂）**：`validate_ingest_request`（`server.rs:652-657`）显式禁止 `MemoryKind::Knowledge` 携带 `provenance`，导致知识条目的可信度来源（人工审核 `canonical` vs 自动蒸馏 `candidate`）在读侧只能靠 `status` 间接猜测。
3. **可落地改造建议（零破坏、极低 Schema 成本）**：
   - 保持 `schema v9` 兼容（或小步扩充枚举值）：区分 `human_verbatim`（用户原话/人工显式导入）与 `agent_inferred`（MCP `mempal_ingest` 默认值，除非显式声明并附带用户原话引用 `source`），保留 `runtime` / `research`。
   - 在 `SearchResult`、`ContextItem`、`BriefCitation` 透出紧凑单字段（例如 `prov: "human"|"agent"|"runtime"|"research"`，或直接以 1 字段替代冗余的 `memory_kind + provenance` 组合，例如在紧凑模式下仅在非默认或作为紧凑标签输出），让下游模型一眼辨别“这是用户亲口定下的规则”还是“上次 Agent 自己推断的结论”。

### 4.3 未实现借鉴（b）：删除/降级/废止墓碑提示（Tombstone Hints）审计

交接文档提出借鉴 `Mem-Forever` 的墓碑提示机制。核查 MemPal 现有代码路径与真实库（当前已存在 **11 条软删除 drawer** 与 **1 条 `demoted` 知识 drawer**）发现：

1. **软删除证据的静默黑洞**：
   - `mempal_admin(action="delete")` 调用 `Database::soft_delete_drawer`（`crates/mempal-store-sqlite/src/lib.rs:1532-1539`），仅执行 `UPDATE drawers SET deleted_at = ?1 WHERE id = ?2 AND deleted_at IS NULL`。
   - 没有 `delete_reason` 或 `superseded_by` 元数据，且所有检索与读取 SQL（`crates/mempal-runtime/src/search/filter.rs:17`、`store-sqlite/src/lib.rs` 30+ 处）硬编码 `WHERE deleted_at IS NULL`。
   - **后果**：当某条旧架构决策被软删除后，下一场会话的 Agent 搜不到任何痕迹，极易凭模型先验把刚被否决的旧方案重新提出来。
2. **降级/退役知识（`demoted` / `retired`）在 `context` 静默消失、在 `search` 缺失原因**：
   - `demote_knowledge`（`crates/mempal-runtime/src/knowledge_lifecycle.rs:115-160`）已经要求必填结构化的 `reason_type`（`contradicted | obsolete | superseded | out_of_scope | unsafe`）、`reason` 与 `evidence_refs`（追加到 `counterexample_refs`），但 **`reason` 与 `reason_type` 只写入了磁盘外部文件 `~/.mempal/audit.jsonl`（`knowledge_lifecycle.rs:257-276`），没有写入 SQLite `drawers` 或 `knowledge_events` 表！**
   - 在 `mempal_context`（`pack` 与 `brief`）中，`active_statuses()`（`crates/mempal-runtime/src/context.rs:569-571`）仅检索 `Canonical` 与 `Promoted`，因此高相关性的 `demoted`/`retired` 规则会**静默消失**，Agent 完全不知道这条路曾经走过并被推翻。
   - 在 `mempal_search` 中，因 P122 `SearchRequest` 不传 `status` 过滤，`filter.rs:24` 会把 `demoted`/`retired` 知识作为普通命中返回——虽带有 `"status": "demoted"`，但既无 `reason`/`reason_type`，又无 `counterexample_refs`，且没有任何墓碑警告，Agent 很可能误把已废止规则当作有效事实引用！
3. **可落地改造建议**：
   - **零迁移快赢（针对知识 `demoted`/`retired`）**：将 `demote` 的 `reason_type` + `reason` 同步记入已有的 `knowledge_events` 表（或新增轻量 `tombstones` 表），并在 `mempal_context` / `mempal_search` 命中高相似度的 `demoted`/`retired` 规则时，**不将其混入正文有效结论**，而是单列极短的 `tombstones` 数组（每条仅 ~80–120 chars：`{id, statement, status, reason_type, reason, counterexample_refs}`）。
   - **可选扩展（针对 `mempal_admin(delete)`）**：给 `delete` 增加可选 `reason` / `superseded_by` 参数，软删除时写入轻量墓碑记录；当未来检索高度匹配某条带墓碑的旧决策时，附带一行提示阻止“旧坑重踩”。

---

## 五、下一轮优化建议路线图（供 P123+ 立项参考）

基于以上一手源码与实时探针实证，当前 MemPal 的 MCP 握手层（7,988 chars）已接近理论最优，下一轮优化应将重心从“Schema 瘦身”转向**“运行期高频读载荷减重 + 可信元语义补全”**：

1. **P123（最高投入产出比）：治理高频读响应的四大残余膨胀点**
   - `mempal_admin(action="status")`：将 `scopes` 改走紧凑渲染（剔除 `room: null` 或压缩为紧凑表/行字符串），单次首调从 **7,025 → ~2,500 chars（-64%）**。
   - `mempal_context(mode="brief")`：消除 `unresolved_items` 对 `evidence` 正文的 100% 整段复制（仅保留 `drawer_id` + 命中短摘录），并收紧 `extract_entities` 过滤停用词/普通大写词；立省 **>2,200 chars** 且显著提高信噪比。
   - `mempal_search` 紧凑模式：去掉低信噪比 AAAK 3 字母 `entities`（如 `"IMP"/"THE"`）与 20:1 键开销的 `importance_stars`（或折叠为短标签），`verbose=true` 保持原样；并评估按需提供 `format="lines"` 给 `status`/`resume`/`search`。
   - `mempal_context(mode="pack")`：将每条 item 重复的 `anchor_kind`/`anchor_id`/`parent_anchor_id` 提升引用顶层 `anchors`，减少 ~10% 冗余；同时顺手修正 `server.rs:4574` 过时注释（`<= 3,000` → `<= 2,000`）。
2. **P124（高价值架构补齐）：紧凑 Provenance 闭环**
   - 修正 `mempal_ingest` 默认 provenance（区分 `agent_inferred` vs `human_verbatim`），并在 `SearchResult` / `ContextItem` / `BriefCitation` 透出紧凑出处标签，防止 Agent 自产总结被误当用户原话。
3. **P125（防复发护栏）：Demoted / Retired / Deleted 墓碑提示**
   - `mempal_search` 避免把 `demoted`/`retired` 混作有效命中；`mempal_context` 与 `mempal_search` 在高相关命中已废止规则时附带极简 `tombstones` 警示（含 `reason_type`、`reason`、`counterexample_refs`），把 `Mem-Forever` 最具工程价值的“防遗忘踩坑”能力融入 MemPal 确定性引擎。

---

## 六、参考来源与可复现核验清单

### 外部一手来源（规范URL）
- X 官方 oEmbed 原帖：`https://x.com/JokerMayCry_Jun/status/2128505790998958511`、`https://x.com/ilanginc/status/2128604475015241858`
- iLang 主页、协议对比与 Token 实测：`https://ilang.ai/`、`https://ilang.ai/mcp-vs-a2a/`、`https://ilang.ai/prompt-compression/`
- iLang 官方运行时清单与全文：`https://runtime.ilang.app/manifest.json`、`https://runtime.ilang.app/ilang-latest.md`、`https://ilang.ai/runtime/full`
- iLang 记忆模块与 `Mem-Forever 3.4` 源码仓库：`https://ilang.ai/memory/MEM-FOREVER.ilang.md`、`https://github.com/ilang-ai/Mem-Forever`（`README.md`, `BRAIN.md`, `AGENTS.md`, `rules/GRAMMAR-CARD.md`, `tools/brain.py`）
- IML 0.6 规范与测量仓：`https://github.com/ilang-ai/iml-protocol`（`README.md`, `SPEC-IML-0.6.md`, `RULE-SHEET.md`）
- iLang Loader 与一致性测试仓：`https://github.com/ilang-ai/ilang`、`https://github.com/ilang-ai/ilang-conformance`
- MCP 官方规范与 Schema：`https://github.com/modelcontextprotocol/modelcontextprotocol`（`docs/specification/2025-06-18/server/tools.mdx`, `docs/specification/2025-11-25/server/tools.mdx`, `docs/specification/2025-06-18/basic/lifecycle.mdx`, `schema/2025-06-18/schema.ts`, `schema/2025-11-25/schema.ts`）

### 本地一手源码与 Git 证据
- 交接文档：`/var/folders/j7/sthfs63d4fb1ts5qn1nzwq040000gn/T/handoff-mempal-mcp-optimization-20261212.md`
- `rmcp 1.3.0` / `rmcp-macros 1.3.0` 本地源码：
  - `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/rmcp-1.3.0/src/handler/server/wrapper/json.rs:18-55`
  - `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/rmcp-1.3.0/src/model.rs:2815-2881`
  - `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/rmcp-1.3.0/src/handler/server/tool.rs:78-104`
  - `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/rmcp-1.3.0/src/handler/server/router/tool.rs:299-365`
  - `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/rmcp-macros-1.3.0/src/tool.rs:9-51,143-175,306-334`
- MemPal 核心源码（`HEAD` `b4440d2`）：
  - `crates/mempal-mcp-server/src/output.rs:1-198`（`McpOut<T>`、`compress_router`、`compress_schema_object`）
  - `crates/mempal-mcp-server/src/compact.rs:1-130`（`PayloadShape`、`render_payload`、`shape_search`、`shape_brief`）
  - `crates/mempal-mcp-server/src/server.rs:585-711,1213-1830,3084-3304,4569-4601`
  - `crates/mempal-mcp-server/src/tools.rs:33-285,1404-1606`
  - `crates/mempal-mcp-protocol/src/lib.rs:16-270`（`MEMORY_PROTOCOL` 14,689 chars、`MCP_INSTRUCTIONS` 1,831 chars）
  - `crates/mempal-agent-memory/src/types.rs:36-61,240-274,380-404` & `src/anchor.rs:56-61`
  - `crates/mempal-store-sqlite/src/lib.rs:47-106,1532-1557,2499-2507`
  - `crates/mempal-runtime/src/context.rs:96-114,195-330,450-571`
  - `crates/mempal-runtime/src/brief.rs:92-223,340-387`
  - `crates/mempal-runtime/src/knowledge_lifecycle.rs:115-160,257-276`
  - `crates/mempal-runtime/src/search/filter.rs:1-27` & `src/search/mod.rs:176-207,470-497`
  - `crates/mempal-runtime/src/cowork/inbox.rs:1-120`
  - `docs/aaak-dialect.md:1-120`
- Git 历史提交与规格：
  - `360769f`（v0.9.1 26 工具基线）、`8f960f2`（P118–P121 规格）、`9586d51`（P118–P121 实施，9 工具）、`3617cc2`（ADR 0001 & P122 规格）、`0a066a5`（P122 6 工具实施）、`2704a1b`、`a735538`、`b4440d2`
- 本机 Magpie 缓存与只读探针：
  - `~/.gemini/antigravity-cli/mcp/magpie/mempal__*.json`（6 文件合 6,220 B，仅含 `name`/`description`/`parameters`）
  - `~/.cargo/bin/mempal serve --mcp` 只读 JSON-RPC 探针（`initialize`、`tools/list`、`mempal_admin(status/doctor)`、`mempal_resume`、`mempal_search`、`mempal_context(pack/brief)`）
  - `sqlite3` URI 只读模式（`file:~/.mempal/palace.db?mode=ro`）统计 `drawers`、`knowledge_cards`、`knowledge_events`、`triples`
