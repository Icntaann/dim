use dim_import::face::SessionImport;
use dim_import::{ImportedSession, Record, Role, TRANSCRIPT_VERSION};
use rutis::host::CtxHost;
use rutis_bridge::session::{HostDispatch, Value as BridgeValue, decode_value, host_key, settle};

fn transcript() -> ImportedSession {
    ImportedSession {
        version: TRANSCRIPT_VERSION,
        source: "openwebui".into(),
        source_id: "chat-1".into(),
        cwd: "/home/dennis/projekte/agents/openwebui-sessions".into(),
        title: Some("Imported chat".into()),
        model: None,
        provenance: None,
        records: vec![Record {
            role: Role::User,
            at: 1_700_000_000_000,
            source_id: "m1".into(),
            in_context: true,
            parts: vec![dim_agent_types::MessagePart::Text {
                provider_metadata: None,
                text: "hello".into(),
                start_time: None,
                end_time: None,
            }],
            content: None,
        }],
    }
}

#[tokio::test]
async fn the_host_dispatch_previews_a_transcript_by_name() {
    let root = rutis::Ctx::root().unwrap();
    root.plugin(SessionImport).await.unwrap();

    let face = root
        .get_at::<dyn HostDispatch>(&host_key("sessionImport"))
        .expect("sessionImport is served at its host key");
    let args = BridgeValue::List(vec![serde_json::to_value(transcript()).unwrap().into()]);
    let reply = face.invoke("preview", args).unwrap();
    let document: serde_json::Value = decode_value(settle(reply).await.unwrap()).unwrap();

    assert_eq!(document["session"]["source"], "openwebui");
    assert_eq!(document["session"]["records"].as_array().unwrap().len(), 1);
    assert!(document["refusals"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn apply_answers_publish_unavailable_until_the_publisher_exists() {
    let root = rutis::Ctx::root().unwrap();
    root.plugin(SessionImport).await.unwrap();

    let face = root
        .get_at::<dyn HostDispatch>(&host_key("sessionImport"))
        .expect("sessionImport is served at its host key");
    let args = BridgeValue::List(vec![serde_json::to_value(transcript()).unwrap().into()]);
    let reply = face.invoke("apply", args).unwrap();

    let error = settle(reply).await.expect_err("apply is not served yet");
    assert_eq!(error.data().unwrap()["code"], "publish_unavailable");
}

#[tokio::test]
async fn apply_and_preview_name_the_same_refused_records() {
    let root = rutis::Ctx::root().unwrap();
    root.plugin(SessionImport).await.unwrap();
    let face = root
        .get_at::<dyn HostDispatch>(&host_key("sessionImport"))
        .unwrap();
    let mut input = transcript();
    let mut different_context = input.records[0].clone();
    different_context.source_id = "m2".into();
    different_context.content = Some(dim_agent_types::MessageContent::Text(
        "different baseline".into(),
    ));
    input.records[0].role = Role::Tool;
    input.records.push(different_context);
    let args = || BridgeValue::List(vec![serde_json::to_value(&input).unwrap().into()]);
    let plan: serde_json::Value = decode_value(
        settle(face.invoke("preview", args()).unwrap())
            .await
            .unwrap(),
    )
    .unwrap();
    let error = settle(face.invoke("apply", args()).unwrap())
        .await
        .unwrap_err()
        .data()
        .unwrap();
    assert_eq!(
        plan["refusals"],
        serde_json::json!([{"record":0,"kind":"unrepresentable"},{"record":1,"kind":"unrepresentable"}])
    );
    assert_eq!(error["code"], "refused_records");
    assert_eq!(error["refusals"], plan["refusals"]);
}

#[tokio::test]
async fn an_unknown_method_is_refused() {
    let root = rutis::Ctx::root().unwrap();
    root.plugin(SessionImport).await.unwrap();

    let face = root
        .get_at::<dyn HostDispatch>(&host_key("sessionImport"))
        .expect("sessionImport is served at its host key");
    let error = face
        .invoke("delete", BridgeValue::List(Vec::new()))
        .expect_err("no such method");
    assert!(error.to_string().contains("delete"), "{error}");
}
