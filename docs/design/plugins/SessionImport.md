# SessionImport

Overall design: [overview](../overview.md). Scope: process ([ADR 002](../../adr/002-plugin-scope.md) D1).
Rules: [design rules](../../architecture/rust-agent/principles.md), [plugin contract](../plugin-contract.md)
([ADR 006](../../adr/006-plugin-contract.md)), [session access](../contracts/session-access.md).
Issue: [#2585](https://github.com/arcships/dim/issues/2585). Delivery status belongs in the issue.

A foreign conversation cannot become native history today except through [Migration](Migration.md),
whose writer is private to its own task engine and source. SessionImport turns that writer into a
contract: a source-agnostic module that receives a canonical transcript as data and produces the
Session's facts. Parsing stays with the importer; writing, provenance, refusals and idempotency live
here once.

## 1. Layer, and why not a plugin face

The deliverable is a **core crate**, `crates/dim-import`, whose face any caller reaches in process
(the Rust API) or across languages (the `sessionImport` data face). It is not a face that a plugin
provides:

- `timeline.append` rejects the core domains (`input`, `step`, `model`, `turn`), so a plugin cannot
  write history, by design ([plugin contract §5.1](../plugin-contract.md#51-timeline-facts));
- the writer needs the store, which a plugin does not own.

So the part that writes imported history must itself be an owner. What a plugin *can* do is call the
face with data, which is exactly what the second adapter does.

## 2. Use and scope

| Caller | Uses | Why |
| --- | --- | --- |
| [Migration](Migration.md) | the conversion only | Its legacy reader keeps the SQLite parsing, settings, providers, accounts, scheduler, task engine, ledger and terminal; it hands each Session's records to the module |
| Source importers (any language) | `preview`, `apply` | Parse one foreign format into the transcript; the first foreign adapter is OpenWebUI |
| CLI | both, through the importer | One command per export file |

Owned here: the transcript contract, fact synthesis including tool pairing and the context baseline,
per-source provenance, refusals, and identity/digest outcomes.

Not owned here: reading a source format, source discovery, import UI, task records, credential
handling, any model call, approval or usage measurement — and, until [#2455](https://github.com/arcships/dim/issues/2455)
is accepted, the publish step itself (§7).

Not a Capability: it folds no branch state and rebuilds nothing.

## 3. The canonical transcript

The contract at the seam is data, versioned, with no prose and no heuristics. It carries native
parts, because the imported context baseline replays each record verbatim:

```text
ImportedSession {
  version,
  source, sourceId,              // identity, e.g. "openwebui", the chat id
  cwd, title?, model?,
  provenance?,                   // §4; absent: the module's own names
  records: [ Record ]
}
Record {
  role: user | assistant | tool,
  at: unix millis,
  sourceId,                      // the source message id
  inContext,                     // default true
  parts: [ MessagePart ],        // the native part type
  content?                       // the original MessageContent, when the source has one
}
```

Tool calls and results pair by call id, and a call id may be used again once its result settled. A
record that cannot be expressed — a result naming a call that is still open or was never issued, a
part the native history has no room for — is refused by kind with its index (§8); it is never
flattened, truncated or dropped.

## 4. Provenance belongs to the source

A source that predates this contract already writes names other readers may depend on: Migration
opens its history with `migration/imported`, tags facts `migration:legacy-import` and
`legacy-message:{id}`, and records its baseline under strategy `migration`. Those names are part of
its existing output, so the transcript carries them: `Provenance { event, data, tag, recordTag,
strategy, label }`. A new source leaves the field out and gets `import/imported`, `import:{source}`,
`import-record`, and `strategy`/`label` equal to its source name.

## 5. The face

`sessionImport` is a process service: a catalog name and a `HostDispatch` at `host_key("sessionImport")`,
so a TypeScript or Python row calls it by name with JSON data and adds no binding of its own.

```text
sessionImport.preview(ImportedSession) -> { session, refusals: [ { record, kind } ] }
sessionImport.apply(ImportedSession)   -> { sessionId, outcome: imported | already_imported | conflict }
```

`preview` writes nothing and answers what the Session would contain and which records it refuses —
the same refusals, by the same kind and record, that `apply` reports. `apply` commits one Session per
call: Session, facts, provenance and receipt together.

## 6. Identity, receipts and conflicts

`source` + `sourceId` is the identity. The transcript's digest is the content: a repeat with the same
identity and digest answers `already_imported` and writes nothing; the same identity with a different
digest answers `conflict` and writes nothing. Receipts are private persisted data in the existing
generic document store, as Migration's are, and they survive the deletion of the Session they name: a
retry after the user deleted the target answers `Deleted` and does not resurrect it.

## 7. Who publishes the Session

The offline writer Migration uses takes an exclusive lease on `dimcode.sqlite.lock`, so a running
daemon cannot share it. Two callers therefore stay distinct:

- **Offline (Migration today).** The module converts and the caller's leased store publishes, as
  Migration does now.
- **Online (the goal).** The module validates and converts; SessionStore accepts and publishes,
  committing history, catalog, ownership and receipt atomically. [#2455](https://github.com/arcships/dim/issues/2455)
  proposes `prepareSession` / `stageSessionBatch` / `publishSession`; this design does not invent a
  second publish path and waits for that owner. Acceptance then includes two concurrent imports of one
  identity, a commit whose reply is lost, and a retry that lands on the same target while clients see
  zero or one complete Session.

## 8. What the Session looks like

Creation composes the ordinary configuration. Imported Sessions take `origin: unknown`, which the
default catalog page already lists, and the `SessionConfig.interactive` default of `true`
([classification](../appserver/session-classification.md), [session access §A.1](../contracts/session-access.md));
a source that must be classified otherwise is the classification owner's decision. The `cwd` is the
caller's, and project authorization is the ordinary `session.create` check.

The facts are the ones Migration writes today, and the ordinary renderer, context read, compaction
and query see nothing special:

```text
{provenance}                        // §4
input/message (append) + input/applied + input/consumed     per user record
step/text | step/thinking, model/content, model/output-end  per assistant record
step/tool-use-start, step/tool-use, step/tool-result        per tool record, paired by call id
context/compact + context/compaction-start + context/compaction   once, over the records
```

Turn boundaries are not part of it. Each fact carries its source timestamp and the record's batch;
no model request, tool dispatch, approval, permission decision or usage measurement is produced, and
no historical tool runs.

## 9. Verification

- Migration on the module: the existing flow tests pass unchanged, and a golden check compares the
  event sequence, source times, batches and tags against the values the old writer produced; dynamic
  ids are checked for referential integrity, not equality.
- The two call-id fixtures: reuse after a settled result is accepted and every result keeps the turn
  that issued it; a second call while the first is open is refused as `DuplicateCallId` on records
  `{i}`, by `preview` and `apply` alike, with no Session and no completion receipt.
- A foreign fixture with tool results imports into a Session listed in the default catalog, and one
  submitted sentence produces a first model request in which every role, content and pair appears
  exactly once, with no historical tool dispatch.
- Idempotency: a second `apply` answers `already_imported`; a mutated transcript answers `conflict`.

## 10. Rejected alternatives

- **A second source inside `dim-migration`.** Keeps the writer private, so the next source is again a
  product change; the seam stays hypothetical.
- **An owner-provided write operation on `timeline`.** Would let any plugin write core domains and
  abandon the ownership rule in [plugin contract §5.1](../plugin-contract.md#51-timeline-facts).
- **A plugin-provided data face.** Cannot hold the store; §1.

Fallback: if no second adapter follows, this extraction is reverted — one adapter does not justify a
seam.

## 11. Rule check

- [Design rules §1](../../architecture/rust-agent/principles.md): one owner per state; the renderer,
  context and query stay unaware.
- [ADR 002](../../adr/002-plugin-scope.md) D1–D5: process scope, one row, contracts in neutral form,
  no adapter layer, the Rust binding calls the same operations in-process.
- Ablation: the module's only justification is the second adapter (§10).
