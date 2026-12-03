use super::*;
use dim_agent_runtime::{AgentBuilder, AgentConfig, SessionConfig};
use std::time::Duration;

/// `exists` answers what `acquire` reads: a loaded Session exists, an
/// unloaded one exists through its rows, a closed one exists because its rows
/// remain, and a deleted one does not (sessions service §6.9).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn exists_answers_loaded_unloaded_closed_and_deleted() {
    let directory = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target/agents-exists")
        .join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir_all(&directory).unwrap();
    let mut builder = AgentBuilder::new(AgentConfig::default());
    dim_agent_capabilities::defaults::install(&mut builder);
    dim_agent_capabilities::defaults::mock_model_hosts(&mut builder);
    dim_agent_capabilities::defaults::tool_host(
        &mut builder,
        Arc::new(dim_agent_capabilities::adapters::MockTools),
    );
    let server = crate::serve(
        builder,
        crate::ServerConfig {
            database_path: Some(directory.join("dimcode.sqlite")),
            // This test does not exercise the startup deadline; a whole-suite
            // run can make assembly slower than the product default.
            startup_timeout: Duration::from_secs(30),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let agent = server.agent().unwrap();
    let index = server.root.get::<AgentIndex>().unwrap();
    let exists = |id: String| {
        let index = index.clone();
        async move {
            index
                .exists(SessionRequest { session_id: id })
                .await
                .unwrap()
                .exists
        }
    };

    // Loaded, then unloaded with its rows kept: still exists.
    let unloaded = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    let unloaded_id = unloaded.id().to_owned();
    assert!(exists(unloaded_id.clone()).await);
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if agent
                .get_session(&unloaded_id)
                .unwrap()
                .unload_if_idle()
                .await
                .unwrap()
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        exists(unloaded_id.clone()).await,
        "an unloaded Session exists"
    );
    index.delete(&unloaded_id).await.unwrap();
    assert!(
        !exists(unloaded_id).await,
        "a deleted Session does not exist"
    );

    // Closed keeps its rows, so it exists; deleting it removes them.
    let closed = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    let closed_id = closed.id().to_owned();
    closed.close().await.unwrap();
    assert!(exists(closed_id.clone()).await, "a closed Session exists");
    index.delete(&closed_id).await.unwrap();
    assert!(!exists(closed_id).await, "a deleted Session does not exist");
    server.shutdown();
    server.join().await.unwrap();
}

#[test]
fn a_routed_call_during_an_index_replacement_is_transient() {
    use serde_json::json;
    let error = super::index_reloading();
    let value = json!(error);
    assert_eq!(value["code"], "session_reloading", "{value}");
    assert!(error.retryable(), "{value}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn launch_id_is_idempotent_and_survives_deletion() {
    use crate::agents::sessions::{LaunchRequest, SessionsError};

    let directory = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target/agents-launch-id")
        .join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir_all(&directory).unwrap();
    let mut builder = AgentBuilder::new(AgentConfig::default());
    dim_agent_capabilities::defaults::install(&mut builder);
    dim_agent_capabilities::defaults::mock_model_hosts(&mut builder);
    dim_agent_capabilities::defaults::tool_host(
        &mut builder,
        Arc::new(dim_agent_capabilities::adapters::MockTools),
    );
    let server = crate::serve(
        builder,
        crate::ServerConfig {
            database_path: Some(directory.join("dimcode.sqlite")),
            startup_timeout: Duration::from_secs(30),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let index = server.root.get::<AgentIndex>().unwrap();
    let request = || LaunchRequest {
        launch_id: Some("workflow:run:stage".into()),
        agent: None,
        cwd: directory.to_string_lossy().into_owned(),
        model: None,
        policy: None,
        starter: None,
        origin: None,
        title: None,
        tools: None,
        skills: None,
        worktree: None,
    };
    let first = index.launch(request()).await.unwrap();
    let second = index.launch(request()).await.unwrap();
    assert_eq!(first.session_id, second.session_id);
    assert_eq!(first.policy, second.policy);

    let mut changed = request();
    changed.cwd = std::env::temp_dir().to_string_lossy().into_owned();
    assert!(matches!(
        index.launch(changed).await,
        Err(SessionsError::Rejected { .. })
    ));

    index.delete(&first.session_id).await.unwrap();
    let after_delete = index.launch(request()).await;
    assert!(
        matches!(after_delete, Err(SessionsError::SessionClosed { .. })),
        "{after_delete:?}"
    );

    server.shutdown();
    server.join().await.unwrap();
    let mut builder = AgentBuilder::new(AgentConfig::default());
    dim_agent_capabilities::defaults::install(&mut builder);
    dim_agent_capabilities::defaults::mock_model_hosts(&mut builder);
    dim_agent_capabilities::defaults::tool_host(
        &mut builder,
        Arc::new(dim_agent_capabilities::adapters::MockTools),
    );
    let server = crate::serve(
        builder,
        crate::ServerConfig {
            database_path: Some(directory.join("dimcode.sqlite")),
            startup_timeout: Duration::from_secs(30),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let index = server.root.get::<AgentIndex>().unwrap();
    let restarted = index.launch(request()).await;
    assert!(
        matches!(restarted, Err(SessionsError::SessionClosed { .. })),
        "{restarted:?}"
    );
    server.shutdown();
    server.join().await.unwrap();
}

/// Without a starter, a launch that chooses no policy is read-only; a wider
/// request is still capped by the host Session default.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_launch_without_a_starter_is_read_only_unless_it_requests_a_policy() {
    use crate::agents::sessions::LaunchRequest;
    use dim_agent_types::{PermissionPolicy, PermissionPreset};

    let directory = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target/agents-launch-policy")
        .join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir_all(&directory).unwrap();
    let mut builder = AgentBuilder::new(AgentConfig::default());
    dim_agent_capabilities::defaults::install(&mut builder);
    dim_agent_capabilities::defaults::mock_model_hosts(&mut builder);
    dim_agent_capabilities::defaults::tool_host(
        &mut builder,
        Arc::new(dim_agent_capabilities::adapters::MockTools),
    );
    let defaults = SessionConfig {
        permission_policy: PermissionPolicy {
            preset: PermissionPreset::WorkspaceWrite,
            ..PermissionPolicy::default()
        },
        ..SessionConfig::default()
    };
    let server = crate::serve(
        builder,
        crate::ServerConfig {
            database_path: Some(directory.join("dimcode.sqlite")),
            session_defaults: defaults.clone(),
            startup_timeout: Duration::from_secs(30),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let index = server.root.get::<AgentIndex>().unwrap();
    let request = |launch_id: &str, policy: Option<PermissionPolicy>| LaunchRequest {
        launch_id: Some(launch_id.into()),
        agent: None,
        cwd: directory.to_string_lossy().into_owned(),
        model: None,
        policy,
        starter: None,
        origin: None,
        title: None,
        tools: None,
        skills: None,
        worktree: None,
    };

    let launched = index
        .launch(request("workflow:default", None))
        .await
        .unwrap();
    assert_eq!(
        launched.policy,
        PermissionPolicy::default(),
        "a launch that names neither a starter nor a policy is read-only"
    );

    let wider = PermissionPolicy {
        preset: PermissionPreset::FullAccess,
        ..PermissionPolicy::default()
    };
    let capped = index
        .launch(request("workflow:capped", Some(wider)))
        .await
        .unwrap();
    assert_eq!(
        capped.policy, defaults.permission_policy,
        "the host Session default still caps a wider request"
    );

    server.shutdown();
    server.join().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn launch_id_reclaims_a_stale_reservation() {
    use crate::agents::sessions::{LaunchRequest, launch_fingerprint};

    let directory = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target/agents-launch-stale")
        .join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir_all(&directory).unwrap();
    let mut builder = AgentBuilder::new(AgentConfig::default());
    dim_agent_capabilities::defaults::install(&mut builder);
    dim_agent_capabilities::defaults::mock_model_hosts(&mut builder);
    dim_agent_capabilities::defaults::tool_host(
        &mut builder,
        Arc::new(dim_agent_capabilities::adapters::MockTools),
    );
    let server = crate::serve(
        builder,
        crate::ServerConfig {
            database_path: Some(directory.join("dimcode.sqlite")),
            startup_timeout: Duration::from_secs(30),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let index = server.root.get::<AgentIndex>().unwrap();
    let request = LaunchRequest {
        launch_id: Some("workflow:stale:stage".into()),
        agent: None,
        cwd: directory.to_string_lossy().into_owned(),
        model: None,
        policy: None,
        starter: None,
        origin: None,
        title: None,
        tools: None,
        skills: None,
        worktree: None,
    };
    let fingerprint = launch_fingerprint(&request).unwrap();
    let storage = server.root.get::<crate::storage::SqliteStorage>().unwrap();
    let key = request.launch_id.clone().unwrap();
    storage
        .run(move |connection| {
            connection
                .execute(
                    "INSERT OR REPLACE INTO session_launch_keys \
                     (launch_id, fingerprint, session_id, policy, worktree, created_at_ms) \
                     VALUES (?1, ?2, NULL, NULL, NULL, 0)",
                    rusqlite::params![key, fingerprint],
                )
                .map_err(|error| dim_agent_runtime::AgentError::Storage(error.to_string()))?;
            Ok(())
        })
        .await
        .unwrap();
    let launched = index.launch(request).await.unwrap();
    assert!(!launched.session_id.is_empty());
    server.shutdown();
    server.join().await.unwrap();
}

/// A launch stored before `tools` and `skills` existed omits both keys. An
/// identical retry with both omitted must match that stored fingerprint, while
/// naming either list is a different request.
#[test]
fn an_omitted_tool_or_skill_list_keeps_the_stored_fingerprint() {
    use crate::agents::sessions::{LaunchRequest, launch_fingerprint};

    let request = LaunchRequest {
        launch_id: Some("workflow:stage".into()),
        agent: None,
        cwd: "/work".into(),
        model: None,
        policy: None,
        starter: None,
        origin: None,
        title: None,
        tools: None,
        skills: None,
        worktree: None,
    };
    let stored = r#"{"agent":null,"cwd":"/work","model":null,"policy":null,"starter":null,"origin":null,"title":null,"worktree":null}"#;
    assert_eq!(launch_fingerprint(&request).unwrap(), stored);

    let tools = LaunchRequest {
        tools: Some(vec!["exec".into()]),
        ..request.clone()
    };
    let skills = LaunchRequest {
        skills: Some(vec!["review".into()]),
        ..request.clone()
    };
    assert_ne!(launch_fingerprint(&tools).unwrap(), stored);
    assert_ne!(launch_fingerprint(&skills).unwrap(), stored);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_resolution_does_not_consume_the_launch_id() {
    use crate::agents::sessions::LaunchRequest;

    let directory = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target/agents-launch-retry")
        .join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir_all(&directory).unwrap();
    let mut builder = AgentBuilder::new(AgentConfig::default());
    dim_agent_capabilities::defaults::install(&mut builder);
    dim_agent_capabilities::defaults::mock_model_hosts(&mut builder);
    dim_agent_capabilities::defaults::tool_host(
        &mut builder,
        Arc::new(dim_agent_capabilities::adapters::MockTools),
    );
    let server = crate::serve(
        builder,
        crate::ServerConfig {
            database_path: Some(directory.join("dimcode.sqlite")),
            startup_timeout: Duration::from_secs(30),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let index = server.root.get::<AgentIndex>().unwrap();
    let request = LaunchRequest {
        launch_id: Some("workflow:retry:stage".into()),
        agent: Some("no-such-agent".into()),
        cwd: directory.to_string_lossy().into_owned(),
        model: None,
        policy: None,
        starter: None,
        origin: None,
        title: None,
        tools: None,
        skills: None,
        worktree: None,
    };
    assert!(index.launch(request).await.is_err());

    let request = LaunchRequest {
        launch_id: Some("workflow:retry:stage".into()),
        agent: None,
        cwd: directory.to_string_lossy().into_owned(),
        model: None,
        policy: None,
        starter: None,
        origin: None,
        title: None,
        tools: None,
        skills: None,
        worktree: None,
    };
    let launched = index.launch(request).await.unwrap();
    assert!(!launched.session_id.is_empty());
    server.shutdown();
    server.join().await.unwrap();
}
