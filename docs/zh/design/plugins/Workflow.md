# Workflow

状态：脚本化设计。本文替代 steps、`dim.workflow/v1` 和 `dim.workflow/v2` 设计。实现细节见
[Workflow 脚本实现契约](../../../design/research/workflow-script-implementation-contract.md)。

## 1. 范围

- 以智能体为主要作者。
- 一个工作流是一段 JavaScript 脚本。
- 已保存脚本是带严格 JSON 元数据的 `.js` 文件。
- 不支持 steps、DSL、v1/v2 兼容读取和迁移。
- 第一版支持阶段调用、进度标记、暂停、继续、停止和最终报告。不支持节点级重试、跳过、
  产物、留白、嵌套工作流和运行中修改脚本。

## 2. 所有者

`dim-workflow` 拥有脚本目录、脚本快照、运行、阶段和报告。

进程所有者提供 `workflowRuns`、管理方法、运行档案和阶段会话服务，并通过进程技能目录提供
编写指南。会话部件提供 `workflow` 工具。脚本、快照和运行记录是所有者自己在产品目录下的文件，
不使用跨语言文件绑定。

阶段是由运行创建的非交互会话。阶段不能启动另一个工作流。

## 3. 模块

| 模块 | 责任 |
| --- | --- |
| 脚本管理 | 提交、保存、选择、启用脚本，并在运行前复制为运行专用快照 |
| 运行 | 执行脚本、创建阶段、等待阶段结果、形成最终结果 |
| 运行档案 | 持久记录运行和阶段状态，提供查询、事件、暂停、继续、停止 |

运行档案是唯一状态来源。查询不写状态。控制请求由运行的单一写入者处理。

## 4. 脚本定义

```js
export const meta = {
  "schema": "dim.workflow/script/v1",
  "name": "review-changes",
  "description": "Review changed files",
  "phases": [{ "title": "Review" }]
};

const result = await workflow.stage({
  prompt: "Review src/a.ts",
  label: "review:a",
  phase: "Review"
});
return { result };
```

`meta` 必须是第一条语句，且必须是严格 JSON。主进程只提取并解析，不执行脚本。

阶段可以设置 `agent`、`model`、`tools` 和 `skills`。这些字段进入阶段记录和输入摘要。
阶段启动后不能修改；修改必须新开运行。

脚本只能使用 `args`、`workflow.stage`、`workflow.log` 和 `workflow.phase`。脚本没有文件、
网络、进程、环境变量、定时器、时钟和随机源。

已保存脚本：

```text
<工作区>/.dimcode/workflows/<名称>.js
<产品目录>/workflow/scripts/<名称>.js
```

项目脚本默认不启用。启用状态按工作区保存在
`<产品目录>/workflow/enabled.json`。

## 5. 运行和阶段

运行状态：

```text
running | paused | stopping | stopped | failed | completed
```

阶段状态：

```text
queued | running | completed | failed | cancelled | lost
```

运行拥有不可变的 `script.js` 和 `args.json` 快照。阶段由 `(call_index, attempt)` 标识；
`call_index` 在脚本调用 `workflow.stage` 时、派发前分配。

暂停终止脚本运行时并停止派发新阶段。已经在运行的阶段继续到结束。继续时新建运行时，从头
重放脚本；已完成且输入相同的阶段直接返回记录结果。停止取消正在运行的阶段并结束运行。

第一版没有节点级重试和跳过。已经完成并返回脚本的结果不能回退。

## 6. 流程

### 提交或启动

1. 读取脚本或解析已保存脚本。
2. 解析元数据和参数。
3. 把 `script.js` 和 `args.json` 写入运行目录。
4. 写入 `run.json`，状态为 `running`。
5. 返回运行编号。结果以报告输入返回。

### 阶段

1. 分配 `call_index`。
2. 写入阶段记录，状态为 `queued`，带稳定提交编号。
3. 创建阶段会话。
4. 写入 `running`，带会话编号和输入事件编号。
5. 写入阶段终态。
6. 把结果或错误返回脚本。

### 报告

终端写入同时保存结果、运行终态和 `report.state=pending`。运行所有者在后台定时重试，启动时
也扫描一次。状态查询不触发投递。只有 `completed` 和 `failed` 运行报告。

## 7. 接口

`workflow` 工具有 `list`、`start`、`submit`、`status` 和 `control`。

`control` 有 `pause`、`resume` 和 `stop`。

管理方法：

```text
workflow.list
workflow.save
workflow.enable
workflow.start
workflow.submit
workflow.status
workflow.control
```

`submit` 是普通高风险工具动作。需要询问的权限预设会询问；完全访问模式直接允许。

状态返回运行摘要、分页阶段和当前事件序号。运行档案是权威状态。会话事件
（`run.changed`、`activity.changed`、`progress.log`、`progress.phase`、`report.changed`）
只供界面显示，不进入模型上下文。界面重连时先读状态快照，再接收高于快照序号的事件。

## 8. 安全

- 脚本不是安全边界，也没有直接宿主能力。
- 阶段会话使用自己的权限策略。
- 项目脚本需要显式启用。
- 阶段不能启动工作流或另一个智能体。
- 运行档案位于产品目录下的私有文件。

## 9. 提示词

常驻工具说明保持简短：路由、显式 opt-in、动作、启动与提交的区别、结果报告和状态/控制。

按需加载 `workflow-authoring` 指南，内容包含脚本元数据、阶段选项、并发、暂停/继续、恢复
和反模式。

## 10. 规则检查

| 规则 | 回答 |
| --- | --- |
| 能力与作用域 | 进程所有者拥有运行；会话部件拥有工具；阶段是会话作用域操作 |
| 事实与事件 | 运行、阶段、报告变化先持久化，再发会话事件；事件只供界面，不进入模型上下文 |
| 输入与上下文 | 脚本参数经运行快照进入；阶段输入经会话输入边界进入 |
| 状态所有权 | `dim-workflow` 拥有运行档案状态；子会话拥有自己的状态 |
| 包依赖 | `dim-workflow` 使用现有插件文件和会话服务；`xtask check` 检查边界 |
| 测试 | 脚本解析、运行时、文件恢复、控制、状态、事件和工具流程都需要测试 |
| 设计顺序 | 编码前先读本文和实现契约 |
| 结算 | 已接受阶段工作结算后才进入运行终态；报告重试不重跑脚本 |
| 发布 | 运行和阶段写入提交后才发事件；读取不修复、不重写记录 |
| 信任 | 插件不被沙箱隔离；脚本执行没有宿主能力，阶段会话携带自己的策略 |

## 11. 提给机制所有者的需求

- **会话**：在所属 Session 连接上以 `workflow.event` 通知暴露工作流运行、阶段、进度和报告
  变化，带每运行序号和重连用状态快照。
- **权限**：把 `submit` 当作普通高风险工具动作，不新增单独审批路径。
- **插件文件**：保留运行快照、阶段、结果和索引所需的原子整文件替换和目录创建。
- **会话**：阶段会话保持非交互，并提供取消和结算事实。
- **服务面**：更新 `workflowRuns` 和生成的 TypeScript 声明。

## 12. 验收

- 脚本可以提交、运行一个或多个阶段并报告结果。
- 暂停的运行通过重放快照继续，已完成阶段复用结果。
- 停止的运行结算，不重跑脚本。
- 运行档案协议的每个崩溃点都有恢复测试。
- 状态和事件显示一致的运行、阶段状态。
- 没有任何代码路径读取 steps、v1/v2 定义或旧 `runs.json`。
