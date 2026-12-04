//! Reads an OpenWebUI chat export as a [`dim_import::ImportedSession`] per chat.
//!
//! The reader owns one thing: turning a foreign export into the canonical transcript. It writes
//! nothing; the import face decides what a transcript becomes. Only the active path of each chat is
//! read — the chain from `currentId` back through `parentId` — because that is the conversation the
//! user sees.

use dim_agent_types::{MessageContent, MessagePart};
use dim_import::{ImportedSession, Provenance, Record, Role, TRANSCRIPT_VERSION};
use serde::Deserialize;
use std::collections::BTreeMap;

/// The source name these transcripts carry.
pub const SOURCE: &str = "openwebui";

#[derive(Debug, Deserialize)]
struct Chat {
    id: String,
    #[serde(default)]
    title: Option<String>,
    chat: Body,
}

#[derive(Debug, Deserialize)]
struct Body {
    history: History,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct History {
    #[serde(default)]
    current_id: Option<String>,
    messages: BTreeMap<String, Message>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Message {
    id: String,
    #[serde(default)]
    parent_id: Option<String>,
    role: String,
    #[serde(default)]
    content: serde_json::Value,
    #[serde(default)]
    timestamp: Option<u64>,
    #[serde(default)]
    output: Vec<Output>,
}

/// One entry of a message's `output`: the model's own work beside its answer.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Output {
    Reasoning {
        #[serde(default)]
        content: Vec<Chunk>,
    },
    FunctionCall {
        call_id: String,
        name: String,
        #[serde(default)]
        arguments: serde_json::Value,
    },
    FunctionCallOutput {
        call_id: String,
        #[serde(default)]
        output: Vec<Chunk>,
    },
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Deserialize)]
struct Chunk {
    #[serde(default)]
    text: String,
}

/// A chat this reader cannot turn into a transcript.
#[derive(Debug, PartialEq, Eq)]
pub enum ParseError {
    InvalidJson(String),
    NoActiveMessage(String),
    UnknownActiveMessage { chat: String, message: String },
}

/// Every chat in the export, as transcripts for the import face.
pub fn parse_export(export: &str, cwd: &str) -> Result<Vec<ImportedSession>, ParseError> {
    let chats: Vec<Chat> =
        serde_json::from_str(export).map_err(|error| ParseError::InvalidJson(error.to_string()))?;
    chats
        .into_iter()
        .map(|chat| transcript(chat, cwd))
        .collect()
}

fn transcript(chat: Chat, cwd: &str) -> Result<ImportedSession, ParseError> {
    let active = active_path(&chat)?;
    let mut records = Vec::with_capacity(active.len());
    for message in active {
        let Some(role) = role(&message.role) else {
            continue;
        };
        let at = message.timestamp.unwrap_or(0).saturating_mul(1000);
        let mut parts = Vec::new();
        let mut results = Vec::new();
        for output in &message.output {
            match output {
                Output::Reasoning { content } => {
                    let thinking = join(content);
                    if !thinking.is_empty() {
                        parts.push(MessagePart::Thinking {
                            provider_metadata: None,
                            thinking,
                            start_time: None,
                            end_time: None,
                        });
                    }
                }
                Output::FunctionCall {
                    call_id,
                    name,
                    arguments,
                } => parts.push(MessagePart::ToolUse {
                    provider_metadata: None,
                    id: call_id.clone(),
                    name: name.clone(),
                    input: input_of(arguments),
                    start_time: None,
                }),
                Output::FunctionCallOutput { call_id, output } => {
                    results.push((call_id.clone(), join(output)));
                }
                Output::Other => {}
            }
        }
        if let Some(text) = message.content.as_str().filter(|text| !text.is_empty()) {
            parts.push(MessagePart::Text {
                provider_metadata: None,
                text: text.to_owned(),
                start_time: None,
                end_time: None,
            });
        }
        if !parts.is_empty() {
            records.push(record(role, at, &message.id, parts));
        }
        for (call_id, text) in results {
            records.push(record(
                Role::Tool,
                at,
                &call_id,
                vec![MessagePart::ToolResult {
                    tool_use_id: call_id.clone(),
                    content: dim_agent_types::ToolContent::Text(text),
                    structured_content: None,
                    is_error: Some(false),
                }],
            ));
        }
    }
    Ok(ImportedSession {
        version: TRANSCRIPT_VERSION,
        source: SOURCE.into(),
        source_id: chat.id.clone(),
        cwd: cwd.to_owned(),
        title: chat.title,
        model: None,
        provenance: Some(Provenance::for_source(SOURCE, &chat.id)),
        records,
    })
}

fn record(role: Role, at: u64, source_id: &str, parts: Vec<MessagePart>) -> Record {
    Record {
        role,
        at,
        source_id: source_id.to_owned(),
        in_context: true,
        content: Some(MessageContent::Parts(parts.clone())),
        parts,
    }
}

fn join(chunks: &[Chunk]) -> String {
    chunks
        .iter()
        .map(|chunk| chunk.text.as_str())
        .collect::<Vec<_>>()
        .join("")
}

/// A call's arguments, which the export stores as a JSON string.
fn input_of(arguments: &serde_json::Value) -> serde_json::Map<String, serde_json::Value> {
    let parsed = match arguments {
        serde_json::Value::String(text) => serde_json::from_str(text).ok(),
        value => Some(value.clone()),
    };
    parsed
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_else(|| {
            [("raw".to_owned(), arguments.clone())]
                .into_iter()
                .collect()
        })
}

/// The chat's own chain, oldest first: `currentId` back through `parentId`.
fn active_path(chat: &Chat) -> Result<Vec<Message>, ParseError> {
    let history = &chat.chat.history;
    let mut cursor = history
        .current_id
        .clone()
        .ok_or_else(|| ParseError::NoActiveMessage(chat.id.clone()))?;
    let mut path = Vec::new();
    while let Some(message) = history.messages.get(&cursor) {
        path.push(message.clone());
        match message.parent_id.clone() {
            Some(parent) => cursor = parent,
            None => break,
        }
    }
    if path.is_empty() {
        return Err(ParseError::UnknownActiveMessage {
            chat: chat.id.clone(),
            message: cursor,
        });
    }
    path.reverse();
    Ok(path)
}

/// The role this transcript carries, or `None` for a message the history does not represent.
fn role(value: &str) -> Option<Role> {
    match value {
        "user" => Some(Role::User),
        "assistant" => Some(Role::Assistant),
        _ => None,
    }
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidJson(error) => write!(formatter, "the export is not JSON: {error}"),
            Self::NoActiveMessage(chat) => {
                write!(formatter, "chat {chat} names no active message")
            }
            Self::UnknownActiveMessage { chat, message } => {
                write!(
                    formatter,
                    "chat {chat} names an active message {message} it does not contain"
                )
            }
        }
    }
}
