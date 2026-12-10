//! An export becomes a Session through the offline lease: the reader produces the transcript, and
//! the migration writer stores it exactly as it stores a legacy Session.

use dim_agent_capabilities::defaults;
use dim_agent_runtime::{AgentBuilder, AgentConfig};
use dim_app_server::{ServerConfig, serve};
use dim_client::{Client, ConnectionConfig, Server};
use dim_import_openwebui::parse_export;
use dim_migration::{Migration, MigrationPlugin, Outcome};
use rusqlite::Connection;
use rutis::host::CtxHost;
use serde_json::{Value, json};

const EXPORT: &str = r#"
[
  {
    "id": "chat-1",
    "title": "Reiskocher",
    "chat": {
      "history": {
        "currentId": "m2",
        "messages": {
          "m1": { "id": "m1", "parentId": null, "role": "user", "content": "Welcher Reis?", "timestamp": 1700000000 },
          "m2": {
            "id": "m2", "parentId": "m1", "role": "assistant", "content": "Kommt drauf an.", "timestamp": 1700000001,
            "output": [
              { "type": "reasoning", "content": [{ "type": "output_text", "text": "Erst nachsehen." }] },
              { "type": "function_call", "id": "c1", "call_id": "c1", "name": "fetch_url", "arguments": "{\"url\":\"https://example.com\"}", "status": "completed" },
              { "type": "function_call_output", "id": "f1", "call_id": "c1", "output": [{ "type": "input_text", "text": "Seite geladen." }], "status": "completed" },
              { "type": "message", "content": [{ "type": "output_text", "text": "Nimm den hier." }] }
            ]
          }
        }
      }
    }
  }
]
"#;

const CWD: &str = "/tmp/openwebui-workspace";

async fn migration(target: &std::path::Path) -> (rutis::Ctx, std::sync::Arc<Migration>) {
    std::fs::create_dir_all(target).unwrap();
    let root = rutis::Ctx::root().unwrap();
    root.plugin(MigrationPlugin::new(
        target.to_path_buf(),
        "rust".into(),
        vec!["system".into()],
    ))
    .await
    .unwrap();
    let migration = root.get::<Migration>().unwrap();
    (root, migration)
}

#[tokio::test]
async fn an_export_becomes_a_session_with_its_facts() {
    let directory = tempfile::tempdir().unwrap();
    let target = directory.path().join("target");
    let (_root, migration) = migration(&target).await;

    let transcripts = parse_export(EXPORT, CWD).unwrap();
    let results = migration.import_transcripts(transcripts).await.unwrap();

    assert_eq!(results.len(), 1);
    assert_eq!(results[0].0, "chat-1");
    assert!(matches!(results[0].1, Outcome::Imported));

    let stored = Connection::open(target.join("rust/dimcode.sqlite")).unwrap();
    let session: String = stored
        .query_row("SELECT session_id FROM agent_sessions", [], |row| {
            row.get(0)
        })
        .unwrap();

    let config: String = stored
        .query_row(
            "SELECT config FROM agent_sessions WHERE session_id=?1",
            [&session],
            |row| row.get(0),
        )
        .unwrap();
    assert!(config.contains(CWD), "{config}");

    let title: String = stored
        .query_row(
            "SELECT title FROM session_metadata WHERE session_id=?1",
            [&session],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(title, "Reiskocher");

    let kinds: Vec<String> = stored
        .prepare("SELECT kind FROM timeline_events WHERE session_id=?1 ORDER BY sequence")
        .unwrap()
        .query_map([&session], |row| row.get(0))
        .unwrap()
        .map(|row| row.unwrap())
        .collect();
    for expected in [
        "import/imported",
        "input/message",
        "step/thinking",
        "step/tool-use",
        "step/tool-result",
        "step/text",
        "context/compaction",
    ] {
        assert!(
            kinds.iter().any(|kind| kind == expected),
            "{expected} missing: {kinds:?}"
        );
    }

    let origin: String = stored
        .query_row(
            "SELECT origin FROM agent_sessions WHERE session_id=?1",
            [&session],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(origin, "unknown");
}

#[tokio::test]
async fn importing_the_same_export_again_writes_nothing() {
    let directory = tempfile::tempdir().unwrap();
    let target = directory.path().join("target");
    let (_root, migration) = migration(&target).await;

    migration
        .import_transcripts(parse_export(EXPORT, CWD).unwrap())
        .await
        .unwrap();
    let second = migration
        .import_transcripts(parse_export(EXPORT, CWD).unwrap())
        .await
        .unwrap();

    assert!(matches!(second[0].1, Outcome::AlreadyImported));
    let stored = Connection::open(target.join("rust/dimcode.sqlite")).unwrap();
    let sessions: i64 = stored
        .query_row("SELECT COUNT(*) FROM agent_sessions", [], |row| row.get(0))
        .unwrap();
    assert_eq!(sessions, 1);
}

/// The written Session is not just rows: the App Server lists it and serves its history, so the
/// import is usable the way any other Session is.
#[tokio::test]
async fn the_imported_export_opens_through_the_app_server() {
    let directory = tempfile::tempdir().unwrap();
    std::fs::set_permissions(
        directory.path(),
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .unwrap();
    let target = directory.path().join("target");
    let workspace = directory.path().join("work");
    std::fs::create_dir_all(&workspace).unwrap();
    let (root, migration) = migration(&target).await;
    migration.import_transcripts(Vec::new()).await.unwrap();
    let stored = Connection::open(target.join("rust/dimcode.sqlite")).unwrap();
    stored
        .execute(
            "INSERT INTO provider_selections VALUES ('global',1,'mock','deterministic')",
            [],
        )
        .unwrap();
    drop(stored);
    migration
        .import_transcripts(parse_export(EXPORT, workspace.to_str().unwrap()).unwrap())
        .await
        .unwrap();
    root.shutdown().await.unwrap();

    let mut builder = AgentBuilder::new(AgentConfig::default());
    defaults::install(&mut builder);
    defaults::mock_hosts(&mut builder);
    let server = serve(
        builder,
        ServerConfig {
            database_path: Some(target.join("rust/dimcode.sqlite")),
            product_home: Some(target.clone()),
            unix_path: Some(directory.path().join("native.sock")),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let mut client = Client::connect(&ConnectionConfig {
        endpoint: server.unix_path.clone().unwrap(),
        server: Server {
            program: std::env::current_exe().unwrap(),
            embedded: false,
        },
        profile: None,
        client_kind: "cli",
        client_name: "transcript-import-test",
        protocol_version: 4,
    })
    .await
    .unwrap();

    let page: Value = client.typed("session.catalog", json!({})).await.unwrap();
    let sessions = page["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1, "the imported Session is listed: {page}");
    let session = sessions[0]["sessionId"].as_str().unwrap().to_owned();

    client
        .typed::<Value>("session.attach", json!({"sessionId": session}))
        .await
        .unwrap();
    let history: Value = client
        .typed(
            "session.history",
            json!({"sessionId": session, "branchId": "main"}),
        )
        .await
        .unwrap();
    let events = history["events"]
        .as_array()
        .expect("history carries events");
    let kinds: Vec<String> = events
        .iter()
        .map(|event| {
            format!(
                "{}/{}",
                event["type"].as_str().unwrap_or("?"),
                event["name"].as_str().unwrap_or("?")
            )
        })
        .collect();
    for kind in [
        "input/message",
        "step/thinking",
        "step/tool-result",
        "step/text",
        "context/compaction",
    ] {
        assert!(
            kinds.iter().any(|served| served == kind),
            "{kind} is served: {kinds:?}"
        );
    }

    drop(client);
    server.shutdown();
    server.join().await.unwrap();
}
