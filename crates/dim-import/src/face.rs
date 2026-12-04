//! The `sessionImport` data face: a plugin row that serves the module's operations to callers in
//! any language.
//!
//! `apply` answers `publish_unavailable` until the SessionStore publish path lands
//! ([#2455](https://github.com/arcships/dim/issues/2455)); see design §7.

use crate::{ImportError, ImportedSession, SessionPlan, preview};
use serde::Serialize;
use std::sync::Arc;

/// The name the face is served under: its catalog name and its host key.
pub const NAME: &str = "sessionImport";

/// The process part that provides the face.
#[derive(Debug, Clone, Copy, Default)]
pub struct SessionImport;

#[rutis::service]
impl SessionImport {
    /// What the transcript would become, refusing the same records `apply` refuses.
    pub async fn preview(&self, request: ImportedSession) -> Result<SessionPlan, FaceError> {
        Ok(preview(&request)?)
    }

    /// Writes the Session. Refused until the publish owner exists (design §7).
    pub async fn apply(&self, _request: ImportedSession) -> Result<SessionPlan, FaceError> {
        Err(publish_unavailable())
    }
}

/// A failure a caller across the bridge reads: a `code` and a message.
#[derive(Debug, Serialize)]
pub struct FaceError {
    pub code: &'static str,
    pub message: String,
}

impl std::fmt::Display for FaceError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}", self.message)
    }
}

impl From<ImportError> for FaceError {
    fn from(error: ImportError) -> Self {
        Self {
            code: "invalid_transcript",
            message: format!("{error:?}"),
        }
    }
}

fn publish_unavailable() -> FaceError {
    FaceError {
        code: "publish_unavailable",
        message: "publishing an imported Session waits for SessionStore (#2455)".into(),
    }
}

impl rutis::Plugin for SessionImport {
    type Deps = ();

    fn name(&self) -> &str {
        "SessionImport"
    }

    async fn apply(&self, ctx: &rutis::Ctx, (): Self::Deps) -> rutis::Result {
        ctx.provide_as::<Self>(Arc::new(Self))?;
        Ok(())
    }
}
