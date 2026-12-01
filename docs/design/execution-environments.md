# Execution endpoints: a server kernel with multiple execution environments

Scope: process (endpoint) and Session (kernel). Issue: [#2366](https://github.com/arcships/dim/issues/2366). Delivery status belongs in the issue.

Related: [remote plugins](research/remote-plugins.md), [remote sharing](remote-sharing.md), [resource and store services](resource-faces.md), [service faces](service-faces.md), [multiple nodes](overview.md#63-multiple-nodes), [agent environment awareness](agent-environment.md), [model-facing prompts](model-prompts.md), [plugin contract](plugin-contract.md), [How Dim uses rutis](rutis-usage.md), [Session tool contributions](../architecture/rust-agent/tool-contributions.md), [ADR 002](../adr/002-plugin-scope.md), [ADR 003](../adr/003-approval-scope.md), [ADR 014](../adr/014-file-access-facts.md).

Baseline: rutis 0.25.0; [rutis-network](https://github.com/arcships/rutis-network) `link/tcp` and `link/tailscale` v0.2.0, `discovery/mdns` v0.1.2.

## 1. Use and scope

### 1.1 Requirement

The kernel runs on a server and owns the conversation: Session, branch, Timeline, model, approval and context. Execution happens on **endpoints**: the user's computer, cloud VPSes, sandboxes, and any other machine the user authorizes. The agent works across them in one task. Cross-endpoint is the endgame, not an edge case; there is no primary/secondary endpoint.

Terms: the **kernel** is the App Server process that owns Sessions (not a rutis kernel); an **endpoint** is an execution environment; an **endpoint host** is the process that runs it — a Dim, a Rust leaf host, or a thin runtime. The endpoint host is an implementation choice; the endpoint contract is the same.

| # | Requirement |
| --- | --- |
| R1 | The kernel has no workspace of its own; every file and process operation happens on an endpoint. |
| R2 | Endpoints are plural, heterogeneous and first-class: device, server, sandbox; different OS, shell, capabilities, availability and trust. |
| R3 | The agent sees every authorized endpoint, its static capabilities and its current state through the keyed `<dim-state source="endpoints">` input, and names an endpoint for every action. |
| R4 | One task can work across endpoints (read a log on the laptop, build on the VPS, test in the sandbox, report). |
| R5 | Trust, permission and approval are per endpoint. The user's computer is sensitive; a sandbox is disposable. |
| R6 | An offline endpoint fails only its own actions; no silent fallback. |
| R7 | Every action, result and fact is attributable to an endpoint; history is auditable. |
| R8 | The endpoint set is user configuration; the model cannot create, attach or widen an endpoint. |

### 1.2 What this document owns

- The endpoint object: identity, manifest, operations, state, lifecycle and trust.
- How endpoints appear in the model's context: names, manifest, path syntax, tool calls, results, errors, facts, the catalog and its live state.
- How the kernel and an endpoint divide state and decisions.
- Which existing modules belong to the endpoint and which stay in the kernel.
- The multi-endpoint rules and the non-goals.

This document does not own the link transport, the resource service shapes, or the per-owner operations. The connection layer is owned by [remote sharing](remote-sharing.md) and the rutis-network link rows; an execution endpoint is not a sharing row ([remote sharing](remote-sharing.md) excludes it), so this document defines its restricted admission profile. It composes the carrier from the link rows, the resource shapes from [resource faces](resource-faces.md), and the per-owner operations from their documents.

### 1.3 Non-goals

- Instance federation: a Session or branch still has exactly one owner kernel.
- Session, branch, Timeline, approval or context state inside an endpoint.
- Implicit routing or silent fallback between endpoints.
- Model-created or model-widened endpoints.
- Cross-endpoint file tools: `read`/`write`/`edit` target one endpoint; moving bytes is an explicit `transfer`.
- Endpoint-side approval or permission decisions.
- Exporting the kernel's shared service catalog to an endpoint.

```text
kernel (server)                                  endpoints
  Session · branch · Timeline · model · policy
  ToolExecutor · Permission · Approval           ┌─────────────────────────────┐
  Prompt · context · SessionFiles                │ laptop (device, sensitive)  │
        │                                        │   fs · exec · pty · gui     │
        │  execute(endpoint, call) · events      ├─────────────────────────────┤
        │  resolve · output · cancel             │ vps (server, standard)      │
        └────────────── link ───────────────────►│   fs · exec · pty · gpu     │
                                                 ├─────────────────────────────┤
                                                 │ sandbox-1 (sandbox, low)    │
                                                 │   fs · exec                │
                                                 └─────────────────────────────┘
```

## 2. The endpoint object

### 2.1 Identity

| Field | Meaning |
| --- | --- |
| `name` | Model-visible, user-assigned, lower-case, stable, unique per user: `laptop`, `vps`, `sandbox-1`. |
| `id` | Kernel-internal stable identity. Never shown to the model. |
| `generation` | The running instance of the endpoint. A reconnect starts a new generation; task and read ids from an older generation are invalid. |

A rename is a user action with a notice; history keeps the name it recorded. The endpoint set is user configuration (a Settings business source or an equivalent owner-managed document); the model has no operation that creates, attaches or widens an endpoint.

### 2.2 Manifest

The manifest is the endpoint's public description. The Session's authorized catalog is assembled from manifests and live state into one keyed `<dim-state>` input (§3.2); detailed facts are read on demand.

| Field | Example |
| --- | --- |
| `name`, `kind` | `laptop`, `device`; `vps`, `server`; `sandbox-1`, `sandbox` |
| `os`, `arch`, `shell` | macOS 15 / arm64 / zsh; Ubuntu 24.04 / x86_64 / bash |
| `capabilities` | `fs`, `exec`, `pty`, `gui`, `gpu`, `browser`, `ocr` |
| `trust` | `sensitive` (user device), `standard` (server), `disposable` (sandbox) |
| `version` | Endpoint protocol and tool-manifest version |

Runtime state — online or offline, the current generation and any capability that changes — is not part of the manifest. It is delivered through the keyed `<dim-state source="endpoints">` input (§3.7); an on-demand `endpoints` detail read returns the current state under the same authorization scope.

Trust is a property of the endpoint, not a rank in the model's view: a sensitive endpoint asks more before a write; a disposable one is cheaper to use. All endpoints are peers in the agent's plan.

### 2.3 Operations

Every operation is data, addressed by endpoint-scoped ids. No operation carries `sessionId`, `branchId` or any Timeline concept. `info` is an on-demand detail read; it may return the current state, but the automatic view is the keyed `<dim-state source="endpoints">` input (§3.7).

```text
info() -> manifest + host facts
execute(tool, input) -> ToolResult | {taskId}
start(tool, input) -> {taskId}
wait(taskId, timeoutMs) -> {status, exit?}
cancel(taskId)
output(taskId, cursor, limit) -> {bytes, next, eof}
events() -> started / progress / output / ended
resolve(path, cwd) -> {path, facts}
read / write / edit / glob / grep / mentions   (the workspace file family)
transfer?                                      (open question, §8)
ping()
```

- Tool execution returns the same `ToolResult` data the kernel commits today: `content`, `structuredContent`, `isError`, `effects`, `backgroundTask`, `blobRefs`. The endpoint does not decide admission.
- File reads return an optional `binding {revision, encoding, bom, eol}`. Writes and edits accept the expected binding. The revision is endpoint data; whether the read is still in the model's context is the kernel's `FileReads` decision.
- Output is paginated; no unbounded stream. `outputPath` returned to the model is endpoint-qualified.
- Errors are `{code, message}`; stable codes include `endpoint_offline`, `not_authorized`, `tool_not_supported`, `path_not_found`, `task_unknown`, `invalid_request`, `cancelled`.

### 2.4 State

| Owner | State |
| --- | --- |
| Endpoint | Processes, PTYs, persistent shells, files, output files, per-path write locks, search index, task table, revisions, endpoint configuration |
| Kernel | Session, branch, Timeline, facts, step/tool results, approval and permission, context, `FileReads` bindings, Session files, task-to-branch records, wake inputs, Session holds |

Rules:

- The endpoint writes no Timeline event. It emits lifecycle events and returns results; the kernel writes `step/tool-call`, `step/tool-result`, `exec/started`, `exec/ended`, effects and wake inputs.
- The endpoint never sees `sessionId`, `branchId`, `timeline`, `approval` or model context. Its state is keyed by its own ids.
- `FileReads` stays in the kernel: the binding belongs to the model's context, and the "read is still in context" check reads the branch's compaction facts. The endpoint only supplies the revision.
- Output registration (`SessionFiles`), file-access facts, worktree recognition results and permission remain kernel-side. The endpoint returns paths and path facts as data.
- Process, task and shell state are ephemeral; files persist on disk. A disconnect makes the runtime unavailable; running processes end by the endpoint's policy; old task ids are invalid; the kernel settles its facts with the existing recovery semantics.

### 2.5 Lifecycle

- `start` / `attach` / `detach` / `stop`; a reconnect is a new generation.
- Catalog and state changes replace the keyed `<dim-state source="endpoints">` input (§3.2, §3.7).
- An offline endpoint fails only actions that were not dispatched with `endpoint_offline`; it never falls back to another endpoint and never holds the kernel Pending.
- **Unknown result.** A request that was sent but not answered before the generation ended is `unknown`, with the original invocation and endpoint attribution. The kernel does not report cancellation or success and does not resend or redirect it. “Did not run” is used only when dispatch was ruled out.
- A task known to be running on the old generation is reported as not surviving the reconnect; the kernel does not re-execute it.

### 2.6 Trust and authorization

- **The connection boundary is independent of tool approval.** Enrollment, identity binding, revocation and a restricted service allowlist apply before any operation is dispatched. Tool approval is not a substitute for the connection boundary.
- **Enrollment and identity.** The user enrolls an endpoint; an Ed25519 key or client certificate identifies it, and the connection identity is bound to the enrolled record. Unknown or revoked peers are rejected before a business stream starts. Revocation removes current visibility and dispatch access; an in-flight request settles as unknown (§2.5), and history keeps its recorded attribution.
- **Host-trusted and restricted peers.** Only endpoints the user explicitly enrolls as host-trusted (typically the user's own devices and servers) qualify for host-level trust. A less-trusted endpoint (a sandbox, a shared machine) requires a restricted connection with an explicit allowlist in both directions: the kernel may call only the operations in the endpoint manifest, and the endpoint may call only the kernel services explicitly allowed, normally none. A rutis link session must not export the kernel's shared service catalog to an endpoint.
- **Carrier.** The carrier is a rutis-network link row (`link/tcp`, `link/tailscale`, `link/websocket` — the #1290 row, not part of the current sharing baseline; `discovery/mdns` for discovery) with the identity and admission model of [remote sharing](remote-sharing.md) §4.2–§4.3 where it applies. Execution endpoints do not use the sharing rows.
- Approval and permission are kernel-side. The endpoint returns resolved paths and path facts; the kernel applies [ADR 014](../adr/014-file-access-facts.md) and the Session's preset.
- Permissions are per endpoint: a root, grant or rule confirmed for one endpoint does not authorize another.
- The model sees names, static manifest fields and trust; never addresses, tokens or credentials.
- Sandbox configuration is enforced by the endpoint; the requested mode is user policy, not a model choice.

### 2.7 Authorization at dispatch

- An approval binds to the verified endpoint identity and generation, the operation, and the resolved resource scope (paths, roots and the task target) at the moment of dispatch.
- If the endpoint identity or generation, the operation or the resolved scope changes, or permission is revoked while a request waits, the earlier approval is not reused: the call is re-admitted or fails.
- Task and output ids are opaque values and grant no access. Every operation revalidates identity, permission and scope at dispatch; the endpoint rejects a request whose scope differs from the approved one.
- `transfer` requires an authorized source read and an authorized destination write independently. Without both, no data moves.
- The endpoint enforces the approved operation scope as a second check; it never decides admission on its own.

## 3. Context representation

This section is the contract between the endpoint model and the model's context. The agent crosses endpoints accurately because of this representation, not because it remembers.

### 3.1 Names

Short, stable, unique, lower-case: `laptop`, `vps`, `sandbox-1`. Endpoint ids, addresses and credentials never appear. If a name is ambiguous, the user resolves it; the model never invents one.

### 3.2 Instructions in the system prompt, catalog in keyed state

The System prefix is static for the Session ([model-prompts §3](model-prompts.md#3-channels)), so it carries only instructions. The authorized catalog and its live state are one keyed `<dim-state>` input: it is replaced on change and replayed after a compaction.

System (static):

```text
## Endpoints

Paths are written <endpoint>:<absolute-path>, for example vps:/srv/app/src/lib.rs.
Every action names its endpoint. Never infer an endpoint from a previous action.
When the user omits the endpoint, ask; do not guess.
Cross-endpoint data moves only with transfer; state what moved where.
Sensitive endpoints (laptop) need explicit user intent before writes.
The authorized catalog and current state are in <dim-state source="endpoints">.
```

Keyed state (replaced on change, replayed after compaction):

```text
<dim-state source="endpoints">
| name      | kind    | os / shell          | capabilities       | state   | generation | trust      |
|-----------|---------|---------------------|--------------------|---------|------------|------------|
| laptop    | device  | macOS 15 / zsh      | fs, exec, pty, gui | online  | 7          | sensitive  |
| vps       | server  | Ubuntu 24.04 / bash | fs, exec, pty, gpu | online  | 3          | standard   |
| sandbox-1 | sandbox | Linux / bash        | fs, exec           | offline | 1          | disposable |
</dim-state>
```

The keyed state is the current authorized set. The endpoint owner appends it as an `InputBlock::Raw` with `key = Some("endpoints")` on every replacement; the rendered block is `<dim-state source="endpoints">`. The input key selects keyed retention and compaction replay; the `source` attribute is the same-source replacement the shipped `dim-state` entry explains. Both are protocol; the wording is the endpoint owner's.

The table is illustrative; the replacement block also states the current generation, so a reconnect is visible in the same input. Adding, removing, revoking or changing an endpoint replaces the block, so the next model request sees the new set, and a compaction with no change replays the same block. Revocation removes the endpoint from the catalog and from detail and dispatch; history keeps the recorded attribution. The `endpoints` tool is an on-demand detail read under the same authorization scope; it is not the automatic catalog.

### 3.3 Path syntax

`<endpoint>:<absolute-path>`, split on the first colon:

- `vps:/srv/app/src/lib.rs`
- `laptop:C:/Users/me/x.txt` (Windows)
- Inputs may use `~` or a relative path with a cwd; results always render the resolved absolute path.

A bare path is not an endpoint reference. Results never return a bare path; the model's prose uses the same syntax so clients can recognize and link it.

### 3.4 Tool calls

One tool set; the endpoint is a required parameter, not a per-endpoint tool name. The notation is illustrative; the tool owner defines the exact schema:

```text
read     { endpoint: "vps", path: "/srv/app/src/lib.rs", offset: 1, limit: 40 }
exec     { endpoint: "vps", command: "cargo test", cwd: "/srv/app" }
transfer { from: "laptop:/tmp/dim.log", to: "vps:/tmp/dim.log" }
```

- `endpoint` is required. There is no implicit default.
- Cross-endpoint operations take `from`/`to`.
- A capability the endpoint lacks answers `tool_not_supported`; the model re-plans from the catalog.
- The tool list stays stable across endpoints; the endpoint is data.

### 3.5 Tool results

Every result names its endpoint and renders endpoint-qualified paths:

```text
endpoint: vps
path: /srv/app/src/lib.rs
lines: 1-40 of 120
...
```

```text
endpoint: vps
cwd: /srv/app
exit: 1
...
```

```text
moved 1.2 MB: laptop:/tmp/dim.log -> vps:/tmp/dim.log
```

Errors carry the endpoint and its state:

```text
endpoint vps is offline; the command was not sent.
No other endpoint was used.
```

```text
endpoint vps disconnected after the command was sent; the outcome is unknown.
The command was not retried or redirected.
```

“Did not run” is used only when dispatch was ruled out. A request that was sent but not answered is unknown: keep the original invocation and endpoint attribution, do not report cancellation or success, and do not resend or redirect it. A state quoted in an error is the state at the failure; the standing view is the keyed `<dim-state source="endpoints">` input.

```text
write refused: vps:/srv/app/x was not read in this session.
Read it first.
```

`structuredContent` carries the endpoint for persistence and UI; the text content carries it because that is what the model reads.

### 3.6 Facts, history and compaction

- Every file, exec and output fact carries the endpoint: for example `file/written {endpoint, path}`, `exec/started {endpoint, taskId}`, `exec/ended {endpoint, taskId, status}`.
- Read bindings are keyed by `(endpoint, path)`; a read on one endpoint never satisfies a write on another.
- Compaction keeps endpoint names; it does not merge same-named paths from different endpoints.
- History keeps the endpoint after it goes offline; a task that did not survive the connection is recorded as such, not re-attributed.

### 3.7 Catalog and state changes

An endpoint coming online or going offline — or being added, removed, revoked or reconnected — replaces the keyed `<dim-state source="endpoints">` input (§3.2). It is not a separate unkeyed snapshot: the catalog and its live state have one source, and a compaction with no change replays it.

The `endpoints` tool detail and its change notifications use the same authorization scope. A reconnect states the new generation; old task ids are reported invalid. Revocation removes the endpoint from the catalog and from dispatch; history keeps the recorded attribution.

### 3.8 Guidance rules

1. Every action names an endpoint.
2. Paths in output are `<endpoint>:<absolute-path>`.
3. Never infer an endpoint from a previous action; never switch silently.
4. Cross-endpoint data moves only through `transfer`; say what moved where.
5. The authorized catalog and current state are in `<dim-state source="endpoints">`; it is replayed after a compaction. Read it before acting; if the endpoint is offline, re-plan and tell the user.
6. Do not treat one endpoint's file contents as another's.
7. A write to a sensitive endpoint needs explicit user intent.
8. Keep the endpoint in results and in the reply to the user.
9. A call whose outcome is unknown is not retried or redirected automatically; tell the user and let them decide.

### 3.9 What not to do

- Do not generate per-endpoint tool names (`read_laptop`); the tool set and schemas would drift.
- Do not route implicitly in the kernel; a hidden endpoint cannot be attributed by the model.
- Do not omit the endpoint from a result.
- Do not use internal ids or addresses as the model-visible name.
- Do not put connection details, tokens or credentials in the prompt.

## 4. Division of modules

The rule: state that follows the machine belongs to the endpoint; state that follows the Session, the decision or the context belongs to the kernel. Directly held OS objects stay on the endpoint.

| Existing module | Belongs to | Reason |
| --- | --- | --- |
| `host_platform` | Endpoint | Processes, PTYs, shells, output, sandbox |
| `workspace_tools::files` (workspace file operations) | Endpoint | Files, roots, per-path locks, revisions |
| `workspace_tools::exec`, `background` execution state | Endpoint | Command tasks, output files, task table |
| `shell_session` (PTY, queue, occupancy) | Endpoint | Persistent shell state |
| `mentions` (workspace index) | Endpoint | Index over endpoint files |
| `dim-ocr` local component | Endpoint | Local binary/model resource |
| Language runtimes / `RuntimeManager` | Endpoint | Runtime processes and downloads |
| Host facts: toolchains, exec root, shell edition | Endpoint | Machine facts |
| Session, branch, Timeline, Dispatcher, assembly | Kernel | Instance and order |
| Loop, `ToolExecutor`, `ToolBinding` | Kernel | Turns, batches, tool snapshot |
| Permission, Approval | Kernel | Decisions and asks |
| InputQueue, Prompt, ContextPreparation, Compaction, Usage | Kernel | Input and context |
| Questions, Wait, Goal, Recall, BranchTool, Collaboration, Scheduler, SessionTitle | Kernel | Session behavior |
| `SessionFiles`, `FileStorage` (kernel-owned storage) | Kernel | Attachments, plugin files, session rows |
| Settings, Provider/Auth, RPC, Transport, RemoteGateway, clients | Kernel or client plane | Configuration, model, entry |
| `file_reads` | Kernel | Binding is judged with compaction/context; endpoint supplies revision |
| Hooks | Kernel (then uses endpoint exec) | Configuration and decision; command execution is an endpoint operation |
| Skills | Kernel (reads through endpoint fs) | Instructions and catalog; files are endpoint data |
| CodeMode | Kernel | Tool orchestration |
| Web | Kernel/provider | Network tool, not machine-bound |

Borderline, not decided here:

- **MCP**: tool source and connections. Not machine-bound by nature; can stay in the kernel or move to an endpoint later. Its configuration and secrets stay with the kernel.
- **ExternalAgent**: the agent process is an endpoint resource; the collaboration protocol is kernel-side.
- **Workflow runtime**: the runtime is an endpoint resource; the workflow semantics are kernel-side.
- **Modality and image understanding**: model/provider side, not an endpoint.

The current `WorkspaceTools` part mixes execution, client methods (`session.exec.*`, `workspace.files.search`), output registration, branch state and process resources. The kernel keeps the entry methods and their registrations; the endpoint provides their data. Under this design the part splits into:

- a kernel-side adapter: tool declarations, risk, write resolution, tool execution forwarding, entry methods, output registration and facts;
- an endpoint-side runtime: tool implementations, execution state, processes, files, shells, locks and the index.

The adapter is the tool owner's binding, not a separate wiring plugin ([ADR 002 D2](../adr/002-plugin-scope.md#d2-no-wiring-modules)).

## 5. Multi-endpoint rules

| Rule | Content |
| --- | --- |
| Visibility | Every authorized endpoint is in the catalog; none is primary. |
| Targeting | Every action names an endpoint; no implicit default. |
| Qualification | Paths, read bindings, outputs and facts carry the endpoint. |
| Permission | Per endpoint; no cross-endpoint authority; sensitive and disposable endpoints differ in policy. |
| Authorization at dispatch | Approval binds to the verified endpoint, operation and resolved scope; a change or revocation invalidates it; ids grant no access. |
| Transfer | Source read and destination write are authorized independently; without both, no data moves. |
| Movement | Cross-endpoint bytes move only through an explicit, visible `transfer`. |
| Disconnect | A sent but unanswered request is unknown; no cancellation, success, retry or redirect. |
| State | The authorized catalog and current state are one keyed `<dim-state source="endpoints">` input, replaced on change and replayed after compaction. |
| Revocation | Removes current visibility and dispatch access; history keeps the recorded attribution. |
| Failure | An offline endpoint fails only its actions; the agent re-plans; no fallback. |
| Audit | Every action is attributable to an endpoint in history. |
| Configuration | The endpoint set is user-owned; the model cannot create or widen it. |
| Client | Approvals, results, the task list and file links show the endpoint. |

## 6. Relationship to existing design

- [#1288](https://github.com/arcships/dim/issues/1288) and [remote plugins](research/remote-plugins.md) own the mechanism: a rutis session over a channel, the leaf/runtime role, and what can cross. This document is the endpoint model above that mechanism; it does not define a second protocol.
- [Remote sharing](remote-sharing.md) and the rutis-network link rows own the connection layer: the released `link/tcp` and `link/tailscale` v0.2.0 and `discovery/mdns` v0.1.2, plus `link/websocket` as the [#1290](https://github.com/arcships/dim/issues/1290) row, with enrollment, identity verification and admission. An execution endpoint is not a sharing row; this document defines its restricted admission profile and service allowlist. Baseline: rutis 0.25.0.
- [#1290](https://github.com/arcships/dim/issues/1290) is the WebSocket link; it is one link row, not a second boundary protocol. [#1293](https://github.com/arcships/dim/issues/1293) and [#1294](https://github.com/arcships/dim/issues/1294) are the Rust/Node/Python runtime hosts.
- [#1295](https://github.com/arcships/dim/issues/1295) (`hostPlatform`), [#1297](https://github.com/arcships/dim/issues/1297) (`fsHost`) and [#1296](https://github.com/arcships/dim/issues/1296) (resource leaf) own the operations this endpoint exposes. Their documents are authoritative for the shapes; this document only says which side owns them.
- [Model-facing prompts](model-prompts.md) owns the channel contract: the System prefix is static for the Session, and a keyed `<dim-state>` is replaced on change and replayed after a compaction. The catalog uses the keyed form; the instructions use the System form.
- [Multiple nodes](overview.md#63-multiple-nodes) currently describes one `SessionConfig.resourceNode` per Session. This document proposes an endpoint set and per-action targeting instead. If accepted, that section needs the corresponding change; it is not edited here.
- [RemoteGateway](plugins/RemoteGateway.md) is the client plane (phones, Web) and never the endpoint plane. The two planes stay separate.
- [#1204](https://github.com/arcships/dim/issues/1204) (closed, NOT_PLANNED) was the earlier single-environment version of this requirement. This document is the multi-endpoint version.

## 7. Verification

Observable flows; tests follow once the direction is agreed.

1. **Cross-endpoint task**: read `laptop:/var/log/app.log`, `transfer` to `vps:/tmp/app.log`, build on `vps`, transfer the artifact to `sandbox-1`, test there, report. Every step names its endpoint; every result carries it.
2. **Offline endpoint**: a call to an offline endpoint returns `endpoint_offline`; no other endpoint is used; the rest of the task continues.
3. **Unauthorized endpoint**: it is absent from the catalog; a call naming it is refused; the model cannot add it.
4. **Read before write across endpoints**: a write to `vps:/srv/app/x` without a read of that endpoint and path is refused; a read of `laptop:/srv/app/x` does not count.
5. **Approval**: the approval shows the endpoint; a rule confirmed for one endpoint does not authorize another.
6. **Connection admission**: an enrolled endpoint connects; an unknown or revoked peer is rejected before any business stream; a less-trusted endpoint receives only the allowed operations; revocation closes current access.
7. **Dispatch authorization**: an approval for `vps:/srv/app/x` is not reused after the resolved scope changes; a permission revoked while the request waits invalidates it; a task or output id grants no access; `transfer` without both the source read and the destination write approval moves no data.
8. **Unknown result**: when the link drops after a request is sent, the result is unknown with the original invocation and endpoint; it is not reported as cancelled, successful or not run, and is not retried or redirected.
9. **Reconnect**: a new generation invalidates old task ids; a running task is reported as not surviving; facts are settled, not re-executed.
10. **History and compaction**: endpoint names survive compaction; offline endpoints remain attributed.
11. **Client**: approvals, results, the task list and file links show the endpoint; qualified paths are recognized.
12. **Catalog change and compaction**: adding or revoking an endpoint updates the keyed `<dim-state source="endpoints">` input (Raw key `endpoints`) for the next model request in the same Session, with its matching `dim-state` guide entry; the revoked endpoint loses detail and dispatch while history keeps its attribution; a compaction with no change replays the same catalog.

Material uncertainties: transfer semantics (§8), endpoint enrollment and the restricted allowlist, unknown-result settlement, and how endpoint output files are opened by clients.

## 8. Open questions

1. Endpoint enrollment: one-time code, administrator enrollment, or both? Which peers qualify as host-trusted by default (user device, server, sandbox)? How does one kernel serve several users, and who owns an endpoint?
2. Is the kernel's own machine an implicit endpoint, or just another endpoint? (A migration can register it as the default endpoint.)
3. `transfer`: kernel-mediated store-and-forward, or endpoint-to-endpoint? What are resume, checksum and overwrite semantics? Source read and destination write approvals are required (§2.7), but how they are presented is open.
4. How do clients show and open endpoint output files: stream through the kernel, fetch from the endpoint, or store a reference in Session files?
5. Is the manifest capability list static, or discovered and refreshed? A change is delivered through the keyed `<dim-state source="endpoints">` input; the exact capability granularity is open.
6. What is the first slice: exec only, or exec and fs together?
7. Does a Session ever need a default endpoint for user convenience, and if so, is it only a UI focus rather than an implicit tool target?
8. When one endpoint serves several Sessions: the per-path write lock and the search index are shared by machine; the task table and persistent shell may need an opaque run key. Decide the partition and whether the endpoint keeps one lock domain per machine/workspace or per Session.
9. Revocation while a request is in flight: the result is unknown (§2.5); who settles the task record, and how is the user told?
10. Restricted connection: the default service allowlist for a less-trusted endpoint, and how the user widens it.

## 9. Rule check

Rules: [design rules](../architecture/rust-agent/principles.md) §1 and §4, the §7.2 owner checks, [ADR 002](../adr/002-plugin-scope.md) D1–D5.

| Rule | How this document complies |
| --- | --- |
| §4.1 Command events for state owned by others | Endpoint actions are tool calls; the owning branch writes `step/tool-call`, `step/tool-result`, `exec/*`, effects and wake inputs. The endpoint writes no Timeline event. |
| §4.2 No withdrawal after handover | Not applicable: this design adds no input withdrawal. |
| §4.3 Intervene before a write only through before callbacks | Not applicable: the endpoint adds no before callback; admission is the existing Permission/Approval path. |
| §4.4 Core mechanisms carry no business meaning | Endpoint identity, manifest and operations are generic execution data; no business semantics are added to the runtime or transport. |
| §4.5 Read the whole batch before deciding | Not applicable: the endpoint decides nothing from Timeline events. |
| §4.6 Model context only from handed-over events | Endpoint results enter as tool results; the catalog and current state enter as the keyed `<dim-state source="endpoints">` input; the on-demand detail is a tool result; no other path. |
| §4.7 Plugins interact only through public events and services | The kernel-side adapter uses the endpoint service; no wiring module; the endpoint depends on no kernel service. |
| §4.8 Generic requirements to mechanism owners | §10. |
| §4.9 Only facts later decisions use enter the Timeline | Facts carry the endpoint because later decisions and history need it; the catalog and state changes use the keyed input, not a new event. |
| §1 Capability and App Server boundary | The endpoint is a process/resource plugin, not a Capability; it adds no model-visible capability beyond the tools the kernel declares. |
| §7.1 Design three questions | Resources: processes, files, PTYs, outputs, locks, index. Lifecycle: connection generation, start/attach/detach/stop, offline settlement. Operations: `execute`, `start/wait/cancel/output`, `resolve`, the file family and events. |
| §7.2 Owner checks | The endpoint owns its machine-bound state; the kernel owns Session/Timeline/approval/context; the link owner admits the connection; the endpoint owner keeps the enrollment record. No state has two owners. |
| ADR 002 D1 Scope follows the owner | Endpoint state is per endpoint; kernel state is per Session/branch; the endpoint set is user configuration. |
| ADR 002 D2 No wiring modules | The kernel adapter is the tool owner's binding; no separate wiring plugin. |
| ADR 002 D3 Dependencies follow scope | Session/branch parts depend on the endpoint by name; the endpoint depends on no Session/branch service; the restricted connection exports no kernel service catalog; no reverse edge. |
| ADR 002 D4 Structural and business configuration | Whether the endpoint feature is installed is structural (PluginManager); which endpoints exist, their names, addresses and trust are business configuration; enrollment records, keys and revocations are security material owned by the endpoint owner. |
| ADR 002 D5 Language-neutral contracts | The endpoint protocol is data; a Rust binding, if added, is an appendix and owns no second logic. |

## 10. Requirements raised to mechanism owners

Format: [design rules §4 rule 8](../architecture/rust-agent/principles.md).

| Item | Content | Owner | Issue |
| --- | --- | --- | --- |
| Link row and runtime | A rutis-network link row (`link/tcp`, `link/websocket`, `link/tailscale`, `discovery/mdns`) and a runtime host for the endpoint; reconnect and generation. #1290 is the WebSocket row. | rutis-network / runtime | [#1290](https://github.com/arcships/dim/issues/1290), [#1293](https://github.com/arcships/dim/issues/1293), [#1294](https://github.com/arcships/dim/issues/1294) |
| Endpoint enrollment and connection admission | Identity bound to an enrolled endpoint; unknown and revoked peers rejected; restricted connection with an explicit service allowlist in both directions; revocation closes current access | remote sharing / rutis-network / App Server | new sub-issue |
| Per-call provider resolution | A process service resolved per endpoint on each call, without gating the consumer | runtime/assembly | [#861](https://github.com/arcships/dim/issues/861) (closed; confirm the shape holds for several endpoints) |
| Endpoint registration and management | Endpoint records, status, names; a Settings source and management methods | App Server / Settings | new sub-issue |
| Tool target and attribution | `endpoint` in tool calls, tool results, errors and facts; the tool owner's schema and fact producers | ToolRegistry / tool contributions / Timeline fact producers | new sub-issue |
| Dispatch-time authorization | Approval bound to the verified endpoint, operation and resolved scope; invalidation on change or revocation; ids grant no access; transfer dual approval | Permission / Approval / ToolExecutor | new sub-issue |
| Unknown-result settlement | A sent but unanswered request records an unknown result with its original invocation and endpoint; no automatic retry or redirect | ToolExecutor / Timeline | new sub-issue |
| Endpoint catalog state | One keyed state input: a Raw block with `key = Some("endpoints")`, rendered `<dim-state source="endpoints">`, carrying the authorized catalog plus live state; replaced on add/remove/revoke/change and replayed after compaction; detail and notifications share the authorization scope | endpoint owner (writes); Prompt (existing `dim-state` entry) | new sub-issue |
| Output and Session files | Endpoint-qualified output paths; how a client opens them; Session-file references | SessionFiles | new sub-issue |
| Permission and approval | Endpoint in approval data and permission rules; per-endpoint roots and grants | Permission / Approval | new sub-issue |
| Overview update | Replace the single `resourceNode` with the endpoint set/per-action target | [overview §6.3](overview.md#63-multiple-nodes) | this issue |
