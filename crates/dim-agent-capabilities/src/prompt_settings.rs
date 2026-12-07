//! User overrides of built-in model-facing prompt texts (`prompts` Settings
//! source). The App Server owns the document and serves this `promptSettings`
//! data face; capabilities read only their own text through it.
use crate::host::{CancelledFn, HostError, HostFuture, call_until_cancelled};
use dim_agent_runtime::PublicService;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// The `promptSettings` reply: the user override text in force, or none when
/// no override is set.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PromptText {
    pub text: Option<String>,
}

/// What `promptSettings` fails with: `{code, message}`.
#[derive(Debug, serde::Serialize, thiserror::Error)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum PromptSettingsError {
    #[error("{message}")]
    Failed { message: String },
    #[error("{message}")]
    Cancelled { message: String },
}

impl From<HostError> for PromptSettingsError {
    fn from(error: HostError) -> Self {
        match error {
            HostError::Cancelled(message) => Self::Cancelled { message },
            HostError::Failed { message, .. } => Self::Failed { message },
        }
    }
}

/// Host implementation behind [`PromptSettings`]: reads each independent
/// prompt override text from the owner's storage.
pub trait PromptSettingsRead: Send + Sync + 'static {
    fn base(&self, _cancel: CancellationToken) -> HostFuture<'_, Option<String>> {
        Box::pin(async { Ok(None) })
    }
    fn summary(&self, _cancel: CancellationToken) -> HostFuture<'_, Option<String>> {
        Box::pin(async { Ok(None) })
    }
    fn skills(&self, _cancel: CancellationToken) -> HostFuture<'_, Option<String>> {
        Box::pin(async { Ok(None) })
    }
}

/// The `promptSettings` data face: one owner serves the three independent
/// prompt override reads to both Rust capabilities and plugins of other
/// languages.
pub struct PromptSettings(Arc<dyn PromptSettingsRead>);

impl PromptSettings {
    pub fn new(read: Arc<dyn PromptSettingsRead>) -> Self {
        Self(read)
    }

    pub fn fixed(base: Option<String>, summary: Option<String>, skills: Option<String>) -> Self {
        struct Fixed {
            base: Option<String>,
            summary: Option<String>,
            skills: Option<String>,
        }
        impl PromptSettingsRead for Fixed {
            fn base(&self, _: CancellationToken) -> HostFuture<'_, Option<String>> {
                let text = self.base.clone();
                Box::pin(async move { Ok(text) })
            }
            fn summary(&self, _: CancellationToken) -> HostFuture<'_, Option<String>> {
                let text = self.summary.clone();
                Box::pin(async move { Ok(text) })
            }
            fn skills(&self, _: CancellationToken) -> HostFuture<'_, Option<String>> {
                let text = self.skills.clone();
                Box::pin(async move { Ok(text) })
            }
        }
        Self(Arc::new(Fixed {
            base,
            summary,
            skills,
        }))
    }
}

impl PublicService for PromptSettings {}

#[rutis::service(name = "promptSettings")]
impl PromptSettings {
    /// The user's replacement of `dim/base`, when set.
    pub async fn base(
        &self,
        cancelled: CancelledFn,
    ) -> std::result::Result<PromptText, PromptSettingsError> {
        let cancel = CancellationToken::new();
        let _dropped = cancel.clone().drop_guard();
        let text = call_until_cancelled(cancelled, cancel.clone(), self.0.base(cancel))
            .await
            .map_err(PromptSettingsError::from)?;
        Ok(PromptText { text })
    }

    /// The user's replacement of the compaction summary prompt, when set.
    pub async fn summary(
        &self,
        cancelled: CancelledFn,
    ) -> std::result::Result<PromptText, PromptSettingsError> {
        let cancel = CancellationToken::new();
        let _dropped = cancel.clone().drop_guard();
        let text = call_until_cancelled(cancelled, cancel.clone(), self.0.summary(cancel))
            .await
            .map_err(PromptSettingsError::from)?;
        Ok(PromptText { text })
    }

    /// The user's replacement of the Skills instructions, when set.
    pub async fn skills(
        &self,
        cancelled: CancelledFn,
    ) -> std::result::Result<PromptText, PromptSettingsError> {
        let cancel = CancellationToken::new();
        let _dropped = cancel.clone().drop_guard();
        let text = call_until_cancelled(cancelled, cancel.clone(), self.0.skills(cancel))
            .await
            .map_err(PromptSettingsError::from)?;
        Ok(PromptText { text })
    }
}
