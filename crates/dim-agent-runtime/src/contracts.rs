use crate::{Branch, Result};
use dim_agent_types::{ModelFailureKind, ModelSelection, PromptScope};
use rutis::host::BoxFuture;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio::sync::watch;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct InputSnapshot {
    pub queued: usize,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelProgress {
    pub turn_id: Option<String>,
    pub request_id: Option<String>,
    pub text_part_id: Option<String>,
    pub thinking_part_id: Option<String>,
    pub thinking_started_at: Option<u64>,
    pub text: String,
    pub text_offset: u64,
    pub thinking: String,
    pub thinking_offset: u64,
    pub tools: Vec<ToolProgress>,
    pub retry: Option<RetryProgress>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetryProgress {
    pub attempt: u8,
    pub max_attempts: u8,
    pub retry_at_ms: u64,
    pub kind: ModelFailureKind,
    pub reason: Option<String>,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToolProgress {
    pub call_id: String,
    pub name: String,
    pub arguments: String,
}
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum LoopPhase {
    #[default]
    Idle,
    Running,
    Stopping,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct LoopSnapshot {
    pub phase: LoopPhase,
    pub turn_id: Option<String>,
}

pub trait LoopState: Send + Sync + 'static {
    fn state(&self) -> LoopSnapshot;
    fn watch(&self) -> watch::Receiver<LoopSnapshot>;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PromptSourceTarget {
    pub source: String,
    pub scope: PromptScope,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfigureUpdate {
    pub sources: Vec<PromptSourceTarget>,
    pub model: Option<ModelSelection>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConfigureOutcome {
    Unchanged,
    Adopted,
    Superseded,
}

pub trait ConfigureControl: Send + Sync + 'static {
    fn configure(
        self: Arc<Self>,
        update: ConfigureUpdate,
    ) -> BoxFuture<'static, Result<ConfigureOutcome>>;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchRecord {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch_point: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub create_anchor: Option<u64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "dim_agent_types::optional_non_null"
    )]
    pub title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimelineInfo {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch_point: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub create_anchor: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<dim_agent_types::BranchSource>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "dim_agent_types::optional_non_null"
    )]
    pub title: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BranchDirectoryState {
    Open,
    Ending,
    Ended,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchDirectoryEntry {
    pub info: TimelineInfo,
    pub head: u64,
    pub state: BranchDirectoryState,
    pub end_event: Option<u64>,
}

impl From<BranchRecord> for TimelineInfo {
    fn from(record: BranchRecord) -> Self {
        Self {
            id: record.id,
            parent: record.parent,
            branch_point: record.branch_point,
            create_anchor: record.create_anchor,
            source: None,
            title: record.title,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BranchOptions {
    pub prompt: String,
    pub source: dim_agent_types::BranchSource,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "dim_agent_types::optional_non_null"
    )]
    pub title: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchDirectory {
    pub default: String,
    pub lines: Vec<BranchDirectoryEntry>,
}

pub trait TimelineLifecycle: Send + Sync + 'static {
    fn begin_close(&self);
    fn restore(&self, branches: Vec<crate::StoredBranch>) -> BoxFuture<'_, Result<()>>;
    fn create_main(&self) -> BoxFuture<'_, Result<()>>;
    fn close(&self) -> BoxFuture<'_, Result<()>>;
    fn published(&self, id: &str) -> Result<Branch>;
    fn published_ids(&self) -> Vec<String>;
    fn ended_head(&self, id: &str) -> Option<u64>;
}
