# wisp 文档架构调研：要不要走出 Markdown 文件？

> 状态：草稿（scratch/），非正式文档。供决策讨论用。
> 作者：调研整理于 2026-06-23，基于一手来源核实（链接见 §8）。
> 范围：评估 wisp 是否从「Markdown 文件 = 真相」迁移到 Notion/AppFlowy 风格的
> 「block DB = 真相」，并给出候选方案。

---

## 0. TL;DR

1. **「摆脱 Markdown」其实是三个独立决策被混在一起了**：存储格式 / 文档 IR / 编辑模型 / 渲染。它们可以分别选择，不必同进同退。你现在的痛苦**主要来自编辑模型**（caret 对源字符串操作 + 每次按键全量重解析），不是存储格式。

2. **市场已经验证了两条路**，分化很清晰：
   - 「无锁定 / 可 Git / 可外部编辑」派：Obsidian、Logseq 经典版、Bear — **文件 = 真相**，DB 只是缓存
   - 「结构化 / 可查询 / 可协作」派：Notion、AppFlowy、AFFiNE、Anytype — **DB = 真相**，文件只是导出物
   - **Logseq 现在正在从文件 → DB 迁移**（DB 版 beta），是这一抉择最鲜活的现实案例。

3. **给 wisp 的推荐：走「中间偏左」路线（方案 A）**——保留 Markdown 文件为真相，加一层 SQLite 派生索引，把编辑模型从"对源 buffer 操作"换成"对 IR 操作"。这条路同时拿到你想要的四件事（编辑顺畅、表达力、视觉自由、不破坏现有笔记），且工作量可控。
   方案 B（DB 真相）作为未来产品方向真的转向 Notion 式（数据库视图、类型化属性）时的备选，但**现在不建议跳**。

---

## 1. 调研方法

并行调研 7 个产品 + 4 个底层技术，全部要求一手来源（官方工程博客 / GitHub 源码 / API 文档）核实，不凭印象编造。每个产品回答三件事：① 文档数据结构长什么样；② 怎么落盘；③ 编辑/同步怎么工作。

---

## 2. 产品光谱：从纯文件到纯 DB

| 产品 | 真相在哪 | 本地存储 | 编辑模型 | 同步/协作 | Block ID 稳定性 |
|---|---|---|---|---|---|
| **Obsidian** | `.md` 文件 | 文件 + IndexedDB 可重建缓存 | MD 解析 → 缓存 | 文件同步（Sync/iCloud/Git） | 弱（`^string-id` 寄生 MD） |
| **Logseq 经典版** | `.md`/`.org` 文件 | 文件 + 内存 DataScript | mldoc 解析 → DataScript | 文件同步 / Git | 强（`((uuid))`） |
| **Logseq DB 版** (beta) | **SQLite** | SQLite + RTC | DB 直接编辑 | 自研 RTC | 强 |
| **wisp（现状）** | `.md` 字符串（在 store 里） | 单文件 store | caret 对源 buffer + 全量重解析 | 无 | 无 |
| **AFFiNE** | Yjs CRDT 文档 | OctoBase/SQLite + Yjs binary | BlockSuite（Yjs 上层） | Yjs / OctoBase | 强（block 唯一 id） |
| **AppFlowy** | Yjs CRDT 文档 | RocksDB（yrs binary） | Flutter Editor（Dart，非 CRDT） | yrs/Yjs + 服务端 | 强（block id） |
| **Anytype** | 加密 DAG | any-store（单 SQLite 文件） | Object 直接编辑 | any-sync（CRDT DAG） | 强（CID） |
| **Notion** | Postgres | Postgres（每 block 一行） | 自研 transaction（**非 OT/CRDT**） | 服务端权威 + WebSocket | 强（UUIDv4） |

**关键观察**：
- **越靠左**：透明、可 Git、无锁定、可外部编辑；但缺结构化查询、稳定块引用很笨拙、实时协作难。
- **越靠右**：查询/类型化/多端同步强；但存储不透明、用户被锁定、栈重。
- **没有产品同时做到「纯文件真相」+「Notion 式结构化」**——这是结构性矛盾，不是工程努力能消除的。

---

## 3. 各家数据模型详解

### 3.1 Notion —— block 即一切

**block 字段**（官方工程博客原文）：
```
{ id (UUIDv4), type, properties, content: [child_id...], parent: id }
```
- 结构是**树**（"render tree"），但 Notion 自称 "graph-like data model"——`parent` 与 `content` 互为镜像。
- **page 和 database 都是 block**：database 是带 properties schema 的 block，每一行也是 page block。
- 存储：**Postgres，一个 block 一行**。树持久化 = 邻接表（`parent_id`）+ 物化子序列（`content` 数组）。
- 编辑：**既不是 OT 也不是 CRDT**，是自研的 **transaction-based** 模型。客户端把 UI 动作拆成 record 级 operation 打包成 transaction，本地应用后 POST 给服务端；**服务端串行化、是唯一仲裁者**。实时走 WebSocket，按 record 订阅，每 record 带单调 version。
- 客户端镜像同一模型在 SQLite/IndexedDB 的 `RecordCache`（LRU）。

> 对 wisp 的启示：block 抽象本身（id+type+properties+content+parent）非常干净，**本地 SQLite 完全可搬**；但服务端权威那套在本地优先场景必须换掉——用 CRDT 或 `cr-sqlite` 做离线合并。

### 3.2 AppFlowy —— 扁平化 block 表 + Delta 行内（最接近 wisp 的同类）

**`DocumentData`（`AppFlowy-Collab` crate，Rust 真实定义）**：
```rust
struct Block {
    id: String,                     // nanoid!(10)
    ty: String,                     // "page" / "paragraph" / "todo_list" ...
    parent: String,                 // 父 block id
    children: String,               // 指向 children_map 的 key
    external_id: Option<String>,    // 富文本 delta 的 key
    external_type: Option<String>,  // "text"
    data: HashMap<String, String>,  // 复杂值 JSON 编码后塞 String
}
struct DocumentData {
    page_id: String,
    blocks: HashMap<String, Block>,                    // 扁平，非嵌套指针
    meta: DocumentMeta {
        children_map: HashMap<String, Vec<String>>,    // 邻接表
        text_map: Option<HashMap<String, String>>,     // Quill Delta JSON
    },
}
```
- **扁平 `HashMap<id, Block>` + `children_map` 邻接表**（不是嵌套指针树）。非常简单，可移植性极强。
- 行内富文本**仍是 Quill Delta JSON 字符串**存在 `text_map`——也就是说 block 化只解决了结构，行内格式仍欠债式地依赖 Delta。
- 存储：**RocksDB**，持久化单位是 **yrs（Yjs 的 Rust 实现）的 binary update**（增量追加），不是整篇 JSON 也不是按 block 拆行。
- 编辑器（`appflowy-editor`，660 stars）是**纯 Dart/Flutter**，**不是 Rust**。类 ProseMirror 的 Transaction/ApplyTransaction，单机模型（编辑器内无 CRDT）。
- 协作：**yrs/Yjs CRDT**，服务端 `AppFlowy-Cloud`（Rust + Postgres + Redis + WebSocket）。

> 对 wisp 的启示：这是**最值得抄的数据结构**——同语言（Rust）、扁平归一化、字段清晰。但要注意：① AGPL-3.0，抄设计别抄代码；② 编辑器代码是 Dart，wisp 的 flux/loom 拿不到 UI 代码；③ 整套绑死 yrs，对"无协作"需求是过度工程——可以**只取 block 模型 + 本地 SQLite 自管，不引入 Yjs**。

### 3.3 AFFiNE —— Yjs 块树 + OctoBase（Rust）落盘

- 编辑框架 **BlockSuite**（独立可复用）：每个 doc 持有一棵**块树**，块用 `flavour`（`namespace:name`，如 `affine:paragraph`）标识，schema 定义允许嵌套。
- 两种等价视图共享同一棵块树：`PageEditor`（文档）和 `EdgelessEditor`（白板）。所谓 "edge" 是 edgeless 模式下块摆上画布后画出的连线——**block 是节点，edge 是画布关系**，本质是同一棵树的不同渲染。
- 数据层 `@blocksuite/store` **原生建在 Yjs 之上**，所有操作自动可 undo、可时间旅行。
- 本地落盘走 **OctoBase**（Rust 写的数据引擎，含自研 `y-octo` Rust CRDT）：**SQLite adapter**（另有 Postgres/S3），CRDT updates 与 Blob 分开存。
- 即本地真实形态 = **SQLite + Yjs binary updates**，Markdown 只是 transformer 的导出物。

> 对 wisp 的启示：证明「Yjs CRDT 块树 + Rust SQLite 落盘」这条路在生产可行；BlockSuite 的 `flavour` 命名空间设计值得学。但 wisp 用不上它的 web 编辑器。

### 3.4 Anytype —— 对象（不是 block）+ 加密 DAG

- **以 Object 为一等原子**（而非 Notion 的 block）。一个 Object = **由 CID 链成的 DAG**（不可变变更日志），CRDT 保证多端收敛。
- 每个 Space 是一个**文档型数据库**：不同 schema 的对象放同一集合，按共有字段查询，**无需 migration**；属性强类型。
- **Type 本身也是对象**（定义某类对象的属性模板）。
- 本地：`any-store`——**单个 SQLite 文件**之上的文档 DB，类 MongoDB 查询（`$in`/`$inc`）、复合索引、ACID 事务，纯 Go 无 CGO。
- 同步：`any-sync`，加密 DAG + ACL + 共识节点，生产运行 4 年、Cure53 审计。

> 对 wisp 的启示：Anytype 走得更远（对象图），适合"万物皆对象"的产品方向。**对 wisp 短期参考价值低**（它的复杂度来自多端加密同步，wisp 现在不需要），但「Type 也是对象」这个设计值得记下，未来 wisp 若做类型化属性可借鉴。

### 3.5 Logseq —— 大纲 + 文件存储（以及它正在发生的迁移）

经典版：
- **block 就是 Markdown/Org 文件里的一个列表项**（每个 `- xxx` 真的是文件里的一行）。
- 块引用：`((uuid))` 引用任意 block，`[[]]` 引用页面。
- 用 **mldoc**（OCaml/Angstrom）解析 → 灌入内存 **DataScript**（Clojure 不可变 Datalog DB）做查询/索引/图计算；写回时序列化回 MD 列表。

**DB 版（beta）** —— 这是关键案例：
- 改用 **SQLite 图存储 + RTC 实时协作**，**明确放弃了"文件即真相"**。
- 这是「文件 → DB」迁移的**活案例**，说明 Logseq 团队认为文件真相已经成为功能上限的天花板。

> 对 wisp 的启示：Logseq 经典版 = 「文件真相 + 派生内存 DB 索引」的最纯粹样本；Logseq DB 版 = 当你想做结构化/协作时，文件真相会被放弃。**这正是 wisp 当前抉择的两端**。

### 3.6 Obsidian —— 纯 Markdown 的极致

- 真相 = vault 文件夹里的 `.md` 纯文本，可用任意编辑器改。
- 块引用：在块级元素末尾写 `^block-id`，用 `![[note#^block-id]]` 嵌入。**字符串 ID（非 UUID）**，寄生在 MD 语法上。
- **有派生 DB**：IndexedDB 存 metadata cache（驱动 Graph view / Outline）和 Sync 状态。**该缓存可重建**（设置里有"重建元数据缓存"），是索引层而非真相层。
- 自动检测外部文件修改。

> 对 wisp 的启示：「文件真相 + 派生可重建 DB 缓存」是经过千万用户验证的稳健路径。wisp 若走文件路线，应主动加这层 DB 缓存解决查询/块引用问题，而不是停留在每次重解析。

### 3.7 编辑器底层 —— ProseMirror 是事实标准

几乎所有现代富文本编辑器（Tiptap、AFFiNE 的 BlockSuite、AppFlowy 的协作层、Notion 的客户端模型也参考了这套思想）底层都源自 ProseMirror 的几个核心设计：

- **文档 = 节点树**；block 节点含 textblock，textblock 含 inline 内容。
- **inline 内容是扁平的**，marks（粗体/斜体/链接）作为元数据附加在 text run 上，**不是嵌套树**（与 HTML 不同）。**这与 wisp 现有的 `Span { text, bold, code, link }` 已经同构。**
- **节点是不可变的持久化值**（immutable persistent values）——更新产生新文档，与旧文档共享未变子树。这让 undo、协作、diff 都很自然。
- 所有更新通过 **Transaction → Step → Map**：step 描述一次变更，map 把位置坐标在变更前后映射，由此实现撤销、协作、位置追踪。
- 内置 JSON 序列化；schema 定义节点类型、内容表达式、marks、属性。

**Yjs / Automerge（CRDT 层）**：不定义文档模型，只提供**自动合并的共享数据类型**（Y.Map / Y.Array / Y.Text）。AppFlowy/AFFiNE/Anytype 都把 CRDT 作为同步底座，文档模型在上层自定。

---

## 4. 共性提炼：block 模型的「事实标准」

综合上面所有产品，**结构化笔记的事实标准 block 模型**收敛为：

```
Block {
    id:        稳定唯一标识（UUID / nanoid / CID）   ← 文件式产品最缺的就是这个
    type:      类型标签
    parent:    父 block id
    children:  有序子 block id 列表
    data/properties:  类型化属性
    text:      行内富文本（ProseMirror marks 风格 / Quill Delta）
}
```

**核心观察**：
1. **稳定 block id** 是文件式产品（Obsidian）的短板、DB 产品的长板。它直接决定块引用、嵌入、协作能否做稳。
2. **扁平 `HashMap<id,Block>` + 邻接表**（AppFlowy）比嵌套指针树（Notion 的 parent+content）更简单、序列化更友好，wisp 若上 DB 应选这种。
3. **行内富文本**应该用 ProseMirror 风格（扁平 text + marks 元数据），**不要**走 AppFlowy 的 Quill Delta JSON 老路（那是历史包袱）。

---

## 5. 对 wisp 的诊断

### 5.1 真实痛点分层

你说"全部都是"被困扰。但拆开看：

| 痛点 | 根因在 | 是否需要换存储 |
|---|---|---|
| 编辑器逻辑绕（caret 对源 buffer、未闭合标记、每次按键重解析） | **编辑模型** | **否**。换成 IR 编辑即可 |
| 想加表格/callout/嵌入 | **IR 表达力** + 序列化扩展 | **否**。MD 扩展语法 + sidecar 可解 |
| 想自定义视觉版式 | **渲染层** | **否**。IR 已与 MD 解耦 |
| 稳定块引用 / 嵌入 / 反向链接 | **需要稳定 block id** | **这是唯一真正触及存储的痛点** |
| 类型化属性 / 数据库视图 / 结构化查询 | **需要 schema 化数据** | **是**。MD 很难优雅承载 |

**结论**：你前 3 个痛点（占 80% 的痛苦）**完全不需要换存储格式**，只需要把编辑模型从"源字符串"换成"IR"。只有第 4、5 个痛点才真正需要存储层的决策——而第 5 个 wisp 现在要做吗？

### 5.2 wisp 的产品身份约束

来自 README：
- "**the Markdown is the document**, rendered as you go"
- 对标 **Typora**（不是 Notion）
- "**capturing a thought should feel instant**"
- "**no file dialogs, no folder hierarchies**"（无文件管理 ≠ 无文件存储）
- GPL-3.0，本地优先

**关键张力**：你想要 Notion/AppFlowy 的灵活性，但 wisp 的产品定位是 Typora 式"打开就写"。这是两个不同的产品类别。**在做架构决策前，先回答产品问题：wisp 要不要变成 Notion？**

---

## 6. 三个候选方案

### 方案 A：文件真相 + 派生 SQLite 索引（**推荐**）

**做什么**：
- Markdown 文件仍是真相（保留 README 承诺、保留可外部编辑/Git）。
- **新增一层 SQLite 作为派生索引**（Obsidian/Logseq 经典版验证过）。索引内容：block 树解析结果、稳定 block id 到文件位置的映射、反向链接、FTS 全文索引。
- **把编辑模型从 `wisp-md/edit.rs`（对源 buffer 操作）换成对 IR 操作**：定义 `wisp-doc` crate 持有语义树（参考 ProseMirror + AppFlowy block 模型），编辑产生 transaction/step，源文本只是 IR 的一个 serializer。
- 稳定 block id：MD 里用 `^id` 扩展（Obsidian 风格），首次解析时为无 id 的块生成并写回（惰性）。
- 结构化扩展（callout/嵌入）：用 MD fenced-div 扩展语法（`:::callout ... :::`）；复杂嵌入对象走 sidecar JSON。

**得到什么**：
- 4 个痛点全解决（编辑顺、能扩展、视觉自由、有稳定 block id）。
- **不破坏任何现有笔记**。
- 保留"无锁定"承诺。
- 工作量可控（核心是写 `wisp-doc` IR + SQLite 索引层）。

**代价**：
- 类型化属性/数据库视图仍受限（MD 不是 schema 友好的）。如果你以后真想做 Notion database，方案 A 是天花板。
- MD ↔ IR 双向同步需要小心（round-trip loss）。

**适合**：wisp 想**继续做 Typora++**（WYSIWYG 笔记，可能加大纲/块引用/嵌入），不想做 Notion。

---

### 方案 B：DB 真相，Markdown 仅作导入/导出

**做什么**：
- 直接借鉴 AppFlowy 的 `DocumentData` 模型（扁平 `HashMap<id, Block>` + `children_map` + 行内 marks），**不要**它的 Quill Delta、**不要**它的 yrs 绑定（除非要做协作）。
- 本地用 SQLite（或 `cr-sqlite` 给未来留 CRDT 后路）。
- `wisp-md` 退化成"MD ↔ IR 转换器"，仅在导入/导出时用。
- 编辑器直接对 IR 操作（同方案 A）。

**得到什么**：
- 真正的 Notion 式表达力（类型化属性、database view、稳定 id、未来协作）。
- 模型干净，没有 MD 历史包袱。
- AppFlowy 的 Rust 代码可作设计参考。

**代价**：
- **放弃"无锁定"承诺**——用户的笔记变成 SQLite 里的二进制真相，README 那句"the Markdown is the document"失效。
- 现有 wisp 笔记需要一次性迁移（虽然 MD→IR 是单向无损）。
- 是一次较大的重写。
- 必须想清楚导出策略（定期 snapshot 到 .md？只在用户主动导出时？）。

**适合**：wisp 产品方向明确转向 **Notion 式结构化工作空间**，且你愿意接受"用户笔记不再以 .md 形式存在于磁盘"。

---

### 方案 C：DB 真相 + 文件镜像（双向同步）

**做什么**：
- DB 是操作真相，但**自动导出 .md 镜像**到磁盘供 Git/外部工具读写。
- 反向：外部对 .md 的修改重新导入。

**评估**：
- 这是经典"两个真相"难题，**工程成本最高**，冲突解决极复杂。
- Logseq DB 版本质上在走这条路，至今仍在 beta。
- **不推荐 wisp 现在做**——单人/小团队扛不住双真相同步的复杂度。

---

## 7. 推荐路线与迁移步骤

**推荐方案 A**。理由：
1. 直接命中你 80% 的真实痛点（编辑模型）。
2. 不破坏 wisp 的产品承诺与现有数据。
3. 给方案 B 留后路——`wisp-doc` IR 设计得好的话，未来真要转 DB 真相，只需换存储后端，IR 不动。

**建议的里程碑**（每步独立可上线，不破坏现有笔记）：

1. **M-IR-1：定义 `wisp-doc` IR**
   - 节点树 + 扁平 inline + marks（参考 ProseMirror + AppFlowy block）。
   - `Block`/`Span` 从 `wisp-md` 移到 `wisp-doc`；`wisp-md` 改为 IR 的 MD (de)serializer。
   - 现有渲染管线改为消费 `wisp-doc::Node`，不再直接消费 `wisp-md::Block`。

2. **M-IR-2：编辑模型换成 transaction**
   - 用 transaction/step 替代 `wisp-md/edit.rs` 的源 buffer caret 模型。
   - 源 buffer 只在序列化时生成。
   - 这一步直接消除"未闭合标记、全量重解析"的痛苦。

3. **M-IR-3：稳定 block id**
   - MD 用 `^id` 扩展；解析时为缺 id 的块惰性生成并写回。
   - 反向链接 / 嵌入（`![[note#^id]]`）上线。

4. **M-DB-1：派生 SQLite 索引**
   - 文件改动时增量更新索引：block 树、id→位置、反向链接、FTS。
   - 索引可重建（key principle：永远可从 MD 重建，DB 不是真相）。

5. **M-EXT-1：结构化扩展语法**
   - callout / 自定义容器（fenced div）。
   - 嵌入对象（sidecar JSON for blobs not expressible in MD）。

6. **（可选）M-B：迁移到方案 B**
   - 仅当产品方向明确转向 Notion 式，且方案 A 的天花板成为实际瓶颈时再做。
   - 此时 IR 已成熟，主要工作是换存储后端。

---

## 8. 关键参考链接（调研实际访问过）

### Notion
- 工程博客（核心）: https://www.notion.so/blog/data-model-behind-notion
- API block 定义: https://developers.notion.com/reference/block
- API database 定义: https://developers.notion.com/reference/database
- Postgres 分片（确认存储）: https://www.notion.so/blog/sharding-postgres-at-notion

### AppFlowy
- AppFlowy-Collab（核心 Rust crate）: https://github.com/AppFlowy-IO/AppFlowy-Collab
- 架构文档: https://github.com/AppFlowy-IO/AppFlowy-Collab/blob/main/docs/architecture.md
- DocumentData 真实定义: https://github.com/AppFlowy-IO/AppFlowy-Collab/blob/main/collab/src/document/document_data.rs
- AppFlowy Editor（Flutter/Dart）: https://github.com/AppFlowy-IO/appflowy-editor
- AppFlowy-Cloud（服务端）: https://github.com/AppFlowy-IO/AppFlowy-Cloud

### AFFiNE / BlockSuite / OctoBase
- AFFiNE: https://github.com/toeverything/AFFiNE
- OctoBase（Rust 数据引擎）: https://github.com/toeverything/OctoBase
- BlockSuite 块树指南: https://blocksuite.io/guide/working-with-block-tree.html

### Anytype
- any-store（本地 SQLite）: https://github.com/anyproto/any-store
- any-sync 协议: https://sync.any.org/
- any-sync 代码: https://github.com/anyproto/any-sync

### Logseq
- 主仓库（含 DB 版说明）: https://github.com/logseq/logseq
- Block Reference 文档: https://github.com/logseq/docs/raw/master/pages/Block%20Reference.md

### Obsidian
- Obsidian Flavored Markdown: https://github.com/obsidianmd/obsidian-help
- 数据存储方式（含 IndexedDB 缓存段）: https://github.com/obsidianmd/obsidian-help

### 编辑器底层
- ProseMirror 指南（必读）: https://prosemirror.net/docs/guide/
- Tiptap（ProseMirror 封装）: https://tiptap.dev/docs/editor/introduction
- Yjs 文档: https://docs.yjs.dev/
- Automerge: https://automerge.org/

---

## 9. 待你决策的问题

在我进一步细化某个方案之前，需要你拍板：

1. **wisp 要不要变成 Notion？**（决定 A vs B）。如果你只是想要 Typora++（更好的编辑 + 块引用 + 嵌入），方案 A 足够；如果你想要 database view、类型化属性、未来多端协作，倾向方案 B。
2. **「无锁定 / 可 Git」是不是 wisp 的核心承诺？** README 现在说是。如果这个承诺可以被放弃，方案 B 的代价就小得多。
3. **有没有多端协作的产品计划？** 如果有，IR 设计现在就要考虑 CRDT 友好（参考 AppFlowy/AFFiNE）；如果没有，可以更简单。
4. **要不要我把方案 A 的 M-IR-1（`wisp-doc` IR crate 设计）展开成具体的类型签名和 API 草案？**
