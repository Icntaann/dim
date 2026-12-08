use dim_agent_capabilities::{
    host::{HostError, ToolExecutionContext},
    tool_executor::{NestedGate, ToolExecutor},
};
use dim_agent_types::ToolDefinition;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

pub trait NestedToolHost: Send + Sync + 'static {
    fn definitions(&self, request_id: &str) -> Result<Vec<ToolDefinition>, String>;

    fn open(
        &self,
        parent_call_id: String,
        context: ToolExecutionContext,
        cancel: CancellationToken,
    ) -> Result<Arc<dyn NestedGate>, HostError>;
}

pub struct ToolExecutorHost {
    executor: Arc<ToolExecutor>,
}

impl ToolExecutorHost {
    pub fn new(executor: Arc<ToolExecutor>) -> Self {
        Self { executor }
    }
}

impl NestedToolHost for ToolExecutorHost {
    fn definitions(&self, request_id: &str) -> Result<Vec<ToolDefinition>, String> {
        self.executor.definitions(request_id)
    }

    fn open(
        &self,
        parent_call_id: String,
        context: ToolExecutionContext,
        cancel: CancellationToken,
    ) -> Result<Arc<dyn NestedGate>, HostError> {
        ToolExecutor::open(&self.executor, parent_call_id, context, cancel)
    }
}
