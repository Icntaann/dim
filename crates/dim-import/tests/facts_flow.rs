use dim_agent_types::{EventKind, InputMode};
use dim_import::{ImportedSession, Part, Record, Role as ImportedRole, TRANSCRIPT_VERSION, facts};

fn transcript() -> ImportedSession {
    ImportedSession {
        version: TRANSCRIPT_VERSION,
        source: "openwebui".into(),
        source_id: "chat-1".into(),
        cwd: "/home/dennis/projekte/agents/openwebui-sessions".into(),
        title: Some("Imported chat".into()),
        model: None,
        records: vec![
            Record {
                role: ImportedRole::User,
                at: 1_700_000_000_000,
                source_id: "m1".into(),
                parts: vec![Part::Text("hello".into())],
            },
            Record {
                role: ImportedRole::Assistant,
                at: 1_700_000_001_000,
                source_id: "m2".into(),
                parts: vec![Part::Text("hi".into())],
            },
        ],
    }
}

#[test]
fn a_two_record_transcript_becomes_the_imported_history_sequence() {
    let events = facts(&transcript()).unwrap();

    let kinds: Vec<&str> = events
        .iter()
        .map(|event| event.kind.key())
        .map(|name| match name {
            "extension" => "import/imported",
            other => other,
        })
        .collect();

    assert_eq!(
        kinds,
        vec![
            "import/imported",
            "input/message",
            "input/applied",
            "input/consumed",
            "step/text",
            "step/model-content",
            "step/model-output-end",
            "context/compact",
            "context/compaction-start",
            "context/compaction",
        ]
    );

    let sequences: Vec<u64> = events.iter().map(|event| event.sequence).collect();
    assert_eq!(sequences, (1..=events.len() as u64).collect::<Vec<_>>());
}

#[test]
fn each_record_keeps_its_own_timestamp_and_identity() {
    let events = facts(&transcript()).unwrap();

    let user = &events[1];
    assert_eq!(user.create_at, 1_700_000_000_000);
    let EventKind::InputMessage(input) = &user.kind else {
        panic!("expected an input message, got {:?}", user.kind);
    };
    assert_eq!(input.mode, Some(InputMode::Append));
    let content = input.user.as_ref().unwrap().content.clone();
    assert!(matches!(&content[0], dim_agent_types::ContentBlock::Text { text } if text == "hello"));

    let assistant = &events[4];
    assert_eq!(assistant.create_at, 1_700_000_001_000);
    let EventKind::Text(text) = &assistant.kind else {
        panic!("expected text, got {:?}", assistant.kind);
    };
    assert_eq!(text.delta, "hi");

    let message = &events[5];
    let EventKind::ModelContent(content) = &message.kind else {
        panic!("expected model content, got {:?}", message.kind);
    };
    assert!(
        matches!(&content.content[0], dim_agent_types::MessagePart::Text { text, .. } if text == "hi")
    );
}

#[test]
fn provenance_names_the_source_and_the_transcript_version() {
    let events = facts(&transcript()).unwrap();

    let EventKind::Extension(provenance) = &events[0].kind else {
        panic!("expected the provenance event, got {:?}", events[0].kind);
    };
    let document = serde_json::to_value(provenance).unwrap();
    let data = &document["data"];
    assert_eq!(data["source"], "openwebui");
    assert_eq!(data["sourceId"], "chat-1");
    assert_eq!(data["version"], 1);
}

#[test]
fn record_facts_carry_the_import_record_tag() {
    let events = facts(&transcript()).unwrap();

    let tags = events[1].tags.as_ref().unwrap();
    assert!(tags.iter().any(|tag| tag == "import:openwebui"), "{tags:?}");
    assert!(tags.iter().any(|tag| tag == "import-record:m1"), "{tags:?}");
    let provenance = events[0].tags.as_ref().unwrap();
    assert!(
        provenance.iter().any(|tag| tag == "import:openwebui"),
        "{provenance:?}"
    );
    assert!(
        !provenance
            .iter()
            .any(|tag| tag.starts_with("import-record:")),
        "{provenance:?}"
    );
}

#[test]
fn the_compaction_baseline_names_the_source() {
    let events = facts(&transcript()).unwrap();

    let start = &events[8];
    let EventKind::ContextCompactionStart(start) = &start.kind else {
        panic!("expected a compaction start, got {:?}", start.kind);
    };
    assert_eq!(start.strategy, "openwebui");
    assert_eq!(start.through, 7);
}

#[test]
fn a_tool_call_and_its_result_pair_up_in_order() {
    let mut transcript = transcript();
    transcript.records = vec![
        Record {
            role: ImportedRole::User,
            at: 1_700_000_000_000,
            source_id: "m1".into(),
            parts: vec![Part::Text("read a".into())],
        },
        Record {
            role: ImportedRole::Assistant,
            at: 1_700_000_001_000,
            source_id: "m2".into(),
            parts: vec![
                Part::Thinking("hmm".into()),
                Part::Text("let me look".into()),
                Part::ToolCall(dim_import::ToolCall {
                    id: "call-1".into(),
                    name: "read".into(),
                    input: serde_json::json!({"path": "a"}),
                }),
            ],
        },
        Record {
            role: ImportedRole::Tool,
            at: 1_700_000_002_000,
            source_id: "m3".into(),
            parts: vec![Part::ToolResult(dim_import::ToolResult {
                call_id: "call-1".into(),
                content: "file a".into(),
                is_error: false,
            })],
        },
    ];

    let events = facts(&transcript).unwrap();
    let kinds: Vec<&str> = events.iter().map(|event| event.kind.key()).collect();
    assert_eq!(
        kinds,
        vec![
            "import/imported",
            "input/message",
            "input/applied",
            "input/consumed",
            "step/thinking",
            "step/text",
            "step/tool-use-start",
            "step/tool-use",
            "step/model-content",
            "step/model-output-end",
            "step/tool-result",
            "context/compact",
            "context/compaction-start",
            "context/compaction",
        ]
    );

    let EventKind::ModelContent(content) = &events[8].kind else {
        panic!("expected model content, got {:?}", events[8].kind);
    };
    assert!(
        matches!(&content.content[0], dim_agent_types::MessagePart::Thinking { thinking, .. } if thinking == "hmm")
    );
    assert!(
        matches!(&content.content[2], dim_agent_types::MessagePart::ToolUse { id, .. } if id == "call-1")
    );

    let EventKind::ModelOutputEnd(end) = &events[9].kind else {
        panic!("expected model output end, got {:?}", events[9].kind);
    };
    assert!(matches!(
        end.outcome,
        dim_agent_types::ModelOutputOutcome::Completed {
            finish_reason: dim_agent_types::FinishReason::ToolUse
        }
    ));

    let EventKind::ToolResult(result) = &events[10].kind else {
        panic!("expected a tool result, got {:?}", events[10].kind);
    };
    assert_eq!(result.results.len(), 1);
    assert_eq!(result.results[0].call_id, "call-1");
    assert_eq!(result.turn_id, "import:m2");
}

#[test]
fn a_tool_call_without_its_result_is_unfinished() {
    let mut transcript = transcript();
    transcript.records.push(Record {
        role: ImportedRole::Assistant,
        at: 1_700_000_002_000,
        source_id: "m3".into(),
        parts: vec![Part::ToolCall(dim_import::ToolCall {
            id: "call-1".into(),
            name: "read".into(),
            input: serde_json::json!({}),
        })],
    });

    assert_eq!(
        facts(&transcript),
        Err(dim_import::ImportError::UnfinishedToolCall { record: 2 })
    );
}

#[test]
fn a_transcript_with_a_refused_record_produces_no_facts() {
    let mut transcript = transcript();
    transcript.records.push(Record {
        role: ImportedRole::Tool,
        at: 1_700_000_002_000,
        source_id: "m3".into(),
        parts: vec![Part::ToolResult(dim_import::ToolResult {
            call_id: "missing".into(),
            content: "x".into(),
            is_error: false,
        })],
    });

    let Err(error) = facts(&transcript) else {
        panic!("expected a refusal");
    };
    assert_eq!(error, dim_import::ImportError::Refused { records: vec![2] });
}
