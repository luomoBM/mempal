# MemPal

Persistent, citation-backed project memory and live partner awareness for coding agents across repositories on a single machine.

## Language

### Spatial Memory

**Palace**:
The complete persistent memory store owned by a developer across all projects on a machine.
_Avoid_: Database, index, knowledge base

**Wing**:
A top-level named partition in the **Palace** representing one project (or `agent-diary` for cross-session agent journals), serving as the primary spatial boundary for storage and retrieval.
_Avoid_: Namespace, bucket, workspace, domain

**Room**:
An optional topic subdivision inside a **Wing** that groups related decisions or notes, such as `architecture` or `payments`.
_Avoid_: Folder, category, tag, channel

**Drawer**:
An immutable-identity, citable unit of verbatim text stored in a **Wing** and optional **Room** with its provenance source and importance rating.
_Avoid_: Chunk, document, record, note, embedding

**Tunnel Hint**:
A dynamically discovered cross-reference indicating that another **Wing** shares the same **Room** topic as a retrieved **Drawer**.
_Avoid_: Static link, edge, foreign key

### Memory Lifecycle & Retrieval

**Evidence**:
A raw, factual **Drawer** capturing a concrete decision, debugging finding, or transcript excerpt directly from engineering work without governance ceremony.
_Avoid_: Raw log, draft knowledge, unverified fact

**Diary Rollup**:
A daily **Evidence** **Drawer** in the `agent-diary` **Wing** that accumulates an agent's chronological session summaries for a single UTC day.
_Avoid_: Session log, chat transcript

**Governed Knowledge**:
A distilled principle, procedure, or heuristic (`dao_tian`, `dao_ren`, `shu`, `qi`) derived offline from multiple **Evidence** **Drawers** and promoted only through an explicit human-reviewed gate.
_Avoid_: Auto-learned rule, inferred memory, prompt rule

**Field**:
An optional subject-matter label on **Governed Knowledge** (defaulting to `general` on **Evidence**), subordinate to **Wing** and **Room** rather than a primary retrieval partition.
_Avoid_: Wing, room, topic, category

**Context Pack**:
A prioritized bundle of active **Governed Knowledge** supplemented by relevant **Evidence** for the current working directory and query.
_Avoid_: System prompt, RAG dump

**Cognitive Brief**:
A deterministic, citation-first synthesis of key facts, **Evidence**, active cards, and open uncertainties assembled from a **Context Pack** without calling an LLM.
_Avoid_: LLM summary, abstract

### Agent Collaboration & Surfaces

**Partner Peek**:
A read-only live inspection of another coding agent's active local session transcript without writing to the **Palace**.
_Avoid_: Session sync, transcript ingest

**Pair Handoff**:
An ephemeral, receipt-tracked note queued by one agent for delivery at the partner agent's next user prompt in the same project.
_Avoid_: Bus broadcast, persistent drawer, chat message

**Online MCP Surface**:
The minimal set of fast-path tools exposed to coding agents during active work, restricted to **Evidence** capture, retrieval (**Context Pack**, **Cognitive Brief**, and project resume), **Partner Peek**, **Pair Handoff**, and lightweight diagnostics.
_Avoid_: Full CLI mirror, admin console

**Offline Governance Surface**:
The CLI and maintenance or dream workflows used outside active coding turns to distill and promote **Governed Knowledge**, curate graphs, run multi-agent bus operations, and audit runtime adoption.
_Avoid_: Background auto-promoter
