use dim_app_server::plugin_files::PluginFileError;

pub const TRANSPORT: &str = "transport";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct EventHubError {
    pub code: &'static str,
    pub message: String,
}

impl EventHubError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::new("invalid_params", message)
    }

    pub fn invalid_event(message: impl Into<String>) -> Self {
        Self::new("invalid_event", message)
    }

    pub fn unknown_type(message: impl Into<String>) -> Self {
        Self::new("unknown_type", message)
    }

    pub fn unknown_source(message: impl Into<String>) -> Self {
        Self::new("unknown_source", message)
    }

    pub fn storage(message: impl Into<String>) -> Self {
        Self::new("storage", message)
    }

    pub fn failed(message: impl Into<String>) -> Self {
        Self::new("failed", message)
    }

    pub fn transport(message: impl Into<String>) -> Self {
        Self::new(TRANSPORT, message)
    }
}

impl From<PluginFileError> for EventHubError {
    fn from(error: PluginFileError) -> Self {
        Self::storage(error.to_string())
    }
}

pub fn sessions_code(code: &str) -> &'static str {
    match code {
        "session_closed" | "no_session" | "Closed" => "session_closed",
        "branch_missing" | "no_line" | "UnknownBranch" => "branch_missing",
        "branch_ended" | "BranchEnded" => "branch_ended",
        "reloading" | "session_reloading" | "session_closing" => "reloading",
        "rejected" | "InvalidInput" => "rejected",
        "ambiguous" | "AmbiguousSubmission" => "ambiguous",
        "publication_unknown" => "publication_unknown",
        "Storage" => "failed",
        _ => "failed",
    }
}

pub struct SessionsFailure {
    pub code: String,
    pub message: String,
}

impl SessionsFailure {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}
