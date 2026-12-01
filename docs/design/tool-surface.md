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
plugin decides from the Session's creation configuration whether its tool part mounts, and keeps
its guide entries and the controls of work it already persisted wherever they still apply. It
also folds `member_approval_allow` and `member_approval_reject` into `agent`, where the rest of
the leader's control of members already lives.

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
| Leader delegating a survey, review or analysis | A member that sees the tools for the work | No Goal, Scheduler, EventHub or Questions tool; every guide entry whose marker can reach it stays |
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
receive. Where another part of the plugin (a process part or a branch part) can write the marker
into a Session that does not mount the tool part, the plugin keeps the guide entry, and any
method that manages what it wrote, in an unconditional part. Goal, Scheduler and EventHub each
have such a part (§3.1 to §3.3). A marker moves with the tool part only when every writer of
the marker can reach only Sessions that mount the tool part. `dim-agent-approval` is such a
marker: Collaboration's forwarding writes it, not a tool call, but only into a leader branch that
offers the approval actions (§3.5).

**A `sessionMethods` namespace has one registrar.** `SessionMethods` fails a second registration
of a namespace ([methods.rs](../../crates/dim-agent-capabilities/src/methods.rs) `register`), so a
namespace cannot be split between a conditional and an unconditional part. Where a namespace
mixes methods every Session keeps with methods only some Sessions offer, the unconditional part
registers the whole namespace and the conditional methods answer with an error in Sessions that
do not offer them (§3.1).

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
may show it calling. The Scheduler tools and `ask_user` could not complete their work in those
Sessions (§1.1). `events` and `goal_update` could: a member could subscribe itself, and could
report a goal that an external client had set on it. The persisted work of the removed tools and
methods is settled in §3.1 (wakeups and loops), §3.2 (goals) and §3.3 (subscriptions).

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
| `GoalSession` (Goal) | `collaboration_role == leader` | `goal_update`, `session.goal.*` | `GoalBranch`; new `GoalGuide` part: the `dim-goal` entry |
| `SchedulerTools` (Scheduler) | `interactive && collaboration_role == leader` | `schedule`, `loop`, `wakeup` | `SchedulerSession`: the `dim-scheduler` entry and both `session.wakeup` / `session.loop` namespaces, whose create methods answer `scheduler_unavailable` where the tools do not mount |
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
and `events` (§3.2, §3.3). The `dim-goal`, `dim-scheduler` and `dim-event` entries stay in every
Session (§2). Only interactive leaders keep `dim-agent-approval` (§3.5).

### 3.1 Scheduler

Its tool handlers already refuse exactly these Sessions (`!interactive || member`,
[session.rs](../../crates/dim-agent-scheduler/src/session.rs)); the declarations are cost with no
use.

**One part keeps the guide and the methods.** A `launch` job's Session is non-interactive and
receives `<dim-scheduler kind="scheduled-run" ...>` from the process part
([engine.rs](../../crates/dim-agent-scheduler/src/engine.rs) `marker`), and a wakeup or loop
created before the upgrade can still deliver its marker into a member or non-interactive Session.
Today `SchedulerSession` registers the `dim-scheduler` entry, the three tools and both method
namespaces in every Session. After the change:

- `SchedulerSession` stays unconditional. It keeps the `dim-scheduler` entry and registers both
  namespaces whole, because a namespace has one registrar (§2).
- A new `SchedulerTools` part mounts only in interactive leaders and registers the three tools.

**Existing work stays manageable.** Removing the tools in a Session must not remove control of
work already persisted for it:

| Method | Interactive leader | Member or non-interactive Session |
| --- | --- | --- |
| `session.wakeup.list`, `session.wakeup.cancel` | works | works |
| `session.loop.list`, `session.loop.stop` | works | works |
| `session.wakeup.create`, `session.loop.start` | works | `scheduler_unavailable`: "Scheduling is available only in interactive leader Sessions." |

The `wakeups` and `loops` process data faces are unchanged and remain the owner operations these
methods call ([Scheduler §12.6](plugins/Scheduler.md#126-interfaces)). Jobs are unaffected:
`schedule.*` are management methods and keep working on every job, whatever its target.

**This removes a working capability.** Today the create methods have no Session-kind check: only
the tool handlers refuse ([session.rs](../../crates/dim-agent-scheduler/src/session.rs)). A client
can create a wakeup or start a loop in a member or non-interactive Session, which is how the
records in the upgrade case below can exist. After the change those two calls answer
`scheduler_unavailable` there. No client in this repository makes them: the CLI and Web `/loop`
run in client Sessions, which are interactive leaders, and Scheduler's job delivery writes
through `timelineContext.input`. Scheduler §12.6, which says the methods refuse such Sessions,
is corrected to match (R4).

**Upgrade case.** For a record that targets a member or non-interactive Session and was created
before the upgrade:

| Record | After the restore | How it ends |
| --- | --- | --- |
| Fixed-cadence loop | Keeps firing: the timer pass is the process part's, and each round arms the next window itself | `session.loop.stop`; the next pass writes nothing for it |
| Self-paced loop | Delivers the round already armed, then waits: only the `loop` tool's `next` arms another round, and that tool is not mounted | `session.loop.stop` |
| Wakeup | Fires once at its instant | `session.wakeup.cancel` before then |

A loop's seven-day expiry still applies, but it is a bound, not the way such a record is stopped.

**The retained guide entry must be true without the tool.** The `dim-scheduler` entry ends "the
loop continues only through the model's `loop` action=next"
([session.rs](../../crates/dim-agent-scheduler/src/session.rs) `ENTRY`). In a Session without the
`loop` tool that sentence names a tool the model does not have. The entry gains one sentence and
the guide part registers the matching text for the Session it serves:

- interactive leader: unchanged;
- otherwise: "…and the loop continues only through the model's `loop` action=next, which this
  Session does not offer, so a self-paced loop here delivers no further round."

The text is a protocol change of Scheduler's model-facing texts ([Scheduler §5.1](plugins/Scheduler.md#51-model-facing-texts));
it ships with the flow test that asserts it (R4).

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
  tasks. On a member branch with no goal it writes no marker: it clears an inherited goal only
  when the branch's history has one ([branch.rs](../../crates/dim-goal/src/branch.rs)
  `decide_start`), and a member's history starts with its own Session.
- **The guide stays.** `GoalBranch` writes `<dim-goal>` state, continuation and clear blocks
  ([branch.rs](../../crates/dim-goal/src/branch.rs); marker text in [text.rs](../../crates/dim-goal/src/text.rs)),
  and the only registrar of the `dim-goal` entry is `GoalSession`. Goal adds a `GoalGuide` Session
  part, registered without a condition, that registers the entry; `GoalSession` keeps the tool and
  `session.goal.*`. The entry names `goal_update` as the source of `op="completed"` and
  `op="blocked"` blocks. Those blocks still describe history correctly in a member, so the text is
  unchanged.
- **A goal set on a member before the upgrade** (only an external client can have set it). The
  upgrade restarts the daemon, so the member is restored by a new Goal instance. Goal's reload rule
  applies: the new instance reads the last state, and an `active` goal becomes `paused` in memory
  with reason `interrupted_reload`; only a new `set` or `resume` starts it again
  ([Goal state](plugins/Goal-state-read.md), items 3 and 4). A member has no `session.goal.*`, so
  nothing can resume it. The goal ends paused. Its remaining work is not done, and its history and
  last state stay readable. This is a deliberate capability removal, stated by R2.
- A non-interactive leader keeps Goal: Workflow or a future launch may set a goal on an unattended
  run, and the evaluator judge needs no answering counterpart.

### 3.3 EventHub

A member is delegated a bounded task; following external events is a standing choice of the
user's own Session ([EventHub](plugins/EventHub.md): "Subscribe only when the user asks you to
follow events"). A non-interactive leader keeps the tool: a launched Session may wait for a CI
event within its run.

**The guide stays.** A client can subscribe any Session through `eventhub.subscribe`, a member
included. The process part then writes `<dim-event-guide>` when the subscription is created
([subscribe.rs](../../crates/dim-event-hub/src/subscribe.rs)) and `<dim-event>` with each delivery
([publish.rs](../../crates/dim-event-hub/src/publish.rs)). The generic entry, including its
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
- `dimcode exec` creates an interactive Session and keeps `ask_user`: the CLI sends no
  `interactive` field, the default is `true`, and exec answers a question itself by stopping the
  turn and exiting 3 ([CLI commands](cli-commands.md#execution-and-jsonl-output),
  [Questions](plugins/Questions.md)). Overview constraint 15 says otherwise, and R1 corrects it.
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
exists. The two actions could never be called there.

The `dim-agent-approval` entry is registered only where the actions are offered: Collaboration
writes that marker only into a leader branch it forwards an ask to, which is exactly where the
actions exist. Its text today ends "Decide with member_approval_allow or member_approval_reject
using that approvalId" ([approvals.rs](../../crates/dim-app-server/src/collaboration/approvals.rs)).
With the move it reads "Decide with the agent tool, action approve or reject, using that
approvalId", and every other sentence is unchanged. The text change is part of R3, and the
member-approval flow test asserts it (§5).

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

Permission uses `member_approval_allow` as the policy name for `approve` and
`member_approval_reject` for `reject`. Existing allows and denies under those names still apply to
the corresponding actions. An `agent` allow cannot grant approval, and an `agent` deny now also
blocks both approval actions. R5 defines the lookup and deny precedence. The approval move depends
on R5 and the R6 admission boundary (§4.3). Until Permission supports R5 and the App Server and
Collaboration owners accept the R6 boundary, the two decision tools stay and only the per-kind
mounting in §3.5 ships.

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

**The risk the gate removes.** A client that does not know the new call shape would show an
`agent approve` request as an ordinary tool approval and would not fetch
`session.collaboration.approval.get`, so the user could allow a member action without reviewing
it. The [release notes](../release/README.md#member-approval-client-compatibility) already name
this risk for protocol-v3 clients. The gate keeps such a request away from any client that cannot
review it.

**A per-attachment capability, not a protocol bump.** The daemon learns nothing about a client's
features today: `hello` carries only `protocolVersion`, `clientKind` and `clientName`
([protocol.rs](../../crates/dim-app-server/src/protocol.rs) `Hello`), and `features` flows from
daemon to client. Raising `PROTOCOL_VERSION` is not an option: the Web handshake, native file
upload and the Web asset check admit only the exact current version
([transport.rs](../../crates/dim-app-server/src/transport.rs), [web_entry.rs](../../crates/dim-app-server/src/web_entry.rs)),
so a bump would refuse v4 Web clients and v4 uploads in every Session. The gate instead follows
the pattern `session.attach.expectedConfig` already uses: the daemon advertises a feature, and a
client that has it sends an optional parameter.

- The daemon lists `session.attach.memberApproval` in `hello.features`. `session.attach` accepts
  an optional `memberApproval: true`. A client sends it only when the feature is listed, because
  `session.attach` rejects unknown fields on older daemons. A client sends it only if it renders
  `agent approve` with the detail query.
- The attachment transition takes effect when the App Server admits the attachment and records
  its capability, before replay and independently of notice handling. The App Server orders this
  transition against creation, replay, live delivery and response admission for the leader's
  `agent approve` Approval requests. Creation requires the leader Session to be `capable` at
  that boundary. If an incompatible attach takes effect first, a racing ask takes the "leader
  cannot decide" path: Collaboration denies the member's ask and messages the member with the
  cause.
- An attachment without `memberApproval` never receives a replayed or live request of this class.
  The App Server rejects responses from that attachment at admission, including direct
  `approval.respond` calls. A response that settled before the transition stays settled. If an
  incompatible attach takes effect while a request is pending, the App Server closes client
  response admission for that request until Collaboration's deny settles it. A client response
  still in flight at the transition cannot settle the request. Ordinary approvals use their
  existing creation, delivery and response paths.
- Collaboration answers a request pending at the incompatible transition with a deny through the
  leader branch's own Approval `respond`. It also denies the member's ask and messages the member.
  The App Server gate applies before Collaboration processes the notice. The leader's
  `agent approve` call returns the deny as its tool result, so the leader turn continues.
- With no attachment, the request is not created. **This is a change.** Today a pending leader
  request with no attached client waits, and a client that attaches later can answer it
  ([subagent tool approval §6](subagent-tool-approval.md#6-cancellation-races-and-recovery),
  "Leader detaches"). Under the gate, a member ask that arrives while the leader has no attachment
  is denied at once. A request created while an attachment existed keeps waiting after that client
  detaches, as today, and the next attachment is checked as above. The new cause is added to
  subagent tool approval §6 (R3).

Nothing else changes for older clients: they keep their protocol version, their handshake, their
uploads and every method they use today. The only difference they see is that a member's ask is
denied with an explanation instead of reaching them.

This needs the App Server to record the attachment parameter per attachment, to expose a
Session's attachment state as one of three values, and to send a Session notice on every attach
and detach (R6). The three values are:

| State | Meaning | Collaboration on a new ask | Collaboration on a pending request |
| --- | --- | --- | --- |
| `none` | no attachment | deny the ask | keep it pending |
| `capable` | at least one attachment, and every attachment declared `memberApproval` | create the request | keep it pending |
| `incapable` | at least one attachment did not declare it | deny the ask | deny it (above) |

Two flags are not enough: `none` and `incapable` both mean "do not create", but only `incapable`
ends a pending request. For example, the last capable client detaches (`none`, the request
waits), then a client without the capability attaches (`incapable`). Collaboration must see that
second transition, so the notice is sent on every attach and detach, whatever the previous state.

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
| Member surface | Collaboration flow test: an `agent request` without `profile.tools` creates a member whose first request declares none of `goal_update`, `schedule`, `loop`, `wakeup`, `events`, `ask_user`; its input guide keeps the `dim-goal`, `dim-scheduler` and `dim-event` entries, and its `dim-scheduler` entry carries the sentence for a Session without the `loop` tool (§3.1) |
| Launch surface | Flow test: a `sessions.launch` Session declares `goal_update` and `events` and none of `ask_user`, the Scheduler tools or the approval actions; `session.question.pending` answers `unknown_method` |
| Scheduled launch guide | Flow test: a `launch` job's Session receives `<dim-scheduler kind="scheduled-run">` and its first request carries the `dim-scheduler` entry |
| Subscribed member guide | Flow test: `eventhub.subscribe` on a member, then a publish; the member's request carries `<dim-event>` and the generic `dim-event` entry |
| Persisted work across upgrade | Flow test with a store written by the previous build that holds a fixed-cadence loop, a self-paced loop and a wakeup, each targeting a member and a non-interactive Session: after restore, `session.loop.list` and `session.wakeup.list` return them; the self-paced loop delivers its armed round and then waits; `session.loop.stop` and `session.wakeup.cancel` end them, and the next timer pass writes nothing |
| Scheduler create methods | `session.wakeup.create` and `session.loop.start` answer `scheduler_unavailable` in a member and a non-interactive Session, and work in an interactive leader, with both namespaces registered once |
| Pre-upgrade member goal | Flow test with a store whose member holds an `active` goal: after restore the goal reads `paused` with `interrupted_reload`, no continuation is written, and the member declares no `goal_update` |
| Member subscription removal | Flow test: a member subscription created before the upgrade is listed by `eventhub.subscriptions` and removed by `eventhub.unsubscribe` |
| Interactive leader | Existing tool-set fixtures, updated only for the approval move |
| Restore and fork | A member created under this rule, restored, and a forked leader declare the same set as before the restore or fork |
| Plugin toggle | Disabling and re-enabling Scheduler while a leader is open removes and restores its tools, as today |
| Approval actions | Member-approval flow tests rewritten for `agent approve`/`reject`: risk per preset (§4.2), `not_pending`, the detail query binding, and the `dim-agent-approval` entry's new last sentence (§3.5) |
| Policy transition | One case per row of the §4.2 policy table, including a stored policy that allows `agent` and must still be asked for `approve` |
| Mixed clients | Pause Collaboration's notice processing. Attach a client without `memberApproval` while a leader request is pending and race a new ask against the attach. The incompatible client receives neither replay nor live delivery and its direct `approval.respond` for the pending request is rejected. Cover both creation orderings: an ask admitted before the transition is subject to the pending-request deny, and one admitted after it creates no request. A response settled before the transition stays settled, and a response from the capable client still in flight at the transition cannot settle a request awaiting the deny. Check ordinary approvals still replay, deliver live and accept responses through the same attachment. Resume notice processing and verify the member gets the deny with its explanation, the leader's call returns the deny and the leader turn continues |
| Detach and reattach | With no attachment, an ask is denied. A request created while attached keeps waiting after the last capable client detaches. If a client without `memberApproval` then attaches, the same admission gate and pending-request deny apply |
| Older clients outside approval | A protocol-4 Web client and a protocol-4 CLI keep their handshake, a native file upload and `session.attach` without `memberApproval`, in a Session that never forwards an ask |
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
| Principles §1 (bounded parts, Capabilities) | Three new Session parts: `GoalGuide` and `EventHubGuide`, each registering only its plugin's guide entry, and `SchedulerTools`, registering only Scheduler's three tools. None is a Capability. GoalBranch stays the only Capability involved and is unchanged |
| §4.1 commands and results | Unchanged: approval still answers through the member branch's Approval |
| §4.2 handover | Unchanged |
| §4.3 before callbacks | None added |
| §4.4 core has no business meaning | Assembly and ToolRegistry gain nothing; each plugin decides for itself. Permission's policy-name capability (R5) carries no business meaning |
| §4.5 batches | No new facts |
| §4.6 context | Fewer declarations; guide entries stay wherever their markers can arrive; no new context path |
| §4.7 public interaction only | Generators read their own Session's creation configuration, a value Agents hands every part |
| §4.8 infrastructure | Part registry and `SessionMethods` semantics unchanged (`Option` generators exist; each namespace keeps one registrar). Session access, Permission and the App Server's attachment record change only through R1, R5 and R6, each closing within its owner; the protocol version is unchanged |
| §4.9 Timeline | No new events |
| §7.2 owners | Each part's owner decides its own mounting. Collaboration owns the approval actions, their risk and the deny path. Permission owns the policy lookup. The App Server owns the attachment record and admission gate. Scheduler keeps its list, stop and cancel operations on its own faces |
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
| Generic capability | None new: permission for a generator to read `collaborationRole` and `interactive`, both fixed at creation and copied by a fork. §9.4's sentence becomes "a generator may read the creation-time fields `collaborationRole` and `interactive`; it reads no field a Session can change after creation". A.3, Appendix C item 2, constraint 15 and the Questions row state that a non-interactive Session declares no `ask_user`. Constraint 15's "Exec and automation create non-interactive Sessions" is corrected at the same time: only `session.create {interactive: false}` and `sessions.launch` create non-interactive Sessions, and `dimcode exec` attaches to an interactive Session as its interaction client, as [Questions](plugins/Questions.md) and the [CLI](cli-commands.md#execution-and-jsonl-output) already say. Without that correction the amended constraint would remove `ask_user` from exec, against §3.4 |
| Effect on sequence, batch, interrupt, reload | None: mounting is decided when the Session opens and on plugin enable or disable, as today. A Session created before the change restores with fewer tools once (§2) |
| Owner and issue | Session access and overview owners; #2389 |

**R2. Goal: no Goal tool part in a member Session.**

| Item | Content |
| --- | --- |
| Blocked by | Goal's document defines `GoalSession` for every Session and is silent on roles |
| Existing mechanisms considered | Keeping `GoalSession` and refusing in the handler: the declaration and namespace remain for no caller |
| Generic capability | None: Goal's document gains "`GoalSession` mounts only in leader Sessions; a member has no `goal_update` or `session.goal.*`; `GoalBranch` and the new `GoalGuide` part, which registers the `dim-goal` entry, mount everywhere", and states that a goal set on a member before the change restores paused and cannot be resumed (§3.2) |
| Effect on sequence, batch, interrupt, reload | None beyond §3.2 |
| Owner and issue | Goal; #2389 |

**R3. Collaboration and subagent tool approval.**

| Item | Content |
| --- | --- |
| Blocked by | Collaboration: an omitted `profile.tools` declares the full set. Subagent tool approval §3.1: `approvalTools` means both decision tools are mounted; §4: the guide tells the leader to choose one of the decision tools, and "`interactive` never selects assembly or the prompt prefix"; §5: the two decision tools, and "role controls declarations; `interactive` does not alter assembly"; §6: the causes of "leader cannot decide", and a pending request with no attached client waits. The `dim-agent-approval` entry text names the two tools |
| Existing mechanisms considered | None; these are Collaboration's own contracts |
| Generic capability | None. The full set reads "the full set a member Session offers". §3.1's `approvalTools` reads "`agent` is mounted and offers the approval actions". §4 and the entry text name the `agent` actions, and §4 and §5 state that the actions and the entry are offered only to interactive leaders. §5 replaces the two tools with the `agent` actions of §4. §6 adds the attachment-capability cause of §4.3, the denial of an ask that arrives with no attachment, and the deny answer Collaboration gives a pending leader request when the state becomes `incapable` |
| Effect on sequence, batch, interrupt, reload | None |
| Owner and issue | Collaboration; #2389 |

**R4. Scheduler, EventHub and Questions documents.**

| Item | Content |
| --- | --- |
| Blocked by | Scheduler §5 and §1.3: `schedule`, `wakeup` and `loop` stay declared in launched Sessions and refuse. Scheduler §5.2: the `dim-scheduler` entry text. Scheduler §12.6: the `session.loop.*` methods refuse non-interactive and member Sessions, which the code does not do. EventHub: `EventHubSession` registers the tool and the generic entry together. Questions §3.3: `ask_user` stays declared and refuses |
| Existing mechanisms considered | None; these are the plugins' own contracts |
| Generic capability | None. Each document states its mount condition from §3. Scheduler moves its tools to `SchedulerTools`, keeps the entry and both namespaces in `SchedulerSession`, gives `session.wakeup.create` and `session.loop.start` the `scheduler_unavailable` error outside interactive leaders, corrects §12.6, and adds the entry sentence for a Session without the `loop` tool (§3.1). EventHub adds `EventHubGuide` |
| Effect on sequence, batch, interrupt, reload | None |
| Owner and issue | Scheduler, EventHub, Questions; #2389 |

**R5. Permission: a policy name supplied by the tool handler.**

| Item | Content |
| --- | --- |
| Blocked by | [Permission policy](../architecture/rust-agent/plugins/Permission.md#policy-contract): `allowedTools` and `disallowedTools` match the call's tool name only, so merging two tools into one changes what stored policies mean (§4.2) |
| Existing mechanisms considered | Per-call risk: keeps preset defaults, not stored exceptions. Rewriting stored policies: changes user data and cannot tell a deliberate `agent` allow from one written before approval joined `agent`. Keeping two tools: works, but forgoes the merge |
| Generic capability | `ToolHandler` may return a policy name for a call. Permission checks denies against both the tool name and the policy name before checking allows. For allows it uses the policy name when supplied and the tool name otherwise |
| Effect on sequence, batch, interrupt, reload | None: admission reads the call once, as today |
| Owner and issue | Permission; #2389 |

**R6. App Server: a capability a client declares when it attaches.**

| Item | Content |
| --- | --- |
| Blocked by | The daemon learns no client feature: `hello` has `protocolVersion`, `clientKind` and `clientName` ([protocol.rs](../../crates/dim-app-server/src/protocol.rs)), `features` flows from daemon to client, and the per-Session presence read exposes only channel and label |
| Existing mechanisms considered | Raising `PROTOCOL_VERSION` would refuse v4 Web clients and uploads in every Session because the Web handshake, native upload and asset check require the exact version ([transport.rs](../../crates/dim-app-server/src/transport.rs), [web_entry.rs](../../crates/dim-app-server/src/web_entry.rs)). A client feature list in `hello` would change the handshake for every client. A Session notice alone leaves a window for replay, live delivery or response before Collaboration applies the deny |
| Generic capability | `session.attach` accepts an optional `memberApproval: true`, advertised as `session.attach.memberApproval` in `hello.features` (the `session.attach.expectedConfig` pattern). The App Server records it per attachment, exposes a Session's attachment state as `none`, `capable` or `incapable` (§4.3), and sends a Session notice carrying the state on every attach and detach, even when the state stays the same. The protocol version is unchanged |
| Effect on sequence, batch, interrupt, reload | The App Server orders the attachment transition against creation, replay, live delivery and response admission for the leader's `agent approve` request class (§4.3). An incompatible attachment receives no request of this class and its responses are rejected. Earlier settlements stand. An incompatible transition closes client response admission for a pending request, and Collaboration applies the deny through the leader branch's existing Approval `respond`. Connection state stays outside the Timeline |
| Owner and issue | App Server (Rpc, connections) and Collaboration, #2389. Until both owners accept the boundary, the approval move is blocked, the two decision tools stay and only the per-kind mounting in §3.5 ships |

## Appendix A. Rust binding

A plugin keeps registering its tool part with `PartRegistry::register` (or `Feature::when`) and
returns `Ok(None)` for a Session it does not serve. The part that holds the guide entry and the
method namespaces is registered unconditionally and reads the same fields to choose the entry
text and to refuse the create methods:

```rust
parts.register(ctx, PartScope::Session, "SchedulerSession", move |mount| {
    Ok(Some(Box::new(SchedulerSession::new(mount.names)?)))
})?;
parts.register(ctx, PartScope::Session, "SchedulerTools", move |mount| {
    let config = mount.session;
    if !config.interactive || config.collaboration_role == CollaborationRole::Member {
        return Ok(None);
    }
    Ok(Some(Box::new(SchedulerTools::new(mount.names, description.clone())?)))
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
