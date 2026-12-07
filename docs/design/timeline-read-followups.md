# Timeline read consumers and page execution

Scope: bounded display reads and execution of the existing property query contract.
[Timeline property queries](timeline-property-query.md) owns query semantics;
[Clients](clients.md#opening-a-conversation-with-a-bounded-window) owns window sizes.
This design changes no event format or search matching rule. The [native storage design](appserver/native-storage-format.md) owns format decisions.

## Consumers

| Consumer | Read and lifetime |
| --- | --- |
| CLI / ACP | Existing initial windows and owner inventories under the Clients contract. Export reads its explicit full prefix. Reconnect consumes the missing live prefix. |
| Web main / selected lines | Initial backward window under the same client limits. Reconnect replaces opened windows. Earlier content requires an explicit action. Raw pages last only until projection. |
| Web unopened lines | Directory identities/lifecycle and pending question state; no transcript read. Pending questions are read at each directory head, then updated by live facts. |
| SessionTitle | Four one-row property queries at one published cutoff: first adopted operator id, triggering operator id, selected user content, latest adopted provider/model. [SessionTitle §0.1](plugins/SessionTitle.md#01-fields-read-for-one-title-attempt) owns selection and eligibility. |
| InputQueue | Read current ordinary/handover members and their existing decisions, plus latest turn controls. No queue snapshots or historical source replay. [Queue recovery](input-queue-recovery.md). |
| Prompt | Save effective references and adoption versions only on real adoption/retirement. Read known scope boundaries and selected entry elements. [Prompt state](prompt-state-read.md). |
| ContextUsage | Persist computed numeric results; coalesce no-effect processing into a small position cache at handover boundaries. No separate boundary plus result writes. [Usage](plugins/ContextUsage.md). |
| Goal | Live reads use the owner's memory. New instances read the last complete business state and map unfinished execution to paused; they do not load control history or write progress snapshots. [Goal state](plugins/Goal-state-read.md) owns the lifecycle. |
| Branch tool activity | Raw page endpoint from batch metadata, then display fields within that range. [Timeline branches](timeline-branches.md#activity-page-execution) owns rendering and cursor behavior. |
| Recall search | Candidate positions/identity fields, then the required facts for small batches of candidates, then existing narrative rendering and exact matching. Search stops once the result page and continuation evidence are available. |
| Context request preparation | Selected adopted inputs/tool results and required request components for that request. Rebuilding a concrete request may legitimately consume a large selected history. The request owns that memory. |
| Explicit integrity / export | Their full-range reads serve an explicitly requested integrity check or full export; they do not define the default display or state-query path. |

## Page execution

SQL must distinguish two ranges:

- The outer candidate window advances past the output position cursor.
- Related facts retain the original fixed range, including ancestor cuts. A terminal or an input before the cursor can still decide whether a later origin matches.

For an exactly representable position query, SQL bounds the outer range and takes at most the requested
number plus one before field projection. Physical rows that merge output deltas remain eligible when
they overlap that range. Logical output positions are clipped afterwards. A predicate that still needs
referenced content cannot use that early limit.

Input ids use the event identity index. Request relations use the existing request identity index.
A related disjunction can compile into separate indexed alternatives. Safe text predicates inside
those relations test the text index by event identity or request partition; they do not rebuild a
complete temporary text-candidate set for each output page. A captured publishing tail
that contains none of the related types does not disable the indexed relation. Relevant
uncommitted related facts keep the conservative candidate path; ancestry and fixed
terminal visibility remain unchanged.

General grouping, unsupported relation shapes and content-dependent predicates retain their complete
fixed scope. This design does not promise constant work for arbitrary query expressions.

The store's default batch page first resolves the final batch endpoint and reads only that range.
Memory and SQLite resolve a containing batch from metadata. The trait default can probe existing
batch-boundary validation for custom stores; it preserves their source compatibility without reading
an entire remaining suffix.

## Web flow and controls

```text
attach -> directory -> main window -> owner state at window head -> show -> live
           |
           +-> pending questions on other lines (no transcripts)

select a line -> its window + owner state + selected-line detail -> show -> live
load earlier  -> older window at original head -> prepend display rows
reconnect     -> fresh windows for main and previously opened lines
```

The frontend requires window support and the pending-input, pending-question and current-turn reads.
Read failure leaves the affected conversation retryable; unsupported servers do not trigger full-history
fallback. The current model comes from attach, Goal from its owner, and absolute output character counts
from the current-turn read. A missing start in a window does not establish that work is finished.
Missing tool origins are resolved by request/call identity, including results arriving live. Events
remain ordered while an origin read is pending. Loading older display rows does not replay old controls
into the current owner snapshots.

## Acceptance and limits

Use disposable stores. Run property parity across ancestor cuts, merged output and publishing tails;
record plans and VM instructions for both the first page and **all pages cumulatively**. Scale candidate
sets by at least 10×. Exercise the combined input/model/tool relation shape as well as a simple input
join, hits and misses. A small returned page or zero `FULLSCAN_STEP` is not evidence of a bounded scan.

The full-pagination benchmark intentionally consumes every candidate. Reducing its VM instructions
means less repeated SQL work; it does not mean fewer candidates or fewer body verifications in the
business flow. Recall may still consume all candidates when exact rendering finds too few matches.
Short/non-indexable words and text produced only by rendering require conservative candidate retention.
Rendered search output is not inserted into FTS. Source-field relations without a matching identity
index can still scan the relevant event kind; their cost must not be described as an indexed point read.

Public flows cover whole atomic pages, hidden events, explicit older loads, lazy branch transcripts,
window-external pending controls, output offsets, missing tool origins, title selection and branch
activity rendering. A range-refusing store pins that BranchTool uses property reads; large tool results
exercise its existing displayed effects without requiring full stored-event reads.

## Structure and removal check

The existing facades still establish scope and cutoff; stores execute generic queries; consumers own
selection and display. No Reader service, query session, persistent projection or rendered-text index
is added. Web drops its historical Goal fold and per-branch input history for message counting. The
short-lived raw window is required for backwards pages to project in order; it is released afterwards.
The branch activity enum orders three field projections before rendering. SQL compiler state and
temporary content tables belong only to one query.

## 属性投影与累计执行成本

本节规定 [#1320](https://github.com/arcships/dim/issues/1320) 的既有查询执行优化，不增加查询运算或持久化格式。目标范围及排除项归[Resume 设计](resume-read-design.md)。

只需要内联字段的选中行，应在候选限量后批量投影这些字段，不先选位置再为每行构造并执行同形 SQL。存在混合字段时，将内联字段和确实依赖内容引用的字段分开：前者批量返回，后者只对所需行解析对应内容。字段是否缺失及数组投影的形状仍使用既有查询类型，不能靠填默认值合并结果。

候选位置推进和关系范围仍遵循上文。不能把分页游标加到内层 terminal 查询，也不能在存在性或分组语义不等价时提前 LIMIT。Memory、SQLite 和 publishing tail 返回相同的逻辑结果。

内联大 JSON 的多个 json_extract 仍有 SQLite 解析费用，批量投影不消除单个大行的读取。已知数组下标使用[元素直接定位](timeline-array-rows.md)，不解析未选元素。分别报告 SQLite 内存、解析字节、正文节点和 Rust 内存；不得把返回几列或分配减少等同于 CPU 降低。

统计覆盖外层选中语句、selected-properties 内部语句、关联查询、内容引用和临时表构建。对同一业务查询报告累计 statement 数、VM 指令、候选与返回行数、解析字节及排序成本。第一页面和全部页面分别测量；索引只在计划与放大测试证明必要时增加，并由存储 owner 另作格式决定。

本节不引入统计持久表或通用业务投影。索引保证身份与位置访问能力，不保证任意分组、NOT EXISTS 或数组表达式都是常数成本。

包含 TextCandidate 时，从有选择性的文本候选驱动外层关联；不能只因有关系就固定扫描 origin 再逐条检查 FTS。没有 TextCandidate 的查询不建立全文候选集合。验收增加“输入历史增长十倍、文本候选为零、附带删除反关联”的对照，同时计入候选生成和全部分页；保留删除判断、固定关系范围和未索引内容的保守候选。Recall 仍验证原渲染正文，不将渲染结果写入 FTS。

### 多类型位置分页

对少量明确类型的有序窗口，候选阶段分别使用 timeline_events_by_kind 的 session、branch、kind 和 sequence 范围。每个类型先取本页所需的候选上限，再按位置合并并限制总数；不能为满足 ORDER BY sequence 改扫整条分支。原范围仍用于关系判断，祖先切点、合并输出与 publishing tail 的语义不变。

这项优化使用现有索引，不改数据库格式。大量类型或不能安全提前限量的表达式保留通用执行路径，成本另报。验收固定匹配对象数量，将无关历史从 100 增到 5,000；覆盖正反向所有页面、First/Last、重复类型，并统计全部选择与属性语句的累计 VM 指令。

## Indexed position and identity selection

A one-kind first/last query uses the same field index as a multi-kind query: a known turn ID drives the turn index, a known request ID drives the request index. Position-only ordering does not justify choosing the whole sequence range before applying the identity predicate. The Store excludes the packed-output expansion when neither the origin nor any related kind can be text/thinking. Related facts preserve their fixed scope.

For inline non-output arrays, related predicates can test the selected event's own elements
inside the existing identity seek. This avoids materializing every historical tool result
just to test a known request/call. Predicates that require referenced content retain their
existing execution path. Position-limited non-output candidate reads apply the exact
predicate and ordered limit before projecting fields; limiting an incomplete predicate is
not allowed.

## 合并输出行的单次解码（#2653 第 4 项）

历史读只按物理行读取一次。选中位置先按 `(branch_id, 覆盖该序号的 sequence)` 归并成不同的物理行，每条语句最多带入 128 个位置；SQL 只返回 `branch_id`、`sequence` 和 `body`，不再用 `json_extract`/`json_set`/`json_remove` 为每个逻辑事件重建一段 JSON。Rust 对每行 `body` 只反序列化一次 `Row`，再按既有打包合同取 `records[logical_sequence - sequence]`。同一行服务多个逻辑事件时，后一个事件复用这次解码结果，不重新读取或解析该行。

`Row<WireEventHead>` 与持久化 `Row<WireEvent>` 共用同一份行形状；查询侧的头部类型把 `trace` 当作 `IgnoredAny` 跳过，不构造 before trace。查询返回的事件本来不含 trace，跳过它避免为未返回的数据付出解析和分配。字段投影中需要内容引用的行也走同一批 `selected_wires`，不再逐位置执行 `wire_at`；只选内联字段的查询仍不读取事件体。

读取合同不变：`event` 行恰好一条 record；`output` 行按行内顺序提供连续逻辑事件，行级 `turn_id`/`request_id` 在取记录时补回，`trace` 不返回；`encoding` 缺省按 output 读取；所选下标超出 `records` 长度或物理行缺失时返回原 “selected event is missing” 错误。位置按调用方给出的顺序返回，跨分支、反向页、publishing tail 和原子批次边界都由既有选择层保证。

该改动不修改持久化格式、wire 字段、写入阈值或查询结果类型。代价上限是一条物理行正文（既有 4 KiB 合并阈值加上一个片段），不为查询增加跨语句缓存、服务或持久投影。分页基准仍然读同一份历史，`paged-reads` 与 `reads` 的 release 前后数字随 PR 报告；原型数字不作为交付数字。

验收使用一次性库和冻结 wire fixture，对多 record 输出行比较改前路径、Memory store 与改后 SQLite 的返回事件：`encoding=event`/`output`、行级 turn/request 补回、trace 不返回、跨分支与反向位置。查询统计中 `selected_events` 返回行数是不同物理行数；同一行内的多个逻辑位置不得让它按位置数增长。`store_events` 等既有整行读取路径保持不变。
