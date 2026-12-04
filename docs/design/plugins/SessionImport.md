# SessionImport

Overall design: [overview](../overview.md). Scope: process ([ADR 002](../../adr/002-plugin-scope.md) D1).
Rules: [design rules](../../architecture/rust-agent/principles.md), [plugin contract](../plugin-contract.md)
([ADR 006](../../adr/006-plugin-contract.md)), [session access](../contracts/session-access.md).
Issue: [#2585](https://github.com/arcships/dim/issues/2585). Delivery status belongs in the issue.

A foreign conversation cannot become native history today except through [Migration](Migration.md),
whose writer is private to its own task engine and source. SessionImport turns that writer into a
contract: a source-agnostic module that receives a canonical transcript as data and writes the
Session and its facts through the same owner paths a live turn uses. Parsing stays with the
importer; writing, provenance, refusals and idempotency live here once.

The module is the seam described in [plugin contract §5.1](../plugin-contract.md#51-timeline-facts):
an extension cannot write `input`, `turn`, `step` or `model`, so the one part allowed to write
history on a foreign source's behalf is a core part with a data face, not a plugin that appends.

## 1. Use and scope

Callers, in order of arrival:

| Caller | Uses | Why |
| --- | --- | --- |
| [Migration](Migration.md) | `apply` per Session | Its legacy reader keeps the SQLite parsing, settings, providers, accounts, scheduler, task engine and terminal; the Session write moves here |
| Source importers (any language) | `preview`, `apply` | Parse one foreign format into the transcript, call the face; first foreign adapter is OpenWebUI |
| CLI | both, through the importer | One command per export file |

Owned here: Session creation for imported history, fact synthesis including turn boundaries and
tool pairing, the provenance fact, per-Session receipts, refusals, and atomicity per Session.

Not owned here: reading a source format, source discovery, progress and reporting UI, task
records, credential handling, any model call, approval or usage measurement.

This part is not a Capability: it folds no branch state and rebuilds nothing. It is a process
part because it creates Sessions and writes their first facts.

## 2. The canonical transcript

The contract at the seam is data, versioned, with no prose and no heuristics:

```text
ImportedSession {
  version,                       // transcript format version
  source, sourceId,              // identity, e.g. "openwebui", the chat id
  cwd, title?, model?, origin?,
  records: [ Record ]
}
Record {
  role: user | assistant | tool,
  at: unix millis,
  sourceId,                      // the source message id
  parts: [ {text} | {thinking} | {toolCall: {id, name, input}}
         | {toolResult: {callId, content, isError}} ]
}
```

Tool calls and results pair by call id. A record that cannot be expressed — an unpaired result, an
ambiguous call id, content with no native representation — is refused by kind (§6); it is never
flattened, truncated or dropped on the way in.

## 3. The data face

`sessionImport` is a process service: a catalog name and a `HostDispatch` at `host_key("sessionImport")`
([plugin contract §4](../plugin-contract.md)), so a TypeScript or Python row calls it by name with
JSON data and adds no binding of its own.

```text
sessionImport.preview(ImportedSession) -> { session, refusals: [ {record, reason} ] }
sessionImport.apply(ImportedSession)   -> { sessionId, outcome: imported | already_imported | conflict }
```

`preview` writes nothing and answers what the Session would contain. `apply` commits one Session
per call: creation, facts, provenance and receipt in one transaction. A caller loops over its
document; batching belongs to the caller because it owns ordering, progress and abort.

The module holds the store through an internal binding: today the offline binding Migration uses
(its exclusive lease, [Migration](Migration.md)); a later online caller passes the running
daemon's store. The public face is the same either way.

## 4. Identity, receipts and conflicts

`source` + `sourceId` is the identity. The transcript's digest is the content: a repeat with the
same identity and digest answers `already_imported` and writes nothing; the same identity with a
different digest answers `conflict` and writes nothing. Receipts are the module's private
persisted data in the existing generic document store, as Migration's are; they survive the
deletion of the Session they name, so a retry cannot resurrect it.

## 5. What the Session looks like

Creation composes the ordinary configuration: `cwd`, `initialTitle`, `interactive`, `origin`
(§9). The facts are exactly what a live turn writes, so the ordinary renderer, context read,
compaction and query see nothing special:

```text
import/imported                     provenance: source, sourceId, version
input/message (append) + input/applied + input/consumed     per user record
step/text, model/content, model/output-end                  per assistant record
step/tool-use, step/tool-result                             per tool record
context/compact + context/compaction-start                  once, over the imported records
```

This is the sequence Migration produces today, and slice 1 reproduces it unchanged: the refactor
introduces no new behavior, so the golden test can tell a correct move from a changed one. Turn
boundaries (`turn/start`, `turn/end`) are not part of it; adding them is a separate, visible change
with its own test, made on the module once the seam exists.

Each fact carries its source timestamp; no model request, tool dispatch, approval, permission
decision or usage measurement is produced, and no historical tool runs.

The provenance strings belong to the module, not to a source: `import/imported`, the
`import-record:{id}` tag, and `strategy: session.source`. Migration's legacy strings
(`migration:legacy-import`, `legacy-message:{id}`, `strategy: "migration"`) are replaced, and the one
compatibility test that rewrites them is updated in the same change.

## 6. Refusals

Refused whole, with the source retained by the caller: an unpaired tool result, a duplicate call
id, a record whose parts have no native representation, and a record exceeding the stored record
bound. The refusal names the record, never rewrites it. Partial Sessions are not published.

## 7. Migration as the first adapter

Migration keeps its reader, its settings/providers/accounts/scheduler mappings, its task engine,
its ledger and its terminal. It stops building facts and stops creating Sessions: for each
Session its reader produces, it calls `sessionImport.apply`. Its receipts stay task-level
(`Imported`, `AlreadyImported`, `Deleted`, `Deferred`); the module owns the per-Session ones.

This is the seam's proof: the same legacy source passes through the same writer a foreign source
will use, and the legacy output must stay byte-identical under golden tests (§8).

## 8. Verification

- A golden fixture runs the same legacy Session through the current writer and through Migration
  on the new face; the event sequences, ids, timestamps, tags and receipt outcomes match.
- An OpenWebUI fixture imports one chat: roles, tool pairing, turn boundaries, title, `cwd`, and
  visibility in `session.catalog`.
- Idempotency: second `apply` answers `already_imported` and writes nothing; a mutated transcript
  answers `conflict`.
- Refusals: each §6 case answers its kind and publishes no Session.
- A TypeScript row and a Python row call the face by name and import one fixture each.

## 9. Requirements raised to mechanism owners

| Owner | Requirement | Why |
| --- | --- | --- |
| [Session classification](../appserver/session-classification.md) | An import needs a creation origin that pickers list: either `client` extended to this caller or a new `import` value. | §3.1 defines `client` as `session.create`; `internal` is hidden by default, which would hide every imported Session |
| [Session access](../contracts/session-access.md) | `interactive` for imported Sessions, default `true`. | `sessions.launch` fixes `false`; imported Sessions are meant to be continued |

## 10. Rule check

- [Design rules §1](../../architecture/rust-agent/principles.md): one owner per state — this part
  owns imported history writes and nothing else; the renderer, context and query stay unaware.
- [ADR 002](../../adr/002-plugin-scope.md) D1–D5: process scope, one row, data-face contract in
  neutral form, no adapter layer, the Rust binding calls the same operations in-process.
- Ablation: the module earns its place only if a second adapter exists. Slice 1 (Migration on the
  face, golden-identical) is a refactor with no new behavior; slice 2 (a foreign adapter) is what
  proves the seam. If only one adapter ever exists, the extraction should be reverted.
