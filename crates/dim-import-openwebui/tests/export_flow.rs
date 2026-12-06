use dim_agent_types::{
    ContextCompactionResult, EventKind, ImageSourceType, MessageContent, Role, ToolContent,
    ToolContentBlock,
};
use dim_import::{ImportError, RefusalKind, facts, preview};
use dim_import_openwebui::{ParseError, SOURCE, parse_export};
use serde_json::{Value, json};

const ORDERED: &str = include_str!("fixtures/ordered.json");
const MEDIA: &str = include_str!("fixtures/media.json");
const WORKSPACE: &str = "/caller-supplied/workspace";

#[test]
fn two_tool_rounds_reach_facts_and_continuation_in_source_order() {
    let mut sessions = parse_export(ORDERED, WORKSPACE).unwrap();
    assert_eq!(sessions.len(), 1);
    let session = sessions.pop().unwrap();
    assert_eq!(session.source, SOURCE);
    assert_eq!(session.source_id, "chat-1");
    assert_eq!(session.title.as_deref(), Some("Reiskocher"));
    assert_eq!(session.cwd, WORKSPACE);
    let plan = preview(&session).unwrap();
    assert!(plan.refusals.is_empty());
    assert_eq!(plan.session, session);
    assert_eq!(session.records.first().unwrap().at, 1_700_000_000_000);
    assert_eq!(session.records.last().unwrap().at, 1_700_000_002_000);
    let events = facts(&session).unwrap();
    assert_eq!(events[0].event.kind.key(), "import/imported");
    let mut replay = Vec::new();
    for fact in &events {
        match &fact.event.kind {
            EventKind::Thinking(data) => replay.push(json!(["thinking", data.delta])),
            EventKind::Text(data) => replay.push(json!(["text", data.delta])),
            EventKind::ToolUse(data) => replay.push(json!([
                "call",
                data.call.id,
                data.call.name,
                data.call.input,
                data.turn_id
            ])),
            EventKind::ToolResult(data) => {
                for result in &data.results {
                    replay.push(json!([
                        "result",
                        result.call_id,
                        result.result.content,
                        result.result.is_error,
                        data.turn_id
                    ]));
                }
            }
            _ => continue,
        }
        assert_eq!(fact.event.create_at, 1_700_000_001_000);
    }
    assert_eq!(
        replay,
        [
            json!(["thinking", "Erst nachsehen."]),
            json!(["call", "lookup", "lookup", {"grain":"rice"}, "import:m2"]),
            json!(["result", "lookup", "Gefunden.", false, "import:m2"]),
            json!(["text", "Noch ein Schritt."]),
            json!(["call", "measure", "measure", {"unit":"g"}, "import:m2#2"]),
            json!(["result", "measure", "Kein Messwert.", true, "import:m2#2"]),
            json!(["text", "Kommt drauf an."]),
        ]
    );
    let EventKind::ContextCompaction(cut) = &events.last().unwrap().event.kind else {
        panic!("missing context baseline")
    };
    let ContextCompactionResult::Completed { replacement, .. } = &cut.outcome else {
        panic!("missing imported context")
    };
    let roles: Vec<_> = replacement[1..].iter().map(|m| m.role).collect();
    assert_eq!(
        roles,
        [
            Role::User,
            Role::Assistant,
            Role::ToolResult,
            Role::Assistant,
            Role::ToolResult,
            Role::Assistant,
            Role::User
        ]
    );
    for (message, record) in replacement[1..].iter().zip(&session.records) {
        assert_eq!(message.content, MessageContent::Parts(record.parts.clone()));
    }
    let serialized = serde_json::to_string(replacement).unwrap();
    for absent in [
        "Display-only aggregate",
        "display-only citation",
        "Discarded alternative",
    ] {
        assert!(!serialized.contains(absent));
    }
}

#[test]
fn typed_tool_images_errors_and_interpreter_text_reach_the_native_facts() {
    let session = parse_export(MEDIA, WORKSPACE).unwrap().remove(0);
    let events = facts(&session).unwrap();
    let result = events
        .iter()
        .find_map(|f| match &f.event.kind {
            EventKind::ToolResult(data) => Some(&data.results[0]),
            _ => None,
        })
        .unwrap();
    assert_eq!(result.call_id, "thumbnail");
    assert_eq!(result.result.is_error, Some(true));
    let ToolContent::Blocks(blocks) = &result.result.content else {
        panic!("missing tool image")
    };
    let [
        ToolContentBlock::Text { text: before },
        ToolContentBlock::Image { source },
        ToolContentBlock::Text { text: after },
    ] = &blocks[..]
    else {
        panic!("missing mixed tool content")
    };
    assert_eq!(
        (before.as_str(), after.as_str()),
        ("Sample at rejection time", "End of sample")
    );
    assert_eq!(source.source_type, ImageSourceType::Base64);
    assert_eq!(source.media_type, "image/png");
    assert_eq!(
        source.data.as_deref(),
        Some(
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGNQcGgAAAFkAOHHE8n2AAAAAElFTkSuQmCC"
        )
    );
    let texts: Vec<_> = events
        .iter()
        .filter_map(|f| match &f.event.kind {
            EventKind::Text(data) => Some(data.delta.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        texts,
        [
            "<code_interpreter>\nprint(2 + 2)\n</code_interpreter>\n<code_interpreter_output>\n4\n</code_interpreter_output>",
            "The answer is four."
        ]
    );
}

#[test]
fn lossy_inputs_identify_the_chat_message_and_reason_before_facts_exist() {
    for (pointer, bad, reason) in [
        ("/output/0/status", json!("in_progress"), "in_progress"),
        ("/output/1/status", json!("incomplete"), "incomplete"),
        ("/output/0/arguments", json!("{missing"), "arguments"),
        ("/output/0/arguments", json!("[]"), "arguments"),
        (
            "/output/1/output/1/image_url",
            json!("/api/v1/files/example/content"),
            "input_image",
        ),
        (
            "/output/1/output/1/image_url",
            json!("data:image/png;base64,%%%"),
            "base64",
        ),
        (
            "/output/2/output",
            json!({"files": ["plot.png"]}),
            "code_interpreter",
        ),
        (
            "/output/2/type",
            json!("open_webui:unmapped"),
            "open_webui:unmapped",
        ),
        ("/parentId", json!("missing"), "missing parent missing"),
        ("/parentId", json!("answer"), "cycle"),
    ] {
        let mut export: Value = serde_json::from_str(MEDIA).unwrap();
        *export[0]["chat"]["history"]["messages"]["answer"]
            .pointer_mut(pointer)
            .unwrap() = bad;
        let error = parse_export(&export.to_string(), WORKSPACE).unwrap_err();
        let ParseError::Message {
            chat,
            message,
            reason: detail,
        } = error
        else {
            panic!("unexpected refusal: {error}")
        };
        assert_eq!((chat.as_str(), message.as_str()), ("media-chat", "answer"));
        assert!(detail.contains(reason), "{pointer}: {detail}");
    }
}

#[test]
fn a_terminal_call_with_no_recorded_result_is_refused_by_session_import() {
    let mut export: Value = serde_json::from_str(MEDIA).unwrap();
    export[0]["chat"]["history"]["messages"]["answer"]["output"]
        .as_array_mut()
        .unwrap()
        .truncate(1);
    let session = parse_export(&export.to_string(), WORKSPACE)
        .unwrap()
        .remove(0);
    let plan = preview(&session).unwrap();
    assert_eq!(plan.refusals.len(), 1);
    let refusal = &plan.refusals[0];
    assert_eq!(refusal.kind, RefusalKind::UnfinishedToolCall);
    assert_eq!(session.records[refusal.record].source_id, "answer");
    assert_eq!(
        facts(&session).unwrap_err(),
        ImportError::Refused {
            refusals: plan.refusals
        }
    );
}

#[test]
fn an_export_without_a_resolvable_active_message_is_refused() {
    let export = r#"[{"id":"c","chat":{"history":{"messages":{}}}}]"#;
    assert_eq!(
        parse_export(export, WORKSPACE).unwrap_err(),
        ParseError::NoActiveMessage("c".into())
    );
    let export = r#"[{"id":"c","chat":{"history":{"currentId":"missing","messages":{}}}}]"#;
    assert_eq!(
        parse_export(export, WORKSPACE).unwrap_err(),
        ParseError::UnknownActiveMessage {
            chat: "c".into(),
            message: "missing".into()
        }
    );
}

#[test]
fn an_export_that_is_not_json_is_refused() {
    assert!(matches!(
        parse_export("nope", WORKSPACE).unwrap_err(),
        ParseError::InvalidJson(_)
    ));
}
