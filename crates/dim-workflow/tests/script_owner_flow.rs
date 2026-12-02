#![cfg(unix)]

mod support;

use dim_workflow::run_archive::{
    CallerRef, RunArchive, RunRecord, RunSource, ScriptSnapshot, StartedBy,
};
use dim_workflow::script_definition::source_hash;
use serde_json::{Value, json};
use std::time::Duration;
use support::{connect, create_session, script, start, start_with};

fn home() -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    std::fs::set_permissions(
        home.path(),
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .unwrap();
    home
}

fn script_with(name: &str, body: &str) -> String {
    format!(
        "export const meta = {{\"schema\":\"dim.workflow/script/v1\",\"name\":\"{name}\",\"description\":\"A test script\"}};\n{body}"
    )
}

async fn submit(client: &mut dim_client::Client, home: &std::path::Path, body: &str) -> String {
    let submitted: Value = client
        .typed(
            "workflow.submit",
            json!({"script": script_with("review-changes", body), "cwd": home}),
        )
        .await
        .unwrap();
    submitted["run_id"].as_str().unwrap().to_string()
}

async fn wait_for(
    client: &mut dim_client::Client,
    run_id: &str,
    done: impl Fn(&Value) -> bool,
) -> Value {
    tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let status: Value = client
                .typed("workflow.status", json!({"run_id": run_id}))
                .await
                .unwrap();
            if done(&status) {
                return status;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the run settles")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_submitted_script_runs_stages_and_reports_its_result() {
    let home = home();
    let server = start(home.path()).await;
    let mut client = connect(&server).await;
    let session = create_session(&mut client, home.path()).await;
    let body = "const first = await workflow.stage({ prompt: \"review a\", label: \"review:a\" });\n\
                const second = await workflow.stage({ prompt: \"review b\" });\n\
                return { first, second };";
    let submitted: Value = client
        .typed(
            "workflow.submit",
            json!({
                "script": script_with("review-changes", body),
                "cwd": home.path(),
                "report_to": {"session_id": session, "branch_id": "main"},
            }),
        )
        .await
        .unwrap();
    let run_id = submitted["run_id"].as_str().unwrap().to_string();

    let status = wait_for(&mut client, &run_id, |status| {
        status["run"]["state"] == json!("completed")
    })
    .await;
    assert_eq!(status["run"]["name"], json!("review-changes"));
    let activities = status["activities"]["items"].as_array().unwrap();
    assert_eq!(status["activities"]["total"], json!(2));
    assert_eq!(activities.len(), 2);
    assert!(
        activities
            .iter()
            .all(|activity| activity["state"] == json!("completed"))
    );
    assert_eq!(activities[0]["label"], json!("review:a"));
    assert_eq!(activities[0]["output_preview"], json!("done"));
    assert!(activities[0]["session_id"].is_string());
    let preview = status["run"]["result"]["preview"].as_str().unwrap();
    assert!(preview.contains("\"first\":\"done\""), "{preview}");
    assert_eq!(status["run"]["error"], Value::Null);

    let reported = wait_for(&mut client, &run_id, |status| {
        status["run"]["report"]["state"] == json!("delivered")
    })
    .await;
    assert_eq!(reported["run"]["report"]["state"], json!("delivered"));
    server.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn control_pauses_a_run_and_resume_replays_the_finished_stage() {
    let home = home();
    let model = script();
    model.hold("review a");
    let server = start_with(home.path(), model.clone()).await;
    let mut client = connect(&server).await;
    let _session = create_session(&mut client, home.path()).await;
    let run_id = submit(
        &mut client,
        home.path(),
        "const first = await workflow.stage({ prompt: \"review a\" });\nreturn { first };",
    )
    .await;

    wait_for(&mut client, &run_id, |status| {
        status["activities"]["items"][0]["state"] == json!("running")
    })
    .await;
    let paused: Value = client
        .typed(
            "workflow.control",
            json!({"run_id": run_id, "action": "pause"}),
        )
        .await
        .unwrap();
    assert_eq!(paused["state"], json!("paused"));

    model.release();
    let resumed = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            if let Ok(resumed) = client
                .typed::<Value>(
                    "workflow.control",
                    json!({"run_id": run_id, "action": "resume"}),
                )
                .await
            {
                return resumed;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("a paused run resumes once its stages settle");
    assert_eq!(resumed["state"], json!("running"));
    assert_eq!(resumed["run_id"], json!(run_id));

    let status = wait_for(&mut client, &run_id, |status| {
        status["run"]["state"] == json!("completed")
    })
    .await;
    let activities = status["activities"]["items"].as_array().unwrap();
    assert_eq!(activities.len(), 1);
    assert_eq!(activities[0]["output_preview"], json!("done"));
    server.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn control_stop_settles_the_run_without_a_report() {
    let home = home();
    let model = script();
    model.hold("review a");
    let server = start_with(home.path(), model.clone()).await;
    let mut client = connect(&server).await;
    let _session = create_session(&mut client, home.path()).await;
    let run_id = submit(
        &mut client,
        home.path(),
        "const first = await workflow.stage({ prompt: \"review a\" });\nreturn { first };",
    )
    .await;
    wait_for(&mut client, &run_id, |status| {
        status["activities"]["items"][0]["state"] == json!("running")
    })
    .await;

    let stopped: Value = client
        .typed(
            "workflow.control",
            json!({"run_id": run_id, "action": "stop"}),
        )
        .await
        .unwrap();
    assert_eq!(stopped["state"], json!("stopping"));
    let status = wait_for(&mut client, &run_id, |status| {
        status["run"]["state"] == json!("stopped")
    })
    .await;
    assert_eq!(status["run"]["report"]["state"], json!("none"));
    assert!(status["run"]["result"].is_null());
    model.release();
    server.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stage_that_asks_for_an_unsupported_option_fails_with_a_code() {
    let home = home();
    let server = start(home.path()).await;
    let mut client = connect(&server).await;
    let _session = create_session(&mut client, home.path()).await;
    let run_id = submit(
        &mut client,
        home.path(),
        "await workflow.stage({ prompt: \"review a\", tools: [\"read\"] });\nreturn { ok: true };",
    )
    .await;

    let status = wait_for(&mut client, &run_id, |status| {
        status["run"]["state"] == json!("failed")
    })
    .await;
    assert_eq!(status["run"]["error"]["code"], json!("stage_failed"));
    assert!(
        status["run"]["error"]["message"]
            .as_str()
            .unwrap()
            .contains("tools"),
        "{status}"
    );
    let activity = &status["activities"]["items"][0];
    assert_eq!(activity["state"], json!("failed"));
    assert_eq!(activity["error"]["code"], json!("stage_failed"));
    server.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_script_is_started_only_after_the_workspace_enables_it() {
    let home = home();
    let server = start(home.path()).await;
    let mut client = connect(&server).await;
    let _session = create_session(&mut client, home.path()).await;
    let saved: Value = client
        .typed(
            "workflow.save",
            json!({
                "source": "project",
                "cwd": home.path(),
                "name": "local-check",
                "script": script_with("local-check", "return { ok: true };"),
            }),
        )
        .await
        .unwrap();
    assert!(
        saved["path"]
            .as_str()
            .unwrap()
            .ends_with(".dimcode/workflows/local-check.js"),
        "{saved}"
    );

    let listed: Value = client
        .typed("workflow.list", json!({"cwd": home.path()}))
        .await
        .unwrap();
    let entry = listed["scripts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == json!("local-check"))
        .unwrap();
    assert_eq!(entry["source"], json!("project"));
    assert_eq!(entry["enabled"], json!(false));

    assert!(
        client
            .typed::<Value>(
                "workflow.start",
                json!({"name": "local-check", "cwd": home.path()}),
            )
            .await
            .is_err()
    );

    let enabled: Value = client
        .typed(
            "workflow.enable",
            json!({"cwd": home.path(), "name": "local-check", "enabled": true}),
        )
        .await
        .unwrap();
    assert_eq!(enabled["enabled"], json!(true));
    assert_eq!(enabled["revision"], json!(1));

    let started: Value = client
        .typed(
            "workflow.start",
            json!({"name": "local-check", "cwd": home.path()}),
        )
        .await
        .unwrap();
    let run_id = started["run_id"].as_str().unwrap();
    let status = wait_for(&mut client, run_id, |status| {
        status["run"]["state"] == json!("completed")
    })
    .await;
    assert_eq!(status["run"]["result"]["preview"], json!("{\"ok\":true}"));
    server.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn startup_recovers_an_unfinished_run_as_paused() {
    let home = home();
    let source = script_with("review-changes", "return { ok: true };");
    let archive = RunArchive::new(home.path());
    let run = RunRecord::new(
        "run-recovered",
        "review-changes",
        RunSource::User,
        StartedBy::Management,
        home.path().to_str().unwrap(),
        CallerRef {
            session_id: "management".into(),
            branch_id: "management".into(),
            call_id: "management".into(),
        },
        ScriptSnapshot::new(source_hash(source.as_bytes())),
    );
    archive.create_run(&run, &source, "{}").unwrap();
    archive.update_index(&run).unwrap();

    let server = start(home.path()).await;
    let mut client = connect(&server).await;
    let _session = create_session(&mut client, home.path()).await;
    let status: Value = client
        .typed("workflow.status", json!({"run_id": "run-recovered"}))
        .await
        .unwrap();
    assert_eq!(status["run"]["state"], json!("paused"));
    assert_eq!(status["run"]["result"], Value::Null);
    server.shutdown();
}
