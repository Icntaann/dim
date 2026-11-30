# Tool surface by Session kind

Scope: Session (which tools, guide entries and methods a Session mounts), with changes to the
Collaboration, Goal, Scheduler, EventHub and Questions Session parts.
Issue: [#2389](https://github.com/arcships/dim/issues/2389). The loop and wakeup semantics are
left to [#2388](https://github.com/arcships/dim/issues/2388). Delivery status belongs in the issue.

A Session declares every tool every enabled plugin registers, whatever the Session is for. A
member delegated to survey a crate declares `goal_update`, `schedule`, `loop`, `wakeup`, `events`
and `ask_user`: the three Scheduler tools refuse it at the handler, no client sets a member's goal,
no route answers a member's question, and following external events is not its task. An automation
Session that no one can answer declares `ask_user`, the Scheduler tools and the approval decisions.
This design fixes the tool set once, when the Session is created, from what the Session is: each
plugin decides from the Session's creation configuration whether its tool part mounts. It also
folds `member_approval_allow` and `member_approval_reject` into `agent`, where the rest of the
leader's control of members already lives.

## 1. Use and scope

### 1.1 What a Session declares today

Measured at `main@f3fa806` with `target/debug/dimcode` built at that commit, in a disposable
`--home`, with no MCP server and no search service. A local `openai-chat` endpoint recorded every
model request and answered with a fixed reply. The script drove the daemon over its socket:

1. `session.create {permissionPolicy: {preset: "full-access"}}` for the leader, then
   `session.submit`. The endpoint answered the leader's first request with one `agent` call,
   `{action: "request", profile: {name, description}, prompt, title}`, without `profile.tools`;
   full-access lets that call run without an approval prompt.
2. The member's first request is the one whose last user message carries the delegated prompt.
3. `session.create {interactive: false}`, then `session.submit`, for the non-interactive Session.

Bytes are the serialized OpenAI `tools[]` entry of each tool.

| Session | Tools | Declaration bytes | Guide entries of this design's parts |
| --- | --- | --- | --- |
| Interactive leader | 24 | 33 439 | `dim-goal`, `dim-scheduler`, `dim-event`, `dim-agent-approval` |
| Collaboration member, no `profile.tools` | 22 | 26 827 | `dim-goal`, `dim-scheduler`, `dim-event` |
| Non-interactive leader | 24 | 33 439 | `dim-goal`, `dim-scheduler`, `dim-event`, `dim-agent-approval` |

| Tool | Leader bytes | Member bytes | Today in a member | Today in a non-interactive leader |
| --- | --- | --- | --- | --- |
| `agent` | 8 983 | 3 077 | member actions only | leader actions |
| `schedule` | 1 942 | 1 942 | refused (`schedule is available only in interactive leader Sessions.`) | refused |
| `loop` | 1 461 | 1 461 | refused | refused |
| `wakeup` | 652 | 652 | refused | refused |
| `events` | 1 362 | 1 362 | declared and usable | declared and usable |
| `goal_update` | 347 | 347 | declared; no product client sets a member's goal (§3.2) | declared and usable |
| `ask_user` | 1 456 | 1 456 | declared; no route answers it (§3.4) | declared; answers "No one is available to answer questions in this session." |
| `member_approval_allow` | 392 | — | not registered | declared; every forwarded ask is denied first (§4) |
| `member_approval_reject` | 314 | — | not registered | declared; as above |

The other 15 tools (`read`, `write`, `edit`, `glob`, `grep`, `exec`, `exec_stop`, `branch`,
`image_understand`, `plugin`, `recall`, `settings`, `skill`, `wait`, `web_fetch`) are outside this
design.

### 1.2 Callers and intended behavior

| Caller | Wants | After this design |
| --- | --- | --- |
| User in a client Session | Every capability the product offers | Unchanged set, minus the two approval names, which become `agent` actions |
| Leader delegating a survey, review or analysis | A member that sees the tools for the work | No Goal, Scheduler, EventHub or Questions tool, and no `dim-goal` guide entry |
| Scheduler and Workflow launches (`sessions.launch`) | An unattended run | No `ask_user`, no Scheduler tool, no approval decision; keeps Goal and EventHub |
| `session.create {interactive: false}` | Same as a launch | Same as a launch |
| Fork of a Session | Same prefix as the source | Unchanged: the fork copies the configuration, so it mounts the same parts |

### 1.3 What this design owns and does not own

It owns the rule that decides a Session's tool parts from its creation configuration, the
per-part decisions in §3, and the `agent` approval actions in §4.

It does not own the mount list contract ([session access A.3](contracts/session-access.md#a3-sessionconfig-fields)),
ToolRegistry's declaration order and adoption ([tool contributions](../architecture/rust-agent/tool-contributions.md)),
the part registry ([ADR 006 D3](../adr/006-plugin-contract.md#d3-a-plugin-is-one-row-each-instance-mounts-the-parts-registered-for-it)),
Permission's policy type ([Permission](../architecture/rust-agent/plugins/Permission.md#policy-contract)),
the protocol handshake, tool modes ([agent tool modes](agent-tool-modes.md)) or the loop and
wakeup semantics (#2388). Those owners' documents change only through the requirements in §7.

No part this design touches becomes or stops being a Capability. GoalBranch is a Capability and
stays mounted on every branch (§3.2); every Session part listed here registers tools, guide
entries or methods and folds no branch facts.

### 1.4 Not in scope

- **Runtime exposure.** Declaring a tool when a goal is set, a member appears or an image arrives
  changes the tool set mid-Session, so the next request misses the prompt cache and the model sees
  a tool appear. The tool set changes only through a configuration the user changes on purpose
  (tool mode, model), which already invalidates the prefix.
- **`exec_stop`, `glob`/`grep`, `image_understand`.** Measured but not changed; #2389 keeps them
  for an evaluation.
- **`wakeup` and `loop` semantics.** Left to #2388. This design only stops declaring the Scheduler
  tools where their handlers refuse.

## 2. The rule

**A Session's tool surface is a function of its creation configuration.** A plugin's Session part
generator may read two `SessionConfig` fields that are fixed at creation, and returns no part for
a Session its feature does not serve:

| Field | Set by | Default | Meaning used here |
| --- | --- | --- | --- |
| `collaboration_role` | Collaboration sets `member` when it creates a member | `leader` (every client, exec, launch and fork Session) | `member`: the Session works for a leader agent |
| `interactive` | `session.create {interactive: false}`, `sessions.launch` | `true`; a stored record without it reads `true` | `false`: no counterpart answers its questions or approvals |

The mount list `tools` keeps its own contract and is not a generator input: it narrows what the
Session declares among the parts that mounted (§3.6).

A generator that returns no part mounts nothing for that Session: no tool, no guide entry, no
`sessionMethods` namespace and no service. The part registry already supports this (`Generator`
returns `Option`, [parts.rs](../../crates/dim-agent-runtime/src/parts.rs)); no product generator
uses it yet.

**A guide entry follows the marker, not the tool.** A guide entry explains a marker the model can
receive. Where a process part can write a plugin's marker into a Session that does not mount the
plugin's tool part, the plugin keeps the guide entry in a separate, unconditional guide part
(§3.1, §3.3). Only a plugin whose markers are written solely by its own tool part's calls moves
the guide with the tool part.

Why the generator and not a central table:

- The plugin that owns the feature knows whether its feature serves a member or an unattended
  run. A table in ToolRegistry or assembly would name every feature's tools, which
  [ADR 002 D2](../adr/002-plugin-scope.md#d2-no-wiring-modules) and [design rules §3](../architecture/rust-agent/principles.md)
  forbid.
- The methods go with the tool. A mount list or exclusion list removes only the declaration,
  leaving, for example, a callable `session.goal.set` in a Session that can never finish a goal.

Why it keeps the prompt cache:

- Both fields are fixed at creation and stored with the Session record, so restoring a Session
  created under this rule mounts the same parts.
- A fork copies the stored configuration byte for byte ([session access A.3](contracts/session-access.md#a3-sessionconfig-fields)),
  so the fork mounts the same parts and keeps the source's prefix. A member cannot be forked
  ([agents.rs](../../crates/dim-app-server/src/agents.rs) refuses it).
- A plugin enabled or disabled while Sessions are open mounts or unmounts its parts as it does
  today ([session access §9.4](contracts/session-access.md#94-optional-parts-per-enabled-plugin)).

**One-time change at upgrade.** A member or non-interactive Session created before this change
restores with fewer tools than it last declared. Its next request carries a different tool list,
so that one request misses the prompt cache, and the model no longer sees tools that its history
may show it calling. The removed tools could not complete their work in those Sessions (§1.1),
so no recorded call is left without a meaning; the persisted work they created is handled in
§3.1 and §3.3.

### 2.1 Change to an existing contract

[Session access §9.4](contracts/session-access.md#94-optional-parts-per-enabled-plugin) states
that no generator chooses its part by `SessionConfig` fields such as `interactive`; it was decided
in [#30](https://github.com/arcships/dim/issues/30) so that a fork keeps the tool set and prompt
prefix. [Overview constraint 15](overview.md) states that assembly does not depend on
`interactive` and that `ask_user` stays declared in non-interactive Sessions.

This design asks for a new permission; it is not covered by what #30 allowed. #30 lets plugins
read `interactive` to change behaviour (Questions' refusal, SessionTitle), not to choose their
parts. What still holds from #30:

1. Assembly carries no business switch. Assembly and ToolRegistry read nothing new; each plugin's
   own generator decides for its own part.
2. A fork keeps the tool set and prompt prefix. The fork copies both fields the generators read.

The new permission and the contract text it changes are R1 (§7). They need maintainer
confirmation before implementation.

## 3. Per-part decisions

| Part (plugin) | Mounts when | Removed where it does not mount | Stays everywhere |
| --- | --- | --- | --- |
| `GoalSession` (Goal) | `collaboration_role == leader` | `goal_update`, `dim-goal` guide entry, `session.goal.*` | `GoalBranch` |
| `SchedulerSession` (Scheduler) | `interactive && collaboration_role == leader` | `schedule`, `loop`, `wakeup`; `session.wakeup.create`, `session.loop.start` | new `SchedulerGuide` part: the `dim-scheduler` entry; `session.wakeup.list` / `cancel`, `session.loop.list` / `stop` |
| `EventHubSession` (EventHub) | `collaboration_role == leader` | `events` | new `EventHubGuide` part: the `dim-event` / `dim-event-guide` entry |
| `Questions` (Questions) | `interactive && collaboration_role == leader` | `ask_user`, `session.question.*` | — |
| `agent` approval actions (Collaboration) | `interactive && collaboration_role == leader` | the `approve` and `reject` actions (§4), `dim-agent-approval` entry | — |

Resulting surfaces, computed from the §1.1 measurement by removing the measured entries:

| Session | Tools | Declaration bytes | Change |
| --- | --- | --- | --- |
| Interactive leader | 22 | ≈ 33 440 | two approval tools become two `agent` actions; §4.4 |
| Member, no `profile.tools` | 16 | 19 607 | −7 220, −27 % |
| Non-interactive leader | 18 | 27 222 | −6 217, −19 % |

Member: 26 827 − 4 055 (Scheduler) − 1 362 (`events`) − 347 (`goal_update`) − 1 456 (`ask_user`).
Non-interactive leader: 33 439 − 4 055 − 1 456 − 706 (two approval tools); it keeps `goal_update`
and `events` (§3.2, §3.3). The guide text a member loses is the `dim-goal` entry; the
`dim-scheduler` and `dim-event` entries stay (§2).

### 3.1 Scheduler

Its tool handlers already refuse exactly these Sessions (`!interactive || member`,
[session.rs](../../crates/dim-agent-scheduler/src/session.rs)); the declarations are cost with no
use.

**The guide stays.** A `launch` job's Session is non-interactive and receives
`<dim-scheduler kind="scheduled-run" ...>` from the process part
([engine.rs](../../crates/dim-agent-scheduler/src/engine.rs) `marker`), and a wakeup or loop
created before the upgrade can still deliver its marker into a member or non-interactive Session.
Today the only registrar of the `dim-scheduler` entry is `SchedulerSession`. Scheduler splits it:
a new `SchedulerGuide` Session part, registered without a condition, registers the entry and the
list and stop methods below; `SchedulerSession` keeps the tools and the create methods.

**Existing work stays manageable.** Removing the tools in a Session must not remove control of
work already persisted for it. Scheduler keeps, in every Session, the methods that read and end
existing records:

| Method | In every Session | Only where `SchedulerSession` mounts |
| --- | --- | --- |
| `session.wakeup.list`, `session.wakeup.cancel` | yes | — |
| `session.loop.list`, `session.loop.stop` | yes | — |
| `session.wakeup.create`, `session.loop.start` | — | yes |

The `wakeups` and `loops` process data faces (`list`, `cancel`, `stop`) are unchanged and remain
the owner operations those methods call ([Scheduler §12.6](plugins/Scheduler.md#126-interfaces)).
Jobs are unaffected: `schedule.*` are management methods and keep working on every job, whatever
its target.

Upgrade case. A loop started in a member before the upgrade keeps firing after the restore: the
timer pass is the process part's and writes inputs, not tool calls. After the restore,
`session.loop.list {sessionId}` on the member returns it, and `session.loop.stop {sessionId,
loopId}` stops it; the next pass writes nothing for it. A wakeup is cancelled the same way through
`session.wakeup.cancel`. A loop's seven-day expiry still applies, but it is a bound, not the way
such a record is stopped.

Affected callers: none known for the create methods. The CLI's `/loop` runs in client Sessions,
which are interactive leaders, and Scheduler's job delivery writes through
`timelineContext.input`. A create call on a member or non-interactive Session answers
`unknown_method` instead of today's refusal.

### 3.2 Goal

Goal's design does not mention roles, and `session.goal.*` has no role check
([session.rs](../../crates/dim-goal/src/session.rs)). No product client sets a member's goal: the
CLI and Web show a member conversation read-only ([member conversations](member-conversation.md)),
and the leader cannot reach the member's Goal through `agent`. Not mounting `GoalSession` in a
member removes a tool and a namespace no product caller reaches.

- Clients already gate on the method table: the CLI checks `session.methods` for
  `session.goal.set` ([goal.rs](../../crates/dim-cli/src/goal.rs) `available`), and Web reads the
  goal only when `session.goal.get` is listed ([chat.ts](../../web/src/stores/chat.ts)). A Session
  without the namespace shows no goal instead of failing.
- `GoalBranch` stays mounted on every branch: it folds `goal/*` facts and owns the goal's state and
  tasks. A member branch with no goal stays idle.
- A goal that an external client set on a member before the upgrade: its `goal/*` facts stay in
  history and `GoalBranch` folds them as today, so an active goal keeps continuing and can still
  finish through the turn budget, interruption or the member's close. Without `GoalSession` the
  model has no `goal_update` and no client can `pause` or `clear` it. Goal's reload rule already
  pauses an active goal in memory when a new instance loads it, and only a new `set` or `resume`
  starts it again ([Goal state](plugins/Goal-state-read.md), items 3 and 4), so a member restored
  after the upgrade does not continue it, and nothing can resume it there. R2 asks Goal to state
  this.
- A non-interactive leader keeps Goal: Workflow or a future launch may set a goal on an unattended
  run, and the evaluator judge needs no answering counterpart.

### 3.3 EventHub

A member is delegated a bounded task; following external events is a standing choice of the
user's own Session ([EventHub](plugins/EventHub.md): "Subscribe only when the user asks you to
follow events"). A non-interactive leader keeps the tool: a launched Session may wait for a CI
event within its run.

**The guide stays.** A client can subscribe any Session through `eventhub.subscribe`, a member
included, and the process part then writes `<dim-event-guide>` and `<dim-event>` into it
([subscribe.rs](../../crates/dim-event-hub/src/subscribe.rs)). The generic entry, including its
sentence that event content does not bind, is registered today only by `EventHubSession`
([session.rs](../../crates/dim-event-hub/src/session.rs)). EventHub splits it: a new `EventHubGuide`
Session part, registered without a condition, registers the entry; `EventHubSession` keeps the
`events` tool.

**Removing a member's subscription.** EventHub removes a subscription only through `unsubscribe`, a
`gone` delivery and deletion of the target Session ([EventHub §2.2](plugins/EventHub.md));
Collaboration's `close` keeps the member restorable ([Collaboration](plugins/Collaboration.md)), so
a closed member's subscriptions stay. Without the tool a member cannot unsubscribe itself. The path
is the management method `eventhub.unsubscribe {subscriptionId}` after `eventhub.subscriptions`,
which a client can call for any Session; deleting the member also removes its subscriptions. This
design adds no close-time removal; a subscription created before the upgrade by the member's own
`events` call is ended the same way.

### 3.4 Questions

A question is a pending `step/tool-call` that only `session.question.respond` answers. No product
route answers a member's question: Collaboration forwards `approval/request`, not questions, the
CLI never turns a member's question into a leader control ([CLI commands](cli-commands.md)), and the
member detail exposes no question action ([member conversations](member-conversation.md)). A member
that calls `ask_user` waits until it is interrupted or closed. In a non-interactive Session the
call returns a fixed refusal ([Questions §3.3](plugins/Questions.md#33-non-interactive-sessions)).
Questions therefore mounts only in interactive leaders.

- `session.question.*` becomes `unknown_method` in a member or non-interactive Session. The
  attention read ([attention.rs](../../crates/dim-app-server/src/agents/attention.rs)) already
  treats a missing Questions service as zero pending questions.
- `dimcode exec` creates an interactive Session ([CLI commands](cli-commands.md#execution-and-jsonl-output))
  and keeps `ask_user`.
- A question pending in a member when it is upgraded and restored: Questions' waiters live in the
  Session part's own table and end when the part unloads ([Questions](plugins/Questions.md)), so a
  restore already drops them and nothing changes.
- If a member-question route is added later, Questions widens its condition to members in the same
  change.

### 3.5 Collaboration approval actions

The `approve` and `reject` actions of §4 are offered only to interactive leaders. A
non-interactive leader already takes the "leader cannot decide" path for every forwarded ask
([subagent tool approval §6](subagent-tool-approval.md#6-cancellation-races-and-recovery)):
Collaboration denies the member's ask and messages the member before any leader approval input
exists. The two actions could never be called there. The `dim-agent-approval` entry is registered
only where the actions are offered.

### 3.6 Profile and member mount lists

A part that does not mount cannot be named back by a mount list: a member `profile.tools` that
lists `schedule` gets no `schedule`, and ToolRegistry reports the missing name once as it does for
any unregistered name ([tool contributions §6](../architecture/rust-agent/tool-contributions.md)).
`profile.tools` keeps narrowing within what the Session kind offers, and Collaboration's "an omitted
list mounts the full tool set" now means the full set a member Session offers (R3).

## 4. Member approval as `agent` actions

### 4.1 Decision

`member_approval_allow` and `member_approval_reject` become two leader actions of `agent`:

```json
{"action": "approve", "approvalId": "ap-3"}
{"action": "reject", "approvalId": "ap-3"}
```

Each takes exactly `approvalId`. The rest of the decision contract ([subagent tool approval §5](subagent-tool-approval.md#5-decision-tools-and-detail-query))
is unchanged: the handler resolves the immutable descriptor from its own branch state, answers
through the member branch's Approval, returns `not_pending` for a stale id, and the result carries
the route id and outcome in `content`.

Why one tool:

- The two names exist only to give the decisions different risks. A handler's per-call risk
  already does that ([tool_executor.rs](../../crates/dim-agent-capabilities/src/tool_executor.rs)
  reads `handler.risk(&call)` before the definition's risk), as `events` and `plugin` do.
- Approval is part of leading members; `agent` is where the leader requests, messages, cancels and
  reads them.

### 4.2 Risk and Permission

`AgentTool` gains a per-call risk:

| Action | Risk | read-only | workspace-write | full-access |
| --- | --- | --- | --- | --- |
| `reject` | `session` | allow | allow | allow |
| `approve` | unclassified (as `member_approval_allow` today) | deny | ask | allow |
| every other action | unchanged | unchanged | unchanged | unchanged |

Per-action risk keeps the preset defaults. It does not keep exceptions stored in a policy.
`allowedTools` and `disallowedTools` match tool names ([Permission policy](../architecture/rust-agent/plugins/Permission.md#policy-contract)),
and merging the two names into `agent` changes what an existing policy means in two ways: a deny of
`member_approval_allow` would lose its target, and an allow of `agent` would start to cover
approval. The transition is fail-closed:

| Existing policy | Meaning today | After |
| --- | --- | --- |
| `disallowedTools` contains `member_approval_allow` | never approve, still reject | `approve` is denied. `reject` and the other `agent` actions are unaffected |
| `disallowedTools` contains `member_approval_reject` | never reject | `reject` is denied |
| `allowedTools` contains `member_approval_allow` | approve without asking | `approve` runs without asking |
| `allowedTools` contains `agent` | every `agent` action without asking, none of which was approval | `approve` is **not** covered: it is asked under workspace-write unless `member_approval_allow` is also allowed |
| `disallowedTools` contains `agent` | no delegation | every `agent` action is denied, `reject` and `approve` included |
| no entry for any of these | — | the preset decides, as in the table above |

So the two old names keep their meaning as the policy names of the two actions: Permission
decides `approve` under the name `member_approval_allow` and `reject` under `member_approval_reject`.
A policy written before the change keeps exactly its effect; a policy that names only `agent`
cannot grant approval. This needs one generic capability from Permission: a handler-supplied policy
name that replaces the tool name in the `allowedTools` and `disallowedTools` lookup (R5). Without
it, the approval move does not ship; the decisions stay as the two tools and only the per-kind
mounting of §3.5 applies.

### 4.3 Clients and compatibility

Clients recognise a leader's member-approval request by the call's tool name today:

| Client | Where |
| --- | --- |
| CLI | [session.rs](../../crates/dim-cli/src/session.rs), [session_host.rs](../../crates/dim-cli/src/session_host.rs), [prompts.rs](../../crates/dim-cli/src/ui/prompts.rs) |
| ACP gateway | [interaction.rs](../../crates/dim-acp/src/interaction.rs), [gateway.rs](../../crates/dim-acp/src/gateway.rs) |
| Web | [ApprovalPrompt.vue](../../web/src/features/chat/ApprovalPrompt.vue), [chat.ts](../../web/src/stores/chat.ts), [tool-summary.ts](../../web/packages/chat-ui/src/timeline/tool-summary.ts) |
| App Server | `approvalDetail` binds the leader request to `member_approval_allow` ([approvals.rs](../../crates/dim-app-server/src/collaboration/approvals.rs)); `approval_tools` checks both names in the mount list ([collaboration.rs](../../crates/dim-app-server/src/collaboration.rs)) |

After the change each recognises `call.name == "agent" && call.input.action == "approve"`, and
`dim-agent-types` replaces the two name constants with the action names.

**The compatibility window.** An older client receives an Approval request for `agent` and shows
it as an ordinary tool approval: it does not fetch `session.collaboration.approval.get`, so the
user could allow a member action without reviewing it. The [release notes](../release/README.md#member-approval-client-compatibility)
already name this risk for protocol-v3 clients.

The daemon cannot learn a client's features today: `hello` carries only `protocolVersion`,
`clientKind` and `clientName` ([protocol.rs](../../crates/dim-app-server/src/protocol.rs) `Hello`),
and `features` flows from daemon to client. The gate therefore uses the protocol version, which the
daemon knows per connection:

- The change raises `PROTOCOL_VERSION` from 4 to 5 ([protocol.rs](../../crates/dim-app-server/src/protocol.rs)),
  and every client that renders `agent approve` speaks 5.
- Collaboration creates the leader's `agent approve` Approval request only while the leader Session
  has at least one attached connection and every attached connection speaks protocol 5 or later.
  Otherwise it takes the existing "leader cannot decide" path: it denies the member's ask and
  messages the member with the cause.
- A connection below 5 that attaches while an `agent approve` request is pending cancels that
  request through Approval's existing cancellation, and the member's ask is denied with the same
  message. A pending request is never shown to a client that cannot review it.
- With no attached connection the request is not created, as today's headless `exec` denies.

This needs the App Server to expose, per Session, the protocol versions of its attached
connections and an attach notice that carries one (R6). The new cause is added to subagent tool
approval §6 (R3).

**Mount lists.** A stored `tools` list that names `member_approval_allow` and
`member_approval_reject` mounts the approval route today. After the change `agent` decides it; the
old names in a stored list are reported as unregistered once. `approvalTools` changes meaning
(§6, ADR 002 D5 row; R3).

**Hooks.** A hook matcher naming either old name stops matching; a matcher on `agent` sees approval
calls too. No alias is added ([Hooks G.2](plugins/Hooks.md#g2-tool-names) lists migration aliases
for Claude/Codex names only).

**Persisted history.** Stored `step/tool-call` events with the old names stay as written and keep
rendering as their tool name; replay grants nothing ([subagent tool approval §6](subagent-tool-approval.md#6-cancellation-races-and-recovery):
"old executions and route ids confer no authority").

**Evaluation fixture.** `xtask` scenario evaluation lists the product tools
([scenario_eval.rs](../../xtask/src/scenario_eval.rs)); its `tools-product` preflight fails until
the two names leave the list.

### 4.4 Declaration size

The leader's `agent` declaration is the largest entry (8 983 B). The two actions add their
descriptions and one shared `approvalId` property; removing the two tools saves 706 B of schema
and framing. The net is expected near zero bytes with two fewer names; the implementation
re-measures it.

## 5. Verification

| What | How |
| --- | --- |
| Member surface | Collaboration flow test: an `agent request` without `profile.tools` creates a member whose first request declares none of `goal_update`, `schedule`, `loop`, `wakeup`, `events`, `ask_user`; its input guide has no `dim-goal` entry and keeps `dim-scheduler` and `dim-event` |
| Launch surface | Flow test: a `sessions.launch` Session declares `goal_update` and `events` and none of `ask_user`, the Scheduler tools or the approval actions; `session.question.pending` answers `unknown_method` |
| Scheduled launch guide | Flow test: a `launch` job's Session receives `<dim-scheduler kind="scheduled-run">` and its first request carries the `dim-scheduler` entry |
| Subscribed member guide | Flow test: `eventhub.subscribe` on a member, then a publish; the member's request carries `<dim-event>` and the generic `dim-event` entry |
| Persisted work across upgrade | Flow test with a store that already holds a loop and a wakeup targeting a member and a non-interactive Session, written by the previous build: after restore, `session.loop.list` and `session.wakeup.list` return them, `session.loop.stop` and `session.wakeup.cancel` end them, and the next timer pass writes nothing |
| Member subscription removal | Flow test: a member subscription created before the upgrade is listed by `eventhub.subscriptions` and removed by `eventhub.unsubscribe` |
| Interactive leader | Existing tool-set fixtures, updated only for the approval move |
| Restore and fork | A restored member and a forked leader declare the same set as before the restore or fork |
| Plugin toggle | Disabling and re-enabling Scheduler while a leader is open removes and restores its tools, as today |
| Approval actions | Member-approval flow tests rewritten for `agent approve`/`reject`: risk per preset (§4.2), `not_pending`, the detail query binding |
| Policy transition | One case per row of the §4.2 policy table, including a stored policy that allows `agent` and must still be asked for `approve` |
| Mixed clients | A leader with a protocol-4 and a protocol-5 connection: a forwarded ask is denied with the message; a protocol-4 connection attaching while a request is pending cancels it |
| Clients | CLI, Web and ACP approval tests for the new call shape |
| Size | Re-run the §1.1 capture and record the per-kind table in the PR |
| Evaluation | Scenario evaluation on delegation tasks: the leader still delegates and approves, members finish without reaching for removed tools. Results go in the issue |

Material uncertainties:

- Whether an external client calls `session.wakeup.create`, `session.loop.start`, `session.goal.*`
  or `session.question.*` on a member or non-interactive Session. None in this repository does.
- Whether a member should keep `events` for a long-running delegated watch. The design removes the
  tool; a client can still subscribe the member through the management methods.

## 6. Rule check

| Rule | Answer |
| --- | --- |
| Principles §1 (bounded parts, Capabilities) | Two new Session parts, `SchedulerGuide` and `EventHubGuide`, each registering only its plugin's guide entry (and, for Scheduler, the list and stop methods); neither is a Capability. GoalBranch stays the only Capability involved and is unchanged |
| §4.1 commands and results | Unchanged: approval still answers through the member branch's Approval |
| §4.2 handover | Unchanged |
| §4.3 before callbacks | None added |
| §4.4 core has no business meaning | Assembly and ToolRegistry gain nothing; each plugin decides for itself. Permission's policy-name capability (R5) carries no business meaning |
| §4.5 batches | No new facts |
| §4.6 context | Fewer declarations; guide entries stay wherever their markers can arrive; no new context path |
| §4.7 public interaction only | Generators read their own Session's creation configuration, a value Agents hands every part |
| §4.8 infrastructure | Part registry semantics unchanged (`Option` generators exist). Session access, Permission and the protocol change only through R1, R5 and R6, each closing within its owner |
| §4.9 Timeline | No new events |
| §7.2 owners | Each part's owner decides its own mounting; Collaboration owns the approval actions and their risk; Permission owns the policy lookup; Scheduler keeps its list and stop operations on its own faces |
| ADR 002 D1 | Parts stay in their scopes |
| ADR 002 D2 | No wiring module or central exclusion table |
| ADR 002 D3 | Core parts do not depend on the changed plugins; a missing part affects only its feature |
| ADR 002 D4 | No new configuration; `interactive` and `collaborationRole` remain Session creation data |
| ADR 002 D5 | `agent`'s new actions are data. `collaborationSession.approvalDestination` keeps its shape, but `approvalTools` changes meaning from "both decision tools are mounted" to "`agent` is mounted and offers the approval actions" (R3) |

## 7. Requirements raised to mechanism owners

None of R1 to R6 is confirmed. Each needs its owner's acceptance before the part of the design
that depends on it is implemented; the measurement in §1.1 does not depend on any of them.

**R1. Session access and overview: generators may read creation-time Session kind.**

| Item | Content |
| --- | --- |
| Blocked by | [Session access §9.4](contracts/session-access.md#94-optional-parts-per-enabled-plugin): no generator chooses its part by `SessionConfig` fields such as `interactive` (#30). Session access A.3 and Appendix C item 2, [overview](overview.md) constraint 15 and the Questions catalog row: `ask_user` stays declared in non-interactive Sessions |
| Existing mechanisms considered | Mount list (`tools`): removes declarations only, leaving methods, and would need a central per-kind list (ADR 002 D2). Handler refusal: today's state, costs the declaration. `excluded_tools`: same as the mount list |
| Generic capability | None new: permission for a generator to read `collaborationRole` and `interactive`, both fixed at creation and copied by a fork. §9.4's sentence becomes "a generator may read the creation-time fields `collaborationRole` and `interactive`; it reads no field a Session can change after creation". A.3, Appendix C item 2, constraint 15 and the Questions row state that a non-interactive Session declares no `ask_user` |
| Effect on sequence, batch, interrupt, reload | None: mounting is decided when the Session opens and on plugin enable or disable, as today. A Session created before the change restores with fewer tools once (§2) |
| Owner and issue | Session access and overview owners; #2389 |

**R2. Goal: no Goal tool part in a member Session.**

| Item | Content |
| --- | --- |
| Blocked by | Goal's document defines `GoalSession` for every Session and is silent on roles |
| Existing mechanisms considered | Keeping `GoalSession` and refusing in the handler: the declaration and namespace remain for no caller |
| Generic capability | None: Goal's document gains "`GoalSession` mounts only in leader Sessions; a member has no `goal_update` or `session.goal.*`; `GoalBranch` mounts on every branch", and states what a goal set before the change does (§3.2) |
| Effect on sequence, batch, interrupt, reload | None beyond §3.2 |
| Owner and issue | Goal; #2389 |

**R3. Collaboration and subagent tool approval.**

| Item | Content |
| --- | --- |
| Blocked by | Collaboration: an omitted `profile.tools` declares the full set. Subagent tool approval §3.1: `approvalTools` means both decision tools are mounted; §5: the two decision tools, and "role controls declarations; `interactive` does not alter assembly"; §6: the causes of "leader cannot decide" |
| Existing mechanisms considered | None; these are Collaboration's own contracts |
| Generic capability | None. The full set reads "the full set a member Session offers"; §3.1's `approvalTools` reads "`agent` is mounted and offers the approval actions"; §5 replaces the two tools with the `agent` actions of §4, offered to interactive leaders; §6 adds the protocol-version cause of §4.3 |
| Effect on sequence, batch, interrupt, reload | None |
| Owner and issue | Collaboration; #2389 |

**R4. Scheduler, EventHub and Questions documents.**

| Item | Content |
| --- | --- |
| Blocked by | Scheduler §5 and §1.3: `schedule`, `wakeup` and `loop` stay declared in launched Sessions and refuse. EventHub: `EventHubSession` registers the tool and the generic entry together. Questions §3.3: `ask_user` stays declared and refuses |
| Existing mechanisms considered | None; these are the plugins' own contracts |
| Generic capability | None. Each document states its mount condition from §3; Scheduler and EventHub add their guide parts, and Scheduler states which `session.wakeup.*` and `session.loop.*` methods every Session keeps |
| Effect on sequence, batch, interrupt, reload | None |
| Owner and issue | Scheduler, EventHub, Questions; #2389 |

**R5. Permission: a policy name supplied by the tool handler.**

| Item | Content |
| --- | --- |
| Blocked by | [Permission policy](../architecture/rust-agent/plugins/Permission.md#policy-contract): `allowedTools` and `disallowedTools` match the call's tool name only, so merging two tools into one changes what stored policies mean (§4.2) |
| Existing mechanisms considered | Per-call risk: keeps preset defaults, not stored exceptions. Rewriting stored policies: changes user data and cannot tell a deliberate `agent` allow from one written before approval joined `agent`. Keeping two tools: works, but forgoes the merge |
| Generic capability | `ToolHandler` may return a policy name for a call; Permission uses it instead of the tool name in the `allowedTools` and `disallowedTools` lookup, and still uses the tool name when the handler returns none. A deny on either the tool name or the policy name denies; an allow on the tool name alone does not cover a call that has a policy name |
| Effect on sequence, batch, interrupt, reload | None: admission reads the call once, as today |
| Owner and issue | Permission; #2389 |

**R6. App Server: protocol versions of a Session's attached connections.**

| Item | Content |
| --- | --- |
| Blocked by | The daemon learns no client feature (`hello` has `protocolVersion`, `clientKind`, `clientName`; [protocol.rs](../../crates/dim-app-server/src/protocol.rs)), and the per-Session presence read exposes only channel and label |
| Existing mechanisms considered | A client feature list in `hello`: a protocol change of its own, and a client can claim a feature it renders wrongly. The protocol version is already negotiated per connection |
| Generic capability | A Session-scoped read of the protocol versions of its attached connections, and a Session notice when a connection attaches carrying its version |
| Effect on sequence, batch, interrupt, reload | None: a read of connection state outside the Timeline |
| Owner and issue | App Server (Rpc, connections); #2389 |

## Appendix A. Rust binding

A plugin keeps registering its tool part with `PartRegistry::register` (or `Feature::when`) and
returns `Ok(None)` for a Session it does not serve; the guide part is registered unconditionally:

```rust
parts.register(ctx, PartScope::Session, "SchedulerGuide", move |mount| {
    Ok(Some(Box::new(SchedulerGuide::new(mount.names)?)))
})?;
parts.register(ctx, PartScope::Session, "SchedulerSession", move |mount| {
    let config = mount.session;
    if !config.interactive || config.collaboration_role == CollaborationRole::Member {
        return Ok(None);
    }
    Ok(Some(Box::new(SchedulerSession::new(mount.names, description.clone())?)))
})?;
```

A part required with `require_feature` or `require_part` is required to be **registered**, not
mounted in every Session: the required mounter waits for the registration
([parts.rs](../../crates/dim-agent-runtime/src/parts.rs) `missing`) and treats a `None` build as
nothing to mount. Questions keeps its required status (`require_feature` in
[lib.rs](../../crates/dim-agent-questions/src/lib.rs)); Goal is an ordinary plugin row and is not
required by the product profile.

`AgentTool` implements the per-call risk, and the policy name of R5 once Permission provides it:

```rust
fn risk(&self, call: &ToolCall) -> Option<&'static str> {
    match call.input.get("action").and_then(Value::as_str) {
        Some("reject") => Some("session"),
        _ => None,
    }
}
```

`approve` and the other actions return `None` and fall back to the definition's risk, which is
unset (unclassified), as `member_approval_allow` is today.
