use dim_import::{
    ImportError, ImportedSession, Part, Record, Refusal, RefusalKind, Role, TRANSCRIPT_VERSION,
    ToolCall, ToolResult, preview,
};

fn session(records: Vec<Record>) -> ImportedSession {
    ImportedSession {
        version: TRANSCRIPT_VERSION,
        source: "openwebui".into(),
        source_id: "chat-1".into(),
        cwd: "/home/dennis/projekte/agents/openwebui-sessions".into(),
        title: Some("Imported chat".into()),
        model: None,
        records,
    }
}

fn record(role: Role, source_id: &str, parts: Vec<Part>) -> Record {
    Record {
        role,
        at: 1_700_000_000_000,
        source_id: source_id.into(),
        parts,
    }
}

#[test]
fn a_transcript_previews_its_records_in_order() {
    let plan = preview(&session(vec![
        record(Role::User, "m1", vec![Part::Text("hello".into())]),
        record(
            Role::Assistant,
            "m2",
            vec![Part::Text("hi".into()), Part::Thinking("hmm".into())],
        ),
    ]))
    .unwrap();

    assert_eq!(plan.records.len(), 2);
    assert_eq!(plan.records[0].source_id, "m1");
    assert_eq!(plan.records[1].source_id, "m2");
    assert_eq!(plan.title.as_deref(), Some("Imported chat"));
    assert!(plan.refusals.is_empty());
}

#[test]
fn a_tool_result_without_its_call_is_refused() {
    let plan = preview(&session(vec![
        record(
            Role::Assistant,
            "m1",
            vec![Part::ToolCall(ToolCall {
                id: "call-1".into(),
                name: "read".into(),
                input: serde_json::json!({"path": "a"}),
            })],
        ),
        record(
            Role::Tool,
            "m2",
            vec![Part::ToolResult(ToolResult {
                call_id: "call-2".into(),
                content: "done".into(),
                is_error: false,
            })],
        ),
    ]))
    .unwrap();

    assert_eq!(
        plan.refusals,
        vec![Refusal {
            record: 1,
            kind: RefusalKind::UnpairedToolResult,
        }]
    );
}

#[test]
fn a_call_id_used_twice_is_refused() {
    let call = || {
        Part::ToolCall(ToolCall {
            id: "call-1".into(),
            name: "read".into(),
            input: serde_json::json!({}),
        })
    };
    let plan = preview(&session(vec![
        record(Role::Assistant, "m1", vec![call()]),
        record(Role::Assistant, "m2", vec![call()]),
    ]))
    .unwrap();

    assert_eq!(
        plan.refusals,
        vec![Refusal {
            record: 1,
            kind: RefusalKind::DuplicateCallId,
        }]
    );
}

#[test]
fn an_unsupported_transcript_version_is_refused() {
    let mut transcript = session(Vec::new());
    transcript.version = 2;

    assert_eq!(
        preview(&transcript),
        Err(ImportError::UnsupportedVersion { found: 2 })
    );
}
