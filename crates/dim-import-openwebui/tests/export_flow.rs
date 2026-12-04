use dim_agent_types::MessagePart;
use dim_import::{facts, preview};
use dim_import_openwebui::{ParseError, SOURCE, parse_export};

const EXPORT: &str = r#"
[
  {
    "id": "chat-1",
    "title": "Reiskocher",
    "chat": {
      "history": {
        "currentId": "m3",
        "messages": {
          "m1": { "id": "m1", "parentId": null, "role": "user", "content": "Welcher Reis?", "timestamp": 1700000000 },
          "m2": {
            "id": "m2", "parentId": "m1", "role": "assistant", "content": "Kommt drauf an.", "timestamp": 1700000001,
            "output": [
              { "type": "reasoning", "content": [{ "type": "output_text", "text": "Erst nachsehen." }] },
              { "type": "function_call", "id": "call-1", "call_id": "call-1", "name": "fetch_url", "arguments": "{\"url\":\"https://example.com\"}", "status": "completed" },
              { "type": "function_call_output", "id": "fco-1", "call_id": "call-1", "output": [{ "type": "input_text", "text": "Seite geladen." }], "status": "completed" }
            ]
          },
          "m3": { "id": "m3", "parentId": "m2", "role": "user", "content": "Und jetzt?", "timestamp": 1700000002 },
          "m4": { "id": "m4", "parentId": "m2", "role": "assistant", "content": "Abgezweigt und verworfen.", "timestamp": 1700000003 }
        }
      }
    }
  }
]
"#;

#[test]
fn a_chat_becomes_a_transcript_of_its_active_path() {
    let transcripts = parse_export(EXPORT, "/tmp/openwebui").unwrap();

    assert_eq!(transcripts.len(), 1);
    let transcript = &transcripts[0];
    assert_eq!(transcript.source, SOURCE);
    assert_eq!(transcript.source_id, "chat-1");
    assert_eq!(transcript.title.as_deref(), Some("Reiskocher"));
    assert_eq!(transcript.cwd, "/tmp/openwebui");

    let ids: Vec<&str> = transcript
        .records
        .iter()
        .map(|record| record.source_id.as_str())
        .collect();
    assert_eq!(ids, vec!["m1", "m2", "call-1", "m3"]);

    assert_eq!(transcript.records[0].at, 1_700_000_000_000);
    assert_eq!(transcript.records[1].at, 1_700_000_001_000);
    assert_eq!(transcript.records[3].at, 1_700_000_002_000);
}

#[test]
fn a_message_keeps_its_reasoning_and_its_tool_call() {
    let transcript = parse_export(EXPORT, "/tmp/openwebui").unwrap().remove(0);

    let assistant = &transcript.records[1];
    assert!(
        matches!(&assistant.parts[0], MessagePart::Thinking { thinking, .. } if thinking == "Erst nachsehen.")
    );
    let MessagePart::ToolUse {
        id, name, input, ..
    } = &assistant.parts[1]
    else {
        panic!("expected a tool call, got {:?}", assistant.parts[1]);
    };
    assert_eq!(id, "call-1");
    assert_eq!(name, "fetch_url");
    assert_eq!(input["url"], "https://example.com");
    assert!(
        matches!(&assistant.parts[2], MessagePart::Text { text, .. } if text == "Kommt drauf an.")
    );

    let tool = &transcript.records[2];
    let MessagePart::ToolResult {
        tool_use_id,
        content,
        ..
    } = &tool.parts[0]
    else {
        panic!("expected a tool result, got {:?}", tool.parts[0]);
    };
    assert_eq!(tool_use_id, "call-1");
    assert_eq!(
        content,
        &dim_agent_types::ToolContent::Text("Seite geladen.".into())
    );
}

#[test]
fn the_transcript_passes_the_import_face_unchanged() {
    let transcript = parse_export(EXPORT, "/tmp/openwebui").unwrap().remove(0);

    let plan = preview(&transcript).unwrap();
    assert!(plan.refusals.is_empty());
    assert_eq!(plan.records.len(), 4);

    let events = facts(&transcript).unwrap();
    let kinds: Vec<&str> = events.iter().map(|fact| fact.event.kind.key()).collect();
    assert_eq!(kinds.first(), Some(&"import/imported"));
    assert!(kinds.contains(&"step/tool-use"), "{kinds:?}");
    assert!(kinds.contains(&"step/tool-result"), "{kinds:?}");
    assert_eq!(events.len(), 17);
}

#[test]
fn a_chat_without_an_active_message_is_refused() {
    let export = r#"[{"id":"c","chat":{"history":{"messages":{}}}}]"#;

    assert_eq!(
        parse_export(export, "/tmp").unwrap_err(),
        ParseError::NoActiveMessage("c".into())
    );
}

#[test]
fn an_export_that_is_not_json_is_refused() {
    assert!(matches!(
        parse_export("nope", "/tmp").unwrap_err(),
        ParseError::InvalidJson(_)
    ));
}
