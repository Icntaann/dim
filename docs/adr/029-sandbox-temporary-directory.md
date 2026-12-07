# 029: The sandbox has a temporary directory on every platform

Decision status: Proposed.

Extends [ADR 010](010-sandbox-opt-in.md). It does not touch [ADR 028](028-sandbox-reads.md): that
decision is about reads the user names, this one about a directory the service creates.

## Context

ADR 010 puts `exec`, its background handoff and the persistent shell under one switch, and the
[process isolation design](../design/host-platform-isolation.md) applies the boundary in
`HostPlatform` before the ordinary spawn. The temporary directory is the one part of that boundary
that exists on one platform only: on macOS preparation creates one empty directory per process tree,
adds it to the writable roots and points `TMPDIR` at it; on Linux the namespace has no `/tmp` and
receives no `TMPDIR`.

The asymmetry is not a sandbox property the user chose, it is an accident of the order the platforms
were built in, and its cost is visible: a command that works unsandboxed, and the same command on
macOS, fails on Linux as soon as it writes a temporary file — `mktemp`, a shell heredoc, a test
framework, `npm`'s staging, a compiler that spills to a temp file. The failure looks like a broken
command, and nothing on the Process isolation row mentions the difference.

The macOS contract is already complete, so this decision generalises it instead of inventing one:
the directory is created with mode 0700 under the service's system temporary directory, the process
tree handle owns it, dropping the handle removes it, a background handoff moves the handle, and a
failed spawn removes it at once.

## Decision

### D1. Every sandboxed process tree gets its own directory, on every platform with a backend

Preparation creates one empty directory with mode 0700 and a fresh name under the directory
`std::env::temp_dir()` names — the per-user `/var/folders/…/T` on macOS, `/tmp` on Linux unless the
daemon sets `TMPDIR` — adds it to the writable roots and sets `TMPDIR` to it in the child
environment. This is the macOS behaviour, applied on Linux as well. Without the sandbox nothing
changes.

The parent is not a grant. Only the created directory is bound, so a daemon whose `TMPDIR` is set
somewhere else exposes one directory there and not the tree around it. `/tmp`, `/var/tmp` and every
other entry of the parent stay ungranted.

Failures keep their macOS meaning: if the directory cannot be created, the payload does not run and
preparation fails as `isolation_unavailable` with a message naming the switch to turn off.

### D2. The lifecycle stays with the tree handle

The process tree handle owns the directory. Dropping the handle removes it on a blocking worker; a
background handoff moves the handle, so BackgroundExec keeps the directory until the task settles; a
failed spawn removes it at once; a descendant that outlives its reaped command root loses it. A
persistent shell receives one for its lifetime, as the design already states, and keeps it across
the commands that shell runs. If a removal fails — a non-empty directory, a descendant still holding
it as its working directory — the handle reports that to its owner and the directory stays; nothing
retries.

If the App Server dies, the directory stays behind. macOS cleans `/var/folders` by its own rules;
Linux guarantees nothing, so such a directory lives until the system's temporary-file cleanup or a
reboot. There is no startup sweep, no registry and no recovery.

### D3. It is not a grant, a setting or a declaration

- It is not an entry in `sandboxReads` ([ADR 028](028-sandbox-reads.md)). The service creates it, the
  user has nothing in it, and it disappears with the command, so the closed vocabulary of user-chosen
  reads stays closed.
- It has no setting and no UI row. The switch already decides whether a command is sandboxed.
- The process and persistent-shell declarations do not keep their text. Both describe the boundary
  per platform today: `ISOLATION_SUMMARY` names `$TMPDIR` for macOS and says "write only inside the
  session workspace" for the other platforms, and the platform list in the failure note does the
  same. Both must name the directory on Linux too, or the model is told something untrue about the
  boundary it runs under.
- The model reads `TMPDIR` from its environment like any other variable.
- No size bound. An unbounded temporary directory is what the platform does outside the sandbox, and
  a bound needs its own answer to what happens when a build exceeds it.

### D4. The namespace still has no `/tmp`

`TMPDIR` names a private directory, not a shared one. Tools that open `/tmp` literally still fail,
and that is intended: a shared path inside the namespace would be a channel between processes that
otherwise cannot see each other. Linux gains a writable directory per tree; `/tmp`, `/var/tmp` and
the user's own `TMPDIR` stay ungranted as paths, and only the created directory below them is bound.
macOS behaviour is unchanged.

### D5. Not for host-owned helpers, and not visible to the file tools

A host-owned helper (`spawn_confined_process`) gets no `TMPDIR` from this decision. Its `Confinement`
names the directories it may write, a temporary directory is not one of them, and the set of system
services stays closed; a helper that needs one names it in its `write` list.

The directory also lies outside the file-access facts of ADR 014, so `read`, `glob` and `grep` cannot
reach a file a command left there: the model sees that file only through the command's own output.
Both are intended — the directory belongs to the process, not to the Session.

## Consequences

- `prepare_isolated_process` creates the directory on every platform instead of macOS only. The
  `TemporaryDirectory` type, its ownership and its cleanup path already exist and are reused.
- `ISOLATION_SUMMARY` and the failure note's platform list lose their macOS branch: both name the
  directory on every platform, and the doc comment above `ISOLATION_SUMMARY` ("Only the macOS
  default gives each process tree a writable TMPDIR") goes with them.
- `host-platform-isolation.md` §Temporary directory becomes platform-wide, and the Linux paragraph's
  "The namespace has no `/tmp` and receives no TMPDIR" becomes "no `/tmp`; `TMPDIR` is the
  per-process directory".
- `crates/dim-cli/README.md` moves its macOS-only `TMPDIR` bullet into the shared list, and the
  platform list of what a sandboxed command can write gains the directory.
- Tests: a sandboxed `mktemp` and a heredoc succeed on Linux; two processes get different
  directories; the directory is gone after the tree settles and present across a background handoff;
  a persistent shell keeps one across the commands it runs; a failed removal is reported to the
  owner and leaves the directory; a creation failure refuses the payload as
  `isolation_unavailable`; the declaration text and the failure note name the directory on both
  platforms.
- No backend change, no new setting, no Timeline fact.

## Non-goals

- A shared `/tmp` inside the namespace.
- A size bound, a quota or eviction policy.
- A user-configured temporary directory.
- Windows, which has no backend and keeps failing as `isolation_unavailable`.

## Supersession

Extends ADR 010 and narrows the design document's macOS-only temporary directory to both platforms.
ADR 028 is untouched; its read vocabulary stays closed because this directory is not a user grant.

## Rule check

| Rule | Application |
| --- | --- |
| §1, ADR 002 D1 | The directory is created in `HostPlatform`'s preparation and owned by the existing process-tree handle. No plugin or part is added. |
| §4 rule 1 | No command event; the directory is part of process preparation. |
| §4 rule 2 | The handle moves with the existing background handoff; no new handoff semantics. |
| §4 rule 3 | No `before` callback. |
| §4 rule 4 | No core mechanism change. |
| §4 rule 5 | No Timeline batch. |
| §4 rule 6 | No context-input change; `TMPDIR` is an ordinary environment entry. |
| §4 rule 7 | No new service; the existing tree and consumer interfaces carry the handle. |
| §4 rule 8 | `TemporaryDirectory` and the tree drop are existing mechanisms; no requirement is raised to the runtime. |
| §4 rule 9 | No Timeline fact. |
| ADR 002 D2 | No wiring plugin. |
| ADR 002 D3 | The dependency shape is unchanged: the process part creates the directory, the consumer's process-tree handle owns it (`tree.hold`), and no new dependency is introduced. |
| ADR 002 D4 | Not configuration at all; no source, no revision, no read at use time. |
| ADR 002 D5 | Nothing crosses a language boundary. |

## Ablation

One platform condition removed, two documents and two text constants corrected. The type, the
ownership rule, the drop behaviour and the failure path already exist for macOS, so the decision
adds no mechanism, no setting, no size policy and no registry.

The falsifier: if the design intends the asymmetry rather than describing it, it owes a reason for
why a Linux command may hold no temporary file and a macOS one may. The present sentence gives none,
and a boundary that differs by platform without a reason is the defect, not the decision.
