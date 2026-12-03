# Thread overview inventories

Scope: Session and branch read surfaces, with process-owned source records and Collaboration history as their existing owners.
Issue: [#2514](https://github.com/arcships/dim/issues/2514). Delivery status belongs in the issue.

This is the owner design for the bounded reads used by Desktop, Web and TUI thread overviews. The
first delivery is split into [#2511](https://github.com/arcships/dim/issues/2511), which supplies
sources and generated media, and [#2512](https://github.com/arcships/dim/issues/2512), which supplies
finished delegation history. Those issues own their concrete method names, wire fields and cursor
encoding. This document fixes the shared behavior without prescribing those bindings.

## Use and scope

A newly attached client needs a compact, read-only account of what a Session consumed, produced and
delegated. It must not scan all history, maintain a device-local ledger or read daemon files. The App
Server serves bounded projections over facts already owned by SessionStore/Attachments and
Collaboration:

- **Sources and outputs:** one Session-scoped read covers ordinary uploaded attachments, screenshots
  and generated media when an existing readable reference is recorded. It returns metadata and a
  stable reference for the existing attachment or image-read operation, never file bytes.
- **Finished delegations:** a separate Collaboration-owned read covers terminal delegation records.
  A client may combine this page with the existing running-member baseline, but the two owners remain
  separate and no general overview store is introduced.

The reads are available to any authorized client (Desktop, Web, TUI and future clients), not only to
one UI. They are not replacements for `session.history`, attachment/image reads, member attach/history,
`session.exec.*`, or live notices. Branch titles, external web/MCP usage, PR watches and source-control
state are outside this first cut. `session.branch.get` remains the existing on-demand source for a
branch's `purpose`.

No new Capability, Timeline fact, business database, client persistence or model-context path is
created. The implementation remains in each current owner: App Server only dispatches the public
read, SessionStore/Attachments projects source facts, and Collaboration projects its own terminal
facts.

## Own contract and dependencies

### Shared read contract

Both inventories are read-only and use the existing Session/branch authorization boundary. A request
names the Session and, where applicable, a branch. The server rejects an unknown or unauthorized
identity before reading rows. It does not infer authorization from a file id, child Session id or
cursor supplied by the caller.

The first page establishes a server-chosen, immutable `through` cutoff. The response carries that
cutoff and an opaque continuation cursor when more rows exist. Every later page must present the
cursor and the same cutoff; the server rejects a cursor with the wrong inventory, Session, branch or
cutoff rather than silently restarting. A cursor is a position, not a durable identity and has no
meaning across a new Session authorization context. The cursor and cutoff needed for a subsequent
request are present in the machine-readable response/content used by the client; no client parses
implementation details.

Rows are returned in a deterministic newest-first order (with a stable tie-breaker owned by the
producer). The cutoff excludes facts published after the first page, so reconnecting and replaying the
same bounded read cannot interleave new rows. Empty pages are valid when the cutoff contains no rows;
`done` (or the owner-equivalent terminal indication) is authoritative. Limits are bounded by the
owner's contract and invalid values fail fast. Cancellation stops the read without creating a fact.

Each row retains the source Session/branch and a stable originating message, turn, request or tool
identity when that fact exists. Missing provenance is omitted, not guessed. Rows are projections of
facts already committed by their owner; a partially written operation cannot appear as a completed
row. The owner may omit a row whose required correlation is not yet settled and expose it after a
later page/cutoff.

### Sources and outputs (Attachments/SessionStore owner)

The unified source read includes only source kinds for which the owner has a recorded fact and a
supported existing read path. The initial kinds are:

- user-uploaded/session files, retaining the existing `fileId` and metadata;
- screenshots or other generated media with the existing image/file reference and its originating
  message or tool call;
- generated media whose bytes are already represented by a readable Session file or image attachment.

The row may include name, MIME type, size, timestamp, source message/turn or tool call, and a kind
chosen by the owner. It never promises that a Markdown path in old message text is an attachment:
historical hand-written paths remain ordinary message content. A newly submitted ordinary file may
therefore retain its file id while preserving the existing text presentation. The read does not
crawl or classify arbitrary message prose and does not include web/MCP result contents in this cut.

The returned reference is accepted by the already published `attachment.read` or
`sessions.read_image_attachment`-style operation. The inventory does not replace those operations,
return bytes, mint a second file identity or grant access beyond the Session authorization that owns
the reference. A row whose media has no stable readable reference is not fabricated; the owner keeps
its existing history representation.

The read covers loaded/recorded owner facts, not a promise to scan every historical message. The
owner's implementation may use the fixed history window and recorded attachment identity described
by [CLI attachment input](../cli-attachment-input.md) and [Session files](session-files.md). Clients
must label an unavailable historical item as outside the inventory rather than silently treating a
path string as a file.

### Finished delegation history (Collaboration owner)

The Collaboration read projects terminal delegation facts using the existing
`session.collaboration.finished` semantics: a successful `collaboration/result` or an explicitly
failed delivery is terminal; an in-flight request is not silently represented as finished. Each row
retains the request identity and, when recorded, the parent branch, child Session, member/agent
identity, task title, model/provider fact, start/end timestamps, terminal status and the originating
request event id. Fields absent from the durable fact remain absent; the read does not invent a model,
child Session or completion time for a failed delivery that never created one.

Correlation is by the parent branch and the `collaboration/request` event identity. Two requests to
the same member are two rows. A client can merge these rows with the existing `runningSubagents`
baseline and live notices by request/event identity; it must not deduplicate solely by member id.
Child conversation content continues through the existing authorized attach/history read. This
inventory returns no transcript and does not change Collaboration's execution, cancellation or result
semantics.

The existing bounded recent-finished behavior remains compatible for old daemons. New clients discover
method support through the existing method/feature discovery and use the paged read when available.
When it is unavailable, they may show the already loaded window or the existing recent terminal
projection, clearly bounded rather than claiming a complete history. They do not fall back to a full
history scan or a client-side persistent index.

### Lifecycle, recovery and authorization

An attachment, reconnect or Session switch gets a fresh local projection identity. In-flight page
replies for a detached or replaced identity are discarded. A reconnect starts a new bounded read and
must not reuse a cursor from another authorization context; within one valid attachment, retries reuse
the last accepted cutoff/cursor and do not append duplicate rows. The owner may invalidate a cursor
when its retention/contract requires it; the client reports the read error and starts a new bounded
window only after a fresh request.

Reads observe committed owner facts and may run while a Session is active. Detaching a client does not
close a Session or cancel Collaboration. Session deletion/fork and file ownership continue to follow
their existing owner contracts; this design adds no cleanup path.

## Client use and compatibility

The initial page is requested after attach alongside other owner-backed inventories, without delaying
message input or model/tool operation. Desktop's sources/outputs panel, Web workspace and TUI task or
member panels use the same projection and paging rules. They may render live running items from the
existing notices/baseline, then replace or settle them when a terminal row arrives. A terminal row is
not a second live event and should be keyed by its owner identity plus request/event identity.

A client must preserve the opaque cutoff and cursor exactly, stop at the owner's terminal indication,
and avoid assuming that a page fills a visual viewport. It must handle sparse pages, duplicate delivery
of an already accepted page, reconnect, branch-specific authorization failure, and rows that have no
optional provenance. It must not use a file reference from one Session to read another Session's file.

The existing history, attachment, image, Collaboration, branch-directory and live-notice contracts
remain unchanged except where #2511 or #2512 explicitly extends their owner's public read. Old
servers continue to serve their existing bounded methods. No protocol version is silently reused for
an incompatible persistence format; no persistent schema is added by this owner design.

## Verification

The implementation issues own flow tests for observable behavior, while this document governs the
cross-client checks:

1. A first page fixes a cutoff; later pages use that cutoff and an opaque cursor, remain deterministic
   across reconnect, and do not duplicate or skip rows across sparse pages.
2. Session/branch authorization is enforced for every page and for every returned file/image
   reference; a guessed file id or child Session id cannot cross the boundary.
3. The source read returns ordinary attachments and readable generated media through existing read
   references, preserves metadata/provenance, and does not classify old hand-written paths or return
   bytes.
4. Finished delegation rows distinguish success from failed delivery, correlate by parent branch and
   request event id, preserve one row per request, and leave unknown child/model fields absent.
5. Running and finished rows reconcile without duplicate requests; child transcript reads and live
   notices retain their existing authorization and lifecycle behavior.
6. Method discovery and the old-daemon fallback remain bounded and visibly incomplete rather than
   scanning all history.

Use isolated `--home`/`DIMCODE_HOME` for local checks. The owner implementations should reuse their
existing App Server/integration flow tests and add only tests for the new public read behavior; the
overall design needs no new persistence fixture or generated architecture graph.

## Ablation review

The unified source read is retained because uploads, screenshots and generated media share the same
Session authorization and existing byte-read references; splitting it would force clients to merge
identical paging and reconnect state. Finished delegation remains a separate read because Collaboration
owns its terminal facts and its correlation/settlement rules differ from file ownership. Fixed
cutoff plus opaque cursor is required for repeatable bounded pages; a client-local ledger, full-history
fallback, new store, transcript duplication, branch-title inference and external-tool crawling were
removed because none supplies an owner fact needed by this overview and each would weaken authorization
or recovery behavior.

## Rule check

Rules: [design rules §4](../../architecture/rust-agent/principles.md), §1, §5 and [ADR 002](../../adr/002-plugin-scope.md) D1–D5.

| Rule | Application |
| --- | --- |
| §4 rule 1, commands for another owner's state | No command or state mutation is added. Reads use each owner's existing typed/public read boundary. |
| §4 rule 2, handover | No handover is introduced; live-to-terminal reconciliation consumes already published owner facts. |
| §4 rule 3, before callbacks | Not applicable; no Timeline before callback is added. |
| §4 rule 4, core mechanism | Timeline, Dispatcher, lifecycle and Session facades remain generic. |
| §4 rule 5, atomic batch | Owners expose only committed facts; any implementation-side correlation follows the owner's existing batch/order contract. |
| §4 rule 6, model context | Inventory rows are UI reads and never enter model context. |
| §4 rule 7, public interaction | App Server dispatches only public owner reads; it does not inspect Attachment, SessionStore or Collaboration internals. |
| §4 rule 8, mechanism requirements | None. Existing bounded reads, discovery, authorization and cancellation are sufficient. |
| §4 rule 9, facts in Timeline | No UI-only inventory fact is added. Existing owner facts are projected; UI updates continue through existing notices. |
| Scope and ownership | Sources remain with SessionStore/Attachments; terminal delegation remains with Collaboration; no wiring module or overview state owner is created. |
| ADR 002 D1–D5 and ADR 008 | Scope follows state owners, no new wiring or business loader rows, contracts are language-neutral, and no accepted ADR/index status is changed. |

## Requirements raised to mechanism owners

None. #2511 and #2512 are the owner implementation slices and should update their own contracts with
concrete method names, fields, cursor encoding and flow tests. Any future need for a generic runtime
capability must be raised by that owner with the problem, rejected existing mechanisms, neutral
capability, ordering/cancellation impact and owner issue; this design does not pre-empt such a request.
