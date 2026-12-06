//! OpenWebUI's structured replay items, in the order they appear in the export.

use base64::{Engine, engine::general_purpose::STANDARD};
use dim_agent_types::{
    ImageSource, ImageSourceType, JsonObject, MessagePart, ToolContent, ToolContentBlock,
};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashSet;

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum Output {
    Message {
        role: Option<String>,
        content: Vec<TextChunk>,
    },
    Reasoning {
        #[serde(default)]
        content: Vec<TextChunk>,
        #[serde(default)]
        summary: Vec<TextChunk>,
        encrypted_content: Option<String>,
        reasoning_details: Option<Value>,
    },
    FunctionCall {
        call_id: String,
        name: String,
        arguments: Value,
        status: String,
    },
    #[serde(rename = "function_call_output")]
    ToolResult {
        call_id: String,
        output: Vec<ResultChunk>,
        status: Option<String>,
        #[serde(default)]
        files: Vec<Value>,
        #[serde(default)]
        embeds: Vec<Value>,
    },
    #[serde(rename = "open_webui:code_interpreter")]
    CodeInterpreter {
        code: String,
        output: Option<Value>,
        status: Option<String>,
    },
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum TextChunk {
    OutputText { text: String },
    SummaryText { text: String },
}

impl TextChunk {
    fn text(self) -> String {
        match self {
            Self::OutputText { text } | Self::SummaryText { text } => text,
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum ResultChunk {
    InputText { text: String },
    InputImage { image_url: String },
}

impl Output {
    pub(super) fn into_part(
        self,
        failed_calls: &mut HashSet<String>,
    ) -> Result<MessagePart, String> {
        match self {
            Self::Message { role, content } => {
                if let Some(role) = role
                    && role != "assistant"
                {
                    return Err(format!("unsupported output message role {role}"));
                }
                Ok(text_part(
                    content.into_iter().map(TextChunk::text).collect(),
                ))
            }
            Self::Reasoning {
                content,
                summary,
                encrypted_content,
                reasoning_details,
            } => {
                if encrypted_content.is_some() || reasoning_details.is_some() {
                    return Err("unsupported provider-specific reasoning metadata".into());
                }
                let chunks = if summary.is_empty() { content } else { summary };
                Ok(MessagePart::Thinking {
                    provider_metadata: None,
                    thinking: chunks.into_iter().map(TextChunk::text).collect(),
                    start_time: None,
                    end_time: None,
                })
            }
            Self::FunctionCall {
                call_id,
                name,
                arguments,
                status,
            } => {
                if call_id.is_empty() || name.is_empty() {
                    return Err("empty tool call id or name".into());
                }
                if failed(&call_id, &status)? {
                    failed_calls.insert(call_id.clone());
                }
                let input = match arguments {
                    Value::Object(object) => Some(object),
                    Value::String(encoded) => serde_json::from_str::<JsonObject>(&encoded).ok(),
                    _ => None,
                }
                .ok_or_else(|| {
                    format!("tool call {call_id} arguments must encode a JSON object")
                })?;
                Ok(MessagePart::ToolUse {
                    provider_metadata: None,
                    id: call_id,
                    name,
                    input,
                    start_time: None,
                })
            }
            Self::ToolResult {
                call_id,
                output,
                status,
                files,
                embeds,
            } => {
                if call_id.is_empty() {
                    return Err("empty tool result call id".into());
                }
                if !files.is_empty() || !embeds.is_empty() {
                    return Err("unsupported tool result attachments or embeds".into());
                }
                let result_failed = status
                    .as_deref()
                    .map(|s| failed(&call_id, s))
                    .transpose()?
                    .unwrap_or(false);
                let is_error = failed_calls.remove(&call_id) || result_failed;
                Ok(MessagePart::ToolResult {
                    tool_use_id: call_id,
                    content: tool_content(output)?,
                    structured_content: None,
                    is_error: Some(is_error),
                })
            }
            Self::CodeInterpreter {
                code,
                output,
                status,
            } => {
                if let Some(status) = status
                    && status != "completed"
                {
                    return Err(format!("unsupported code_interpreter status {status}"));
                }
                // OpenWebUI replays the code and its output as assistant text. Only carry an object
                // when all its data fits that replay (e.g. an image or traceback cannot disappear).
                let output = match output {
                    None | Some(Value::Null) => String::new(),
                    Some(Value::String(text)) => text,
                    Some(Value::Object(fields)) => {
                        let mut text = String::new();
                        for (key, value) in fields {
                            let Some(value) = value.as_str() else {
                                return Err("unsupported non-text code_interpreter output".into());
                            };
                            if !matches!(key.as_str(), "stdout" | "result")
                                || (!text.is_empty() && !value.is_empty())
                            {
                                return Err("unsupported compound code_interpreter output".into());
                            }
                            text.push_str(value);
                        }
                        text
                    }
                    _ => return Err("unsupported non-text code_interpreter output".into()),
                };
                let mut parts = Vec::new();
                if !code.is_empty() {
                    parts.push(format!("<code_interpreter>\n{code}\n</code_interpreter>"));
                }
                if !output.is_empty() {
                    parts.push(format!(
                        "<code_interpreter_output>\n{output}\n</code_interpreter_output>"
                    ));
                }
                Ok(text_part(parts.join("\n")))
            }
        }
    }
}

fn failed(call: &str, status: &str) -> Result<bool, String> {
    match status {
        "completed" => Ok(false),
        "failed" | "rejected" => Ok(true),
        _ => Err(format!(
            "tool call {call} has unfinished or unknown status {status}"
        )),
    }
}

pub(super) fn text_part(text: String) -> MessagePart {
    MessagePart::Text {
        provider_metadata: None,
        text,
        start_time: None,
        end_time: None,
    }
}

fn tool_content(output: Vec<ResultChunk>) -> Result<ToolContent, String> {
    let mut blocks = Vec::with_capacity(output.len());
    let count = output.len();
    for chunk in output {
        blocks.push(match chunk {
            ResultChunk::InputText { text } if count == 1 => return Ok(ToolContent::Text(text)),
            ResultChunk::InputText { text } => ToolContentBlock::Text { text },
            ResultChunk::InputImage { image_url } => ToolContentBlock::Image {
                source: image_source(&image_url)?,
            },
        });
    }
    Ok(ToolContent::Blocks(blocks))
}

fn image_source(url: &str) -> Result<ImageSource, String> {
    let unsupported = "input_image requires a base64 image data URL with its media type";
    let (header, data) = url.split_once(',').ok_or(unsupported)?;
    let media_type = header
        .strip_prefix("data:")
        .and_then(|s| s.strip_suffix(";base64"))
        .filter(|s| {
            s.strip_prefix("image/")
                .is_some_and(|subtype| !subtype.is_empty() && !subtype.contains(';'))
        })
        .ok_or(unsupported)?;
    if data.is_empty() || STANDARD.decode(data).is_err() {
        return Err("invalid input_image base64 data".into());
    }
    Ok(ImageSource {
        file_id: None,
        source_type: ImageSourceType::Base64,
        media_type: media_type.to_owned(),
        data: Some(data.to_owned()),
        url: None,
    })
}
