# Tool surface by Session kind

Scope: Session (which tools, guide entries and methods a Session mounts), with changes to the
Collaboration, Goal, Scheduler, EventHub and Questions Session parts.
Issue: [#2389](https://github.com/arcships/dim/issues/2389); the loop and wakeup semantics are
[#2388](https://github.com/arcships/dim/issues/2388). Delivery status belongs in the issue.

A Session declares every tool every enabled plugin registers, whatever the Session is for. A
member delegated to survey a crate declares `goal_update`, `schedule`, `loop`, `wakeup` and
`events`; the first cannot help it and the other four refuse it at the handler. An automation
Session that no one can answer declares `ask_user`. This design fixes the tool set once, when the
Session is created, from what the Session is: each plugin decides from the Session's creation
configuration whether its Session part mounts. It also folds `member_approval_allow` and
`member_approval_reject` into `agent`, where the rest of the leader's control of members already
lives.

## 1. Use and scope

### 1.1 What a Session declares today

Measured on `main@eaa177f` (`target/debug/dimcode`, isolated `--home`, `dimcode exec` against a
local `openai-chat` endpoint that records requests, no MCP and no search service). The leader is
the default `exec` Session; the member is the one its `agent request` created without
`profile.tools`. Bytes are the serialized OpenAI `tools[]` entry of each tool.

| Session | Tools | Declaration bytes |
| --- | --- | --- |
| Interactive leader | 24 | 33 401 |
| Collaboration member, no `profile.tools` | 22 | 26 827 |

| Tool | Leader bytes | Member bytes | Today in a member | Today in a non-interactive Session |
| --- | --- | --- | --- | --- |
| `agent` | 8 945 | 3 077 | member actions only | declared |
| `schedule` | 1 942 | 1 942 | refused (`schedule is available only in interactive leader Sessions.`) | refused |
| `loop` | 1 461 | 1 461 | refused | refused |
| `wakeup` | 652 | 652 | refused | refused |
| `events` | 1 362 | 1 362 | declared, usable | declared, usable |
| `goal_update` | 347 | 347 | declared; no client sets a member's goal (§3.2) | declared |
| `ask_user` | 1 456 | 1 456 | declared; the leader answers | declared; answers "No one is available to answer questions in this session." |
| `member_approval_allow` | 392 | — | leader only | declared |
| `member_approval_reject` | 314 | — | leader only | declared |

The other 15 tools (`read`, `write`, `edit`, `glob`, `grep`, `exec`, `exec_stop`, `branch`,
`image_understand`, `plugin`, `recall`, `settings`, `skill`, `wait`, `web_fetch`) are outside this
design.

The request's input guide carries the `dim-goal`, `dim-scheduler`, `dim-event` and
`dim-agent-approval` entries in both Sessions, so a part that does not mount also takes its guide
text out of the prefix.

### 1.2 Callers and intended behavior

| Caller | Wants | After this design |
| --- | --- | --- |
| User in a client Session | Every capability the product offers | Unchanged set, minus the two approval names, which move into `agent` |
| Leader delegating a survey, review or analysis | A member that sees the tools for the work | The member declares no Goal, Scheduler or EventHub tool and none of their guide entries |
| Scheduler and Workflow launches (`sessions.launch`) | An unattended run | No `ask_user`, no Scheduler tool, no approval decision |
| `session.create {interactive: false}` | Same as a launch | Same as a launch |
| Fork of a Session | Same prefix as the source | Unchanged: the fork copies the configuration, so it mounts the same parts |

### 1.3 What this design owns and does not own

It owns the rule that decides a Session's tool set from its creation configuration, the per-part
decisions in §3, and the `agent` approval actions in §4.

It does not own the mount list contract ([session access A.3](contracts/session-access.md#a3-sessionconfig-fields)),
ToolRegistry's declaration order and adoption ([tool contributions](../architecture/rust-agent/tool-contributions.md)),
the part registry ([ADR 006 D3](../adr/006-plugin-contract.md#d3-a-plugin-is-one-row-each-instance-mounts-the-parts-registered-for-it)),
tool modes ([agent tool modes](agent-tool-modes.md)) or the loop and wakeup semantics (#2388).
Those owners' documents change only where §6 lists it.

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
- **`wakeup` into `loop`.** Decided in #2388; this design only stops declaring the Scheduler tools
  where their handlers refuse.

## 2. The rule

**A Session's tool surface is a function of its creation configuration.** Each plugin's Session
part generator reads the fields of `SessionConfig` that are fixed at creation and returns no part
for a Session its feature does not serve. The fields it may read are the ones the Session record
already fixes:

| Field | Set by | Meaning used here |
| --- | --- | --- |
| `collaboration_role` | Collaboration when it creates a member | `member`: the Session works for a leader agent |
| `interactive` | `session.create {interactive: false}`, `sessions.launch` | `false`: no counterpart answers its questions or approvals |
| `tools` | `session.create {tools}`, the Agent profile, `profile.tools` | an explicit mount list; unchanged |

A generator that returns no part mounts nothing for that Session: no tool, no guide entry, no
`sessionMethods` namespace, no service. The part registry already supports this
(`Generator` returns `Option`, [parts.rs](../../crates/dim-agent-runtime/src/parts.rs)); no
product generator uses it yet.

Why the generator and not a central table:

- The plugin that owns the feature is the one that knows whether its feature serves a member or an
  unattended run. A table in ToolRegistry or assembly would name every feature's tools, which
  [ADR 002 D2](../adr/002-plugin-scope.md#d2-no-wiring-modules) and [design rules §3](../architecture/rust-agent/principles.md)
  forbid.
- The guide entry and methods go with the tool. A mount list or exclusion list removes only the
  declaration, leaving a `dim-goal` guide entry and a callable `session.goal.set` in a Session that
  can never finish a goal.

Why it keeps the prompt cache:

- The fields are fixed at creation and stored with the Session record, so a restore mounts the same
  parts.
- A fork copies the stored configuration byte for byte ([session access A.3](contracts/session-access.md#a3-sessionconfig-fields)),
  so the fork mounts the same parts and keeps the source's prefix. A member cannot be forked
  ([agents.rs](../../crates/dim-app-server/src/agents.rs) refuses it).
- A plugin enabled or disabled while Sessions are open mounts or unmounts its parts as it does
  today ([session access §9.4](contracts/session-access.md#94-optional-parts-per-enabled-plugin)).
  That is a structural change the user makes, not a change of the Session's kind.

### 2.1 Change to an existing contract

[Session access §9.4](contracts/session-access.md#94-optional-parts-per-enabled-plugin) and
[overview constraint 15](overview.md) state that no generator chooses its part by `SessionConfig`
fields such as `interactive`, decided in [#30](https://github.com/arcships/dim/issues/30). The
reasons recorded there were:

1. Assembly must not carry a business switch. **Still holds**: assembly reads nothing; each
   plugin's own generator decides for its own part, which is the "plugin reads `interactive`
   itself" route #30 already allows for SessionTitle and Notifications.
2. A fork must keep the tool set and prompt prefix identical. **Still holds**: the fork copies
   the fields the generators read (§2).

This design asks the Session access owner to replace that sentence with: "A generator may read the
creation-time fields `collaborationRole` and `interactive`; it reads no field a Session can change
after creation." It requires maintainer confirmation before implementation (§6, R1).

## 3. Per-part decisions

| Part (plugin) | Mounts when | Removed where it does not mount | Measured saving |
| --- | --- | --- | --- |
| `GoalSession` (Goal) | `collaboration_role == leader` | `goal_update`, `dim-goal` guide entry, `session.goal.*` | 347 B + guide |
| `SchedulerSession` (Scheduler) | `interactive && collaboration_role == leader` | `schedule`, `loop`, `wakeup`, `dim-scheduler` guide entry, `session.wakeup.*`, `session.loop.*` | 4 055 B + guide |
| `EventHubSession` (EventHub) | `collaboration_role == leader` | `events`, `dim-event` guide entry | 1 362 B + guide |
| `Questions` (Questions) | `interactive` | `ask_user`, `session.question.*` | 1 456 B |
| `CollaborationSession` approval actions (Collaboration) | `interactive && collaboration_role == leader` | the `approve` and `reject` actions in `agent` (§4), `dim-agent-approval` guide entry | 706 B today |

Resulting surfaces, from the measurement in §1.1:

| Session | Tools | Declaration bytes (estimate from measured parts) |
| --- | --- | --- |
| Interactive leader | 22 | ≈ 33 000 (two approval tools become two `agent` actions) |
| Member, no `profile.tools` | 17 | ≈ 21 060 (−5 764, −21 %) |
| Non-interactive leader (launch) | 16 | ≈ 25 480 (−7 926, −24 %) |

### 3.1 Scheduler

Its handlers already refuse exactly these Sessions (`!interactive || member`,
[session.rs](../../crates/dim-agent-scheduler/src/session.rs)); the declaration is cost with no use.
Not mounting it also removes `session.wakeup.*` and `session.loop.*` there. Those methods restore
the target Session per call, so today a client could create a wakeup or start a loop in a member or
launched Session. After this change those calls answer `unknown_method` for such a Session.

- Affected callers: none known. The CLI's `/loop` runs in client Sessions, which are interactive
  leaders; Scheduler's own job delivery writes through `timelineContext.input` and does not use
  these methods.
- Existing records: a wakeup or loop whose target is a member or launched Session keeps firing,
  because the timer pass is the process part's and writes inputs, not tool calls. Its `list` and
  `cancel` through the Session methods become unavailable for that Session; `stop` through
  `session.loop.stop` likewise. Expiry (7 days) bounds them.

### 3.2 Goal

Goal's design does not mention roles, and its methods do not refuse members. No client sets a
member's goal: the CLI and Web show a member conversation read-only
([member conversations](member-conversation.md)), and a goal set by an agent goes through the
leader. Not mounting `GoalSession` in a member therefore removes a tool and a namespace no one can
reach.

- Clients already gate on the method table: the CLI checks `session.methods` for
  `session.goal.set` ([goal.rs](../../crates/dim-cli/src/goal.rs) `available`), and Web reads the
  goal only when `session.goal.get` is listed ([chat.ts](../../web/src/stores/chat.ts)). A Session
  without the namespace shows no goal instead of failing.
- `GoalBranch` stays mounted on every branch: it folds `goal/*` facts and must keep reading a
  history that has them. A member branch never has a goal, so it stays idle.
- The change makes "a member has no Goal" a stated contract of Goal. That contract change belongs
  in Goal's own document (§6, R2), confirmed before implementation.
- A non-interactive leader keeps Goal: Workflow or a future launch may set a goal on an unattended
  run, and Goal's evaluator judge needs no answering counterpart.

### 3.3 EventHub

A member is delegated a bounded task; following external events is a standing choice of the
user's own Session ([EventHub](plugins/EventHub.md): "Subscribe only when the user asks you to
follow events"). A non-interactive leader keeps it: a launched Session may wait for a CI event
within its run.

- A subscription a member already holds keeps delivering; the process part owns it. Without the
  tool the member cannot `unsubscribe` itself; the leader closing the member, or the target
  Session's deletion, removes it ([EventHub §2.2](plugins/EventHub.md)).

### 3.4 Questions

`ask_user` in a non-interactive Session returns a fixed refusal ([Questions §3.3](plugins/Questions.md#33-non-interactive-sessions)).
Not mounting it changes what the model sees from "a tool that refuses" to "no tool". The refusal
text's purpose, to keep the model going, is served by not offering the choice.

- `session.question.*` becomes `unknown_method` in a non-interactive Session. The attention read
  ([attention.rs](../../crates/dim-app-server/src/agents/attention.rs)) already treats a missing
  Questions service as zero pending questions.
- `dimcode exec` creates an interactive Session ([CLI commands](cli-commands.md#execution-and-jsonl-output))
  and keeps `ask_user`.
- A member keeps `ask_user`: the leader answers it.

### 3.5 Profile and member mount lists

A part that does not mount cannot be named back by a mount list: a member `profile.tools` that
lists `schedule` gets no `schedule`, and ToolRegistry reports the missing name once as it does for
any unregistered name ([tool contributions §6](../architecture/rust-agent/tool-contributions.md)).
`profile.tools` keeps narrowing within what the Session kind offers, and
[Collaboration](plugins/Collaboration.md#defaults-of-a-request-and-a-message)'s "an omitted list
mounts the full tool set" now means the full set for a member Session (§6, R3).

## 4. Member approval as `agent` actions

### 4.1 Decision

`member_approval_allow` and `member_approval_reject` become two leader actions of `agent`:

```json
{"action": "approve", "approvalId": "ap-3"}
{"action": "reject", "approvalId": "ap-3"}
```

Each takes exactly `approvalId`; the rest of the contract ([subagent tool approval §5](subagent-tool-approval.md#5-decision-tools-and-detail-query))
is unchanged: the handler resolves the immutable descriptor from its own branch state, answers
through the member branch's Approval, returns `not_pending` for a stale id, and the result carries
the route id and outcome in `content`.

Why one tool:

- The two names exist only to give the decisions different risks. A handler's per-call risk
  already does that ([tool_executor.rs](../../crates/dim-agent-capabilities/src/tool_executor.rs)
  reads `handler.risk(&call)` before the definition's risk), as `events` and `plugin` do.
- Approval is part of leading members; `agent` is where the leader requests, messages, cancels and
  reads them. The model picks the action from one tool's description, as it already does.

### 4.2 Risk and Permission

`AgentTool` gains `risk(&call)`:

| Action | Risk | read-only | workspace-write | full-access |
| --- | --- | --- | --- | --- |
| `reject` | `session` | allow | allow | allow |
| `approve` | unclassified (as `member_approval_allow` today) | deny | ask | allow |
| every other action | unchanged (the definition's) | unchanged | unchanged | unchanged |

`allowedTools` and `disallowedTools` match tool names ([Permission policy](../architecture/rust-agent/plugins/Permission.md#policy-contract)),
so they now see `agent`:

| Existing policy | Meaning today | After |
| --- | --- | --- |
| `allowedTools: ["member_approval_allow"]` | approve without asking | No equivalent name. `allowedTools: ["agent"]` allows every `agent` action without asking, which is wider. Kept as a known loss: under full-access approve already runs; under workspace-write the user is asked each time |
| `disallowedTools: ["member_approval_allow"]` | never approve, still reject | No equivalent. `disallowedTools: ["agent"]` removes delegation entirely. Kept as a known loss; read-only already denies approve |
| either old name in a list | — | Ignored: no tool has that name. Permission does not rewrite stored policies |

A policy with a per-action key is not added: no caller has asked for one, and Permission's policy
is names, not actions.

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

**The compatibility window.** An older client attached to a newer daemon receives an Approval
request for `agent` and shows it as an ordinary tool approval: it does not fetch
`session.collaboration.approval.get`, so the user would allow a member action without reviewing
it. This is the risk [release notes](../release/README.md#member-approval-client-compatibility)
already name for protocol-v3 clients. The daemon advertises `collaboration.agentApproval` in
`hello.features`; it forwards a member ask to the leader as an `agent approve` request only while
every attached client of the leader Session advertises the feature, and otherwise takes the
existing "leader cannot decide" path ([subagent tool approval §7](subagent-tool-approval.md)):
deny with an explanatory message to the member. CLI, Web and ACP ship the change together.

**Mount lists.** A Session's `tools` list that names `member_approval_allow` and
`member_approval_reject` today mounts the approval route. After the change `agent` alone decides
it, and the old names in a stored list are reported as unregistered once. `approval_tools` becomes
"`agent` is mounted".

**Hooks.** A hook matcher naming either old name stops matching; a matcher on `agent` sees approval
calls too. No alias is added ([Hooks G.2](plugins/Hooks.md#g2-tool-names) lists migration aliases
for Claude/Codex names only).

**Persisted history.** Stored `step/tool-call` events with the old names stay as written and keep
rendering as their tool name; replay grants nothing ([subagent tool approval §7](subagent-tool-approval.md):
"old executions and route ids confer no authority").

**Evaluation fixture.** `xtask` scenario evaluation lists the product tools
([scenario_eval.rs](../../xtask/src/scenario_eval.rs)); its `tools-product` preflight fails until
the two names leave the list.

### 4.4 Declaration size

The `agent` declaration is the largest (8 945 B for a leader). Adding two actions with one shared
`approvalId` property adds roughly the two descriptions; removing two tools saves their schema and
framing. Net is expected near zero bytes and two fewer names; §5 measures it.

## 5. Verification

| What | How |
| --- | --- |
| Member surface | Flow test in Collaboration: an `agent request` without `profile.tools` creates a member whose first request declares no `goal_update`, `schedule`, `loop`, `wakeup`, `events`, and whose input guide has no `dim-goal`, `dim-scheduler`, `dim-event` entry |
| Launch surface | Flow test: `sessions.launch` Session declares no `ask_user`, Scheduler tool or approval action; `session.question.pending` answers `unknown_method` |
| Interactive leader | Existing tool-set fixtures, updated only for the approval move |
| Restore and fork | A restored member and a forked leader declare the same set as before the restore or fork |
| Plugin toggle | Disabling and re-enabling Scheduler while a leader is open removes and restores its tools, as today |
| Approval actions | Existing member-approval flow tests rewritten for `agent approve`/`reject`: risk per preset (§4.2), `not_pending`, detail query binding, and denial when an attached client lacks `collaboration.agentApproval` |
| Clients | CLI, Web and ACP approval tests for the new call shape |
| Size | Re-run the §1.1 capture and record the per-kind table in the PR |
| Evaluation | Scenario evaluation on delegation tasks: the leader still delegates and approves, members finish without reaching for removed tools. Results go in the issue |

Material uncertainties:

- Whether any external client or script calls `session.wakeup.*`, `session.loop.*` or
  `session.question.*` on a member or launched Session. None in this repository does.
- Whether a member should keep `events` for a long-running delegated watch. The design removes it;
  a leader that wants a member to follow events can subscribe the member through the management
  methods, which remain.

## 6. Rule check

| Rule | Answer |
| --- | --- |
| Principles §1 (bounded parts, Capabilities) | No new part. Each change stays inside the owning plugin's generator or handler; GoalBranch stays the only Capability involved and is unchanged |
| §4.1 commands and results | Unchanged: approval still answers through the member branch's Approval |
| §4.2 handover | Unchanged |
| §4.3 before callbacks | None added |
| §4.4 core has no business meaning | Assembly and ToolRegistry gain nothing; each plugin decides for itself |
| §4.5 batches | No new facts |
| §4.6 context | Fewer declarations and guide entries; no new context path |
| §4.7 public interaction only | Generators read their own Session's creation configuration, a value Agents hands every part |
| §4.8 infrastructure | Part registry semantics unchanged (`Option` generators exist); only the session-access constraint sentence changes (R1) |
| §4.9 Timeline | No new events |
| §7.2 owners | Each part's owner decides its own mounting; Collaboration owns the approval actions and their risk; Permission's policy type is unchanged |
| ADR 002 D1 | Parts stay in their scopes |
| ADR 002 D2 | No wiring module or central exclusion table |
| ADR 002 D3 | Core parts do not depend on the changed plugins; a missing part affects only its feature |
| ADR 002 D4 | No new configuration; `interactive` and `collaborationRole` remain Session creation data |
| ADR 002 D5 | `agent`'s new actions are data; service faces unchanged (`collaborationSession.approvalDestination` keeps its shape, `approvalTools` meaning "`agent` mounted") |

## 7. Requirements raised to mechanism owners

**R1. Session access: generators may read creation-time Session kind.**

| Item | Content |
| --- | --- |
| Blocked by | [Session access §9.4](contracts/session-access.md#94-optional-parts-per-enabled-plugin) and overview constraint 15: no generator chooses its part by `SessionConfig` fields such as `interactive` (#30) |
| Existing mechanisms considered | Mount list (`tools`): removes declarations only, leaving guide entries and methods, and would need a central per-kind list (ADR 002 D2). Handler refusal: today's state, costs the declaration. `excluded_tools`: same as the mount list |
| Generic capability | None new. Permission for a generator to read `collaborationRole` and `interactive`, both fixed at creation and copied by a fork |
| Effect on sequence, batch, interrupt, reload | None: mounting is decided when the Session opens and on plugin enable or disable, as today |
| Owner and issue | Session access contract owner; #2389 |

**R2. Goal: no Goal in a member Session.** Goal's document states that `GoalSession` mounts only in
leader Sessions and that a member branch has no goal. Owner: Goal; #2389.

**R3. Collaboration: member default tool set.** Collaboration's "an omitted `profile.tools`
declares the full set" reads "the full set a member Session offers", and §5 of subagent tool
approval replaces the two decision tools with the `agent` actions of §4. Owner: Collaboration;
#2389.

**R4. Scheduler, EventHub, Questions.** Each plugin document states its mount condition from §3
and drops its "stays declared and refuses" sentence. Owners: those plugins; #2389.

## Appendix A. Rust binding

A plugin keeps registering its part with `PartRegistry::register` (or `Feature::when`) and returns
`Ok(None)` for a Session it does not serve:

```rust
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
nothing to mount. Questions and GoalSession keep their required status.

`AgentTool` implements `ToolHandler::risk`:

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
