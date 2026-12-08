//! Deterministic non-repetitive content corpus for #2404 measurement.
//!
//! `content-corpus ROOT` writes ROOT/dimcode.sqlite with ten Sessions whose
//! requests, tools, system prompts, capability snapshots, response outputs,
//! provider-tool payloads and before-trace drafts carry pseudo-random text, so
//! the compression ratio is measured on content that does not repeat.

use dim_agent_runtime::{
    SessionConfig, StoredEvent, TimelineStore, TimelineTrace, core::TraceStep,
};
use dim_agent_types::*;
use dim_app_server::storage::{SqliteStorage, SqliteTimelineStore};
use serde_json::json;
use std::sync::Arc;

fn next(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

fn text(state: &mut u64, len: usize) -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789!#$%&()*+,-./:;<=>?@[]^_{|}~ ";
    (0..len)
        .map(|_| ALPHABET[(next(state) % ALPHABET.len() as u64) as usize] as char)
        .collect()
}

fn record(sequence: u64, kind: EventKind) -> StoredEvent {
    StoredEvent {
        event: Arc::new(AgentEvent {
            id: format!("corpus:{sequence}"),
            sequence,
            create_at: 1_700_000_000_000 + sequence * 8,
            tags: None,
            parent_call_id: None,
            kind,
        }),
        trace: None,
        batch_end: sequence,
    }
}

fn snapshot(state: &mut u64) -> ModelCapabilitySnapshot {
    let mut capabilities = ModelCapabilities::with_limits(128_000, 16_384);
    capabilities.provider_state = Some(
        json!({"padding": text(state, 4096)})
            .as_object()
            .unwrap()
            .clone(),
    );
    ModelCapabilitySnapshot {
        target: ModelId {
            provider_id: "offline".into(),
            model_id: "fixture".into(),
        },
        capabilities,
        reasoning: None,
        service_tier: None,
    }
}

fn output(state: &mut u64) -> ProviderResponseOutput {
    ProviderResponseOutput {
        model_id: "fixture".into(),
        endpoint: "offline/responses".into(),
        items: vec![
            json!({"type":"message","signature":text(state, 512),"payload":text(state, 6000)})
                .as_object()
                .unwrap()
                .clone(),
        ],
    }
}

fn request(state: &mut u64, messages: Vec<Message>) -> Arc<ModelRequest> {
    let mut request = ModelRequest::new("offline", "fixture", messages);
    request.tools = Some(Arc::new(vec![
        serde_json::from_value(json!({
            "name": "corpus",
            "description": text(state, 4096),
            "inputSchema": {"type": "object"},
            "source": "static"
        }))
        .unwrap(),
    ]));
    request.system = Some(Arc::new(SystemPrompt::Text(text(state, 4096))));
    request.capability_snapshot = Some(snapshot(state));
    Arc::new(request)
}

fn prepare(sequence: u64, state: &mut u64) -> StoredEvent {
    let first = text(state, 8192);
    let second = text(state, 2048);
    let message_request = request(
        state,
        vec![
            Message::text(Role::User, first),
            Message::text(Role::Assistant, second),
        ],
    );
    let mut prepare = record(
        sequence,
        EventKind::ContextPrepare(ContextPrepareData {
            turn_id: "turn".into(),
            request_id: "request".into(),
            through: 0,
            request: message_request,
            configuration: None,
            prompt: None,
            recovery: None,
            failure_chain: None,
        }),
    );
    let original_text = text(state, 8192);
    let original = request(state, vec![Message::text(Role::User, original_text)]);
    let step_first = text(state, 8192);
    let step_second = text(state, 2048);
    let step = request(
        state,
        vec![
            Message::text(Role::User, step_first),
            Message::text(Role::Assistant, step_second),
        ],
    );
    prepare.trace = Some(TimelineTrace {
        event_id: prepare.event.id.clone(),
        original: EventDraft::new(EventKind::ContextPrepare(ContextPrepareData {
            turn_id: "turn".into(),
            request_id: "request".into(),
            through: 0,
            request: original,
            configuration: None,
            prompt: None,
            recovery: None,
            failure_chain: None,
        })),
        steps: vec![TraceStep {
            handler: "corpus".into(),
            result: Some(EventDraft::new(EventKind::ContextPrepare(
                ContextPrepareData {
                    turn_id: "turn".into(),
                    request_id: "request".into(),
                    through: 0,
                    request: step,
                    configuration: None,
                    prompt: None,
                    recovery: None,
                    failure_chain: None,
                },
            ))),
        }],
    });
    prepare
}

fn changes(state: &mut u64) -> Vec<serde_json::Value> {
    (0..8)
        .map(|index| json!({"index": index, "value": text(state, 600)}))
        .collect()
}

async fn publish(store: &SqliteTimelineStore, session: &str, records: Vec<StoredEvent>) {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    store
        .append(
            dim_agent_runtime::TimelineKey {
                session_id: session.into(),
                branch_id: "main".into(),
            },
            records,
            Box::new(move |result| {
                let _ = sender.send(result);
            }),
        )
        .unwrap();
    receiver.await.unwrap().unwrap();
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::env::args()
        .nth(1)
        .ok_or("usage: content-corpus ROOT")?;
    std::fs::create_dir_all(&root)?;
    let path = std::path::PathBuf::from(&root).join("dimcode.sqlite");
    let _ = std::fs::remove_file(&path);
    let db = SqliteStorage::open(path.clone())?;
    let store = SqliteTimelineStore::new(db.clone());
    let mut state = 0x2404_2026_1208u64;
    for index in 0..10u64 {
        let session = format!("corpus-{index}");
        store
            .create_session(&session, &SessionConfig::default())
            .await?;
        let user = text(&mut state, 8192);
        let assistant = text(&mut state, 2048);
        let call_request = request(
            &mut state,
            vec![
                Message::text(Role::User, user),
                Message::text(Role::Assistant, assistant),
            ],
        );
        let records = vec![
            record(
                1,
                EventKind::InputMessage(InputMessageData {
                    web_search: Some(index % 2 == 0),
                    ..InputMessageData::text("go", None)
                }),
            ),
            prepare(2, &mut state),
            record(
                3,
                EventKind::ModelCall(ModelCallData {
                    turn_id: "turn".into(),
                    request_id: "request".into(),
                    request: call_request,
                    configuration: None,
                    prompt: None,
                    failure_chain: None,
                }),
            ),
            record(
                4,
                EventKind::ModelContent(ModelContentData {
                    turn_id: "turn".into(),
                    request_id: "request".into(),
                    content: vec![MessagePart::Text {
                        text: text(&mut state, 512),
                        start_time: None,
                        end_time: None,
                        provider_metadata: None,
                    }],
                    response_output: Some(output(&mut state)),
                }),
            ),
            record(
                5,
                EventKind::ProviderTool(ProviderToolData {
                    turn_id: "turn".into(),
                    request_id: "request".into(),
                    call: ProviderToolOutput {
                        call_id: "call".into(),
                        name: "corpus".into(),
                        input: json!({"text": text(&mut state, 1024)})
                            .as_object()
                            .unwrap()
                            .clone(),
                        output: json!({"text": text(&mut state, 5000)})
                            .as_object()
                            .unwrap()
                            .clone(),
                        is_error: false,
                    },
                }),
            ),
            record(
                6,
                EventKind::Source(SourceData {
                    turn_id: "turn".into(),
                    request_id: "request".into(),
                    source: SourceReference {
                        id: "source".into(),
                        url: format!("https://example.invalid/{}", text(&mut state, 2048)),
                        title: Some(text(&mut state, 512)),
                        provider_metadata: None,
                    },
                }),
            ),
            record(
                7,
                EventKind::Extension(
                    ExtensionEvent::new(
                        "corpus",
                        "changes",
                        json!({"changes": changes(&mut state)}),
                    )
                    .unwrap(),
                ),
            ),
        ];
        publish(&store, &session, records).await;
    }
    store.close().await?;
    db.close().await?;
    println!(
        "{}",
        json!({"scenario": "content-corpus", "database": path, "sessions": 10})
    );
    Ok(())
}
