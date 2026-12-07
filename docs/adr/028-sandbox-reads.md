# 028: Sandbox reads are named

Decision status: Proposed.

Extends [ADR 010](010-sandbox-opt-in.md) and [ADR 011](011-execution-settings.md), and implements
the read half of [ADR 012 D2](012-session-grants.md). ADR 003 is unchanged.

## Context

`HostPlatform` binds the fixed system baseline read-only and the Session workspace writable
([process isolation §Platform bindings](../design/host-platform-isolation.md#platform-bindings)).
The home is not mounted. The only home paths the sandbox reaches today are the downloaded runtimes
under `<home>/runtimes` and, on macOS, git's global configuration files; on Linux a sandboxed `git`
therefore has no identity, and a sandboxed `cargo` or `npm` finds no store. Binding the home whole
is not a candidate: the model's commands would read `~/.ssh`, the credential stores and everything
else the `read` tool asks about.

Two shapes are excluded in advance. ADR 011's consequences say `readOnlyPaths`, `writablePaths` and
`environment` have no replacement, so a free-form path field on the `execution` source is not
available. ADR 012 D2 says a read grant is mounted read-only at process start, but neither caller
passes grants today: `exec` passes the resolved workspace roots and `HostPlatform::spawn` passes its
caller's.

What an unconstrained entry would cost: a `--ro-bind` bypasses no file permission, it only makes a
path visible to the model's own commands, so the adversary is the model and a cloned repository,
not the operating system. A path field that a repository file or a tool call can write is therefore
a secret-exfiltration channel, and one that a user types freely is one misplaced entry away from
the same.

The same question arrives from the other side with `gh` and `git push`: those need a credential, the
credential lives in `~/.config/gh/hosts.yml`, in `~/.ssh` or in the environment, and a sandboxed
command can neither authenticate nor sign a commit without some form of it. Naming a credential is
therefore part of this decision, and it is kept apart from the stores.

## Decision

### D1. Every read is a name from a closed vocabulary

The `execution` source gains one field, `sandboxReads`, a list of names from a closed vocabulary.
The field covers two kinds of entry: the stores below and, in [D6](#d6-credentials-are-a-capability-not-a-file),
the credentials. `HostPlatform` resolves each name against its own home, and the resolution is
documented in
[process isolation §Platform bindings](../design/host-platform-isolation.md#platform-bindings),
next to the system roots it already captures.

| Name | Resolves to | Kind |
| --- | --- | --- |
| `toolchains` | `~/.rustup/toolchains` | directory, read-only |
| `cargo-cache` | `~/.cargo/registry`, `~/.cargo/git` | directories, read-only |
| `npm-cache` | `~/.npm/_cacache` | directory, read-only |
| `git-config` | `~/.gitconfig`, the XDG git `config`, `ignore` and `attributes`, and each one's canonical target when a dotfile manager makes it a symlink | files, read-only |

An absent or empty field means no store: every name below is opt-in. A default would silently widen
the boundary of every existing sandboxed Linux user, and one of the names carries a credential risk
of its own — a `~/.gitconfig` may hold `http.extraHeader` or `url.*.insteadOf` with a token in it.

The field is user-scope configuration with the CAS revision of the settings service, owned by
`ExecutionSettings` as in ADR 011 D1 and read through the existing `ExecutionSettingsHost` port. There
is no project file and no separate management surface. The field is inert while the sandbox is off. A
client that writes the source without knowing the field must not clear it: an absent `sandboxReads`
preserves the stored list, and `[]` is the explicit none.

An unknown name is refused at the `settings.update` schema boundary, so the source never holds a
value preparation would have to reject. A name whose paths are not there contributes nothing, exactly
as the built-in roots behave today; a path that exists but cannot be used — the wrong kind,
unreadable, unresolvable — fails preparation as `isolation_config_invalid`, and the message names it.

A name covers a store, not a toolchain installation. `cargo` reached through `~/.cargo/bin`, or a
version manager such as nvm, is not part of any name; a launcher that is out of reach fails as an
ordinary command error, not as an isolation failure.

Names rather than paths are the decision: a repository file cannot express `~/.ssh`, a model cannot
express a device node, and a typo cannot silently widen a grant. Only the names this decision lists
exist — the four stores above and the two credentials in
[D6](#d6-credentials-are-a-capability-not-a-file); anything else is invalid.

### D2. Session grants are read-only binds, resolved by the caller

The Session-scoped consumer — WorkspaceTools for `exec`, ShellSession for the persistent shell —
resolves the Session's grants with the existing grant service and passes them to preparation as
additional read-only roots. The process part reads no Session state.

A `dir` grant binds as a directory root and a `file` grant as a file root, both read-only, in the
same canonical-source/requested-destination form as every other root. A `write` grant is bound
read-only as well: ADR 012 D1 makes a write grant also permit reads, so its read half is the same
grant here, while the writable half stays with the file-tool table. A writable bind inside the
sandbox needs its own decision about which directories may be written and how long they live, and
is not part of this one. A grant that repeats a store name is one bind, deduplicated by canonical
path.

The switches and the grants are read at each preparation, so a new grant applies to the next
process. A running process, including a persistent shell, keeps the boundary it started with; the
CLI says so where the user grants a path.

### D3. What may be bound

The existing preparation rules stay and gain three:

- Only an absolute, existing, canonicalized path is bound; it is re-resolved at every preparation,
  so a changed symlink is never bound from a stale answer.
- Only a directory or a regular file is a root. A socket, FIFO or device node is refused, which is
  the guard against a grant of a daemon socket; [D6](#d6-credentials-are-a-capability-not-a-file)
  names the one socket the sandbox accepts and why.
- The destination is always the canonical source. There is no separate destination field, so no
  entry can place foreign content at a system path inside the namespace.
- `<platform.home>/.dim` and the shell output root are never bound: they hold the Session store and
  the daemon's own state.
- Read-only roots are bound before writable ones and `--remount-ro /` stays last, so a read-only
  root may contain a writable root and never the reverse. A read-only root inside a writable one is
  covered by the later writable bind and would grant nothing; that case is reported rather than
  bound.

### D4. Failure and disappearance

An unknown name, an unusable path or an unusable grant fails preparation as
`isolation_config_invalid`, and the message names the entry. A path that no longer exists is
dropped: it can widen nothing, and a deleted cache must not disable the sandbox until the user
cleans the setting. A grant that falls inside a writable root is reported to the user and not bound;
it does not fail the command, because the path stays reachable through the writable root anyway.

### D5. Visibility

The Process isolation panel lists the selected stores by name; the session's grants are visible
where the user approved them. A credential entry from [D6](#d6-credentials-are-a-capability-not-a-file)
is marked as such, with what becomes readable named beside it. The `exec` and persistent-shell
declarations gain one sentence that the user may have granted additional paths, because the model
otherwise cannot explain why a path exists inside one command and not the next; the sentence does
not enumerate the grants. The `<dim-state>` snapshot of the execution source keeps carrying
`sandbox` and `network` only, so the reads list — and with it the names of the credentials a user
chose — never enters the model context. No result field, code, Timeline fact or approval category
is added, and ADR 010's failure note is unchanged.

### D6. Credentials are a capability, not a file

`git push` needs a credential, and a credential should be usable without becoming readable: anything
the model's command can read can be printed into its answer or copied into the workspace, and with
Network on it can leave the host. The vocabulary therefore prefers a capability over content, and
names each credential separately so that the user chooses it on purpose:

| Name | What the command gets | Readable by the model | Needs Network |
| --- | --- | --- | --- |
| `ssh-agent` | the agent's UNIX socket bound at its own path, `SSH_AUTH_SOCK` set | no: the key never enters the namespace, the agent signs | no; `git commit -S` works offline |
| `ssh-known-hosts` | `~/.ssh/known_hosts` and `~/.ssh/config`, read-only files | no: host names and options, no key material | no |

None of them is in the vocabulary by default. No name grants `~/.ssh` as a directory, a private key
file, `~/.git-credentials`, the XDG `credentials` file or `~/.config/gh/hosts.yml`: each hands the
model a credential it can copy.

`gh` is not covered in this version. Its token has no capability form that `gh` accepts, so the only
carrier would be a bearer token in the child environment — readable by every build script and
carried out of the host with Network on. A daemon that does not export it would also fail every
sandboxed preparation, which is the wrong failure. `!gh pr create` keeps that workflow outside the
boundary (ADR 003 D1) until its own decision is taken.

- A credential entry is read-only. A writable credential store would let the model plant an
  `authorized_keys` entry or its own token for a later command on the host.
- The agent socket is the only socket the sandbox accepts, and only where it is a UNIX socket at the
  path the daemon's own `SSH_AUTH_SOCK` names and is owned by the uid the daemon runs as. Anything
  else fails preparation as `isolation_config_invalid`. `ssh-add -c` on the host turns each signature
  into a user confirmation, which is the layer where such an approval belongs.
- The socket is a root of its own kind, not a file. `roots()` accepts only directories and regular
  files today, and the Seatbelt profile allows an outbound UNIX socket only while Network is on;
  both have to carry the selected agent: a socket root type in preparation, and a
  `network-outbound (remote unix-socket (literal …))` rule that does not depend on the switch.
  `git commit -S` on macOS must work with Network off, and that is an acceptance test.
- Preparation adds `SSH_AUTH_SOCK` to the child environment only when `ssh-agent` is selected. The
  existing allowlist keeps dropping it otherwise, so a daemon that happens to export it grants
  nothing by accident.
- Where the user does not want a credential inside the sandbox at all, the workflow stays outside
  this boundary: `!` commands run with ordinary spawn (ADR 003 D1), so `!git push` and `!gh pr
  create` keep working with the host's own credentials.

### D7. Only the user's own decision widens the boundary

ADR 012 D3 lets any client that may call the Session's methods write a grant, and the web entry has
its own allowlist. A grant from a connection that is not `Entry::Local` must therefore not become a
sandbox root: otherwise a paired client, or a compromised one, turns `~` or `/` into a readable root
for the next process without the user seeing it. A grant written on a local connection is bound; any
other keeps its file-tool effect and is not bound, and the approval text says so. This adds no
identity tier — the connection layer already classifies its entries, and the rule only reads that
classification.

The same holds for the field: `sandboxReads` is written through `settings.update`, so a connection
that is not local may read it but not change it.

## Consequences

- `ExecutionSettings` gains the field `sandboxReads` and one schema revision; `SettingsMethods`,
  `/settings` and local management clients keep their contract. `clients.md`, `settings-service.md`
  and the Chinese mirrors are updated under their owners.
- `prepare_isolated_process` gains the grant roots as a parameter; `exec` and ShellSession resolve
  them. `HostPlatform` gains the name-to-path table, a socket root type and the conditional
  `SSH_AUTH_SOCK` pass-through described in D6.
- `host-platform-isolation.md` states the default store list per platform and replaces the sentence
  that a sandboxed `git` runs without configuration on Linux.
- Tests: each name resolves to its documented paths and skips a missing one; an unknown name is
  refused by the settings schema; a `dir` and a `file` grant produce `--ro-bind` entries with source
  equal to destination; a socket path is refused except the agent's; a grant inside a writable root
  is reported; a grant that disappeared is dropped; a duplicate grant and a grant that repeats a
  store name are one bind; an `ssh-agent` entry whose path is not a UNIX socket owned by the daemon's
  uid is refused; `git commit -S` works with Network off against a bound agent; a written source
  without `sandboxReads` keeps the stored list; a grant and a field write from a non-local entry
  change neither the boundary nor the source; the `<dim-state>` snapshot carries `sandbox` and
  `network` only.
- The Process isolation panel has to show and edit a list of names; today it offers three fixed
  choices. That is a change in the panel's owner, not a new setting.
- The CLI's Execution boundary page (`crates/dim-cli/README.md`) owns the sentence that a new grant
  applies to the next process, under its existing owner; the Process isolation panel and the
  declaration text keep their owners. `EnvironmentSettings` owns the snapshot and delivers the two
  switches only.
- No backend changes. Windows keeps failing as `isolation_unavailable` under Sandbox.
- The sandbox's own temporary directory is decided separately
  ([029](029-sandbox-temporary-directory.md)); this decision grants no writable path.

## Non-goals

- A free-form path list on `execution` (ADR 011's consequence stands for anything but the closed
  vocabulary above).
- A private key, `~/.ssh` as a directory, `~/.git-credentials`, the XDG `credentials` file or
  `~/.config/gh/hosts.yml` as a grant, and any writable credential store.
- A `gh` token in the child environment, and therefore `gh` inside the sandbox in this version.
- Write grants as writable binds; ADR 012 D2's write sentence stays with the file-tool table, and
  its read half is bound as a read-only root.
- A project-scoped source, a policy file, path patterns, globs or `~` expansion in configuration.
- Cross-session or user-scoped grants.
- New system services for host-owned helpers: `SystemServices` stays closed, and the store list and
  grants apply to agent-decided commands only.
- Changing the default: the sandbox stays off until the user turns it on.

## Supersession

Qualifies ADR 011's sentence that `readOnlyPaths`, `writablePaths` and `environment` have no
replacement: the closed store vocabulary replaces the first for home stores, and nothing replaces
the other two. Implements ADR 012 D2 for reads — including the read half a write grant carries —
and leaves its writable half explicitly unimplemented, with D2 above as the reason. ADR 010's
default, switch surface and failure behaviour are unchanged.

## Rule check

| Rule | Application |
| --- | --- |
| §1, ADR 002 D1 | `ExecutionSettings` stays the App Server part owning the source and port; `HostPlatform` stays the process part that prepares; `SessionGrants` stays the Session part. No plugin or part is added; WorkspaceTools and ShellSession gain a read dependency on the existing `SessionGrants` service, which they already hold for the file tools. |
| §4 rule 1 | Store selection is configuration with typed `settings.read`/`settings.update`; a grant is written by `session.grants.add/remove`. No command event. |
| §4 rule 2 | Both apply to the next process; an admitted call is unchanged and a running process keeps its boundary. |
| §4 rule 3 | No `before` callback. |
| §4 rule 4 | No core mechanism change; the boundary stays in `HostPlatform`. |
| §4 rule 5 | No Timeline batch. |
| §4 rule 6 | The delivered `<dim-state>` snapshot keeps carrying the two switches only, so the reads list stays out of the model context; the declaration sentence is existing static tool text and names no grant. |
| §4 rule 7 | `HostPlatform` reads the declared settings port and receives grants as arguments; the Session-scoped consumer owns the grant read. |
| §4 rule 8 | Existing mechanisms suffice; no requirement is raised to the runtime. |
| §4 rule 9 | No Timeline fact; stores and grants are business configuration read at use time. |
| ADR 002 D2 | No wiring plugin. |
| ADR 002 D3 | Dependencies keep pointing to owners: the process part reads the process-scoped port, and the Session part resolves grants before calling it. |
| ADR 002 D4 | Business configuration, read at each process start. |
| ADR 002 D5 | The store field is a serializable name list; grants keep their existing language-neutral contract. |
| ADR 012 D3 | D7 reads the connection layer's existing entry classification instead of adding an identity tier; a grant stays a plain user action on the connection that made it. |

## Ablation

One enumerated field and one parameter carry the whole decision. No policy file, no path parser,
no pattern engine and no second management surface are added; the closed vocabulary removes the
need for a validator that would have to judge arbitrary paths, and the credential entries keep a
secret out of the namespace where a capability is enough. The grant path
reuses storage, resolution and the user's approval that ADR 012 already owns, so the sandbox gains
no notion of who may grant what. Everything else the design keeps — system roots, workspace,
output directory, ordering, `--remount-ro /`, the failure note — is unchanged.
