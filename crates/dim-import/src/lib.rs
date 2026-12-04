//! Source-agnostic import of foreign conversations as native Session history.
//!
//! A caller parses its own source format into an [`ImportedSession`] and passes it to this
//! crate. Parsing stays with the caller; this crate owns what a Session made of a transcript
//! contains, which records it refuses, and — through the plugin face — the write itself.
//! Design: `docs/design/plugins/SessionImport.md`.

use serde::{Deserialize, Serialize};

use dim_agent_types::{
    AgentEvent, CompactionDiagnosticsRecord, CompactionReason, CompactionStrategyRecord,
    CompactionTrigger, ContentBlock, ContextCompactData, ContextCompactionData,
    ContextCompactionResult, ContextCompactionStartData, EventKind, ExtensionEvent, FinishReason,
    InputAppliedData, InputConsumedData, InputMessageData, InputMode, Message, MessagePart,
    ModelContentData, ModelOutputEndData, ModelOutputOutcome, Role as NativeRole, TextData,
    ThinkingData, ToolCall as NativeToolCall, ToolCallResult, ToolResult as NativeToolResult,
    ToolResultData, ToolUseData, ToolUseStartData, UserInput,
};
use serde_json::json;
use std::collections::BTreeMap;

/// The transcript format this crate accepts.
pub const TRANSCRIPT_VERSION: u32 = 1;

/// One conversation a caller wants written as a native Session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImportedSession {
    pub version: u32,
    pub source: String,
    pub source_id: String,
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub records: Vec<Record>,
}

/// One original message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Record {
    pub role: Role,
    pub at: u64,
    pub source_id: String,
    pub parts: Vec<Part>,
}

/// The speaker a record belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    User,
    Assistant,
    Tool,
}

/// One piece of a record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Part {
    Text(String),
    Thinking(String),
    ToolCall(ToolCall),
    ToolResult(ToolResult),
}

/// A historical tool call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub input: serde_json::Value,
}

/// The result of a historical tool call, paired with it by `call_id`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToolResult {
    pub call_id: String,
    pub content: String,
    pub is_error: bool,
}

/// What a transcript would become, before anything is written.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionPlan {
    pub source: String,
    pub source_id: String,
    pub cwd: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub records: Vec<Record>,
    pub refusals: Vec<Refusal>,
}

/// A record the native format cannot represent. A Session with any refusal is not written.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Refusal {
    pub record: usize,
    pub kind: RefusalKind,
}

/// Why a record is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefusalKind {
    /// A tool result names a call no earlier record made.
    UnpairedToolResult,
    /// A call id appears twice, so a result cannot be attributed.
    DuplicateCallId,
}

/// A transcript this crate will not read at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportError {
    UnsupportedVersion {
        found: u32,
    },
    EmptyIdentity {
        field: &'static str,
    },
    /// The transcript preview refused these records, so nothing is written.
    Refused {
        records: Vec<usize>,
    },
    /// This record holds a part the native history cannot represent yet.
    Unrepresentable {
        record: usize,
    },
    /// A tool call has no result by the end of the transcript.
    UnfinishedToolCall {
        record: usize,
    },
    /// The provenance domain or name is not a valid extension key.
    Provenance(String),
}

/// The Session a transcript would produce, and the records it refuses.
pub fn preview(session: &ImportedSession) -> Result<SessionPlan, ImportError> {
    if session.version != TRANSCRIPT_VERSION {
        return Err(ImportError::UnsupportedVersion {
            found: session.version,
        });
    }
    for (field, value) in [
        ("source", &session.source),
        ("sourceId", &session.source_id),
    ] {
        if value.is_empty() {
            return Err(ImportError::EmptyIdentity { field });
        }
    }
    let mut refusals = Vec::new();
    let mut calls: Vec<&str> = Vec::new();
    for (index, record) in session.records.iter().enumerate() {
        for part in &record.parts {
            match part {
                Part::ToolCall(call) => {
                    if calls.contains(&call.id.as_str()) {
                        refusals.push(Refusal {
                            record: index,
                            kind: RefusalKind::DuplicateCallId,
                        });
                    } else {
                        calls.push(&call.id);
                    }
                }
                Part::ToolResult(result) => {
                    if !calls.contains(&result.call_id.as_str()) {
                        refusals.push(Refusal {
                            record: index,
                            kind: RefusalKind::UnpairedToolResult,
                        });
                    }
                }
                Part::Text(_) | Part::Thinking(_) => {}
            }
        }
    }
    Ok(SessionPlan {
        source: session.source.clone(),
        source_id: session.source_id.clone(),
        cwd: session.cwd.clone(),
        title: session.title.clone(),
        model: session.model.clone(),
        records: session.records.clone(),
        refusals,
    })
}

/// The native facts a transcript becomes, in order, with nothing written yet.
///
/// The sequence is the one Migration produces today: provenance, then each record's facts, then one
/// compaction over the imported records. Turn boundaries are not part of it.
pub fn facts(session: &ImportedSession) -> Result<Vec<AgentEvent>, ImportError> {
    let plan = preview(session)?;
    if !plan.refusals.is_empty() {
        return Err(ImportError::Refused {
            records: plan.refusals.iter().map(|refusal| refusal.record).collect(),
        });
    }
    let now = unix_millis();
    let source_tag = format!("import:{}", session.source);
    let mut events = Vec::new();
    let mut pending: BTreeMap<String, (String, usize)> = BTreeMap::new();

    let provenance = ExtensionEvent::new(
        "import",
        "imported",
        json!({
            "version": session.version,
            "source": session.source,
            "sourceId": session.source_id,
            "meaning": "Imported history; historical execution is not resumed",
        }),
    )
    .map_err(ImportError::Provenance)?;
    push(
        &mut events,
        EventKind::Extension(provenance),
        now,
        vec![source_tag.clone()],
    );

    for (index, record) in plan.records.iter().enumerate() {
        let record_tag = format!("import-record:{}", record.source_id);
        let tags = vec![source_tag.clone(), record_tag];
        let at = record.at;
        let request = format!("import:{}", record.source_id);
        match record.role {
            Role::User => {
                let mut content = Vec::new();
                for part in &record.parts {
                    match part {
                        Part::Text(text) => content.push(ContentBlock::Text { text: text.clone() }),
                        _ => return Err(ImportError::Unrepresentable { record: index }),
                    }
                }
                let id = push(
                    &mut events,
                    EventKind::InputMessage(InputMessageData {
                        user: Some(UserInput { content }),
                        mode: Some(InputMode::Append),
                        ..Default::default()
                    }),
                    at,
                    tags.clone(),
                );
                push(
                    &mut events,
                    EventKind::InputApplied(InputAppliedData {
                        input_id: id.clone(),
                        mode: Some(InputMode::Append),
                    }),
                    at,
                    tags.clone(),
                );
                push(
                    &mut events,
                    EventKind::InputConsumed(InputConsumedData { input_id: id }),
                    at,
                    tags,
                );
            }
            Role::Assistant => {
                let mut parts = Vec::new();
                let mut called = false;
                for part in &record.parts {
                    match part {
                        Part::Text(text) => {
                            push(
                                &mut events,
                                EventKind::Text(TextData {
                                    turn_id: request.clone(),
                                    request_id: request.clone(),
                                    delta: text.clone(),
                                }),
                                at,
                                tags.clone(),
                            );
                            parts.push(MessagePart::Text {
                                provider_metadata: None,
                                text: text.clone(),
                                start_time: None,
                                end_time: None,
                            });
                        }
                        Part::Thinking(thinking) => {
                            push(
                                &mut events,
                                EventKind::Thinking(ThinkingData {
                                    turn_id: request.clone(),
                                    request_id: request.clone(),
                                    delta: thinking.clone(),
                                }),
                                at,
                                tags.clone(),
                            );
                            parts.push(MessagePart::Thinking {
                                provider_metadata: None,
                                thinking: thinking.clone(),
                                start_time: None,
                                end_time: None,
                            });
                        }
                        Part::ToolCall(call) => {
                            called = true;
                            pending.insert(call.id.clone(), (request.clone(), index));
                            let input = call.input.as_object().cloned().unwrap_or_default();
                            push(
                                &mut events,
                                EventKind::ToolUseStart(ToolUseStartData {
                                    turn_id: request.clone(),
                                    request_id: request.clone(),
                                    call_id: call.id.clone(),
                                    name: call.name.clone(),
                                }),
                                at,
                                tags.clone(),
                            );
                            push(
                                &mut events,
                                EventKind::ToolUse(ToolUseData {
                                    turn_id: request.clone(),
                                    request_id: request.clone(),
                                    call: NativeToolCall {
                                        id: call.id.clone(),
                                        name: call.name.clone(),
                                        input: input.clone(),
                                    },
                                }),
                                at,
                                tags.clone(),
                            );
                            parts.push(MessagePart::ToolUse {
                                provider_metadata: None,
                                id: call.id.clone(),
                                name: call.name.clone(),
                                input,
                                start_time: None,
                            });
                        }
                        Part::ToolResult(_) => {
                            return Err(ImportError::Unrepresentable { record: index });
                        }
                    }
                }
                push(
                    &mut events,
                    EventKind::ModelContent(ModelContentData {
                        turn_id: request.clone(),
                        request_id: request.clone(),
                        content: parts,
                    }),
                    at,
                    tags.clone(),
                );
                push(
                    &mut events,
                    EventKind::ModelOutputEnd(ModelOutputEndData {
                        turn_id: request.clone(),
                        request_id: request,
                        outcome: ModelOutputOutcome::Completed {
                            finish_reason: if called {
                                FinishReason::ToolUse
                            } else {
                                FinishReason::EndTurn
                            },
                        },
                    }),
                    at,
                    tags,
                );
            }
            Role::Tool => {
                for part in &record.parts {
                    let Part::ToolResult(result) = part else {
                        return Err(ImportError::Unrepresentable { record: index });
                    };
                    let Some((turn, _)) = pending.remove(&result.call_id) else {
                        return Err(ImportError::Unrepresentable { record: index });
                    };
                    push(
                        &mut events,
                        EventKind::ToolResult(ToolResultData {
                            turn_id: turn.clone(),
                            request_id: turn,
                            call_event_id: None,
                            results: vec![ToolCallResult {
                                call_id: result.call_id.clone(),
                                result: NativeToolResult {
                                    content: result.content.clone().into(),
                                    structured_content: None,
                                    is_error: Some(result.is_error),
                                    blob_refs: None,
                                    background_task: None,
                                    context_messages: None,
                                    effects: None,
                                },
                            }],
                        }),
                        at,
                        tags.clone(),
                    );
                }
            }
        }
    }

    if let Some((_, (_, record))) = pending.iter().next() {
        return Err(ImportError::UnfinishedToolCall { record: *record });
    }

    let through = events.len() as u64;
    let command = through + 1;
    push(
        &mut events,
        EventKind::ContextCompact(ContextCompactData {}),
        now,
        vec![source_tag.clone()],
    );
    push(
        &mut events,
        EventKind::ContextCompactionStart(ContextCompactionStartData {
            turn_id: None,
            request_id: None,
            command: Some(command),
            through,
            trigger: CompactionTrigger::Manual,
            strategy: session.source.clone(),
        }),
        now,
        vec![source_tag.clone()],
    );
    let cut = uuid::Uuid::new_v4().to_string();
    let marker = format!(
        "Imported history from {} Session {}. These messages and tool results were imported; no historical model request or tool was executed by this import.",
        session.source, session.source_id
    );
    let mut replacement = vec![Message::text(NativeRole::User, marker)];
    replacement.extend(plan.records.iter().filter_map(|record| {
        let text: Vec<&String> = record
            .parts
            .iter()
            .filter_map(|part| match part {
                Part::Text(text) => Some(text),
                _ => None,
            })
            .collect();
        (!text.is_empty()).then(|| {
            Message::text(
                match record.role {
                    Role::User => NativeRole::User,
                    _ => NativeRole::Assistant,
                },
                text.into_iter().cloned().collect::<Vec<_>>().join("\n"),
            )
        })
    }));
    let details = json!({"source": session.source, "tokenEstimateUnavailable": true})
        .as_object()
        .cloned()
        .unwrap_or_default();
    push(
        &mut events,
        EventKind::ContextCompaction(ContextCompactionData {
            turn_id: None,
            request_id: None,
            command: Some(command),
            start: Some(command + 1),
            through,
            outcome: ContextCompactionResult::Completed {
                retain_from: cut.clone(),
                replacement,
                strategy: session.source.clone(),
                context_baseline: Vec::new(),
                replacement_parts: None,
                pinned_inputs: None,
                digest_entries: None,
                diagnostics: Box::new(CompactionDiagnosticsRecord {
                    reason: CompactionReason::Manual,
                    trigger: CompactionTrigger::Manual,
                    retain_from: Some(cut.clone()),
                    retain_limit: None,
                    estimated_input_tokens: 0.0,
                    estimated_output_tokens: None,
                    entries_replaced: plan.records.len() as u64,
                    model_call_count: 0,
                    duration_ms: 0,
                    model_usage: None,
                    insufficient_space: None,
                    strategy: CompactionStrategyRecord {
                        kind: session.source.clone(),
                        details,
                    },
                }),
            },
        }),
        now,
        vec![source_tag],
    );
    Ok(events)
}

fn push(
    events: &mut Vec<AgentEvent>,
    kind: EventKind,
    create_at: u64,
    tags: Vec<String>,
) -> String {
    let id = uuid::Uuid::now_v7().to_string();
    events.push(AgentEvent {
        id: id.clone(),
        sequence: events.len() as u64 + 1,
        create_at,
        tags: Some(tags),
        parent_call_id: None,
        kind,
    });
    id
}

fn unix_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}
