//! Reads each OpenWebUI chat's active path into a SessionImport transcript. The caller supplies
//! `cwd` as data. The reader never opens the workspace or resolves an attachment or URL.
//! Structured assistant output is the replay source. Plain messages use `content`. Citation
//! metadata (`sources`) has no `MessagePart` representation and stays outside the transcript.

mod output;

use dim_agent_types::MessagePart;
use dim_import::{ImportedSession, Record, Role, TRANSCRIPT_VERSION};
use output::{Output, text_part};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use thiserror::Error;

/// The source name these transcripts carry.
pub const SOURCE: &str = "openwebui";

#[derive(Deserialize)]
struct Chat {
    id: String,
    title: Option<String>,
    chat: Body,
}

#[derive(Deserialize)]
struct Body {
    history: History,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct History {
    current_id: Option<String>,
    messages: BTreeMap<String, Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Message {
    id: String,
    parent_id: Option<String>,
    role: String,
    content: Option<Value>,
    timestamp: Option<u64>,
    #[serde(default)]
    output: Vec<Output>,
    #[serde(default)]
    files: Vec<Value>,
}

/// A chat this reader cannot turn into a transcript.
#[derive(Debug, PartialEq, Eq, Error)]
pub enum ParseError {
    #[error("invalid OpenWebUI export: {0}")]
    InvalidJson(String),
    #[error("chat {0} names no active message")]
    NoActiveMessage(String),
    #[error("chat {chat} names an active message {message} it does not contain")]
    UnknownActiveMessage { chat: String, message: String },
    #[error("chat {chat}, message {message}: {reason}")]
    Message {
        chat: String,
        message: String,
        reason: String,
    },
}

/// Returns all active transcripts in export order, or one error. Inactive alternatives are ignored.
/// SessionImport owns call pairing, size limits and fact generation.
pub fn parse_export(export: &str, cwd: &str) -> Result<Vec<ImportedSession>, ParseError> {
    let chats: Vec<Chat> =
        serde_json::from_str(export).map_err(|e| ParseError::InvalidJson(e.to_string()))?;
    chats
        .into_iter()
        .map(|chat| transcript(chat, cwd))
        .collect()
}

fn transcript(chat: Chat, cwd: &str) -> Result<ImportedSession, ParseError> {
    let history = chat.chat.history;
    let active = history
        .current_id
        .ok_or_else(|| ParseError::NoActiveMessage(chat.id.clone()))?;
    let error = |message: &str, reason: String| ParseError::Message {
        chat: chat.id.clone(),
        message: message.to_owned(),
        reason,
    };
    let Some(mut raw) = history.messages.get(&active) else {
        return Err(ParseError::UnknownActiveMessage {
            chat: chat.id,
            message: active,
        });
    };
    let mut cursor = active;
    let mut seen = HashSet::new();
    let mut path = Vec::new();
    loop {
        if !seen.insert(cursor.clone()) {
            return Err(error(&cursor, "cycle in parentId chain".into()));
        }
        let message = Message::deserialize(raw).map_err(|e| error(&cursor, e.to_string()))?;
        if message.id != cursor {
            return Err(error(
                &cursor,
                "message id disagrees with its history key".into(),
            ));
        }
        let parent = message.parent_id.clone();
        path.push(message);
        let Some(parent) = parent else { break };
        raw = history
            .messages
            .get(&parent)
            .ok_or_else(|| error(&cursor, format!("missing parent {parent}")))?;
        cursor = parent;
    }
    let mut records = Vec::new();
    let mut failed_calls = HashSet::new();
    for message in path.into_iter().rev() {
        let id = message.id.clone();
        append_message(message, &mut records, &mut failed_calls)
            .map_err(|reason| error(&id, reason))?;
    }
    Ok(ImportedSession {
        version: TRANSCRIPT_VERSION,
        source: SOURCE.into(),
        source_id: chat.id,
        cwd: cwd.to_owned(),
        title: chat.title,
        model: None,
        provenance: None,
        records,
    })
}

fn append_message(
    message: Message,
    records: &mut Vec<Record>,
    failed_calls: &mut HashSet<String>,
) -> Result<(), String> {
    let role = match message.role.as_str() {
        "user" => Role::User,
        "assistant" => Role::Assistant,
        _ => return Err(format!("unsupported role {}", message.role)),
    };
    let at = message
        .timestamp
        .unwrap_or(0)
        .checked_mul(1000)
        .ok_or("timestamp exceeds millisecond range")?;
    if !message.files.is_empty() {
        return Err("unsupported message attachments".into());
    }
    // A single source message may contain several model turns. Keep their request ids distinct,
    // including when an arbitrary source id already contains the segment separator.
    let source_id = message.id.replace('%', "%25").replace('#', "%23");
    let first = records.len();
    let mut emit = |role, parts| {
        let index = records.len() - first;
        let source_id = if index == 0 {
            source_id.clone()
        } else {
            format!("{source_id}#{index}")
        };
        records.push(Record {
            role,
            at,
            source_id,
            in_context: true,
            parts,
            content: None,
        });
    };
    if message.output.is_empty() {
        let Some(Value::String(text)) = message.content else {
            return Err("unsupported non-text or missing message content".into());
        };
        emit(role, vec![text_part(text)]);
        return Ok(());
    }
    if role != Role::Assistant {
        return Err("unsupported structured output on a user message".into());
    }
    let mut parts = Vec::new();
    for item in message.output {
        let part = item.into_part(failed_calls)?;
        if matches!(part, MessagePart::ToolResult { .. }) {
            if !parts.is_empty() {
                emit(Role::Assistant, std::mem::take(&mut parts));
            }
            emit(Role::Tool, vec![part]);
        } else {
            parts.push(part);
        }
    }
    if !parts.is_empty() {
        emit(Role::Assistant, parts);
    }
    Ok(())
}
