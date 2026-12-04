use super::*;
use crate::storage::{
    PostgresTimelineStore,
    backup::lock_database,
    postgres::import::{import_locked, import_postgres},
};
use dim_agent_capabilities::timeline_tree::SessionTreeExt;
use dim_agent_runtime::{
    AgentBuilder, AgentConfig, BranchDirectoryState, TimelineStoreBinding, testing::MinimalHost,
};
use dim_agent_runtime::{StoredEvent, TimelineKey};
use dim_agent_types::BranchEndedData;
use dim_agent_types::{
    AgentEvent, BranchCreateAt, BranchCreateData, BranchSource, EventKind, InputMessageData,
    RecoverySnapshot,
};

async fn publish(store: &SqliteTimelineStore, key: &TimelineKey, kinds: Vec<EventKind>) {
    let head = store.head(key).await.unwrap();
    let end = head + kinds.len() as u64;
    let rows = (head + 1..)
        .zip(kinds)
        .map(|(sequence, kind)| StoredEvent {
            event: Arc::new(AgentEvent {
                id: format!("{}-{sequence}", key.branch_id),
                sequence,
                create_at: sequence,
                tags: None,
                parent_call_id: None,
                kind,
            }),
            trace: None,
            batch_end: end,
        })
        .collect();
    let (sent, done) = tokio::sync::oneshot::channel();
    store
        .append(key.clone(), rows, Box::new(move |r| sent.send(r).unwrap()))
        .unwrap();
    done.await.unwrap().unwrap();
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database URI in DIM_TEST_POSTGRES_URL_FILE"]
async fn sqlite_import_rolls_back_retries_and_keeps_history_and_shared_files() {
    let config =
        std::env::var_os("DIM_TEST_POSTGRES_URL_FILE").expect("DIM_TEST_POSTGRES_URL_FILE");
    let admin = PostgresStorage::open_url_file(Path::new(&config))
        .await
        .unwrap();
    let schema = format!("import_{}", uuid::Uuid::new_v4().simple());
    let admin_client = admin.client().await.unwrap();
    admin_client
        .batch_execute(&format!("CREATE SCHEMA {schema}"))
        .await
        .unwrap();
    let connection = std::fs::read_to_string(config).unwrap();
    let mut url = url::Url::parse(connection.trim()).expect("expected a PostgreSQL URI");
    url.query_pairs_mut()
        .append_pair("options", &format!("-csearch_path={schema}"));
    let pg = PostgresStorage::open(url.as_str()).await.unwrap();
    let client = pg.client().await.unwrap();
    assert_eq!(
        client
            .query_one("SELECT current_schema()::text", &[])
            .await
            .unwrap()
            .get::<_, String>(0),
        schema
    );

    let fixture = Fixture::new().await;
    fixture.session("origin").await;
    fixture.session("fork").await;
    let database = fixture.home.join("dimcode.sqlite");
    let marker = fixture.home.join("dimcode.sqlite.session-store");
    assert!(
        import_postgres(&database, &pg)
            .await
            .unwrap_err()
            .to_string()
            .contains("lock")
    );
    let attachment = fixture
        .put("origin", CancellationToken::new())
        .await
        .unwrap();
    let main = TimelineKey {
        session_id: "origin".into(),
        branch_id: "main".into(),
    };
    let child = TimelineKey {
        branch_id: "child".into(),
        ..main.clone()
    };
    let input = || EventKind::InputMessage(InputMessageData::text("content\0保留", None));
    publish(
        &fixture.timeline,
        &main,
        (0..130).map(|_| input()).collect(),
    )
    .await;
    publish(
        &fixture.timeline,
        &main,
        vec![EventKind::BranchCreate(BranchCreateData {
            at: BranchCreateAt::Sequence { sequence: 130 },
            source: BranchSource::Host {
                operation_id: "fork".into(),
            },
            branch: "child".into(),
            prompt: "fork here".into(),
            title: None,
        })],
    )
    .await;
    publish(&fixture.timeline, &child, vec![input()]).await;
    let snapshot = RecoverySnapshot {
        sequence: 1,
        event_id: "child-1".into(),
        interpreter: "test".into(),
        state: "snapshot\0state".into(),
    };
    fixture
        .timeline
        .save_snapshot(&child, snapshot.clone())
        .await
        .unwrap();
    let history = fixture
        .timeline
        .read_page(&main, 0, 1000, 131)
        .await
        .unwrap();
    let child_history = fixture.timeline.read_page(&child, 0, 1, 1).await.unwrap();
    publish(
        &fixture.timeline,
        &main,
        vec![EventKind::BranchCreate(BranchCreateData {
            at: BranchCreateAt::Sequence { sequence: 131 },
            source: BranchSource::Host {
                operation_id: "titled".into(),
            },
            branch: "titled".into(),
            prompt: "titled prompt\nsecond line".into(),
            title: Some("ci watch".into()),
        })],
    )
    .await;
    let titled_history = fixture
        .timeline
        .read_page(&main, 0, 1000, 132)
        .await
        .unwrap();
    let log = fixture.home.join("command-output/origin/tools.log");
    std::fs::create_dir_all(log.parent().unwrap()).unwrap();
    std::fs::write(&log, "original output").unwrap();
    fixture
        .files
        .register("origin".into(), log.clone())
        .await
        .unwrap();
    fixture.connection().execute_batch(
        "INSERT INTO session_grants VALUES ('origin','/tmp/import','dir','read');
         INSERT INTO session_file_owners SELECT 'fork',file_id FROM session_file_owners WHERE session_id='origin';
         INSERT INTO session_output_owners SELECT 'fork',path FROM session_output_owners WHERE session_id='origin';
         INSERT INTO worktree_directories VALUES('/repo','/checkout',NULL);
         INSERT INTO session_worktrees VALUES('origin','/repo','/checkout','/sub',NULL);
         INSERT INTO session_launch_keys VALUES('old-launch','fingerprint',NULL,NULL,NULL,1,7);
         INSERT INTO agents VALUES('existing','{}',1,NULL);
         INSERT INTO session_owners VALUES('origin','existing',4);
         UPDATE agent_sessions SET config=json_set(config,'$.collaborationRole','member'), leader_session_id='origin' WHERE session_id='fork';
         DELETE FROM session_catalog WHERE session_id='fork';"
    ).unwrap();
    fixture
        .connection()
        .execute(
            "INSERT INTO session_metadata VALUES('origin',7,?1,'manual')",
            ["title\0标题"],
        )
        .unwrap();
    fixture.files.close().await;
    fixture.timeline.close().await.unwrap();
    fixture.db.close().await.unwrap();

    // An independent target record, even without a live Session, prevents import.
    client
        .batch_execute("INSERT INTO worktree_directories VALUES ('occupied','occupied',NULL)")
        .await
        .unwrap();
    assert!(
        import_postgres(&database, &pg)
            .await
            .unwrap_err()
            .to_string()
            .contains("empty store")
    );
    client
        .batch_execute("DELETE FROM worktree_directories WHERE root='occupied'")
        .await
        .unwrap();
    // Reject COMMIT after the local marker has been written.
    client
        .batch_execute(
            "CREATE FUNCTION reject_import_commit() RETURNS trigger LANGUAGE plpgsql AS
             $$ BEGIN RAISE EXCEPTION 'test commit failure'; END $$;
             CREATE CONSTRAINT TRIGGER reject_import_commit AFTER INSERT ON sqlite_import
             DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION reject_import_commit();",
        )
        .await
        .unwrap();
    assert!(import_postgres(&database, &pg).await.is_err());
    assert!(marker.is_file());
    let rolled_back: bool = client
        .query_one(
            "SELECT NOT EXISTS(SELECT 1 FROM agent_sessions)
             AND NOT EXISTS(SELECT 1 FROM session_files)
             AND NOT EXISTS(SELECT 1 FROM sqlite_import)",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert!(rolled_back);
    client
        .batch_execute("DROP FUNCTION reject_import_commit() CASCADE")
        .await
        .unwrap();
    // The retry proves there is no receipt, then fails before attempting another
    // commit. Normal SQLite can reopen after that confirmed rollback.
    let native = fixture.connection();
    native
        .execute(
            "UPDATE timeline_branches SET sequence=9 WHERE branch_id='child'",
            [],
        )
        .unwrap();
    assert!(import_postgres(&database, &pg).await.is_err());
    assert!(!marker.exists());
    SqliteStorage::open(database.clone())
        .unwrap()
        .close()
        .await
        .unwrap();
    native
        .execute(
            "UPDATE timeline_branches SET sequence=1 WHERE branch_id='child'",
            [],
        )
        .unwrap();
    // Release the source lease immediately after the target commits, before the
    // import command can finalize the local binding.
    {
        let path = database.canonicalize().unwrap();
        let _lease = lock_database(&path).unwrap();
        assert_eq!(import_locked(&path, &pg).await.unwrap(), 2);
    }
    let startup = SqliteStorage::open(database.clone()).err().unwrap();
    assert!(
        startup
            .to_string()
            .contains("pending PostgreSQL Session import")
    );
    assert_eq!(import_postgres(&database, &pg).await.unwrap(), 2);
    let imported = client
        .query_one(
            "SELECT (SELECT count(*) FROM sqlite_import), (SELECT count(*) FROM agent_sessions)",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(imported.get::<_, i64>(0), 1);
    assert_eq!(imported.get::<_, i64>(1), 2);
    assert_eq!(std::fs::read(&marker).unwrap().len(), 16);
    native
        .execute(
            "UPDATE session_metadata SET revision=8 WHERE session_id='origin'",
            [],
        )
        .unwrap();
    assert!(
        import_postgres(&database, &pg)
            .await
            .unwrap_err()
            .to_string()
            .contains("different SQLite snapshot")
    );
    let round_trip = PostgresTimelineStore::new(pg.clone());
    for (key, expected) in [(&main, &history), (&child, &child_history)] {
        let actual = round_trip
            .read_page(key, 0, 1000, expected.len() as u64)
            .await
            .unwrap();
        assert_eq!(
            serde_json::to_value(actual).unwrap(),
            serde_json::to_value(expected).unwrap()
        );
    }
    assert_eq!(
        round_trip
            .latest_snapshot(&child, 1, "test")
            .await
            .unwrap()
            .unwrap()
            .state,
        snapshot.state
    );
    assert_eq!(round_trip.batch_end_at(&main, 1).await.unwrap(), 130);
    assert_eq!(
        client
            .query_one("SELECT version FROM dim_store_format WHERE singleton", &[],)
            .await
            .unwrap()
            .get::<_, i32>(0),
        2
    );
    let titled = round_trip.read_page(&main, 0, 1000, 132).await.unwrap();
    assert_eq!(
        serde_json::to_value(&titled).unwrap(),
        serde_json::to_value(&titled_history).unwrap()
    );
    let titled_event = titled
        .iter()
        .find(|r| matches!(&r.event.kind, EventKind::BranchCreate(data) if data.branch == "titled"))
        .unwrap();
    match &titled_event.event.kind {
        EventKind::BranchCreate(data) => {
            assert_eq!(data.title.as_deref(), Some("ci watch"));
            assert_eq!(data.prompt, "titled prompt\nsecond line");
        }
        _ => unreachable!(),
    }
    let titled_branch = round_trip
        .branches("origin")
        .await
        .unwrap()
        .into_iter()
        .find(|branch| branch.info.id == "titled")
        .unwrap();
    assert_eq!(titled_branch.info.parent.as_deref(), Some("main"));
    assert_eq!(titled_branch.info.branch_point, Some(131));
    assert_eq!(titled_branch.info.create_anchor, Some(132));
    let title = client
        .query_one(
            "SELECT revision,title FROM session_metadata WHERE session_id='origin'",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(title.get::<_, i64>(0), 7);
    assert_eq!(title.get::<_, &[u8]>(1), "title\0标题".as_bytes());
    let preserved: bool = client.query_one(
        "SELECT EXISTS(SELECT 1 FROM session_grants WHERE path='/tmp/import' AND mode='read')
            AND EXISTS(SELECT 1 FROM session_launch_keys WHERE launch_id='old-launch' AND published AND session_id IS NULL)
            AND EXISTS(SELECT 1 FROM session_worktrees WHERE root='/checkout' AND source_cwd IS NULL)
            AND EXISTS(SELECT 1 FROM session_owners JOIN agents USING(agent_id) WHERE session_id='origin' AND is_default AND protocol_version=4)
            AND EXISTS(SELECT 1 FROM agent_sessions WHERE session_id='fork' AND is_member AND leader_session_id='origin')
            AND NOT EXISTS(SELECT 1 FROM session_catalog WHERE session_id='fork')", &[],
    ).await.unwrap().get(0);
    assert!(preserved);

    let files = SessionFiles::with_postgres(
        fixture.db.clone(),
        pg.clone(),
        fixture.root.clone(),
        0,
        Arc::new(Notify::new()),
    );
    for owner in ["origin", "fork"] {
        assert!(
            files
                .owns(owner.into(), attachment.path.clone())
                .await
                .unwrap()
        );
    }
    assert!(files.owns("fork".into(), log.clone()).await.unwrap());
    assert_eq!(std::fs::read(&attachment.path).unwrap(), b"pasted");
    let new_file = files
        .put(
            "fork".into(),
            "after.txt".into(),
            b"new".to_vec(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(
        files
            .owns("fork".into(), new_file.path.clone())
            .await
            .unwrap()
    );
    files.remove_output("fork").await.unwrap();
    round_trip.rollback_session("fork").await.unwrap();
    assert!(log.is_file());
    assert!(files.0.sweep().await);
    assert!(attachment.path.is_file());
    assert!(!new_file.path.exists());
    files.remove_output("origin").await.unwrap();
    round_trip.rollback_session("origin").await.unwrap();
    assert!(!log.exists());
    assert!(files.0.sweep().await);
    assert!(!attachment.path.exists() && !new_file.path.exists());
    files.close().await;
    round_trip.shutdown().await.unwrap();
    drop(native);
    fixture.close().await;
    admin_client
        .batch_execute(&format!("DROP SCHEMA {schema} CASCADE"))
        .await
        .unwrap();
}

fn input_event() -> EventKind {
    EventKind::InputMessage(InputMessageData::text("content\0保留", None))
}

fn untitled_create(at: u64, branch: &str, prompt: &str) -> EventKind {
    EventKind::BranchCreate(BranchCreateData {
        at: BranchCreateAt::Sequence { sequence: at },
        source: BranchSource::Host {
            operation_id: "fork".into(),
        },
        branch: branch.into(),
        prompt: prompt.into(),
        title: None,
    })
}

fn schema_url(config: &std::path::Path, schema: &str) -> String {
    let connection = std::fs::read_to_string(config).unwrap();
    let mut url = url::Url::parse(connection.trim()).expect("expected a PostgreSQL URI");
    url.query_pairs_mut()
        .append_pair("options", &format!("-csearch_path={schema}"));
    url.into()
}

async fn schema_fixture(prefix: &str) -> (Arc<PostgresStorage>, String, String) {
    let config =
        std::env::var_os("DIM_TEST_POSTGRES_URL_FILE").expect("DIM_TEST_POSTGRES_URL_FILE");
    let config = std::path::Path::new(&config);
    let schema = format!("{prefix}_{}", uuid::Uuid::new_v4().simple());
    let connection = std::fs::read_to_string(config).unwrap();
    let (admin, task) = tokio_postgres::connect(connection.trim(), tokio_postgres::NoTls)
        .await
        .unwrap();
    tokio::spawn(task);
    admin
        .batch_execute(&format!("CREATE SCHEMA {schema}"))
        .await
        .unwrap();
    drop(admin);
    let url = schema_url(config, &schema);
    let pg = PostgresStorage::open(&url).await.unwrap();
    (pg, schema, url)
}

async fn append_postgres(pg: &Arc<PostgresStorage>, key: &TimelineKey, kinds: Vec<EventKind>) {
    let mut client = pg.client().await.unwrap();
    let tx = client.transaction().await.unwrap();
    let head: i64 = tx
        .query_one(
            "SELECT sequence FROM timeline_branches WHERE session_id=$1 AND branch_id=$2",
            &[&key.session_id, &key.branch_id],
        )
        .await
        .unwrap()
        .get(0);
    let end = head as u64 + kinds.len() as u64;
    let events = (head as u64 + 1..)
        .zip(kinds)
        .map(|(sequence, kind)| StoredEvent {
            event: Arc::new(AgentEvent {
                id: format!("{}-{sequence}", key.branch_id),
                sequence,
                create_at: sequence,
                tags: None,
                parent_call_id: None,
                kind,
            }),
            trace: None,
            batch_end: end,
        })
        .collect::<Vec<_>>();
    crate::storage::postgres::append_batch(&tx, key, &events)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

async fn create_postgres_session(pg: &Arc<PostgresStorage>, id: &str) {
    let timeline = PostgresTimelineStore::new(pg.clone());
    timeline
        .create_session(id, &SessionConfig::default())
        .await
        .unwrap();
    timeline.shutdown().await.unwrap();
}

fn rewrite_sqlite_format(path: &std::path::Path, version: u32, drop_launch_keys: bool) {
    let connection = rusqlite::Connection::open(path).unwrap();
    if drop_launch_keys {
        connection
            .execute_batch("DROP TABLE session_launch_keys")
            .unwrap();
    }
    let create = format!(
        "CREATE TABLE agent_store_format (version INTEGER NOT NULL PRIMARY KEY CHECK (version = {version}))"
    );
    connection
        .execute_batch(&format!(
            "DROP TABLE agent_store_format; {create}; INSERT INTO agent_store_format VALUES ({version});"
        ))
        .unwrap();
}

fn source_hash(path: &std::path::Path) -> Vec<u8> {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    digest.update(std::fs::read(path).unwrap());
    digest.finalize().to_vec()
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database URI in DIM_TEST_POSTGRES_URL_FILE"]
async fn postgres_upgrades_a_format_one_store_and_keeps_titled_lines() {
    let (pg, schema, url) = schema_fixture("upgrade").await;
    let main = TimelineKey {
        session_id: "upgrade".into(),
        branch_id: "main".into(),
    };
    let old_line = TimelineKey {
        branch_id: "old-line".into(),
        ..main.clone()
    };
    let titled = TimelineKey {
        branch_id: "titled".into(),
        ..main.clone()
    };
    create_postgres_session(&pg, "upgrade").await;
    append_postgres(
        &pg,
        &main,
        vec![
            input_event(),
            untitled_create(1, "old-line", "first line\nsecond line"),
        ],
    )
    .await;
    append_postgres(&pg, &old_line, vec![input_event()]).await;
    let store_id = pg.store_id().to_owned();
    let timeline = PostgresTimelineStore::new(pg.clone());
    let old_history = timeline.read_page(&main, 0, 100, 2).await.unwrap();
    timeline.shutdown().await.unwrap();
    drop(timeline);
    pg.client()
        .await
        .unwrap()
        .batch_execute(
            "ALTER TABLE timeline_branches DROP COLUMN title;
             UPDATE dim_store_format SET version=1",
        )
        .await
        .unwrap();
    drop(pg);

    let upgraded = PostgresStorage::open(&url).await.unwrap();
    assert_eq!(upgraded.store_id(), store_id);
    let client = upgraded.client().await.unwrap();
    assert_eq!(
        client
            .query_one("SELECT version FROM dim_store_format WHERE singleton", &[],)
            .await
            .unwrap()
            .get::<_, i32>(0),
        2
    );
    let timeline = PostgresTimelineStore::new(upgraded.clone());
    let history = timeline
        .read_page(&main, 0, 100, old_history.len() as u64)
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(&history).unwrap(),
        serde_json::to_value(&old_history).unwrap()
    );
    let untitled_event = history
        .iter()
        .find(|record| matches!(&record.event.kind, EventKind::BranchCreate(data) if data.branch == "old-line"))
        .unwrap();
    match &untitled_event.event.kind {
        EventKind::BranchCreate(data) => {
            assert_eq!(data.title, None);
            assert_eq!(data.prompt, "first line\nsecond line");
        }
        _ => unreachable!(),
    }
    let head = timeline.head(&main).await.unwrap();
    append_postgres(
        &upgraded,
        &main,
        vec![EventKind::BranchCreate(BranchCreateData {
            at: BranchCreateAt::Sequence { sequence: head },
            source: BranchSource::Host {
                operation_id: "titled".into(),
            },
            branch: "titled".into(),
            prompt: "full prompt\nsecond line".into(),
            title: Some("ci watch".into()),
        })],
    )
    .await;
    append_postgres(&upgraded, &titled, vec![input_event()]).await;
    timeline.shutdown().await.unwrap();
    drop(timeline);
    drop(client);
    drop(upgraded);

    let reopened = PostgresStorage::open(&url).await.unwrap();
    assert_eq!(reopened.store_id(), store_id);
    let timeline = PostgresTimelineStore::new(reopened.clone());
    let main_history = timeline.read_page(&main, 0, 100, head + 1).await.unwrap();
    let titled_event = main_history
        .iter()
        .find(|record| matches!(&record.event.kind, EventKind::BranchCreate(data) if data.branch == "titled"))
        .unwrap();
    match &titled_event.event.kind {
        EventKind::BranchCreate(data) => {
            assert_eq!(data.title.as_deref(), Some("ci watch"));
            assert_eq!(data.prompt, "full prompt\nsecond line");
        }
        _ => unreachable!(),
    }
    let titled_branch = timeline
        .branches("upgrade")
        .await
        .unwrap()
        .into_iter()
        .find(|branch| branch.info.id == "titled")
        .unwrap();
    assert_eq!(titled_branch.info.parent.as_deref(), Some("main"));
    assert_eq!(titled_branch.info.branch_point, Some(head));
    assert_eq!(titled_branch.info.create_anchor, Some(head + 1));
    assert_eq!(
        timeline.read_page(&titled, 0, 10, 1).await.unwrap().len(),
        1
    );
    timeline.shutdown().await.unwrap();
    let client = reopened.client().await.unwrap();
    client
        .batch_execute("UPDATE dim_store_format SET version=3")
        .await
        .unwrap();
    let error = PostgresStorage::open(&url)
        .await
        .err()
        .expect("format 3 must be refused");
    assert!(error.to_string().contains("v3"));
    assert!(error.to_string().contains("supported formats"));
    client
        .batch_execute(&format!("DROP SCHEMA {schema} CASCADE"))
        .await
        .unwrap();
    drop(client);
    drop(reopened);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a disposable PostgreSQL database URI in DIM_TEST_POSTGRES_URL_FILE"]
async fn a_format_one_line_is_named_by_its_prompt_on_a_cold_restore() {
    let (pg, schema, url) = schema_fixture("title_restore").await;
    let main = TimelineKey {
        session_id: "legacy".into(),
        branch_id: "main".into(),
    };
    create_postgres_session(&pg, "legacy").await;
    append_postgres(
        &pg,
        &main,
        vec![
            input_event(),
            untitled_create(1, "old-line", "first line\nsecond line"),
            EventKind::BranchEnded(BranchEndedData {
                branch: "old-line".into(),
                end_event: 1,
                source: BranchSource::Host {
                    operation_id: "session.branch_end".into(),
                },
                ancestor: None,
            }),
        ],
    )
    .await;
    let store_id = pg.store_id().to_owned();
    pg.client()
        .await
        .unwrap()
        .batch_execute(
            "ALTER TABLE timeline_branches DROP COLUMN title;
             UPDATE dim_store_format SET version=1",
        )
        .await
        .unwrap();
    drop(pg);

    let upgraded = PostgresStorage::open(&url).await.unwrap();
    assert_eq!(upgraded.store_id(), store_id);
    let timeline = PostgresTimelineStore::new(upgraded.clone());
    let mut builder = AgentBuilder::new(AgentConfig::default());
    dim_agent_capabilities::defaults::mock_hosts(&mut builder);
    dim_agent_capabilities::defaults::install(&mut builder);
    builder.timeline_store(TimelineStoreBinding::new(timeline.clone()));
    let host = MinimalHost::start(&builder).await.unwrap();
    let session = host
        .restore_session("legacy".into(), Default::default())
        .await
        .unwrap();
    let lines = session.directory();
    let line = lines
        .iter()
        .find(|line| line.info.id == "old-line")
        .expect("the ended line is in the directory");
    assert_eq!(line.state, BranchDirectoryState::Ended);
    assert_eq!(line.info.title.as_deref(), Some("first line"));
    host.close().await.unwrap();
    timeline.shutdown().await.unwrap();
    upgraded
        .client()
        .await
        .unwrap()
        .batch_execute(&format!("DROP SCHEMA {schema} CASCADE"))
        .await
        .unwrap();
    drop(upgraded);
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database URI in DIM_TEST_POSTGRES_URL_FILE"]
async fn sqlite_v57_source_imports_directly() {
    let fixture = Fixture::new().await;
    fixture.session("origin").await;
    let main = TimelineKey {
        session_id: "origin".into(),
        branch_id: "main".into(),
    };
    let child = TimelineKey {
        branch_id: "child".into(),
        ..main.clone()
    };
    publish(
        &fixture.timeline,
        &main,
        vec![
            input_event(),
            untitled_create(1, "child", "first line\nsecond line"),
        ],
    )
    .await;
    publish(&fixture.timeline, &child, vec![input_event()]).await;
    let head = fixture.timeline.head(&main).await.unwrap();
    let history = fixture
        .timeline
        .read_page(&main, 0, 1000, head)
        .await
        .unwrap();
    let child_history = fixture.timeline.read_page(&child, 0, 1, 1).await.unwrap();
    fixture.timeline.close().await.unwrap();
    fixture.db.close().await.unwrap();
    let database = fixture.home.join("dimcode.sqlite");
    rewrite_sqlite_format(&database, 57, false);
    let before = source_hash(&database);
    let (pg, schema, _) = schema_fixture("v57").await;
    assert_eq!(import_postgres(&database, &pg).await.unwrap(), 1);
    assert_eq!(source_hash(&database), before);
    assert_eq!(
        SqliteStorage::open_read_only(database.clone()).unwrap().1,
        57
    );
    let client = pg.client().await.unwrap();
    let counts = client
        .query_one(
            "SELECT (SELECT count(*) FROM agent_sessions),
                    (SELECT count(*) FROM timeline_branches),
                    (SELECT count(*) FROM timeline_events)",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(counts.get::<_, i64>(0), 1);
    assert_eq!(counts.get::<_, i64>(1), 2);
    assert_eq!(
        counts.get::<_, i64>(2),
        (history.len() + child_history.len()) as i64
    );
    let round_trip = PostgresTimelineStore::new(pg.clone());
    for (key, expected) in [(&main, &history), (&child, &child_history)] {
        let actual = round_trip
            .read_page(key, 0, 1000, expected.len() as u64)
            .await
            .unwrap();
        assert_eq!(
            serde_json::to_value(actual).unwrap(),
            serde_json::to_value(expected).unwrap()
        );
    }
    round_trip.shutdown().await.unwrap();
    drop(client);
    pg.client()
        .await
        .unwrap()
        .batch_execute(&format!("DROP SCHEMA {schema} CASCADE"))
        .await
        .unwrap();
    drop(pg);
    fixture.close().await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database URI in DIM_TEST_POSTGRES_URL_FILE"]
async fn sqlite_v57_pending_import_completes_the_local_binding() {
    let fixture = Fixture::new().await;
    fixture.session("origin").await;
    let main = TimelineKey {
        session_id: "origin".into(),
        branch_id: "main".into(),
    };
    let child = TimelineKey {
        branch_id: "child".into(),
        ..main.clone()
    };
    publish(
        &fixture.timeline,
        &main,
        vec![
            input_event(),
            untitled_create(1, "child", "first line\nsecond line"),
        ],
    )
    .await;
    publish(&fixture.timeline, &child, vec![input_event()]).await;
    let head = fixture.timeline.head(&main).await.unwrap();
    let history = fixture
        .timeline
        .read_page(&main, 0, 1000, head)
        .await
        .unwrap();
    let child_history = fixture.timeline.read_page(&child, 0, 1, 1).await.unwrap();
    fixture.timeline.close().await.unwrap();
    fixture.db.close().await.unwrap();
    let database = fixture.home.join("dimcode.sqlite");
    rewrite_sqlite_format(&database, 57, false);
    let (pg, schema, _) = schema_fixture("v57pending").await;
    let path = database.canonicalize().unwrap();
    {
        let _lease = lock_database(&path).unwrap();
        assert_eq!(import_locked(&path, &pg).await.unwrap(), 1);
    }
    let marker = fixture.home.join("dimcode.sqlite.session-store");
    let pending = std::fs::read(&marker).unwrap();
    assert_eq!(pending.first(), Some(&b'P'));
    assert_eq!(pending.len(), 17);
    let startup = SqliteStorage::open(database.clone()).err().unwrap();
    assert!(
        startup
            .to_string()
            .contains("pending PostgreSQL Session import")
    );
    let before = source_hash(&database);
    assert_eq!(import_postgres(&database, &pg).await.unwrap(), 1);
    assert_eq!(source_hash(&database), before);
    assert_eq!(std::fs::read(&marker).unwrap().len(), 16);
    assert_eq!(
        SqliteStorage::open_read_only(database.clone()).unwrap().1,
        57
    );
    let client = pg.client().await.unwrap();
    let counts = client
        .query_one(
            "SELECT (SELECT count(*) FROM sqlite_import),
                    (SELECT count(*) FROM agent_sessions),
                    (SELECT count(*) FROM timeline_events)",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(counts.get::<_, i64>(0), 1);
    assert_eq!(counts.get::<_, i64>(1), 1);
    assert_eq!(
        counts.get::<_, i64>(2),
        (history.len() + child_history.len()) as i64
    );
    drop(client);
    pg.client()
        .await
        .unwrap()
        .batch_execute(&format!("DROP SCHEMA {schema} CASCADE"))
        .await
        .unwrap();
    drop(pg);
    fixture.close().await;
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database URI in DIM_TEST_POSTGRES_URL_FILE"]
async fn sqlite_other_source_formats_are_rejected_explicitly() {
    let fixture = Fixture::new().await;
    fixture.session("origin").await;
    fixture.timeline.close().await.unwrap();
    fixture.db.close().await.unwrap();
    let database = fixture.home.join("dimcode.sqlite");
    rewrite_sqlite_format(&database, 56, true);
    let before = source_hash(&database);
    let (pg, schema, _) = schema_fixture("v56").await;
    let error = import_postgres(&database, &pg)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("v56"));
    assert!(error.contains("v57"));
    assert!(error.contains("v58"));
    assert_eq!(source_hash(&database), before);
    assert_eq!(
        SqliteStorage::open_read_only(database.clone()).unwrap().1,
        56
    );
    pg.client()
        .await
        .unwrap()
        .batch_execute(&format!("DROP SCHEMA {schema} CASCADE"))
        .await
        .unwrap();
    drop(pg);
    fixture.close().await;
}
