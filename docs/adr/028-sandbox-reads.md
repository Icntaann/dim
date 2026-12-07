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
| `git-config` | `~/.gitconfig`, the XDG git `config`, `ignore` and `attributes` | files, read-only |

An absent field means the default list, which is `toolchains`, `cargo-cache`, `npm-cache` and
`git-config`; an empty list means no home store. The field is user-scope configuration with the CAS
revision of the settings service, read through the existing `ExecutionSettingsHost` port. An
unknown name, or a source that cannot be read, fails preparation as `isolation_config_invalid`.
There is no project file and no separate management surface.

Names rather than paths are the decision: a repository file cannot express `~/.ssh`, a model cannot
express a device node, and a typo cannot silently widen a grant. Only the names this decision lists
exist — the four stores above and the three credentials in
[D6](#d6-credentials-are-a-capability-not-a-file); anything else is invalid.

### D2. Read grants are read-only binds, resolved by the caller

The Session-scoped consumer — WorkspaceTools for `exec`, ShellSession for the persistent shell —
resolves the Session's `read` grants with the existing grant service and passes them to
preparation as additional read-only roots. The process part reads no Session state.

A `dir` grant binds as a directory root and a `file` grant as a file root, both read-only, in the
same canonical-source/requested-destination form as every other root. A `write` grant is not bound
here: a writable home directory is a persistence channel, and it needs its own decision about which
directories may be written and how long they live. Until then the write half of ADR 012 D2 stays
with the file-tool table.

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
- Read-only roots are bound before writable ones and `--remount-ro /` stays last, so a writable root
  may contain a read-only root and never the reverse. A grant a writable root already reaches is
  reported rather than silently re-bound.

### D4. Failure and disappearance

A malformed store name, an unreadable source or an unusable grant path fails preparation as
`isolation_config_invalid`, and the message names the entry. A path that no longer exists is
dropped: it can widen nothing, and a deleted cache must not disable the sandbox until the user
cleans the setting.

### D5. Visibility

The Process isolation panel lists the selected stores by name; the session's grants are visible
where the user approved them. A credential entry from [D6](#d6-credentials-are-a-capability-not-a-file)
is marked as such, with what becomes readable named beside it. The `exec` and persistent-shell
declarations gain one sentence that the user may have granted additional paths, because the model
otherwise cannot explain why a path exists inside one command and not the next; the sentence does
not enumerate the grants. No result field, code, Timeline fact or approval category is added, and
ADR 010's failure note is unchanged.

### D6. Credentials are a capability, not a file

`gh` and `git push` need a credential, and a credential that the model's command can read is a
leaked credential: it can be printed into the answer or copied into the workspace, and with Network
on it can leave the host. The vocabulary therefore prefers a capability that can be used but not
read, and names each credential separately so that the user chooses it on purpose:

| Name | What the command gets | Readable by the model | Needs Network |
| --- | --- | --- | --- |
| `ssh-agent` | the agent's UNIX socket bound at its own path, `SSH_AUTH_SOCK` set | no: the key never enters the namespace, the agent signs | no; `git commit -S` works offline |
| `gh-token` | `GH_TOKEN` in the child environment, taken from the daemon's environment | yes: `env` prints it | yes |
| `ssh-known-hosts` | `~/.ssh/known_hosts` and `~/.ssh/config`, read-only files | no: host names and options, no key material | no |

None of them is in the default list. No name grants `~/.ssh` as a directory, a private key file,
`~/.git-credentials`, the XDG `credentials` file or `~/.config/gh/hosts.yml`: each hands the model a
credential it can copy.

- A credential entry is read-only. A writable credential store would let the model plant an
  `authorized_keys` entry or its own token for a later command on the host.
- The agent socket is the only socket the sandbox accepts, and only where it is a UNIX socket at the
  path the daemon's own `SSH_AUTH_SOCK` names and is owned by the service user. Anything else fails
  preparation as `isolation_config_invalid`. `ssh-add -c` on the host turns each signature into a
  user confirmation, which is the layer where such an approval belongs.
- `gh-token` is the one entry whose whole content is readable. It is a token the user issues and can
  revoke, not a key; the panel says so, and `git commit -S` and every other offline use stay on the
  agent path.
- Preparation adds `GH_TOKEN` and `SSH_AUTH_SOCK` to the child environment only when the matching
  entry is selected. The existing allowlist keeps dropping both otherwise, so a daemon that happens
  to export them grants nothing by accident.
- Where the user does not want a credential inside the sandbox at all, the workflow stays outside
  this boundary: `!` commands run with ordinary spawn (ADR 003 D1), so `!git push` and `!gh pr
  create` keep working with the host's own credentials.

## Consequences

- `ExecutionSettings` gains the field `sandboxReads` and one schema revision; `SettingsMethods`,
  `/settings` and local management clients keep their contract. `clients.md`, `settings-service.md`
  and the Chinese mirrors are updated under their owners.
- `prepare_isolated_process` gains the grant roots as a parameter; `exec` and ShellSession resolve
  them. `HostPlatform` gains the name-to-path table and the conditional `GH_TOKEN`/`SSH_AUTH_SOCK`
  pass-through described in D6.
- `host-platform-isolation.md` states the default store list per platform and replaces the sentence
  that a sandboxed `git` runs without configuration on Linux.
- Tests: each name resolves to its documented paths and skips a missing one; an unknown name fails
  as `isolation_config_invalid`; a `dir` and a `file` grant produce `--ro-bind` entries with
  source equal to destination; a socket path is refused except the agent's; a grant inside a
  writable root is reported; a grant that disappeared is dropped; an `ssh-agent` entry whose path is
  not a UNIX socket owned by the service user is refused; `gh-token` absent from the daemon's
  environment fails as `isolation_config_invalid`, and present reaches the child as `GH_TOKEN`.
- No backend changes. Windows keeps failing as `isolation_unavailable` under Sandbox.

## Non-goals

- A free-form path list on `execution` (ADR 011's consequence stands for anything but the closed
  vocabulary above).
- A private key, `~/.ssh` as a directory, `~/.git-credentials`, the XDG `credentials` file or
  `~/.config/gh/hosts.yml` as a grant, and any writable credential store.
- Write grants as writable binds; the write half of ADR 012 D2.
- A project-scoped source, a policy file, path patterns, globs or `~` expansion in configuration.
- Cross-session or user-scoped grants.
- New system services for host-owned helpers: `SystemServices` stays closed, and the store list and
  grants apply to agent-decided commands only.
- Changing the default: the sandbox stays off until the user turns it on.

## Supersession

Qualifies ADR 011's sentence that `readOnlyPaths`, `writablePaths` and `environment` have no
replacement: the closed store vocabulary replaces the first for home stores, and nothing replaces
the other two. Implements the read half of ADR 012 D2 and leaves its write sentence explicitly
unimplemented, with D2 above as the reason. ADR 010's default, switch surface and failure behaviour
are unchanged.

## Rule check

| Rule | Application |
| --- | --- |
| §1, ADR 002 D1 | `ExecutionSettings` stays the App Server part owning the source and port; `HostPlatform` stays the process part that prepares; `SessionGrants` stays the Session part. No plugin or part is added. |
| §4 rule 1 | Store selection is configuration with typed `settings.read`/`settings.update`; a grant is written by `session.grants.add/remove`. No command event. |
| §4 rule 2 | Both apply to the next process; an admitted call is unchanged and a running process keeps its boundary. |
| §4 rule 3 | No `before` callback. |
| §4 rule 4 | No core mechanism change; the boundary stays in `HostPlatform`. |
| §4 rule 5 | No Timeline batch. |
| §4 rule 6 | No context-input change; the declaration sentence is existing static tool text. |
| §4 rule 7 | `HostPlatform` reads the declared settings port and receives grants as arguments; the Session-scoped consumer owns the grant read. |
| §4 rule 8 | Existing mechanisms suffice; no requirement is raised to the runtime. |
| §4 rule 9 | No Timeline fact; stores and grants are business configuration read at use time. |
| ADR 002 D2 | No wiring plugin. |
| ADR 002 D3 | Dependencies keep pointing to owners: the process part reads the process-scoped port, and the Session part resolves grants before calling it. |
| ADR 002 D4 | Business configuration, read at each process start. |
| ADR 002 D5 | The store field is a serializable name list; grants keep their existing language-neutral contract. |

## Ablation

One enumerated field and one parameter carry the whole decision. No policy file, no path parser,
no pattern engine and no second management surface are added; the closed vocabulary removes the
need for a validator that would have to judge arbitrary paths, and the credential entries keep a
secret out of the namespace where a capability is enough. The grant path
reuses storage, resolution and the user's approval that ADR 012 already owns, so the sandbox gains
no notion of who may grant what. Everything else the design keeps — system roots, workspace,
output directory, ordering, `--remount-ro /`, the failure note — is unchanged.
