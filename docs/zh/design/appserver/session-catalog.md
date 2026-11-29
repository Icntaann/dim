# 客户端 Session 目录

Issue：[#556](https://github.com/arcships/dim/issues/556)，要求有界的 `/resume` 首页，以及不重复解码完整有效上下文替换的目录元数据；[#557](https://github.com/arcships/dim/issues/557) 加入本合同为之预留位置的分类过滤；[#2245](https://github.com/arcships/dim/issues/2245) 加入项目列表读取的工作区聚合（§3.7）。总览：[附录 B.2](../overview.md#b2-app-server-进程插件)的 Rpc 与 SessionStore 行。范围：[ADR 002](../../adr/002-plugin-scope.md) 的进程作用域，在既有 Agents 与 Rpc 内建方法内，新增一个 Rpc 内建方法。使用方：经 `session.catalog` 与 `session.summaries` 列目录的客户端，首先是 CLI 的 `/resume` 选择面板。规则：[设计规则](../../../architecture/rust-agent/principles.md)、[ADR 002](../../adr/002-plugin-scope.md)。

## 1. 概要

客户端用 `session.summaries` 列 Session，而这个回复是从历史构造的：App Server 为每个 Session 读起始于前 256 个事件内的批次找预览，再整条读最后一个事件取时间，一个接一个，回复一个没有页边界的数组。导入 Session 的最后一个事件是一个完整的 `context/compaction`，所以一次列目录会解码整个目录的历史，客户端还要排序并转换全部内容才能画出一行。

目录读取改为有界的工作。SessionStore 保存一份列目录所需的投影——每个 Session 的最后活动时间（默认分支上最新一条属于 Session 自己活动的事件的时间，§3.2）、作为预览的第一条用户输入、以及工作区——由创建事务写入，之后在提交默认分支每个携带活动的批次的事务里写入，并在记录 `branch/default` 的事务里刷新。新的内建方法 `session.catalog` 分页读取这份投影：缺省 50 行、不透明的键集游标，`query`、`cwd` 与 `withPreview` 在页边界之前的查询里应用。`session.summaries` 保留合同并读同一份投影，因此两个方法都不读历史。

- **投影。** 归 SessionStore，随它的批次、并从创建起写入；本页只拥有目录如何被读取（§4）。
- **方法。** `session.catalog {limit?, cursor?, query?, cwd?, sessionIds?, withPreview?, withInternal?, withAcpSessions?, withAutomationSessions?, includeClosed?} -> {sessions, nextCursor?}`（§3.1）。
- **工作区聚合。** `session.workspace.summaries` 按最新活动分页工作区，给出每个工作区的 Session 数、非 ACP 数与最早创建时间，项目列表因此不必逐行走目录（§3.7）。
- **无租约。** 列目录不装载、不恢复任何 Session，也不启动模型、工具或 MCP 服务器（§3.4）。
- **Worktree 来源。** 在托管 worktree 里创建的 Session，其目录行带它创建时的来源工作区（`sourceCwd`，§3.1），客户端不必去 `.git` 或启动 Git 就能把 worktree 归到它的项目。
- **客户端。** 选择面板分页、在服务端搜索，并放弃未完成的读取（§6）。

## 2. 范围与非目标

本页拥有 `session.catalog` 的回复合同、`session.summaries` 的目录读取、顺序、游标与页边界语义，以及 #557 的过滤生效的位置。

不拥有：

- 投影的表、索引、写入事务、删除与分叉维护、升级回填——这些由[原生存储格式](../../../design/appserver/native-storage-format.md#556-v23-格式决定)决定；
- 分类字段、它们的缺省值与呈现——[#557](https://github.com/arcships/dim/issues/557)；
- 选择面板的交互与它的工作区范围——加入它们的那个客户端（§6）；
- `session.attach`，以及客户端如何排序或呈现行。

## 3. 自有合同

### 3.1 `session.catalog`

`session.catalog {limit?, cursor?, query?, cwd?, sessionIds?, withPreview?, withInternal?, withAcpSessions?, withAutomationSessions?, includeClosed?} -> {sessions: SessionSummary[], nextCursor?: string}`

| 项 | 规则 |
| --- | --- |
| 形态 | Rpc 内建方法。Agents 像回答目录读取那样，从目录投影联结 `agent_sessions` 行与标题元数据来回答；Rpc 校验信封 |
| 协议 | v3。v1 与 v2 回复 `unknown_method`（"Method requires protocol v3"），与 `session.summaries` 相同 |
| 发现 | `hello.features` 只在原生存储打开时列出它，条件与 `session.fork` 相同，因此看不到它的客户端继续用 `session.summaries`。没有存储就没有可读取的投影，`session.summaries` 与今天一样从已装载的 Session 回答（§3.3）。`session.catalog.workspaces` 与 `session.catalog.includeClosed` 在同一条件下与它并列列出：前者告诉客户端 `cwd` 接受一个集合，后者告诉客户端它接受 `includeClosed`，`session.catalog.automation` 则告诉客户端它接受 `withAutomationSessions`，`session.catalog.sessionIds` 告诉它接受 `sessionIds` |
| `limit` | 1 到 200，缺省 50。更大的值被拒绝而不是截断，与 `history` 的 `limit` 相同 |
| `cursor` | 不透明。它编码上一行返回的 `(updatedAt, sessionId)` 与请求的 `query`、`cwd`、`withPreview`、`withInternal`、`withAcpSessions`、`withAutomationSessions` 与 `includeClosed` 的摘要，按键集分页；调用方原样回传，它不是 Session ID。`cwd` 以它的规范集合进入摘要：`"a"` 与 `["a"]` 是同一种过滤，`["a","b"]` 与 `["b","a"]` 也是。`sessionIds` 也同样按它的集合进入摘要，因此一个列表、同一列表的另一种顺序、以及带重复 ID 的同一列表都是同一种过滤 |
| 顺序 | `updatedAt` 降序，再 `sessionId` 升序 |
| `query` | 对今天选择面板搜索的四个字段——Session ID、工作区、model ID 与预览——加上它的搜索文本从不持有的标题与 provider ID，做大小写不敏感的字面子串匹配。查询时由一个存储注册在连接上的 SQL 函数按 `str::to_lowercase` 把查询与每个字段做 Unicode 小写化（与选择面板相同的折叠）；匹配是逐字段的 `instr(fold(field), fold(query)) > 0`，因此是字面的，`%` 与 `_` 只匹配它们本身。它在目录查询里、页边界之前应用。模型取自存储的 Session 配置，即 `session.summaries` 报告的值，因此查询不解码任何事件 |
| `cwd` | 工作区精确匹配，在页边界之前应用。字符串选择一个工作区；非空的字符串数组选择其中任意一个，去重并按路径顺序持有。空数组，或含非字符串元素的数组，被拒绝为 `invalid_params` |
| `sessionIds` | 非空的数组，最多 200 个条目，去重后成为读取所过滤的集合。它只选出它点名的 Session，作为同一条目录查询的又一个条件、在页边界之前应用：库里没有的 ID 不出现，被其他过滤隐藏的 ID 仍被隐藏，已关闭的 ID 除非 `includeClosed` 否则不出现。它是过滤而不是顺序——页保持 §3.2 的顺序，客户端对自己收到的行应用它自己的顺序。`limit` 仍然约束页，因此一次读取 N 个 ID 时，N 超过缺省值就发送 `limit: N`。读取按目录主键查找这个集合、只对返回的那一页排序，而不走活动或预览索引，因此它的代价跟随集合与页、而不随目录大小增长，也不做逐 ID 读取、不引入第二条查询。超过 200 个条目（重复条目也计入）的数组被拒绝为 `invalid_params` 而不是截断，空数组或含非字符串元素的数组同样 |
| `withPreview` | 布尔，缺省 `false`。`true` 只保留预览不为 NULL 的行，在页边界之前应用，因此隐藏无预览行的客户端拿到的是整页它显示的行；投影按预览建的局部索引让这条读取保持有界（[原生存储格式](../../../design/appserver/native-storage-format.md#556-v23-格式决定)） |
| `withAutomationSessions` | 布尔，缺省 `false`。`true` 列出来源为 `automation` 的 Session——即已保存的配置在无人在场时启动的工作；`false` 去掉它们，在页边界之前应用。它只选这一类：既不列出 `internal` 行，也不列出 ACP 类，而 `withInternal` 也不会列出 `automation` 行。类别的含义与写入方见 [Session 分类 §3.5](../../../design/appserver/session-classification.md#35-catalog-visibility) |
| `includeClosed` | 布尔，缺省 `false`，含义与 `session.summaries` 的相同（§3.3）：`true` 去掉进程内的关闭过滤，并把已关闭 Session 的行标记 `closed: true`。它属于游标的过滤集 |
| 回复 | `SessionSummary` 条目，即 `session.summaries` 返回的形态：`SessionInfo` 记录的字段加上 `preview`、`updatedAt` 与 `closed`，后者对本进程没有关闭的 Session 为 false（§3.3）；在托管 worktree 里创建的 Session 还带 `sourceCwd`（见下）。最后一页不带 `nextCursor` |

读不出的 `cursor`，或摘要与请求的 `query`、`cwd`、`sessionIds`、`withPreview`、`withInternal`、`withAcpSessions`、`withAutomationSessions` 与 `includeClosed` 不符的 `cursor`，被拒绝为 `invalid_params`，而不是当作第一页，客户端因此不会在不知不觉中从头再读一遍目录，也不会用另一组过滤的键接着分页。`cwd` 在那里按它的规范集合比较：单元素数组与单个工作区是同一种过滤，同一个集合的两种顺序也是；`sessionIds` 同样按它的集合比较。游标不带库的标记：来自另一个库的目录的游标无法分辨，也不需要分辨，因为它只按同一个顺序定位一个键。

很少命中的搜索扫描目录的行：过滤只读投影、存储的标题与存储的模型，不解码任何事件。注册这个函数需要 rusqlite 的 `functions` feature，而不是新的依赖。折叠在查询时进行，因此没有折叠值落盘，也没有折叠值需要与标题或模型保持同步。

**托管 worktree 的行命名来源工作区。** 经 `session.create` 或 `sessions.launch` 的 `worktree` 成员创建的 Session 带 `sourceCwd`：该创建启动时的规范来源工作区，定义见 [托管 Worktree §4.1](../worktree-management.md#41-来源工作区sourcecwd)。这个值是创建事务写进关联 `source_cwd` 列的记录，读取时只读它、不再推导：独立 Git 目录恰好命名为 `.git` 时推导会给出错误路径。整个页用这一页的 Session id 额外读一次存储，走“已记录来源”的局部索引，只访问这些创建关联而不是每个 Session 的其他关联，并遵守目录读取的取消。没有这类关联的 Session（不在托管 worktree 里创建、创建它的 Session 已删除，或关联写于记录源目录之前）不带 `sourceCwd`，客户端与今天一样回落到行的工作区。`session.summaries` 返回同样的行，因此也带同一个字段。这次补充是可选的：托管根不可用或读取失败时，普通行列目录照常返回，只是不带该字段。

该字段是可选的回复字段，不需要 `hello.features` 条目：那里宣告的是旧 daemon 会拒绝的方法与请求成员；不读 `sourceCwd` 的客户端忽略它，读它的客户端在所有不提供它的 daemon 上看到字段缺席。

### 3.2 顺序、游标与分页

顺序是投影的活动时间，最新在前，Session ID 决定并列的次序，因此一页是某个全序里连续的一段，同一个库总是以同样的方式分页。游标是上一行的键而不是位置：两页之间变得活跃的 Session 移到第一页，后续页既不重复也不跳过任何其他 Session。它还带着取得它时的过滤（§3.1），因此一条页边界只能由同样的 `query`、`cwd`、`sessionIds`、`withPreview`、`withInternal`、`withAcpSessions`、`withAutomationSessions` 与 `includeClosed` 接着读。一组工作区按同一个顺序跨它的 Session 分页；它的游标在同一集合的任意顺序下继续可用，在其他集合或单个工作区下都不继续。单个工作区的游标在该工作区写成一个元素的数组时继续可用。一组 Session ID 的游标只在同一集合下继续，按集合比较因此任意顺序都可用。

**活动时间就是 Session 自己在其默认分支上的活动。** 它是 Session 对话所在那条线上最新一条属于 Session 自己活动的事件的 `create_at`：带用户部分的 `input/message`、`turn/end`、`branch/create`（父分支记下分支 prompt）或 `session/forked`。其余一切都是家事事件——没有用户部分的 `input/message`（宿主注入）、`branch/resume`、`branch/start`、`branch/ended`、`branch/end`、`branch/create-failed`、每一类 `context`/`prompt`/`model`/`step`/`tool`/`approval`/`stop`/`exec`/`permission`/`collaboration` 事件，以及扩展事件——不移动这一行。没有活动事件的 Session 停在创建时间。判断只此一处，写在投影代码旁边，投影的每个写入方都使用它；没有存储的守护进程在 `session.summaries` 里应用同一条选择（§3.3），两条列表不会给出不同答案。持久化的 `branch/default` 在它自己的事务里用新默认分支的最新这类事件刷新该行；不是根、尚无活动的那条线取它自己首个事件的打开时间（工具线在其首轮仍在运行时被切为默认分支，正是进行中的工作，且其打开输入不带 user），只有根或一条没有任何事件的线才取 Session 的创建时间，移动本身不算活动，所以两条空闲线之间的移动报告移去的那条线，绝不报告离开的那条。这一行的 `sequence` 在存储查询和已加载覆盖两种投影里都是根的，因此加载或卸载 Session 都不会改变它；只有 `running` 与活动时间跟随默认分支（timeline branches §14）。

### 3.3 `session.summaries`

`session.summaries` 保留回复类型与按连接判定的协议 v3 规则；参数新增下面可选的 `includeClosed`。原生存储打开时，它改为从同一份投影回答而不是读历史，内容不变：投影原样应用下面的预览规则，而且它的行从 Session 创建起就存在（§5）。没有存储的守护进程没有投影，与今天一样从已装载的 Session 回答；它也不列出 `session.catalog`（§3.1）。没有存储时，一行读它 Session 的默认分支和那条线的事实；若并发的移动在行读完之前结束了那条线，这一行改从 Session 的新默认分支重读，因此另一个客户端移动对话不会让列目录失败。重读只发生一次：第二次尝试读完之前那条线又被结束，读取返回它的错误，而不是再换一条线。每次尝试都在一次 tree 读取里判定该线的生命周期，因此与它并发的移动与结束只会把这条线判为已结束并进入上面的有界重读，不会判成这个 Session 没有的分支。所以找不到 `session.catalog` 的客户端靠它列目录，比本变更更旧的守护进程上的客户端也靠它；两者继续可用，因为该方法的形态不变。

**`includeClosed` 与已关闭的 Session。** 本守护进程关闭的 Session（经 `session.close` 或 ACP 的 `session/close`）保留存储的行，但不进入任何目录读取：准入槽的关闭标志（[空闲卸载 §6.4](idle-unload.md#64-准入槽)）过滤的是同一条目录查询，因此恢复选择面板不会提供本守护进程拒绝附着的 Session。清理读的是存储的数据，而这类 Session 仍有数据，所以 `session.summaries` 与 `session.catalog` 都接受 `includeClosed?: boolean`，缺省 `false`，含义相同。为 `true` 时同一条查询去掉关闭过滤，每条已关闭 Session 的行带 `closed: true`；每行都带 `closed`，本进程没有关闭它为 `false`。两种情况都只读一次：这个标志去掉查询的一个条件，而不是增加第二次读取。旧版 App Server 没有这个参数，会以 `invalid_params` 拒绝（`deny_unknown_fields`），需要这些行的客户端再去掉它重读一次。没有存储的守护进程与之前一样从已装载的 Session 回答 `session.summaries`，`closed` 来自同一个槽位事实；它不列出目录（§3.1）。`session.catalog` 一旦接受该成员就宣告 `session.catalog.includeClosed`。

关闭事实是进程内的（[空闲卸载 §6.4](idle-unload.md#64-准入槽)；[Session 删除与 fork D5](session-deletion-and-fork.md#16-实现中的设计变更)）：重启从没有任何关闭标志的状态开始，因此默认读取重新列出每个 Session，也没有行带 `closed: true`。客户端读不回上一个进程做过的关闭，目录也不把这个标志持久化。

该标志属于游标的过滤集：游标只在取出它时的过滤条件下继续，因此带 `includeClosed` 取出的游标会被不带它的读取拒绝，反之亦然。把该标志加入摘要也会一次性拒绝旧版守护进程发出的每个游标，包括按缺省值取出的游标：游标是不透明的，不会比守护进程的过滤集活得更久，客户端因此重新读取第一页。

**预览保持今天的规则，包括按批次完整的窗口。** 窗口是起始于 `main` 前 256 个事件内的批次，且与今天的读取一样按批次完整：承载第 256 个事件的批次整批读入，因此该批次里紧接 256 之后的用户输入也在窗口内。窗口事件里第一条带用户部分的 `input/message` 决定预览：该部分的文本块以换行连接，截到 120 个字符，更长时以 `…` 结尾。第一块之后以运行时标记开头的文本块是能力在操作者话语之后追加的上下文（Hooks A.6.2、Skills §9），不进入预览；第一块无论如何都是操作者的。这个决定是最终的——第一条用户消息的文字为空时（例如只有图片，或文字全是被追加的上下文）`preview` 为 NULL，之后的消息不再填它；窗口里没有这样的消息时也保持 NULL。投影对实时写入和回填应用同一条规则：批次只在行的预览仍未决定、且决定它的消息在窗口内时才写 `preview`，一旦决定就不再改变。因此回填行与实时行逐列相同（[原生存储格式](../../../design/appserver/native-storage-format.md#556-v23-格式决定)）。去掉或收窄这个窗口是对 `session.summaries` 所列内容的另一次可见变更。

**两种受支持的宿主配置都提供 `session.summaries`。** 本仓库的可执行文件以 product 或 configured 档启动的每个守护进程都打开原生存储：`serve` 拒绝没有原生存储的 product home，configured 执行没有 `--home` 或 `--database` 被拒绝，因此这两档总是以投影列目录。没有原生存储的宿主（`ServerConfig.database_path: None`）同样受支持，而不是退化形态：App Server 库的嵌入宿主可以不带存储启动；不带 `--home` 或 `--database` 启动的 mock 守护进程运行同一配置，测试正是在这个配置上操练无存储的行读取。原生 Session 在那里不做持久化也不做恢复：这样的宿主认识的每个 Session 都是在同一进程里创建的；`session.catalog`、`session.fork` 与 `session.history` 的轮次窗口不公布；空闲卸载的检查轮次也不运行，因为能卸载的 Session 永远无法恢复——没有存储时运行时无法恢复内存中的 Session（[空闲卸载 §1](idle-unload.md#1-概要)、[Session 历史窗口 §5.3](../../../design/appserver/session-history-window.md#53-where-the-reads-live)）。插件的数据文件不属于这份持久化：嵌入宿主仍可以配置插件文件根（`ServerConfig.plugin_files`），插件随后写在它在根下得到的数据目录里。所以上面的无存储读取路径是一等契约，不是要删的退路。

**无存储读取的各个部分。** 每一行取一份截止快照供它的两次读取共用：预览读根分支、截至根的序号，活动与打开时间读默认分支、截至那条线的序号。若并发的移动在读取途中结束了那条线，这一行改从 Session 的新默认分支重读，至多一次：计数为二的尝试计数涵盖第一次读取和一次重读，再被结束的线返回它的错误。有存储的宿主上这些都不运行，因为列目录由投影回答，不读线的数据。同一份宿主答案也服务于发布路径：目标省略分支的发布，每个请求里每个 Session 只解析一次它的默认分支，失败也计入，因此读取失败的 Session 只有一个 `failed` 回执条目，无论多少个条目点了它的名（[EventHub](../plugins/EventHub.md)）。没有存储的宿主上，这个失败对该请求是终局——进程不持有的 Session 无法恢复——而且请求之外什么都不缓存：下一次发布重新解析。

### 3.4 无租约

目录读取从不装载、恢复或启动 Session：存储的字段由投影回答，因此列目录不花任何模型、工具或 MCP 启动。`running` 与 `attachedClients` 取自进程的内存状态，与 `session.summaries` 相同：已卸载的 Session 读作未运行，两个字段都不落盘，因此读取它们不取租约、也不装载任何东西。

当 `hello.features` 包含 `session.summaries.attention` 时，`session.summaries` 和 `session.catalog` 的每一行都汇总该 Session 所有分支的待处理请求。`pendingApprovalCount` 是已发布且待审批的请求数，`pendingQuestionCount` 是已发布且仍待回答的 `ask_user` 调用数。一次调用可以包含多道题，只需提交一次回答。`lastAttentionAt` 是当前最早待处理请求的开始时间，单位为 Unix 毫秒。没有待处理请求时，两项计数均为零，省略时间字段。已卸载的 Session 也遵循这个规则。

客户端可以直接读取这些数据，无需先连接 Session。每次分页读取都取该页各行的实时状态。计数变化不影响活动时间、行顺序或分页游标。查看内容时再打开相应的 Session，通过审批重放或待回答问题查询取得详情。

### 3.4.1 订阅待办和定位分支

v3 及以上客户端在控制连接调用一次 `session.attention.watch {}`，空回复表示订阅已生效。随后 `session.attention.changed` 携带 `sessionId` 和上面的三个摘要字段。最后一条待办结束时两个计数都为零。每条通知读取所有者的当前值，连续变化可以合并，也可能收到相同的快照。订阅按连接独立生效，断开时结束，全程无需获取 Session 租约。Approval 和 Questions 在各自的待办状态变化时发出进程总线信号 `agent/session-attention-changed {sessionId}`，Agents 通过它们的数据面读取快照。

`session.attention.list {limit?, cursor?}` 返回 `{branches, nextCursor?}`。每一行包含 `sessionId`、`branchId` 和该分支的三个摘要字段，仅列出有待办的分支。范围与未按 Agent 过滤的摘要相同，涵盖当前协议版本可见的已加载 Session，包括后台会话。每页默认 50 行，允许 1–200 行，按 Session ID 和分支 ID 排序。把返回的游标原样传回即可从该位置之后继续。每页独立读取当前状态，末页省略游标。

客户端先安装通知处理器，再调用 watch。订阅生效或重连后从第一页读取已有待办。分页期间收到通知时，将对应会话标记为已变化并刷新显示。收到 `session.attention.reset {}` 表示有变化未能逐条送达，需从第一页重读。通知没有持久化游标。客户端可在 `hello.features` 中按方法名探测两个接口，打开具体 Session 和分支后读取审批或提问详情。

### 3.5 目录过滤（#557）

层级与来源过滤是同一条目录查询的条件，在页边界之前应用，因此后面页上的匹配不会被已取的页挡住。[#557](https://github.com/arcships/dim/issues/557) 定义它们的字段与缺省值。本合同保留它们生效的位置，并要求有过滤时行的位置、游标与任何计数在多次刷新之间保持一致。

### 3.6 取消读取

`session.catalog.cancel {requestId} -> {}` 取消同一连接上尚未完成的 `session.catalog`、`session.summaries` 或 `session.workspace.summaries` 读取。不存在、已完成或非目录请求均为空操作。协议 v3 与原生目录一起公布该方法；它不能取消其他连接或写请求。被取消的读取返回 `cancelled`，已经完成的结果不变。

连接关闭也取消其读取。SessionStore 在排队读取执行前检查取消，并中断正在执行的 SQLite 目录查询。共享连接释放前移除该查询的取消钩子，避免中断后续写入。RPC 的所有权持续到 SQL 操作结束。

### 3.7 `session.workspace.summaries`

`session.workspace.summaries {cwds?, limit?, cursor?} -> {workspaces: WorkspaceSummary[], nextCursor?: string}`

`WorkspaceSummary = {cwd: string, sessionCount: number, nonAcpSessionCount: number, createdAt: number, latestUpdatedAt: number}`

| 项 | 规则 |
| --- | --- |
| 形态 | Rpc 内建方法。Agents 经 SessionStore 从目录投影与存储的 Session 记录回答；Rpc 校验信封 |
| 协议 | v3。v1 与 v2 回复 `unknown_method`（"Method requires protocol v3"），与 `session.catalog` 相同 |
| 发现 | `hello.features` 只在原生存储打开时、与 `session.catalog` 并列且在同一条件下列出它；看不到它的客户端继续走目录。方法本身就是能力，没有单独的标志 |
| `cwds` | 精确的工作区路径，在页边界之前应用，形状与规范集合同目录的 `cwd`（§3.1）：字符串选择一个工作区；非空的字符串数组选择其中任意一个，去重并按路径顺序持有。空数组，或含非字符串元素的数组，被拒绝为 `invalid_params`。不发送时，一页列出整个目录里的工作区 |
| `limit` | 1 到 200，缺省 50。更大的值被拒绝而不是截断，与 `history` 的 `limit` 相同 |
| `cursor` | 不透明。它编码上一条返回工作区的 `(latestUpdatedAt, cwd)`、请求 `cwds` 的摘要，以及取得它时的顺序摘要：每个列出工作区的 `(latestUpdatedAt, cwd)` 按顺序。它按键集分页；调用方原样回传。`cwds` 以它的规范集合进入摘要。它不是工作区路径，也不是 Session ID |
| 顺序 | `latestUpdatedAt` 降序，再 `cwd` 升序 |
| 计入的 Session | 只计来源 `client`、`unknown`、`acp` 与 `automation`：`internal` Session 属于另一个 Session，不计入。本守护进程关闭的 Session 也不计入，因为默认目录读取已去掉它（§3.3）；本方法没有 `includeClosed`，需要这些行的客户端读 `session.catalog {includeClosed: true}`。这一行还必须能被目录解码：存储的配置以文本给出 model provider 与 model id，即 `SessionSummary` 必需的字段。配置不是 JSON 或缺任一字段的行被目录跳过，也不在这里计入，因此不移动任何计数、时间或位置 |
| `sessionCount` | 工作区恰好为 `cwd` 的计入 Session 数 |
| `nonAcpSessionCount` | 其中来源不是 `acp` 的数量，因此 `sessionCount - nonAcpSessionCount` 就是 ACP 数；隐藏 ACP 工作的客户端不需要第二次读取 |
| `createdAt` | 计入 Session 中最早的 `createdAt`，即 `session.catalog` 报告的值 |
| `latestUpdatedAt` | 其中最新的 `updatedAt`，即目录的活动时间（§3.2） |
| 回复 | `WorkspaceSummary` 条目，每个至少有一个计入 Session 的工作区一条，以及 `nextCursor`，最后一页没有它。除这些字段外不带 Session ID、标题、预览或其他内容 |

读不出的 `cursor`，或摘要与请求 `cwds` 不符的 `cursor`，被拒绝为 `invalid_params`，而不是当作第一页。继续分页前还会比较顺序摘要：任一列出工作区的 `latestUpdatedAt` 变化时——新活动、切到更旧默认线、关闭、删除或 host 离开——工作区可能落到边界之后而被列两次。这样的游标被拒绝为 `invalid_params`，消息要求客户端从第一页重新开始，较早页因此绝不会重复。摘要与页面取自同一次读取，并发提交无法在检查与页面之间插入。仅并列不会改变摘要，按路径升序继续。在一组工作区下取出的游标，在同一集合的任意顺序下继续可用，在其他集合或单个工作区下不继续；单个工作区的游标在该工作区写成一个元素的数组时继续可用。

读取与目录一样从不装载或恢复 Session（§3.4）：它只分组投影的行与存储的创建、来源记录。带 `cwds` 的读取以这些工作区为界：`session_catalog_by_workspace` 索引 `(cwd, updated_at_ms DESC, session_id)`，因此它只访问所请求工作区里的计入 Session（[原生存储格式](../../../design/appserver/native-storage-format.md#2245-v56工作区聚合索引)）。不带 `cwds` 的读取遍历投影一次做分组，再对排好序的工作区列表分页。两种情况回复都只有每个工作区一行，而不是每个 Session 一行，因此项目列表的代价不再随它分组的 Session 数增长。

**项目作用域（#1956）。** 项目列表把一个源工作区（含其托管工作树）的 Session 分在一起。这个身份是 `sourceCwd`，即托管工作树的规范源工作区，由 [#1956](https://github.com/arcships/dim/issues/1956) 加入目录行；本方法不第二次推导它。等到 #1956 可用时，本方法新增 `projectCwd?: string`：它选择项目恰为该工作区的 Session——有 `sourceCwd` 的 Session 以它为项目，否则以自己的 `cwd` 为项目——并且每条回复报告它分组所用的 `projectCwd`。它是精确的工作区路径而不是前缀：工作树自己的工作区不匹配它的项目，也不按路径前缀匹配。在那之前，本方法没有项目维度，只按 `cwd` 列工作区。

## 4. 事件与状态

本部分不写事件，也不拥有状态。投影是派生状态：每一列都由 Timeline 已有的事件蕴含，升级时按它们为整个库重建一次（[原生存储格式](../../../design/appserver/native-storage-format.md#556-v23-格式决定)）。创建来源与父链不取自投影：它们是创建输入，记在存储的 Session 记录上，由同一条查询联结的行读出。工作区聚合（§3.7）只分组同一批行；它的新索引也是派生状态，不持有自己的事实。这里没有任何东西进入 Timeline：目录是给选择面板显示的数据，[设计规则 §4 第 9 条](../../../architecture/rust-agent/principles.md)把它挡在 Timeline 之外。

## 5. 依赖

| 依赖 | 本部分要求什么 |
| --- | --- |
| SessionStore 目录投影 | 每个 Session 一行，带最后活动时间、预览与工作区：创建事务以创建时间和空预览写下它，之后每个携带活动的 `main` 批次的事务维护它（§3.2），不存在的 Session 没有行。这一行从创建起就与 `agent_sessions` 一一对应，因此新 Session 的列出与今天的 `session.summaries` 相同 |
| [标题元数据](session-title-metadata.md) | 存储的标题，用于显示与 `query`，从不从 Session 读取 |
| `hello.features`（App Server） | 客户端发现目录所用的方法清单：目录在列出 `session.summaries` 的条件下列出，再加上 `session.fork` 同样要求的原生存储条件 |
| Agents 的目录 | Agent 过滤，以及协议版本上界：Session 的记录版本不超过连接的版本时才会列出，与 `session.summaries` 相同 |
| Agents 的索引与连接 hub | 列出 Session 的实时 `running` 与 `attachedClients`，从进程状态读取、不取租约，与 `session.summaries` 相同；聚合不把进程内已关闭的 Session 计入（§3.7） |
| [托管 Worktree](../worktree-management.md#41-来源工作区sourcecwd) | 托管 worktree 根，以及每个列出 Session 记录的创建来源（`session_worktrees.source_cwd`，由创建事务写入）。在页读取之后按这一页的 Session id 读取，走“已记录来源”的局部索引；遵守取消，进程没有托管根或读取失败时不补充。 |
| SessionStore 工作区索引 | `session_catalog_by_workspace`，即 `(cwd, updated_at_ms DESC, session_id)`，随投影的表一起维护（[原生存储格式](../../../design/appserver/native-storage-format.md#2245-v56工作区聚合索引)）；它把带 `cwds` 的聚合读限定在那些工作区 |
| [Approval](../../../architecture/rust-agent/plugins/Permission.md#approval-data-face) 和 [Questions](../plugins/Questions.md#2-数据与状态) | Agents 从已加载 Session 的所有者读取待处理数量与最早开始时间。 |

页读取本身不取租约、不使用其他插件服务。页读完后，Agents 从 ManagedWorktrees 部件读取这一页 Session 记录的
`sourceCwd`，并从每个已加载 Session 的实时状态读取待处理的批准与问题，作为回复数据填入行。

## 6. 客户端

`/resume` 背后的选择面板是第一个使用方，本页写明它对客户端的要求；客户端自己的设计拥有它的交互。

- **首页。** 本合同不限定客户端首页携带的过滤：`cwd` 在页边界之前应用，因此首页就是所选范围要显示的一整页行。客户端在同一个范围的每一页都发送同一个 `cwd`，`/resume` 打开在启动工作区的精确路径上（[CLI 命令](../cli-commands.md#resume-选择面板)）。
- **分页。** 选择接近已装载行的末尾时取下一页，跨页保持服务端的顺序。它发送 `withPreview`，因为它今天隐藏没有预览的行，于是首页是它显示的整页行，末尾附近的触发始终有行可取。每次冷启动都创建一个可能永远收不到消息的 Session，没有这个过滤，最新的若干行往往正是它隐藏的那些。
- **搜索。** 过滤以去抖的 `query` 发到服务端，而不是只缩小它已经持有的行；服务端匹配它今天搜索的字段——Session ID、工作区、model ID 与预览——加上标题与 provider ID，用相同的 Unicode 折叠，因此还没取的页上的匹配也会出现。
- **取消。** 关闭、刷新或替换搜索时，若守护进程公布了 `session.catalog.cancel`，先用它取消未完成的读取，再丢弃本地请求标识。之后的命令不等待过期查询。没有公布取消方法的旧守护进程保留原行为。
- **钉住的行。** 列出已知的一组 Session 的客户端把它们作为 `sessionIds` 发送（在 `session.catalog.sessionIds` 被公告时），而不是逐页读取再过滤：一次有界的读取按目录自己的顺序回答这个集合，客户端再对自己收到的行应用钉住顺序。它发送不小于集合大小的 `limit`，只在回复带 `nextCursor` 时读下一页。
- **项目列表。** 画工作区或项目列表的客户端向所有者询问计数与最新活动，而不是逐行走目录：一页 `session.workspace.summaries` 覆盖一批已声明的工作区，游标继续分页其余部分。它只在方法被公布时读取，并自己保留归档与固定状态，所有者不知道这些状态。没有该方法的守护进程，由今天的按工作区翻页 `session.catalog` 服务。
- **回落。** 不宣告该方法的守护进程经 `session.summaries` 列出。

```text
/resume -> [saved Sessions | search...]
             Esc       -> cancel read -> composer
             Ctrl+R    -> cancel read -> refreshed first page
             new query -> cancel read -> matching first page
```

客户端先列出哪些 Session 是它自己的决定：`cwd` 为本合同为它而存在，并且在页边界之前应用。CLI 的 `/resume` 拥有它的各个范围以及循环切换它们的按键（[CLI 命令](../cli-commands.md#resume-选择面板)）；列出所有工作区的客户端继续不发送 `cwd`。[客户端](../clients.md#32-session-管理)记录每个客户端覆盖到什么。

## 7. 决定

| # | 决定 | 拒绝的替代方案 | 原因 |
| --- | --- | --- | --- |
| C1 | 游标不透明，按 `(updatedAt, sessionId)` 键集分页 | 用 `offset` 或 `skip` 偏移分页 | 一次插入会移动之后每一行，偏移页会重复或跳过客户端已显示的 Session |
| C2 | 新增内建方法 `session.catalog` | 就地给 `session.summaries` 加 `limit` 与 `cursor` | 它的回复是数组；改动会破坏该方法的每个协议 v3 客户端，而数组没有可保留的页边界 |
| C3 | 预览与活动时间取自投影，活动时间是 `main` 上最新一条属于 Session 自己活动的事件（§3.2） | 每次请求时从历史计算 | 那正是本设计要去掉的代价：它读每个 Session 的历史，而导入 Session 的最后一个事件是完整的压缩替换 |
| C4 | `query` 与 `cwd` 在目录查询里应用 | 过滤客户端已装载的行 | 它会隐藏客户端还没取的页上的匹配 |
| C5 | `session.summaries` 保留合同并读同一份投影 | 让它继续读历史；删除它 | 没有新方法的客户端靠它列目录；投影同时回答两者后，保留合同不花代价 |
| C6 | 两个方法都不取 Session 租约 | 为列出的每个 Session 取一个租约 | 租约会恢复并钉住每个列出的 Session；投影、以及进程为 `running` 与 `attachedClients` 提供的实时状态，都不需要租约就能回答 |
| C7 | 预览即今天的规则，作用于按批次完整的窗口，实时批次与回填应用得完全相同 | 无上限的实时规则，随带第一条用户输入的批次写入预览；在第 256 个事件之后硬性截止 | 对第一条用户消息在窗口之后的 Session，或第一条用户输入是承载 256 的那个批次里紧接 256 之后的那条，它会改变 `session.summaries` 列出的内容，并让回填行与实时行不同。去掉或收窄窗口是另一次可见的变更 |
| C8 | `withPreview` 在目录查询里丢掉无预览的行，走投影的局部索引 | 客户端一直取页，直到凑够它显示的行 | 冷启动创建的 Session 可能永远收不到消息，最新的行往往没有预览，那种循环会读到无界的一串；局部索引让服务端的读取保持有界 |
| C9 | `query` 在查询时用 Unicode `str::to_lowercase` 折叠两侧，与选择面板相同 | 经 SQLite `LIKE` 只做 ASCII 匹配，它只折叠 ASCII | 它会静默漏掉选择面板今天能命中的重音与非拉丁大小写对 |
| C11 | `sessionIds` 是目录查询的又一个条件，上限 200 个条目，按目录主键查找 | 每个 Session ID 读一次，或从已取的页里建客户端索引 | 已知集合会为每个 ID 付一次所有者读取；基于已持有页面的索引既读了集合从未点名的行，又仍会漏掉从未取过的那一页上的钉住项；过滤一次读取就回答集合，且沿用目录自己的顺序，主键查找把这笔读取的代价留在集合而不是目录上 |
| C12 | 工作区计数是对同一投影的一次分组读取，由新的 `(cwd, updated_at_ms DESC, session_id)` 索引服务；不建工作区表 | 由每个目录写入维护的工作区汇总表，或客户端按请求工作区逐页走目录 | 计数从目录已在维护的行推导；第二张表需要同一批写入事务，并且可能与它们不一致；而客户端走目录要在每个窗口、每次刷新都读每个 Session 的行。索引把一组请求工作区的读取限定在那些工作区 |
| C13 | 计数包含 `client`、`unknown`、`acp` 与 `automation`，排除 `internal` 与本守护进程已关闭的 Session | 只计用户来源、按每个来源分别计数，或加 `includeClosed` 标志 | 项目列表显示恢复列表显示的 Session，加上今天已出现在其中的 ACP 与自动化工作；`internal` Session 属于另一个 Session 的工作。ACP 拆分只是一次减法，隐藏 ACP 工作的客户端因此不需要第二次读取；已关闭的 Session 在本进程不可附着，必须看到它们的客户端用 `includeClosed` 读目录 |

## 8. 对其他文档的修改

- [原生存储格式](../../../design/appserver/native-storage-format.md#556-v23-格式决定)：目录表、它的两个索引、从创建起的同一事务写入、删除与分叉维护，以及升级回填与它的一次性代价。
- [原生存储格式](../../../design/appserver/native-storage-format.md#2245-v56工作区聚合索引)：工作区聚合读取的 `(cwd, updated_at_ms DESC, session_id)` 索引，以及把它加进既有库的 v56 步。
- [Session 删除与分叉](session-deletion-and-fork.md#32-顺序)：它的删除与分叉行清单在各自移除与写入的行旁列出 `session_catalog`。
- [文档索引](../../../INDEX.md)列出本页。
- [客户端](../clients.md#32-session-管理) §5 在实时 Session 列表那一行用 `session.catalog` 取代 `session.summaries`；CLI 文档记录 `/resume` 的分页、服务端搜索与取消。两者描述的行为只在客户端实现后才存在，所以由客户端的实现做这两处修改。

## 9. 规则检查

| 规则 | 回答 |
| --- | --- |
| §4 第 1 条（指令事件改别的所有者状态） | 不写任何东西。目录经 Agents 读取 SessionStore 拥有的行 |
| §4 第 2 条（交接） | 无：读取不把任何东西交给别的模块 |
| §4 第 3 条（before 回调） | 无 |
| §4 第 4 条（核心不带业务含义） | 不改核心；投影是 SessionStore 的业务行 |
| §4 第 5 条（批次） | 行写进 SessionStore 已有的批次事务；目录不加批次、不加事件 |
| §4 第 6 条（模型上下文） | 不变：没有事件，因此没有上下文路径 |
| §4 第 7 条（公开事件与服务） | Agents 从 SessionStore 存储的行回答，与 `session.summaries` 相同；Rpc 不直接访问存储或别的插件的状态 |
| §4 第 8 条（基础设施不变） | Timeline、Dispatcher、事件信封与格式、装配、Session 门面都不变。存储按存储页自己的格式决定新增一张派生表与它的索引，零个事件 |
| §4 第 9 条（只有后续决定要用的事实才进 Timeline） | 目录是选择面板的显示数据，因此留在 Timeline 之外；不新增事件 |
| ADR 002 D2（不设接线模块） | 不新增插件：由 Rpc 的内建方法与 Agents 已有的目录回答 |
| ADR 002 D5（合同语言中立） | §3 即以数据表达的合同；Rust 写法归实现 |

## 10. 验收（流程测试）

- 缺省首页 50 行，显式的 `limit` 在 1 到 200 内，最后一页不带 `nextCursor`。
- 用返回的游标继续分页时，按声明的顺序不重不漏地返回其余每个 Session，包括两页之间有 Session 被更新时。
- `query` 能按六个字段中的任一个找到 Session——标题、预览、Session ID、工作区、model ID 与 provider ID——大小写不敏感，包括 ASCII 之外的大小写对，并能找到只在后面页上的 Session；`cwd` 精确匹配工作区；`withPreview` 去掉没有预览的 Session；三者都在页边界之前应用。
- `query` 里的 `%` 或 `_` 只匹配该字符本身。
- 带 `withPreview` 的一页即使前面有许多无预览的 Session，也返回 `limit` 行。
- 为一种 `query`、`cwd`、`withPreview`、`withInternal`、`withAcpSessions` 与 `includeClosed` 组合取得的游标，换另一种重放时被拒绝为 `invalid_params`。
- 带两个工作区 `cwd` 的一页按声明的顺序列出两个工作区的 Session，小的 `limit` 分页会从一个工作区跨到另一个。
- 为一个 `cwd` 集合取得的游标在同一集合的另一种顺序下被接受，在其他集合或单个工作区下被拒绝；为一个工作区取得的游标在该工作区写成一个元素的数组时被接受。
- 以不同于目录的顺序点名 `sessionIds` 的读取，按目录顺序回复它找到的行，库中没有的 ID 不出现，位于目录第一页之后的行也会被回答。
- 被其他过滤隐藏的点名 ID 保持隐藏：`internal` ID 在没有 `withInternal` 的 `sessionIds` 读取里不出现，带上它就列出；本守护进程关闭的点名 ID 在没有 `includeClosed` 时不出现，带上它则以 `closed: true` 列出。
- 200 个条目的读取被接受，201 个条目（包括同一个 ID 的 201 份）、空数组或含非字符串元素的数组被拒绝为 `invalid_params` 而不是截断；在上限之内，重复的 ID 只是一个过滤条目。
- 点名读取的代价跟随集合与页而不是目录：库里有 100,000 个 Session 时，一个 ID 不命中、命中最旧一行、以及一次游标续读的语句步数与 100 行时相同，而且查询计划按主键查找 `session_catalog`，不是扫描活动索引。
- 为一个 Session ID 集合取得的游标在写成另一种顺序的同一集合下被接受，在其他集合下被拒绝；有原生存储的守护进程在 `session.catalog` 旁列出 `session.catalog.sessionIds`。
- 空的 `cwd` 数组，以及含非字符串元素的数组，被拒绝为 `invalid_params`。
- 有原生存储的守护进程在 `session.catalog` 旁列出 `session.catalog.workspaces`、`session.catalog.includeClosed` 与 `session.catalog.automation`。
- `includeClosed` 列出本守护进程关闭的 Session 并带 `closed: true`，缺省读取不列出它；在同一存储上重启后，缺省读取重新列出它，且没有关闭标记。
- 创建后从未写入的 Session 从创建起就列出，`updatedAt` 等于创建时间、没有预览，与今天的 `session.summaries` 相同。
- 预览保持按批次完整的窗口与最终性：紧接序号 256 之后、位于承载 256 的那个批次里的用户输入就是预览，实时与回填后都如此；第一条用户消息在起始于序号 256 之后的批次里的 Session 列出时没有预览；第一条用户消息只有图片的 Session 也列出为没有预览，之后的消息不会填它。
- 没有原生存储的守护进程不列出 `session.catalog`，其 `session.summaries` 与今天一样从已装载的 Session 回答。
- `main` 末尾是完整 `context/compaction` 的 Session 用存储的预览列出，不解码那个事件。
- 在托管 worktree 里创建的 Session 列出时 `sourceCwd` 等于规范的来源工作区，`session.summaries` 与 `worktree.list` 报告同一个值；从仓库子目录创建的 worktree 报告该子目录，经符号链接启动的报告其真实路径，Git 目录是命名为 `.git` 的独立目录时报告真实来源而不是 Git 目录的父目录。没有托管 worktree 关联的 Session 不带 `sourceCwd`，托管根不可用时普通行照常列出而不使读取失败。
- Session 空闲已卸载时列出的存储字段与已装载时相同，读作未运行，且不启动模型、工具或 MCP 服务器。
- `session.summaries` 对协议 v3 保持回复形态；内容扩展到记录版本不高于连接版本的每个 Session。
- 工作区缺省一页 50 条，显式 `limit` 在 1 到 200 内，最后一页不带 `nextCursor`；用游标分页时，按 `latestUpdatedAt` 再 `cwd` 的顺序不重不漏地返回其余每个工作区。
- 一个含各来源各一个 Session 的工作区，`sessionCount` 计入 `client`、`unknown`、`acp` 与 `automation` 且排除 `internal`，`nonAcpSessionCount` 是其中减掉 ACP 的数量；`createdAt` 是最早创建时间，`latestUpdatedAt` 是目录对同一工作区报告的最新活动时间。
- 本守护进程关闭的 Session 不进入计数，也不移动 `latestUpdatedAt`，与它离开缺省目录页相同；重启后它重新被计入。某一页列出的工作区，若其最新 Session 在下一页之前关闭，该页的游标被拒绝，消息要求客户端从第一页重新开始，较早页的工作区不会重复；即使另一个工作区上升的活动在任何计数上抵消了这次关闭，结果也相同。
- 四个工作区共用一个活动时间时，按路径升序分页，游标继续到第四个而不需要重新开始。
- 两页之间任一工作区的最新活动变化——新活动或切到更旧的默认线——都会让游标失效，被拒绝并告知客户端从第一页重新开始。
- 两页之间任一列出工作区的最新活动变化——新活动或切到更旧的默认线——都会改变顺序摘要，游标被拒绝并告知客户端从第一页重新开始，较早页的工作区不会重复。
- 配置缺少目录解码所需 model provider 或 model id 的存储 Session 不出现在目录里，也不改变计数、`createdAt`、`latestUpdatedAt` 或工作区顺序，包括只含这类行的工作区。
- `cwds` 精确选择命名的工作区；空数组与含非字符串元素的数组被拒绝为 `invalid_params`；在一个规范集合下取得的游标在另一个集合下被拒绝，在同一集合的任意顺序下、以及单个工作区写成一个元素的数组时被接受。
- 工作区汇总与同一工作区的 `session.catalog` 行一致：计入的行、最早的 `createdAt` 与最新的 `updatedAt` 是相同的事实。
- 带 `cwds` 的查询走 `session_catalog_by_workspace`，不扫描整个目录。
- 没有原生存储的守护进程不宣告 `session.workspace.summaries`。
