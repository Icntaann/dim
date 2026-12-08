use crate::history::HistoryEntry;
use dim_agent_runtime::{AgentError, CAPABILITY_RELOADING, PromptSourceTarget};
use dim_agent_types::*;
use futures_util::Stream;
use rutis::Ctx;
use rutis::host::{CtxHost, Key};
use rutis_bridge::session::{HostDispatch, Reply, Value as BridgeValue};
use serde_json::json;
use std::{collections::HashMap, future::Future, path::PathBuf, pin::Pin, sync::Arc};
use tokio_util::sync::CancellationToken;

pub(crate) use dim_agent_runtime::panic_message;

pub type HostFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, HostError>> + Send + 'a>>;
pub type ModelStream = Pin<Box<dyn Stream<Item = Result<ModelChunk, HostError>> + Send>>;

#[derive(Debug, Clone, thiserror::Error)]
pub enum HostError {
    #[error("{message}")]
    Failed {
        message: String,
        budget: Option<ProviderOutputBudgetFacts>,
        kind: HostErrorKind,
        model: Option<Box<ModelFailureFacts>>,
        presentation: Option<Box<ProviderPresentation>>,
    },
    #[error("{0}")]
    Cancelled(String),
}
#[derive(Debug, Clone)]
pub struct ModelFailureFacts {
    pub http_rejection: bool,
    pub kind: ModelFailureKind,
    pub reason: Option<String>,
    pub status: Option<u16>,
    pub provider_code: Option<String>,
    pub request_id: Option<String>,
    pub cause: Vec<String>,
    pub retry_after: Option<std::time::Duration>,
    pub attempts: u8,
    pub waited: std::time::Duration,
    pub retry_after_stop: Option<std::time::Duration>,
    pub retry_forbidden: bool,
}
impl ModelFailureFacts {
    pub fn unknown(reason: Option<String>) -> Self {
        Self {
            http_rejection: false,
            kind: dim_agent_types::ModelFailureKind::Unknown,
            reason: reason.as_deref().and_then(|text| {
                dim_agent_types::one_line(text, dim_agent_types::FAILURE_REASON_CHARS)
            }),
            status: None,
            provider_code: None,
            request_id: None,
            cause: Vec::new(),
            retry_after: None,
            attempts: 1,
            waited: std::time::Duration::ZERO,
            retry_after_stop: None,
            retry_forbidden: false,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostErrorKind {
    Other,
    Http {
        status: Option<u16>,
        code: Option<String>,
    },
    InvalidRequest,
    RequestTooLarge,
    Unsupported,
    NoAvailableModel,
    Transport,
    OwnerClosed,
}
impl HostError {
    pub fn failed(message: impl Into<String>) -> Self {
        Self::Failed {
            message: message.into(),
            budget: None,
            kind: HostErrorKind::Other,
            model: None,
            presentation: None,
        }
    }
    pub fn classified(kind: HostErrorKind, message: impl Into<String>) -> Self {
        Self::Failed {
            message: message.into(),
            budget: None,
            kind,
            model: None,
            presentation: None,
        }
    }
    pub(crate) fn from_agent(error: AgentError) -> Self {
        match error {
            AgentError::Reloading(_) => Self::Cancelled(CAPABILITY_RELOADING.into()),
            error => Self::failed(error.to_string()),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ModelSettings {
    pub provider_id: String,
    pub model_id: String,
    pub capability_snapshot: Option<ModelCapabilitySnapshot>,
    pub tools: Option<Vec<ToolDefinition>>,
    pub system: Option<SystemPrompt>,
    pub config: Option<ModelConfig>,
    pub metadata: Option<RequestMetadata>,
}
impl ModelSettings {
    pub fn new(provider_id: impl Into<String>, model_id: impl Into<String>) -> Self {
        Self {
            provider_id: provider_id.into(),
            model_id: model_id.into(),
            capability_snapshot: None,
            tools: None,
            system: None,
            config: None,
            metadata: None,
        }
    }
    pub fn request(self, messages: Vec<Arc<Message>>) -> ModelRequest {
        ModelRequest {
            provider_id: self.provider_id,
            model_id: self.model_id,
            capability_snapshot: self.capability_snapshot,
            messages,
            tools: self.tools.map(Arc::new),
            system: self.system.map(Arc::new),
            config: self.config,
            metadata: self.metadata,
        }
    }
}

pub trait PrepareModel: Send + Sync + 'static {
    fn prepare(
        &self,
        turn_id: &str,
        request_id: &str,
        history: &[Arc<Message>],
        available_tools: &[ToolDefinition],
    ) -> Result<ModelSettings, HostError>;
}
pub struct PrepareModelHost(pub Arc<dyn PrepareModel>);

#[derive(Debug, Clone)]
pub struct ContextSource {
    pub turn_id: String,
    pub request_id: String,
    pub through: u64,
}
pub trait PrepareContext: Send + Sync + 'static {
    fn prepare(
        &self,
        request: Arc<ModelRequest>,
        source: ContextSource,
        cancel: CancellationToken,
    ) -> HostFuture<'_, Arc<ModelRequest>>;
}
pub struct PrepareContextHost(pub Arc<dyn PrepareContext>);

pub trait LoadPrompt: Send + Sync + 'static {
    fn load(
        &self,
        target: PromptSourceTarget,
        cancel: CancellationToken,
    ) -> HostFuture<'_, Option<PromptEntry>>;
}
#[derive(Clone)]
pub struct PromptHost(pub Arc<dyn LoadPrompt>);

impl PromptHost {
    pub fn load(
        &self,
        target: PromptSourceTarget,
        cancel: CancellationToken,
    ) -> HostFuture<'_, Option<PromptEntry>> {
        self.0.load(target, cancel)
    }
}

impl HostDispatch for PromptHost {
    fn methods(&self) -> Option<serde_json::Value> {
        Some(json!({"load": "async"}))
    }

    fn invoke(&self, method: &str, args: BridgeValue) -> Reply {
        if method != "load" {
            return Err(crate::port_faces::unknown_method("promptHost", method));
        }
        let args = args.list()?;
        let [target, BridgeValue::Reference(cancelled)] = args.as_slice() else {
            return Err(crate::port_faces::invalid(
                "promptHost",
                "load needs its target and cancellation function",
            ));
        };
        if !cancelled.is_function() {
            return Err(crate::port_faces::invalid(
                "promptHost",
                "cancellation must be a function",
            ));
        }
        let target = serde_json::from_value(target.clone().json()?)
            .map_err(|error| crate::port_faces::invalid("promptHost", error))?;
        let cancelled = cancelled.clone();
        let caller = rutis_bridge::session::caller_row()
            .map(|row| row.ctx().cancellation_token())
            .unwrap_or_default();
        let owner = self.clone();
        Ok(BridgeValue::future(async move {
            let cancel = caller.child_token();
            let _finished = cancel.clone().drop_guard();
            let cancelled: CancelledFn = Arc::new(move || {
                let cancelled = cancelled.clone();
                let caller = caller.clone();
                Box::pin(async move {
                    tokio::select! {
                        _ = caller.cancelled() => {},
                        _ = async {
                            let reply = cancelled.call_async(BridgeValue::List(vec![])).await?;
                            rutis_bridge::session::settle(reply).await
                        } => {},
                    }
                    Ok(())
                })
            });
            let result =
                call_until_cancelled(cancelled, cancel.clone(), owner.load(target, cancel)).await;
            match result {
                Ok(entry) => rutis_bridge::session::arg(&entry),
                Err(error) => {
                    let code = match &error {
                        HostError::Cancelled(_) => "cancelled",
                        HostError::Failed { .. } => "failed",
                    };
                    Err(rutis_bridge::exports::failure(
                        "PromptLoadError",
                        code,
                        error.to_string(),
                        None,
                    ))
                }
            }
        }))
    }
}

pub struct EmptyPromptHost;
impl LoadPrompt for EmptyPromptHost {
    fn load(
        &self,
        target: PromptSourceTarget,
        cancel: CancellationToken,
    ) -> HostFuture<'_, Option<PromptEntry>> {
        Box::pin(async move {
            if cancel.is_cancelled() {
                Err(HostError::Cancelled("Prompt loading cancelled".into()))
            } else {
                Err(HostError::failed(format!(
                    "unknown prompt source: {}",
                    target.source
                )))
            }
        })
    }
}

#[derive(Debug, Clone)]
pub enum ModelChunk {
    MessageStart {
        message_id: String,
    },
    Thinking(String),
    ThinkingEnd {
        thinking: String,
    },
    Text(String),
    TextEnd,
    ToolStart {
        id: String,
        name: String,
    },
    ToolArguments {
        id: String,
        name: String,
        delta: String,
    },
    ToolUse(ToolCall),
    ProviderTool(ProviderToolOutput),
    Source(SourceReference),
    ProviderResponse(ProviderResponseOutput),
    Content(Vec<MessagePart>),
    MessageStop {
        message_id: String,
        reason: ModelStopReason,
    },
    Usage(Usage),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelStopReason {
    EndTurn,
    ToolUse,
    StopSequence,
    MaxTokens,
}
#[derive(Clone)]
pub enum ModelConnection {
    Local,
    Http(HttpModelConnection),
    Bedrock(BedrockModelConnection),
}
pub use dim_agent_types::ModelProtocol;
pub fn reasoning_config(
    base: &ModelConfig,
    snapshot: &ModelCapabilitySnapshot,
    protocol: ModelProtocol,
    effort: &str,
) -> Result<ModelConfig, &'static str> {
    if protocol == ModelProtocol::Bedrock {
        return Err("Model preferences are not supported by Bedrock");
    }
    let mut config = base.clone();
    let reasoning = snapshot
        .reasoning
        .as_ref()
        .filter(|reasoning| reasoning.supported && snapshot.capabilities.reasoning)
        .ok_or("Model does not support reasoning preferences")?;
    let native = reasoning
        .effort_options
        .as_ref()
        .is_some_and(|options| options.iter().any(|option| option == effort));
    if let Some(previous) = &mut config.reasoning {
        previous.effort = None;
        previous.enabled = None;
        previous.budget_tokens = None;
    }
    if let Some(options) = &mut config.provider_options {
        match protocol {
            ModelProtocol::Anthropic => {
                if let Some(options) = &mut options.anthropic {
                    options.effort = None;
                    options.thinking = None;
                }
            }
            ModelProtocol::OpenaiCompatible => {
                if let Some(options) = &mut options.openai_compatible {
                    options.reasoning_effort = None;
                    options.thinking = None;
                    options.enable_thinking = None;
                }
            }
            ModelProtocol::Gemini => {
                if let Some(thinking) = options
                    .gemini
                    .as_mut()
                    .and_then(|options| options.thinking_config.as_mut())
                {
                    thinking.thinking_budget = None;
                }
            }
            ModelProtocol::OpenaiChat | ModelProtocol::OpenaiResponses => {
                if let Some(options) = &mut options.openai {
                    options.reasoning_effort = None;
                }
            }
            ModelProtocol::Bedrock => {}
            ModelProtocol::Xai | ModelProtocol::XaiResponses => {
                if let Some(options) = &mut options.xai {
                    options.reasoning_effort = None;
                }
            }
        }
    }
    if effort == "none" {
        match (&reasoning.off, protocol) {
            (Some(ReasoningOff::ThinkingType { value }), ModelProtocol::Anthropic)
                if value == "disabled" =>
            {
                config
                    .provider_options
                    .get_or_insert_default()
                    .anthropic
                    .get_or_insert_default()
                    .thinking = Some(AnthropicThinking {
                    thinking_type: Some(AnthropicThinkingType::Disabled),
                    ..Default::default()
                });
            }
            (Some(ReasoningOff::ThinkingType { value }), ModelProtocol::OpenaiCompatible)
                if value == "disabled" =>
            {
                config
                    .provider_options
                    .get_or_insert_default()
                    .openai_compatible
                    .get_or_insert_default()
                    .thinking = Some(CompatibleThinking {
                    thinking_type: Some(ThinkingType::Disabled),
                });
            }
            (Some(ReasoningOff::ThinkingBudget { value: 0 }), ModelProtocol::Gemini) => {
                config
                    .provider_options
                    .get_or_insert_default()
                    .gemini
                    .get_or_insert_default()
                    .thinking_config
                    .get_or_insert_default()
                    .thinking_budget = Some(0.);
            }
            (
                Some(ReasoningOff::EnableThinking { value: false }),
                ModelProtocol::OpenaiCompatible,
            ) => {
                config
                    .provider_options
                    .get_or_insert_default()
                    .openai_compatible
                    .get_or_insert_default()
                    .enable_thinking = Some(false);
            }
            (None, _) if native => {
                config.reasoning.get_or_insert_default().effort = Some(effort.to_owned());
            }
            _ => {
                return Err("Model reasoning-off declaration is not supported by this protocol");
            }
        }
    } else if native && !effort.is_empty() {
        config.reasoning.get_or_insert_default().effort = Some(effort.to_owned());
    } else {
        return Err("Reasoning effort is not supported by this model");
    }
    if config
        .reasoning
        .as_ref()
        .is_some_and(|reasoning| *reasoning == ProviderReasoningConfig::default())
    {
        config.reasoning = None;
    }
    Ok(config)
}
pub fn adopted_preferences(
    config: &ModelConfig,
    protocol: ModelProtocol,
) -> Option<ModelPreferences> {
    let options = config.provider_options.as_ref();
    let effort = config
        .reasoning
        .as_ref()
        .and_then(|reasoning| reasoning.effort.clone())
        .filter(|effort| !effort.is_empty() && effort != "provider-default")
        .or_else(|| match protocol {
            ModelProtocol::OpenaiChat | ModelProtocol::OpenaiResponses => options
                .and_then(|options| options.openai.as_ref())
                .and_then(|options| options.reasoning_effort.clone()),
            ModelProtocol::OpenaiCompatible => options
                .and_then(|options| options.openai_compatible.as_ref())
                .and_then(|options| options.reasoning_effort.clone()),
            ModelProtocol::Anthropic => options
                .and_then(|options| options.anthropic.as_ref())
                .and_then(|options| options.effort.clone()),
            ModelProtocol::Xai | ModelProtocol::XaiResponses => options
                .and_then(|options| options.xai.as_ref())
                .and_then(|options| options.reasoning_effort.clone()),
            ModelProtocol::Gemini | ModelProtocol::Bedrock => None,
        })
        .or_else(|| reasoning_off(options, protocol).then(|| "none".to_owned()));
    let service_tier = match protocol {
        ModelProtocol::OpenaiChat | ModelProtocol::OpenaiResponses => options
            .and_then(|options| options.openai.as_ref())
            .and_then(|options| options.service_tier.clone()),
        ModelProtocol::OpenaiCompatible => options
            .and_then(|options| options.openai_compatible.as_ref())
            .and_then(|options| options.service_tier.clone()),
        _ => None,
    };
    (effort.is_some() || service_tier.is_some()).then_some(ModelPreferences {
        reasoning_effort: effort,
        service_tier,
    })
}
fn reasoning_off(options: Option<&ProviderOptions>, protocol: ModelProtocol) -> bool {
    match protocol {
        ModelProtocol::Anthropic => options
            .and_then(|options| options.anthropic.as_ref())
            .and_then(|options| options.thinking.as_ref())
            .is_some_and(|thinking| {
                thinking.thinking_type == Some(AnthropicThinkingType::Disabled)
            }),
        ModelProtocol::OpenaiCompatible => options
            .and_then(|options| options.openai_compatible.as_ref())
            .is_some_and(|options| {
                options.enable_thinking == Some(false)
                    || options
                        .thinking
                        .as_ref()
                        .and_then(|thinking| thinking.thinking_type)
                        == Some(ThinkingType::Disabled)
            }),
        ModelProtocol::Gemini => options
            .and_then(|options| options.gemini.as_ref())
            .and_then(|options| options.thinking_config.as_ref())
            .is_some_and(|config| config.thinking_budget.is_some_and(|budget| budget == 0.)),
        _ => false,
    }
}
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelNetwork {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub proxy: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub timeout_ms: Option<u64>,
    #[serde(skip)]
    pub max_request_body_bytes: Option<std::num::NonZeroUsize>,
}
#[derive(Clone)]
pub struct HttpModelConnection {
    pub protocol: ModelProtocol,
    pub base_url: String,
    pub network: ModelNetwork,
    pub headers: std::collections::HashMap<String, String>,
    pub bearer: Option<String>,
    pub api_key: Option<String>,
    pub preset: Option<String>,
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AwsCredentials {
    pub access_key_id: String,
    pub secret_access_key: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub session_token: Option<String>,
}
#[derive(Clone)]
pub enum BedrockAuth {
    Bearer(String),
    SigV4 {
        credentials: AwsCredentials,
        region: String,
    },
}
#[derive(Clone)]
pub struct BedrockModelConnection {
    pub base_url: String,
    pub network: ModelNetwork,
    pub headers: HashMap<String, String>,
    pub auth: BedrockAuth,
}
pub(crate) fn optional_non_null<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}
impl ModelConnection {
    pub fn image_destination(&self) -> crate::images::ImageDestination<'_> {
        let (protocol, preset) = match self {
            Self::Http(connection) => (Some(connection.protocol), connection.preset.as_deref()),
            Self::Bedrock(_) => (Some(ModelProtocol::Bedrock), None),
            Self::Local => (None, None),
        };
        crate::images::ImageDestination { protocol, preset }
    }
}

pub struct ResolvedModelConnection {
    pub connection: ModelConnection,
    pub failure_policy: Option<Arc<dyn ModelFailurePolicy>>,
    pub recovery: Option<Arc<dyn RecoverModelConnection>>,
}
pub struct RecoveredModelConnection {
    pub connection: ModelConnection,
    pub recovery: Arc<dyn RecoverModelConnection>,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CredentialRecoveryPhase {
    #[default]
    Initial,
    Recovered,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialRejection {
    Unrelated,
    Recoverable,
    Terminal,
}
pub trait RecoverModelConnection: Send + Sync + 'static {
    fn rejection(&self, error: &HostError, phase: CredentialRecoveryPhase) -> CredentialRejection;
    fn recover(&self, cancel: CancellationToken) -> HostFuture<'_, RecoveredModelConnection>;
    fn finish_rejected(&self, cancel: CancellationToken) -> HostFuture<'_, ()>;
}
pub trait ModelFailurePolicy: Send + Sync + 'static {
    fn forbids_retry(&self, _error: &HostError) -> bool {
        false
    }
    fn presentation(&self, _error: &HostError) -> Option<ProviderPresentation> {
        None
    }
}
pub trait ResolveModelConnection: Send + Sync + 'static {
    fn resolve(
        &self,
        request: Arc<ModelRequest>,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ResolvedModelConnection>;
}
pub struct ProviderConnectionResolver(pub Arc<dyn ResolveModelConnection>);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModalityTarget {
    pub target: ModelId,
    pub operation: String,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RealtimeDeclaration {
    pub protocol: String,
    pub path: String,
}

pub struct ModalityConnection {
    pub resolved: ResolvedModelConnection,
    pub protocol: ModelProtocol,
    pub model: String,
    pub realtime: Option<RealtimeDeclaration>,
}
impl std::fmt::Debug for ModalityConnection {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ModalityConnection")
            .field("model", &self.model)
            .field("protocol", &self.protocol)
            .field("connection", &RedactedConnection(&self.resolved.connection))
            .field("recovery", &self.resolved.recovery.is_some())
            .field("failure_policy", &self.resolved.failure_policy.is_some())
            .field("realtime", &self.realtime)
            .finish()
    }
}
struct RedactedConnection<'a>(&'a ModelConnection);
impl std::fmt::Debug for RedactedConnection<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        fn header_names(headers: &HashMap<String, String>) -> Vec<&str> {
            let mut names: Vec<&str> = headers.keys().map(String::as_str).collect();
            names.sort_unstable();
            names
        }
        match self.0 {
            ModelConnection::Local => formatter.write_str("Local"),
            ModelConnection::Http(http) => formatter
                .debug_struct("Http")
                .field("protocol", &http.protocol)
                .field("base_url", &http.base_url)
                .field("header_names", &header_names(&http.headers))
                .field("bearer", &http.bearer.is_some())
                .field("api_key", &http.api_key.is_some())
                .finish(),
            ModelConnection::Bedrock(bedrock) => formatter
                .debug_struct("Bedrock")
                .field("base_url", &bedrock.base_url)
                .field("header_names", &header_names(&bedrock.headers))
                .finish(),
        }
    }
}

pub trait ResolveModalityConnection: Send + Sync + 'static {
    fn resolve_for_modality(
        &self,
        target: ModalityTarget,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModalityConnection>;
}
pub struct ModalityConnectionHost(pub Arc<dyn ResolveModalityConnection>);

pub fn undeclared_modality_operation(operation: &str) -> HostError {
    HostError::classified(
        HostErrorKind::InvalidRequest,
        format!("Model does not declare the {operation} operation"),
    )
}

#[derive(Debug, Clone, serde::Serialize, thiserror::Error)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum ModelPortError {
    #[error("{message}")]
    InvalidRequest { message: String },
    #[error("{message}")]
    ModelUnavailable { message: String },
    #[error("{message}")]
    Cancelled { message: String },
    #[error("{message}")]
    OwnerClosed { message: String },
    #[error("{message}")]
    Failed { message: String },
}
impl From<HostError> for ModelPortError {
    fn from(error: HostError) -> Self {
        let message = error.to_string();
        match error {
            HostError::Cancelled(_) => Self::Cancelled { message },
            HostError::Failed {
                kind: HostErrorKind::OwnerClosed,
                ..
            } => Self::OwnerClosed { message },
            HostError::Failed {
                kind: HostErrorKind::InvalidRequest | HostErrorKind::RequestTooLarge,
                ..
            } => Self::InvalidRequest { message },
            HostError::Failed {
                kind: HostErrorKind::Unsupported | HostErrorKind::NoAvailableModel,
                ..
            } => Self::ModelUnavailable { message },
            HostError::Failed { .. } => Self::Failed { message },
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelSelectionRequest {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub explicit: Option<ModelId>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub cwd: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub reasoning_effort: Option<String>,
}

impl ModelSelectionRequest {
    pub fn at(
        explicit: Option<ModelId>,
        cwd: Option<&std::path::Path>,
    ) -> std::result::Result<Self, ModelPortError> {
        let cwd = cwd
            .map(|path| {
                path.to_str()
                    .map(str::to_owned)
                    .ok_or_else(|| ModelPortError::InvalidRequest {
                        message: format!("the working directory is not UTF-8: {}", path.display()),
                    })
            })
            .transpose()?;
        Ok(Self {
            explicit,
            cwd,
            reasoning_effort: None,
        })
    }
}

pub type ResolveModelSelection = Arc<
    dyn Fn(ModelSelectionRequest, CancellationToken) -> HostFuture<'static, ModelSelection>
        + Send
        + Sync,
>;

#[derive(Clone)]
pub struct ModelSelectionHost(ResolveModelSelection);

impl ModelSelectionHost {
    pub fn new(resolve: ResolveModelSelection) -> Self {
        Self(resolve)
    }

    pub async fn resolve(
        &self,
        request: ModelSelectionRequest,
        cancel: CancellationToken,
    ) -> std::result::Result<ModelSelection, ModelPortError> {
        crate::port_faces::read(
            cancel,
            || ModelPortError::Cancelled {
                message: format!("{MODEL_SELECTION}: cancelled"),
            },
            |cancel| async move {
                (self.0)(request, cancel)
                    .await
                    .map_err(ModelPortError::from)
            },
        )
        .await
    }
}

pub fn provide_model_selection(ctx: &Ctx, host: &ModelSelectionHost) -> rutis::Result<()> {
    let host = Arc::new(host.clone());
    ctx.provide_at(Key::<ModelSelectionHost>::of(), host.clone())?;
    ctx.provide_at(crate::port_faces::face_key::<ModelSelectionHost>(), host)?;
    Ok(())
}

const MODEL_SELECTION: &str = "modelSelectionHost";

impl HostDispatch for ModelSelectionHost {
    fn methods(&self) -> Option<serde_json::Value> {
        Some(json!({"resolve": "async"}))
    }

    fn invoke(&self, method: &str, args: BridgeValue) -> Reply {
        if method != "resolve" {
            return Err(crate::port_faces::unknown_method(MODEL_SELECTION, method));
        }
        let request: ModelSelectionRequest = crate::port_faces::request(MODEL_SELECTION, args)?;
        let host = self.clone();
        crate::port_faces::serving(MODEL_SELECTION, async move {
            host.resolve(request, CancellationToken::new()).await
        })
    }
}

pub type CredentialVariableNames =
    Arc<dyn Fn() -> std::collections::BTreeSet<String> + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CredentialVariablesReply {
    pub variables: std::collections::BTreeSet<String>,
}

pub struct CredentialVariablesHost(CredentialVariableNames);

impl CredentialVariablesHost {
    pub fn new(variables: CredentialVariableNames) -> Self {
        Self(variables)
    }
}

#[rutis::service]
impl CredentialVariablesHost {
    pub fn variables(&self) -> CredentialVariablesReply {
        CredentialVariablesReply {
            variables: (self.0)(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SelectableModelsReply {
    pub models: Vec<ModelCapabilitySnapshot>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModalityModelsReply {
    pub models: Vec<ModalityModelSnapshot>,
}

pub type SelectableModelsRead = Arc<
    dyn Fn(CancellationToken) -> HostFuture<'static, Vec<ModelCapabilitySnapshot>> + Send + Sync,
>;

pub type ModalityModelsRead =
    Arc<dyn Fn(CancellationToken) -> HostFuture<'static, Vec<ModalityModelSnapshot>> + Send + Sync>;

#[derive(Clone)]
pub struct SelectableModelsHost {
    selectable: SelectableModelsRead,
    modality: ModalityModelsRead,
}

impl SelectableModelsHost {
    pub fn new(selectable: SelectableModelsRead, modality: ModalityModelsRead) -> Self {
        Self {
            selectable,
            modality,
        }
    }

    pub async fn selectable_models(
        &self,
        cancel: CancellationToken,
    ) -> std::result::Result<SelectableModelsReply, ModelPortError> {
        crate::port_faces::read(
            cancel,
            || ModelPortError::Cancelled {
                message: format!("{SELECTABLE_MODELS}: cancelled"),
            },
            |cancel| async move {
                let models = (self.selectable)(cancel)
                    .await
                    .map_err(ModelPortError::from)?;
                Ok(SelectableModelsReply { models })
            },
        )
        .await
    }

    pub async fn selectable_for_modality(
        &self,
        cancel: CancellationToken,
    ) -> std::result::Result<ModalityModelsReply, ModelPortError> {
        crate::port_faces::read(
            cancel,
            || ModelPortError::Cancelled {
                message: format!("{SELECTABLE_MODELS}: cancelled"),
            },
            |cancel| async move {
                let models = (self.modality)(cancel)
                    .await
                    .map_err(ModelPortError::from)?;
                Ok(ModalityModelsReply { models })
            },
        )
        .await
    }
}

pub fn provide_selectable_models(ctx: &Ctx, host: &SelectableModelsHost) -> rutis::Result<()> {
    let host = Arc::new(host.clone());
    ctx.provide_at(Key::<SelectableModelsHost>::of(), host.clone())?;
    ctx.provide_at(crate::port_faces::face_key::<SelectableModelsHost>(), host)?;
    Ok(())
}

const SELECTABLE_MODELS: &str = "selectableModelsHost";

impl HostDispatch for SelectableModelsHost {
    fn methods(&self) -> Option<serde_json::Value> {
        Some(json!({"selectableModels": "async", "selectableForModality": "async"}))
    }

    fn invoke(&self, method: &str, args: BridgeValue) -> Reply {
        if !matches!(method, "selectableModels" | "selectableForModality") {
            return Err(crate::port_faces::unknown_method(SELECTABLE_MODELS, method));
        }
        let crate::port_faces::Empty {} = crate::port_faces::request(SELECTABLE_MODELS, args)?;
        let host = self.clone();
        if method == "selectableModels" {
            crate::port_faces::serving(SELECTABLE_MODELS, async move {
                host.selectable_models(CancellationToken::new()).await
            })
        } else {
            crate::port_faces::serving(SELECTABLE_MODELS, async move {
                host.selectable_for_modality(CancellationToken::new()).await
            })
        }
    }
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AuxiliaryRequest {
    pub system: Option<String>,
    pub messages: Vec<Message>,
    pub max_output_tokens: Option<u32>,
}
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuxiliaryReply {
    pub text: String,
    pub stop_reason: ModelStopReason,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuxiliaryErrorCode {
    InvalidRequest,
    ModelUnavailable,
    Failed,
    Cancelled,
}
#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct AuxiliaryError {
    pub code: AuxiliaryErrorCode,
    pub message: String,
}
impl From<HostError> for AuxiliaryError {
    fn from(error: HostError) -> Self {
        match error {
            HostError::Cancelled(message) => Self {
                code: AuxiliaryErrorCode::Cancelled,
                message,
            },
            HostError::Failed {
                kind: HostErrorKind::OwnerClosed,
                message,
                ..
            } => Self {
                code: AuxiliaryErrorCode::Cancelled,
                message,
            },
            error => Self {
                code: AuxiliaryErrorCode::Failed,
                message: error.to_string(),
            },
        }
    }
}
pub trait CompleteAuxiliary: Send + Sync + 'static {
    fn complete(
        &self,
        model: ModelId,
        request: AuxiliaryRequest,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<AuxiliaryReply, AuxiliaryError>> + Send + '_>>;
}
pub struct AuxiliaryModel(pub Arc<dyn CompleteAuxiliary>);

pub trait ModelDriver: Send + Sync + 'static {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        connection: ModelConnection,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelStream>;
}
pub struct ModelHost(pub Arc<dyn ModelDriver>);

pub use dim_agent_runtime::{
    CancelledFn, call_until_cancelled, cancelled_on, read_until_cancelled,
};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToolExecutionContext {
    pub turn_id: String,
    pub request_id: String,
    pub branch_id: String,
}
pub trait ToolDriver: Send + Sync + 'static {
    fn definitions(&self) -> Vec<ToolDefinition> {
        Vec::new()
    }
    fn resolve_write(&self, call: ToolCall, _: CancellationToken) -> HostFuture<'_, ToolCall> {
        Box::pin(async move { Ok(call) })
    }
    fn concurrency(&self, _: &ToolCall) -> crate::tool_registry::ToolConcurrency {
        crate::tool_registry::ToolConcurrency::Exclusive
    }
    fn execute(
        &self,
        call: ToolCall,
        context: ToolExecutionContext,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ToolResult>;
}
pub struct ToolHost(Arc<dyn ToolDriver>);

impl ToolHost {
    pub fn new(driver: Arc<dyn ToolDriver>) -> Self {
        Self(driver)
    }
}

#[rutis::service]
impl ToolHost {
    pub async fn execute(
        &self,
        call: ToolCall,
        caller: ToolExecutionContext,
        cancelled: CancelledFn,
    ) -> Result<ToolResult, HostError> {
        let cancel = CancellationToken::new();
        let _dropped = cancel.clone().drop_guard();
        call_until_cancelled(
            cancelled,
            cancel.clone(),
            self.0.execute(call, caller, cancel),
        )
        .await
    }

    pub fn declarations(&self) -> Vec<dim_agent_types::ToolDefinition> {
        self.0.definitions()
    }

    pub async fn resolve_write(
        &self,
        call: ToolCall,
        cancelled: CancelledFn,
    ) -> Result<ToolCall, HostError> {
        let cancel = CancellationToken::new();
        let _dropped = cancel.clone().drop_guard();
        call_until_cancelled(
            cancelled,
            cancel.clone(),
            self.0.resolve_write(call, cancel),
        )
        .await
    }

    pub fn ordering(&self, call: ToolCall) -> crate::tool_registry::ToolConcurrency {
        self.0.concurrency(&call)
    }
}

#[derive(Clone)]
pub struct CompactionInput {
    pub history: Vec<HistoryEntry>,
    pub checkpoint: Option<CompactionCheckpoint>,
    pub request: Arc<ModelRequest>,
    pub model: Arc<dyn ContextModel>,
    pub retain_limit: Option<String>,
    pub cuts: Vec<CompactionCut>,
    pub trigger: CompactionTrigger,
    pub estimated_input_tokens: f64,
    pub baseline_source: BaselineSource,
    pub baseline_prompt_tokens: Option<f64>,
    pub delta_tokens: Option<f64>,
    pub provider_budget: Option<ProviderOutputBudgetFacts>,
    pub prior: Option<StrategyDiagnostics>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactionCut {
    pub retain_from: String,
    pub entry: usize,
    pub within_limit: bool,
}
impl CompactionInput {
    pub fn cut(&self) -> Option<&CompactionCut> {
        self.cuts
            .iter()
            .rev()
            .find(|cut| cut.within_limit)
            .or_else(|| {
                self.cuts
                    .iter()
                    .rev()
                    .find(|cut| self.may_fall_back_to(cut))
            })
    }
    pub fn may_fall_back_to(&self, cut: &CompactionCut) -> bool {
        self.provider_budget.is_some() || cut.entry < self.history.len()
    }
}
#[derive(Debug, Clone)]
pub struct CompactionCheckpoint {
    pub retain_from: String,
    pub replacement: Arc<[Message]>,
    pub context_baseline: Arc<[ContextBaselineEntry]>,
    pub replacement_parts: Option<ReplacementParts>,
}
pub trait ContextModel: Send + Sync + 'static {
    fn context_window(&self) -> f64;
    fn output_tokens(&self) -> f64;
    fn threshold_tokens(&self) -> f64;
    fn compaction_budget(&self) -> f64 {
        (self.context_window() - self.output_tokens()).max(0.)
    }
    fn count_tokens(&self, request: &ModelRequest) -> f64;
    fn contribution_counter(&self) -> Option<&dyn ContextCounter> {
        None
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextContribution {
    pub serialized_bytes: u64,
    pub images: u64,
}

pub trait ContextCounter: Send + Sync {
    fn algorithm(&self) -> &str;
    fn fixed(
        &self,
        system: Option<&SystemPrompt>,
        tools: Option<&[ToolDefinition]>,
    ) -> ContextContribution;
    fn message(&self, message: &Message) -> ContextContribution;
    fn message_parts(&self, message: &Message) -> (ContextContribution, u64) {
        (self.message(message), 0)
    }
    fn replays_provider_output(&self) -> bool {
        false
    }
    fn replay_ratio(&self) -> f64 {
        self.estimate(ContextContribution {
            serialized_bytes: 1,
            images: 0,
        })
    }
    fn estimate(&self, contribution: ContextContribution) -> f64;
}
#[derive(Debug, Clone)]
pub struct StrategyDiagnostics {
    pub model_call_count: u64,
    pub model_usage: Option<Usage>,
    pub record: CompactionStrategyRecord,
}
impl StrategyDiagnostics {
    pub fn sum(&self, next: &Self) -> Self {
        let mut model_usage = self.model_usage.clone();
        if let Some(next) = next.model_usage.clone() {
            add_usage(&mut model_usage, next);
        }
        Self {
            model_call_count: self.model_call_count + next.model_call_count,
            model_usage,
            record: next.record.clone(),
        }
    }
}

pub(crate) fn add_usage(total: &mut Option<Usage>, usage: Usage) {
    match total {
        None => *total = Some(usage),
        Some(sum) => {
            sum.prompt_tokens += usage.prompt_tokens;
            sum.completion_tokens += usage.completion_tokens;
            sum.total_tokens += usage.total_tokens;
            let cache = |a: Option<f64>, b: Option<f64>| match (a, b) {
                (None, None) => None,
                (a, b) => Some(a.unwrap_or(0.) + b.unwrap_or(0.)),
            };
            sum.cache_read_tokens = cache(sum.cache_read_tokens, usage.cache_read_tokens);
            sum.cache_write_tokens = cache(sum.cache_write_tokens, usage.cache_write_tokens);
            sum.reasoning_tokens = cache(sum.reasoning_tokens, usage.reasoning_tokens);
        }
    }
}
#[derive(Debug, Clone)]
pub enum StrategyOutcome {
    Completed {
        retain_from: String,
        replacement: Vec<Message>,
        diagnostics: StrategyDiagnostics,
    },
    Skipped {
        reason: String,
        diagnostics: StrategyDiagnostics,
    },
    Failed {
        error: String,
        diagnostics: StrategyDiagnostics,
    },
}
pub trait CompactionStrategy: Send + Sync + 'static {
    fn name(&self) -> &str;
    fn replacement_size(&self, model: &dyn ContextModel, budget: f64) -> f64;
    fn compact(
        &self,
        input: CompactionInput,
        cancel: CancellationToken,
    ) -> HostFuture<'_, StrategyOutcome>;
}
pub struct CompactionStrategyHost(pub Option<Arc<dyn CompactionStrategy>>);
pub trait ResolveContextModel: Send + Sync + 'static {
    fn resolve(
        &self,
        request: Arc<ModelRequest>,
        cancel: CancellationToken,
    ) -> HostFuture<'_, Arc<dyn ContextModel>>;
}
pub struct ContextModelHost(pub Option<Arc<dyn ResolveContextModel>>);

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredSessionFile {
    pub file_id: String,
    pub path: PathBuf,
    pub bytes: u64,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionFileErrorCode {
    NotFound,
    Invalid,
    TooLarge,
    NodeUnavailable,
    Cancelled,
    Storage,
}
#[derive(Debug, Clone, thiserror::Error, serde::Serialize)]
#[error("{message}")]
pub struct SessionFileError {
    pub code: SessionFileErrorCode,
    pub message: String,
}
pub trait SessionFilesService: Send + Sync + 'static {
    fn import(
        &self,
        session_id: String,
        name: String,
        source: String,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<StoredSessionFile, SessionFileError>> + Send + '_>>
    {
        let _ = (session_id, name, source, cancel);
        Box::pin(async {
            Err(SessionFileError {
                code: SessionFileErrorCode::Invalid,
                message: "File import is unavailable".into(),
            })
        })
    }
    fn size(
        &self,
        session_id: String,
        file_id: String,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<u64, SessionFileError>> + Send + '_>> {
        Box::pin(async move {
            let mut offset = 0;
            loop {
                let chunk = self
                    .read(session_id.clone(), file_id.clone(), offset, cancel.clone())
                    .await?;
                if chunk.is_empty() {
                    return Ok(offset);
                }
                offset += chunk.len() as u64;
            }
        })
    }

    fn read(
        &self,
        session_id: String,
        file_id: String,
        offset: u64,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, SessionFileError>> + Send + '_>> {
        let _ = (session_id, file_id, offset, cancel);
        Box::pin(async {
            Err(SessionFileError {
                code: SessionFileErrorCode::Invalid,
                message: "File reading is unavailable".into(),
            })
        })
    }

    fn put(
        &self,
        session_id: String,
        name: String,
        content: Vec<u8>,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<StoredSessionFile, SessionFileError>> + Send + '_>>;
    fn register(
        &self,
        session_id: String,
        path: PathBuf,
    ) -> Pin<Box<dyn Future<Output = Result<(), SessionFileError>> + Send + '_>>;
    fn owns(
        &self,
        session_id: String,
        path: PathBuf,
    ) -> Pin<Box<dyn Future<Output = Result<bool, SessionFileError>> + Send + '_>>;
    fn owned_paths(
        &self,
        session_id: String,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<PathBuf>, SessionFileError>> + Send + '_>>;
}
#[derive(Debug, Clone, thiserror::Error, serde::Serialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum SessionFileFailure {
    #[error("{message}")]
    NotFound { message: String },
    #[error("{message}")]
    Invalid { message: String },
    #[error("{message}")]
    TooLarge { message: String },
    #[error("{message}")]
    NodeUnavailable { message: String },
    #[error("{message}")]
    Cancelled { message: String },
    #[error("{message}")]
    Storage { message: String },
}
impl From<SessionFileError> for SessionFileFailure {
    fn from(error: SessionFileError) -> Self {
        let message = error.message;
        match error.code {
            SessionFileErrorCode::NotFound => Self::NotFound { message },
            SessionFileErrorCode::Invalid => Self::Invalid { message },
            SessionFileErrorCode::TooLarge => Self::TooLarge { message },
            SessionFileErrorCode::NodeUnavailable => Self::NodeUnavailable { message },
            SessionFileErrorCode::Cancelled => Self::Cancelled { message },
            SessionFileErrorCode::Storage => Self::Storage { message },
        }
    }
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PutSessionFile {
    pub session_id: String,
    pub name: String,
    pub content: String,
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImportSessionFile {
    pub session_id: String,
    pub name: String,
    pub source: String,
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionFileRef {
    pub session_id: String,
    pub file_id: String,
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadSessionFile {
    pub session_id: String,
    pub file_id: String,
    pub offset: u64,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionFilePage {
    pub data: String,
    pub eof: bool,
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionFilePath {
    pub session_id: String,
    pub path: String,
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionFileSession {
    pub session_id: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct SessionFileRegistered {}

#[derive(Debug, Clone, serde::Serialize)]
pub struct SessionFileOwns {
    pub owned: bool,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct SessionFilePaths {
    pub paths: Vec<PathBuf>,
}

pub struct SessionFiles(pub Arc<dyn SessionFilesService>);

impl SessionFiles {
    pub async fn validate_uploads(
        files: Option<&Self>,
        session: &str,
        blocks: &[ContentBlock],
        cancel: &CancellationToken,
    ) -> Result<(), AgentError> {
        for block in blocks {
            let ContentBlock::Attachment {
                text,
                file_id,
                name,
                media_type,
                bytes,
            } = block
            else {
                continue;
            };
            if name.is_empty()
                || name.len() > 255
                || name.contains(['/', '\\'])
                || name.chars().any(char::is_control)
                || text.is_empty()
                || media_type.as_ref().is_some_and(|mime| mime.len() > 255)
            {
                return Err(AgentError::InvalidInput(
                    "Invalid attachment display fields".into(),
                ));
            }
            let files = files.ok_or_else(|| {
                AgentError::InvalidInput("Session file service is unavailable".into())
            })?;
            let size = files
                .0
                .size(session.into(), file_id.clone(), cancel.clone())
                .await
                .map_err(|error| match error.code {
                    SessionFileErrorCode::Cancelled => AgentError::Cancelled(error.message),
                    SessionFileErrorCode::NodeUnavailable | SessionFileErrorCode::Storage => {
                        AgentError::Storage(error.message)
                    }
                    _ => AgentError::InvalidInput(error.message),
                })?;
            if *bytes != size {
                return Err(AgentError::InvalidInput(
                    "Attachment byte count differs from the Session file".into(),
                ));
            }
        }
        Ok(())
    }
}

pub struct IdentityContext;
impl PrepareContext for IdentityContext {
    fn prepare(
        &self,
        request: Arc<ModelRequest>,
        _: ContextSource,
        cancel: CancellationToken,
    ) -> HostFuture<'_, Arc<ModelRequest>> {
        Box::pin(async move {
            if cancel.is_cancelled() {
                Err(HostError::Cancelled("Context preparation cancelled".into()))
            } else {
                Ok(request)
            }
        })
    }
}
