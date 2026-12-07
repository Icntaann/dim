//! #2653 §3: a fork copies every derived row identically across its 256-row
//! chunks, keeps text hits that span deltas of one request (the A2 first
//! insert rule carries the tails between chunks), and a delete leaves all 11
//! Timeline tables empty, whether the last chunk cut a row count at a
//! multiple of 256 or not. Every assertion compares rows field by field, not
//! counts, and holds on the unoptimized paths too.

use dim_agent_capabilities::file_storage::FileStoragePlugin;
use dim_agent_runtime::*;
use dim_agent_types::*;
use dim_app_server::storage::{SessionStore, SqliteStorage, SqliteTimelineStore};
use rusqlite::Connection;
use rutis::host::CtxHost;
use serde_json::{Value, json};
use std::{num::NonZeroU64, path::PathBuf, sync::Arc, time::Duration};

struct Database(PathBuf);
impl Database {
    fn new() -> Self {
        let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target/fork-delete-dedup-flow")
            .join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir_all(&directory).unwrap();
        Self(directory.join("dimcode.sqlite"))
    }
}
impl Drop for Database {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(self.0.parent().unwrap());
    }
}

fn key(session: &str, branch: &str) -> TimelineKey {
    TimelineKey {
        session_id: session.into(),
        branch_id: branch.into(),
    }
}
fn record(sequence: u64, kind: EventKind) -> StoredEvent {
    StoredEvent {
        event: Arc::new(AgentEvent {
            id: format!("event-{sequence}"),
            sequence,
            create_at: 1000 + sequence,
            tags: Some(vec!["stored".into()]),
            parent_call_id: None,
            kind,
        }),
        trace: None,
        batch_end: sequence,
    }
}
/// One `step/text` delta. Deltas of one request merge into one physical row
/// within 1000 ms of the row's start (#2632), so the deltas whose rows must
/// cross the fork's 256-row chunks create times more than a second apart.
fn delta(sequence: u64, request: &str, text: &str, create_at: u64) -> StoredEvent {
    let mut entry = record(
        sequence,
        EventKind::Text(DeltaData {
            turn_id: "turn".into(),
            request_id: request.into(),
            delta: text.into(),
        }),
    );
    Arc::make_mut(&mut entry.event).create_at = create_at;
    entry
}
async fn append(
    store: &SqliteTimelineStore,
    key: TimelineKey,
    records: Vec<StoredEvent>,
) -> Result<()> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    store.append(
        key,
        records,
        Box::new(move |result| {
            let _ = sender.send(result);
        }),
    )?;
    tokio::time::timeout(Duration::from_secs(180), receiver)
        .await
        .unwrap()
        .unwrap()
}

fn read_scope(session: &str, through: u64) -> TimelineReadScope {
    TimelineReadScope {
        key: key(session, "main"),
        through,
        segments: vec![TimelineReadSegment {
            branch_id: "main".into(),
            from: 1,
            through,
            stored_through: through,
            tail: vec![],
        }],
    }
}
fn page() -> QueryPage {
    QueryPage {
        limit: NonZeroU64::new(1000).unwrap(),
        after: None,
    }
}
/// The hits a `data.delta` text candidate finds in `session` at `through`,
/// each its position's sequence, sorted.
async fn text_hits(
    store: &SqliteTimelineStore,
    session: &str,
    through: u64,
    term: &str,
) -> Vec<u64> {
    let query = QuerySpec {
        filter: Some(QueryFilter::TextCandidate {
            field: "data.delta".into(),
            partition_by: vec!["kind".into(), "data.request_id".into()],
            terms: vec![term.into()],
        }),
        select: QuerySelect::Fields {
            fields: vec!["position.sequence".into()],
        },
        group_by: vec![],
        pick: None,
        order_by: vec![],
    };
    let reply = store
        .query(&read_scope(session, through), &query, Some(&page()))
        .await
        .unwrap();
    let QueryOutput::Rows { rows } = reply.result else {
        panic!("a text candidate query returns rows");
    };
    let mut hits = rows
        .into_iter()
        .map(|row| {
            let QueryValue::Value { value } = &row.values[0] else {
                panic!("a position projects a value");
            };
            value.as_u64().unwrap()
        })
        .collect::<Vec<_>>();
    hits.sort_unstable();
    hits
}

/// The FTS rows of `session` that match `term` exactly, their text rows'
/// sequences: the stored documents, tail concatenation included, without the
/// query layer's candidate superset.
fn fts_hits(connection: &Connection, session: &str, term: &str) -> Vec<u64> {
    let grams = term
        .as_bytes()
        .windows(3)
        .map(|gram| format!("\"{}\"", std::str::from_utf8(gram).unwrap()))
        .collect::<Vec<_>>()
        .join(" AND ");
    let rows = connection
        .prepare(
            "SELECT t.sequence FROM timeline_text_fts \
             JOIN timeline_text t ON t.id=timeline_text_fts.rowid \
             WHERE timeline_text_fts MATCH ?1 AND t.session_id=?2 AND t.property='data.delta' \
             ORDER BY t.sequence",
        )
        .unwrap()
        .query_map([grams, session.into()], |row| row.get::<_, i64>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    rows.into_iter().map(|sequence| sequence as u64).collect()
}

/// The 11 large Timeline tables a fork copies and a delete cleans.
const TIMELINE_TABLES: &[&str] = &[
    "timeline_output_ids",
    "timeline_member_roots",
    "timeline_member_origins",
    "timeline_member_terminals",
    "timeline_member_nodes",
    "timeline_text",
    "timeline_text_tails",
    "timeline_snapshots",
    "timeline_events",
    "timeline_content",
    "timeline_array_elements",
];

/// The rows of `table` for `session`, every column but the name columns,
/// sorted. `through` bounds the rows that copy from the source's `main`, so
/// the fork's own `session/forked` row and its text candidate stay out of
/// the comparison. The member tables' internal node ids differ between a
/// source and its fork (each tree earns its own ids), so their rows compare
/// by the values the ids stand for: a root by its node's sequence, a node by
/// its sequence, height and the sequences of its children.
fn table_rows(connection: &Connection, table: &str, session: &str, through: u64) -> Vec<String> {
    let sql = match table {
        "timeline_member_nodes" => {
            "SELECT n.sequence || ':' || n.height || ':' || IFNULL(le.sequence,-1) || ':' || IFNULL(ri.sequence,-1) \
             FROM timeline_member_nodes n \
             LEFT JOIN timeline_member_nodes le ON le.id=n.left_id \
             LEFT JOIN timeline_member_nodes ri ON ri.id=n.right_id \
             WHERE n.session_id=?1 ORDER BY 1"
                .into()
        }
        "timeline_member_roots" => {
            "SELECT branch_id || ':' || index_id || ':' || hex(group_key) || ':' || sequence || ':' || \
             IFNULL((SELECT sequence FROM timeline_member_nodes WHERE id=timeline_member_roots.root_id),-1) \
             FROM timeline_member_roots WHERE session_id=?1 ORDER BY 1"
                .into()
        }
        _ => {
            let columns = connection
                .prepare(&format!("PRAGMA table_info({table})"))
                .unwrap()
                .query_map([], |row| row.get::<_, String>(1))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap();
            let projection = columns
                .iter()
                .filter(|column| column.as_str() != "session_id" && column.as_str() != "id")
                .map(|column| format!("quote({column})"))
                .collect::<Vec<_>>()
                .join("||':'||");
            let bound = if matches!(table, "timeline_events" | "timeline_text") {
                format!(" AND sequence<={through}")
            } else {
                String::new()
            };
            format!("SELECT {projection} FROM {table} WHERE session_id=?1{bound} ORDER BY 1")
        }
    };
    connection
        .prepare(&sql)
        .unwrap()
        .query_map([session], |row| row.get(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
}

/// A model/call carrying message references (content refs, member origin).
fn call(sequence: u64) -> StoredEvent {
    record(
        sequence,
        EventKind::ModelCall(ModelCallData {
            turn_id: "turn".into(),
            request_id: format!("call-{sequence}"),
            request: Arc::new(ModelRequest::new(
                "mock",
                "test",
                vec![
                    Message::text(Role::User, "one"),
                    Message::text(Role::User, "two"),
                ],
            )),
            configuration: None,
            prompt: None,
            failure_chain: None,
        }),
    )
}

/// An extension row whose `data.changes` array exceeds 4096 bytes, so the
/// writer stores it as `timeline_array_elements` plus `array-element` content
/// rows and the stored record carries an array reference.
fn array_row(sequence: u64) -> StoredEvent {
    let changes: Vec<Value> = (0..12)
        .map(|index| json!({"index": index, "blob": "z".repeat(512)}))
        .collect();
    record(
        sequence,
        EventKind::Extension(
            ExtensionEvent::new("rows", "array", json!({"changes": changes})).unwrap(),
        ),
    )
}

/// Builds a 601-row session whose rows split over the fork's three copy
/// chunks: `long` deltas at 201 (chunk 1), 256 (the last row of chunk 1),
/// 301 and 512 (chunk 2, 512 its last row) and 601 (chunk 3), so their
/// indexed text accumulates in tails across chunk boundaries. One input
/// message pair and one model/call cover the member paths, the extension row
/// covers arrays, and snapshots at 100 and 400 cover the snapshot copy.
struct SourceFixture {
    _database: Database,
    db: Arc<SqliteStorage>,
    sessions: SessionStore,
    store: Arc<SqliteTimelineStore>,
}
async fn build_source() -> SourceFixture {
    let database = Database::new();
    let root = rutis::Ctx::root().unwrap();
    let directory = database.0.parent().unwrap().canonicalize().unwrap();
    (&root.plugin(FileStoragePlugin::new(vec![directory])))
        .await
        .unwrap();
    let db = SqliteStorage::open(database.0.clone()).unwrap();
    let sessions = SessionStore::new(db.clone(), root, 0);
    let store = SqliteTimelineStore::new(db.clone());
    store
        .create_session("source", &SessionConfig::default())
        .await
        .unwrap();
    // One record per append call, so every row is its own physical row and
    // the copy's chunks cut at known sequences.
    for sequence in 1..=601u64 {
        let event = if sequence == 201 {
            delta(sequence, "long", "coral-", 220_100)
        } else if sequence == 256 {
            delta(sequence, "long", "reef-", 225_600)
        } else if sequence == 301 {
            delta(sequence, "long", "wreath ", 230_100)
        } else if sequence == 512 {
            delta(sequence, "long", "anemone", 251_200)
        } else if sequence == 601 {
            delta(sequence, "long", "tail-end", 260_100)
        } else if sequence == 255 {
            record(
                sequence,
                EventKind::InputMessage(InputMessageData::text("pin this", None)),
            )
        } else if sequence == 257 {
            record(
                sequence,
                EventKind::InputConsumed(InputConsumedData {
                    input_id: "event-255".into(),
                }),
            )
        } else if sequence == 258 {
            call(sequence)
        } else if sequence == 400 {
            array_row(sequence)
        } else {
            delta(
                sequence,
                &format!("fill-{sequence}"),
                &format!("filler-alpha-{sequence:03} "),
                1000 + sequence,
            )
        };
        append(&store, key("source", "main"), vec![event])
            .await
            .unwrap();
        if matches!(sequence, 100 | 400) {
            store
                .save_snapshot(
                    &key("source", "main"),
                    RecoverySnapshot {
                        sequence,
                        event_id: format!("event-{sequence}"),
                        interpreter: "dim/context-projection/v4".into(),
                        state: "state".into(),
                    },
                )
                .await
                .unwrap();
        }
    }
    SourceFixture {
        _database: database,
        db,
        sessions,
        store,
    }
}

/// A fork copies every derived row of a multi-chunk session identically, and
/// text hits that span deltas of one request across chunk boundaries hold on
/// the fork.
#[tokio::test]
async fn a_fork_copies_chunked_derived_rows_identically_and_keeps_cross_delta_hits() {
    let fixture = build_source().await;
    let connection = Connection::open(&fixture._database.0).unwrap();
    // The fixture's rows really split the way the search assertions assume:
    // 601 physical rows, and `anemonetail` only becomes one run in the text
    // of the row at 601, from the tail of the delta at 512.
    let physical: Vec<i64> = connection
        .prepare("SELECT sequence FROM timeline_events WHERE session_id='source' AND branch_id='main' ORDER BY sequence")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(physical.len(), 601);
    // The stored documents pin the tail path: `coral-reef` spans two deltas
    // of one request and reaches every later document of the request, while
    // `anemonetail` becomes one run only in the document at 601, whose tail
    // crossed the copy's chunk boundary at 512.
    for (term, expected) in [
        ("filler-alpha-123", vec![123u64]),
        ("coral-reef", vec![256, 301, 512, 601]),
        ("anemonetail", vec![601]),
    ] {
        assert_eq!(
            fts_hits(&connection, "source", term),
            expected,
            "term {term:?} reaches exactly its tail-carrying documents"
        );
    }

    let config = fixture
        .sessions
        .session_config_text("source")
        .await
        .unwrap()
        .unwrap();
    fixture
        .sessions
        .fork_session("source", "fork", 601, &config)
        .await
        .unwrap();

    // Rows copied through the cut equal the source's row for row, in every
    // derived table.
    for table in TIMELINE_TABLES {
        assert_eq!(
            table_rows(&connection, table, "fork", 601),
            table_rows(&connection, table, "source", 601),
            "{table} must be copied row for row through the cut"
        );
    }
    let forked_extra: Vec<String> = connection
        .prepare("SELECT sequence || ':' || kind FROM timeline_events WHERE session_id='fork' AND sequence>601 ORDER BY sequence")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(forked_extra, ["602:session/forked"]);

    // The stored documents of the fork equal the source's, tail
    // concatenation included, so an `anemonetail` search reaches the same
    // document on both.
    for term in ["filler-alpha-123", "coral-reef", "anemonetail"] {
        assert_eq!(
            fts_hits(&connection, "fork", term),
            fts_hits(&connection, "source", term),
            "term {term:?} must reach the same documents on the fork"
        );
    }
    // The query layer's candidate superset (matched partitions plus every
    // non-delta row, which the search consumer verifies away) is identical
    // on the fork.
    let non_delta = vec![255u64, 257, 258, 400];
    for (term, delta_partition) in [
        ("filler-alpha-123", vec![123u64]),
        ("coral-reef", vec![201, 256, 301, 512, 601]),
        ("anemonetail", vec![201, 256, 301, 512, 601]),
    ] {
        let mut expected = delta_partition.clone();
        expected.extend(&non_delta);
        expected.sort_unstable();
        assert_eq!(
            text_hits(&fixture.store, "source", 601, term).await,
            expected,
            "term {term:?} candidate hits"
        );
        assert_eq!(
            text_hits(&fixture.store, "fork", 601, term).await,
            expected,
            "term {term:?} candidate hits on the fork"
        );
    }

    drop(connection);
    fixture.db.close().await.unwrap();
}

/// A fork whose source has no snapshots copies through the skipped snapshot
/// path, and a delete leaves all 11 Timeline tables empty whether the row
/// count cuts at a multiple of 256 (trailing empty confirm stays) or not.
#[tokio::test]
async fn a_plain_fork_keeps_hits_and_a_delete_leaves_no_timeline_rows() {
    let fixture = build_plain().await;
    let connection = Connection::open(&fixture._database.0).unwrap();
    assert_eq!(
        connection
            .query_row(
                "SELECT count(*) FROM timeline_snapshots WHERE session_id='plain'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        0,
        "the plain fixture has no snapshots"
    );
    let config = fixture
        .sessions
        .session_config_text("plain")
        .await
        .unwrap()
        .unwrap();
    fixture
        .sessions
        .fork_session("plain", "plain-fork", 256, &config)
        .await
        .unwrap();
    assert_eq!(
        text_hits(&fixture.store, "plain-fork", 256, "plain-beta-100").await,
        text_hits(&fixture.store, "plain", 256, "plain-beta-100").await,
        "the no-snapshot fork keeps its text hits"
    );
    for session in ["plain", "plain-fork"] {
        assert_eq!(
            connection
                .query_row(
                    "SELECT count(*) FROM timeline_snapshots WHERE session_id=?1",
                    [session],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap(),
            0,
            "neither plain session has snapshots"
        );
        assert!(fixture.sessions.delete_session(session).await.unwrap());
        for table in TIMELINE_TABLES {
            let remaining: i64 = connection
                .prepare(&format!("SELECT count(*) FROM {table} WHERE session_id=?1"))
                .unwrap()
                .query_row([session], |row| row.get(0))
                .unwrap();
            assert_eq!(
                remaining, 0,
                "{table} must be empty after deleting {session}"
            );
        }
    }
    drop(connection);
    fixture.db.close().await.unwrap();
}

/// A fork interrupted after its first chunk cleans its committed rows up, and
/// the same fork id retries without a UNIQUE collision and lands on the same
/// rows a fork that was never interrupted made.
#[tokio::test]
async fn an_interrupted_fork_cleanup_and_retry_match_a_fresh_fork() {
    let fixture = build_source().await;
    let connection = Connection::open(&fixture._database.0).unwrap();
    let config = fixture
        .sessions
        .session_config_text("source")
        .await
        .unwrap()
        .unwrap();
    fixture
        .sessions
        .fork_session("source", "reference", 601, &config)
        .await
        .unwrap();
    // The failing insert aborts the second copy chunk, after the first chunk
    // committed (the copy's chunks are 256 rows).
    connection
        .execute_batch(
            "CREATE TRIGGER fail_fork_chunk BEFORE INSERT ON timeline_events \
             WHEN NEW.session_id='fork' AND NEW.sequence>256 \
             BEGIN SELECT RAISE(ABORT, 'injected fork failure'); END",
        )
        .unwrap();
    let failed = fixture
        .sessions
        .fork_session("source", "fork", 601, &config)
        .await;
    assert!(matches!(failed, Err(AgentError::Storage(_))), "{failed:?}");
    connection
        .execute_batch("DROP TRIGGER fail_fork_chunk")
        .unwrap();
    // The failed fork's own rows are gone, so the retry's fresh INSERTs
    // cannot collide with them.
    for table in TIMELINE_TABLES {
        let remaining: i64 = connection
            .prepare(&format!(
                "SELECT count(*) FROM {table} WHERE session_id='fork'"
            ))
            .unwrap()
            .query_row([], |row| row.get(0))
            .unwrap();
        assert_eq!(remaining, 0, "{table} must be empty after the cleanup");
    }
    fixture
        .sessions
        .fork_session("source", "fork", 601, &config)
        .await
        .unwrap();
    for table in TIMELINE_TABLES {
        assert_eq!(
            table_rows(&connection, table, "fork", 601),
            table_rows(&connection, table, "reference", 601),
            "{table} must match a fork that was never interrupted"
        );
    }
    for term in ["coral-reef", "anemonetail"] {
        assert_eq!(
            text_hits(&fixture.store, "fork", 601, term).await,
            text_hits(&fixture.store, "reference", 601, term).await,
            "term {term:?} hits must match on the retried fork"
        );
    }
    drop(connection);
    fixture.db.close().await.unwrap();
}

/// The no-snapshot fixture: exactly 256 rows, so the delete's last chunk is
/// full (a trailing empty confirm transaction still runs), and no snapshots,
/// so the fork's snapshot copy loop is skipped entirely.
struct PlainFixture {
    _database: Database,
    db: Arc<SqliteStorage>,
    sessions: SessionStore,
    store: Arc<SqliteTimelineStore>,
}
async fn build_plain() -> PlainFixture {
    let database = Database::new();
    let root = rutis::Ctx::root().unwrap();
    let directory = database.0.parent().unwrap().canonicalize().unwrap();
    (&root.plugin(FileStoragePlugin::new(vec![directory])))
        .await
        .unwrap();
    let db = SqliteStorage::open(database.0.clone()).unwrap();
    let sessions = SessionStore::new(db.clone(), root, 0);
    let store = SqliteTimelineStore::new(db.clone());
    store
        .create_session("plain", &SessionConfig::default())
        .await
        .unwrap();
    for sequence in 1..=256u64 {
        append(
            &store,
            key("plain", "main"),
            vec![delta(
                sequence,
                &format!("plain-{sequence}"),
                &format!("plain-beta-{sequence:03} "),
                1000 + sequence,
            )],
        )
        .await
        .unwrap();
    }
    PlainFixture {
        _database: database,
        db,
        sessions,
        store,
    }
}
