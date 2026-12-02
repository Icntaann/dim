//! The Session part: the `workflow` tool, registered in every Session and
//! refused outside interactive leader Sessions.
//!
//! A stage Session is non-interactive, so a stage cannot start another
//! workflow.

use crate::script_owner::{Caller, RunRequest, WorkflowError, WorkflowRuns};
use dim_agent_capabilities::host::{HostFuture, ToolExecutionContext};
use dim_agent_capabilities::tool_registry::{
    ToolContribution, ToolHandler, ToolRegistry, definition,
};
use dim_agent_runtime::{Names, SessionConfig, SessionScope};
use dim_agent_types::{ToolCall, ToolDefinition, ToolResult, ToolSource};
use rutis::Ctx;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use serde_json::Value;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

const TOOL: &str = "workflow";
const UNAVAILABLE: &str = "workflow is available only in interactive Sessions.";
const UNLOADING_BEFORE_CALL: &str = "tool provider generation is unloading; this call was not made. The tool is offered again once its provider is active; a later request uses the current provider.";
const UNLOADING_AFTER_CALL: &str = "tool provider generation is unloading; this call may already have taken effect. Check the operation's state before repeating it with the current provider.";
const CANCELLED_BEFORE_HANDOVER: &str = "workflow: cancelled before handover";
const RECOVERY: &str = "Use the workflow tool's list action to see every issue.";

pub struct WorkflowSession {
    runs: Key<WorkflowRuns>,
    tools: Key<ToolRegistry>,
    config: Key<SessionScope>,
    identity: Key<SessionScope>,
}

impl WorkflowSession {
    pub fn new(names: &Names<'_>) -> rutis::Result<Self> {
        Ok(Self {
            runs: names.key()?,
            tools: names.key()?,
            config: names.key()?,
            identity: names.key()?,
        })
    }
}

impl DynPlugin for WorkflowSession {
    fn name(&self) -> &str {
        "WorkflowSession"
    }

    fn injects(&self) -> Vec<TypeKey> {
        vec![
            self.runs.erase(),
            self.tools.erase(),
            self.config.erase(),
            self.identity.erase(),
        ]
    }

    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let runs = ctx.require_at(&self.runs)?;
            let tools = ctx.require_at(&self.tools)?;
            let config = Arc::new(
                ctx.require_at(&self.config)?
                    .describe()
                    .map_err(|error| {
                        rutis::Error::msg(format!("Session description unavailable: {error}"))
                    })?
                    .config,
            );
            let identity = ctx.require_at(&self.identity)?;
            let closing = ctx.cancellation_token();
            tools.register(
                ctx,
                ToolContribution {
                    definition: declaration(),
                    handler: Arc::new(WorkflowTool {
                        runs,
                        config,
                        session_id: identity.session_id().clone(),
                        closing,
                    }),
                },
            )?;
            Ok(Effect::Done)
        })
    }
}

fn declaration() -> ToolDefinition {
    let mut tool = definition(
        TOOL,
        "Run a script workflow: a JavaScript script that launches non-interactive stage Sessions and returns one result. Use it only when the user asks for a workflow. start runs a saved script; submit runs a new script and needs approval; status and control read and manage a run. A finished run reports its result back to this Session.",
        serde_json::json!({
            "type": "object",
            "required": ["action"],
            "additionalProperties": false,
            "properties": {
                "action": {"type": "string", "enum": ["list", "start", "submit", "status", "control"]},
                "name": {"type": "string"},
                "source": {"type": "string", "enum": ["user", "project"]},
                "params": {"type": "object", "additionalProperties": true},
                "script": {"type": "string"},
                "args": {},
                "run_id": {"type": "string"},
                "control": {"type": "string", "enum": ["pause", "resume", "stop"]},
                "cursor": {"type": "string"},
                "limit": {"type": "integer", "minimum": 1, "maximum": 100}
            }
        }),
    );
    tool.source = ToolSource::Extension;
    tool.risk = Some("workflow".into());
    tool
}

struct WorkflowTool {
    runs: Arc<WorkflowRuns>,
    config: Arc<SessionConfig>,
    session_id: String,
    closing: CancellationToken,
}

impl ToolHandler for WorkflowTool {
    fn execute(
        &self,
        call: ToolCall,
        context: ToolExecutionContext,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ToolResult> {
        Box::pin(async move {
            if self.closing.is_cancelled() {
                return Ok(ToolResult::error(UNLOADING_BEFORE_CALL));
            }
            if !self.config.interactive {
                return Ok(ToolResult::error(UNAVAILABLE));
            }
            let mut input = call.input.clone();
            input.insert(
                "caller".into(),
                serde_json::to_value(Caller {
                    session_id: self.session_id.clone(),
                    branch_id: context.branch_id,
                    call_id: call.id,
                    cwd: self.config.cwd.clone(),
                })
                .unwrap_or(Value::Null),
            );
            let request: RunRequest = match serde_json::from_value(Value::Object(input)) {
                Ok(request) => request,
                Err(error) => {
                    return Ok(ToolResult::error(format!(
                        "workflow: invalid_params\n{error}"
                    )));
                }
            };
            if self.closing.is_cancelled() {
                return Ok(ToolResult::error(UNLOADING_BEFORE_CALL));
            }
            if cancel.is_cancelled() {
                return Ok(ToolResult::error(CANCELLED_BEFORE_HANDOVER));
            }
            let reply = self.runs.call_local(request).await;
            if let Some(code) = reply["code"].as_str() {
                if self.closing.is_cancelled()
                    && matches!(code, "service_reloading" | "service_unavailable")
                {
                    return Ok(ToolResult::error(UNLOADING_AFTER_CALL));
                }
                return Ok(error_result(WorkflowError::new(
                    code,
                    reply["message"].as_str().unwrap_or_default(),
                )));
            }
            let mut result = ToolResult::text(reply["content"].as_str().unwrap_or_default());
            if let Some(structured) = reply.get("structured").and_then(Value::as_object) {
                result.structured_content = Some(structured.clone());
            }
            Ok(result)
        })
    }
}

fn error_result(error: WorkflowError) -> ToolResult {
    if error.code == "service_unavailable" {
        return ToolResult::error(error.message);
    }
    if matches!(
        error.code.as_str(),
        "invalid_definition" | "invalid_meta" | "invalid_script"
    ) {
        return ToolResult::error(format!(
            "workflow: {}\n{}\n{RECOVERY}",
            error.code, error.message
        ));
    }
    ToolResult::error(format!("workflow: {}\n{}", error.code, error.message))
}
