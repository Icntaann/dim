//! The client methods `settings.*` over declared sources (settings-service
//! §4.3). Settings stays persistence infrastructure: Rpc reaches it through
//! Agents and may not reach a management owner (methods contract §3.2), so
//! this owner depends on Settings, as PermissionRules does for `permission`.
use crate::{
    methods::ManagementMethods,
    protocol::Empty,
    settings::{
        DeclaredSource, DeclaredSources, ReadUser, ReplaceUser, Settings, SettingsFaceError,
    },
};
use dim_agent_capabilities::{
    host::cancelled_on,
    methods::{Interruption, MethodCall, MethodDecl, RpcError, params, reply},
};
use dim_agent_runtime::Names;
use rutis::Ctx;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use serde::Serialize;
use serde_json::Value;
use std::sync::Arc;

/// The JSON Schema dialect of every declared source's `schema`: the one
/// `Declared::compile` validates with (`settings/declared.rs`).
const DIALECT: &str = "https://json-schema.org/draft/2020-12/schema";

/// The `settings.sources` reply (§4.3): the client-readable declarations.
/// It lists declarations, never documents or file names.
#[derive(Serialize)]
struct SourcesReply {
    /// [`DIALECT`], the dialect the `schema` members are written in.
    dialect: &'static str,
    /// One item per registered declared source, in source-name order.
    sources: Vec<SourceListing>,
}

/// One declared source as a client reads it. A separate wire type, so a
/// field added to [`DeclaredSource`] cannot leak into the reply by
/// accident.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SourceListing {
    source: String,
    /// The registered schema verbatim: no member is added, removed or
    /// reordered. Display metadata is the schema's own `title` and
    /// `description` annotations, if the owner added them.
    schema: Value,
    /// `["user"]`, or `["user", "project"]` when the source declares a
    /// project file. Never a project root or a file name.
    scopes: Vec<&'static str>,
    /// The registered `userOnly` pointers, in registered order.
    user_only: Vec<String>,
    /// Whether the schema marks a member `writeOnly` through top-level
    /// `properties` recursion only; a client may scan `schema` itself for a
    /// `writeOnly` under `items`, `$defs` or `anyOf`.
    write_only: bool,
}

/// The `settings.projects` reply (§4.3): the project roots this process has
/// authorized, in cwd order. It is the same list the owner-facing `projects`
/// service answers (§4.2); only the transport differs.
#[derive(Serialize)]
struct ProjectsReply {
    /// One item per authorized root. The map only grows for the life of the
    /// process, so the list only grows too.
    projects: Vec<ProjectListing>,
}

/// One authorized project root as a client reads it. A separate wire type, so
/// a field added to the authorization event cannot leak into the reply.
#[derive(Serialize)]
struct ProjectListing {
    /// The number Settings assigned in this process, taken verbatim as
    /// `{project: root}` (§4.1). It is not a durable identity.
    root: usize,
    /// The canonical working directory the root stands for.
    cwd: String,
}

impl From<DeclaredSource> for SourceListing {
    fn from(declared: DeclaredSource) -> Self {
        let mut scopes = vec!["user"];
        if declared.project {
            scopes.push("project");
        }
        Self {
            source: declared.id.source,
            schema: declared.schema,
            scopes,
            user_only: declared.user_only,
            write_only: declared.write_only_hint,
        }
    }
}

/// The client path's wire errors (§4.3, §6): a client-supplied invalid
/// document on `settings.update` is `invalid_params`, whereas an invalid
/// persisted document on `settings.read` is `settings_failed`.
fn wire(error: SettingsFaceError, document_from_client: bool) -> RpcError {
    let kind = match &error {
        SettingsFaceError::InvalidScope { .. } => {
            return RpcError::invalid(error.to_string());
        }
        SettingsFaceError::InvalidDocument { .. } if document_from_client => {
            return RpcError::invalid(error.to_string());
        }
        SettingsFaceError::Closed => return RpcError::reloading(),
        SettingsFaceError::Cancelled => "operation_interrupted",
        SettingsFaceError::UnknownSource => "settings_unknown_source",
        SettingsFaceError::Conflict => "settings_conflict",
        SettingsFaceError::Unsynced { .. } => "settings_unsynced",
        _ => "settings_failed",
    };
    RpcError::app(-32000, kind, error.to_string())
}

/// Process owner of the `settings` management namespace. A client write may
/// change user-only fields.
pub struct SettingsMethodsPlugin {
    service: Key<Settings>,
    methods: Key<ManagementMethods>,
}
impl SettingsMethodsPlugin {
    pub fn new(names: &Names<'_>) -> rutis::Result<Self> {
        Ok(Self {
            service: names.key()?,
            methods: names.key()?,
        })
    }
}
impl DynPlugin for SettingsMethodsPlugin {
    fn name(&self) -> &str {
        "SettingsMethods"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.service.erase(), self.methods.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let service = ctx.require_at(&self.service)?;
            let methods = ctx.require_at(&self.methods)?;
            methods.register(
                ctx,
                "settings",
                vec![
                    MethodDecl::new("settings.read", false, Interruption::Report),
                    MethodDecl::new("settings.update", true, Interruption::Report),
                    MethodDecl::new("settings.sources", false, Interruption::Report),
                    MethodDecl::new("settings.projects", false, Interruption::Report),
                ],
                Arc::new(move |call, stopping, _| {
                    let MethodCall {
                        method,
                        params: value,
                        ..
                    } = call;
                    let service = service.clone();
                    Box::pin(async move {
                        match method.as_str() {
                            "settings.read" => {
                                let request: ReadUser = params(value)?;
                                reply(
                                    service
                                        .read_user(request, cancelled_on(&stopping))
                                        .await
                                        .map_err(|error| wire(error, false))?,
                                )
                            }
                            "settings.update" => {
                                let update: ReplaceUser = params(value)?;
                                reply(
                                    service
                                        .replace_user(update, cancelled_on(&stopping))
                                        .await
                                        .map_err(|error| wire(error, true))?,
                                )
                            }
                            "settings.sources" => {
                                let _: Empty = params(value)?;
                                reply(SourcesReply {
                                    dialect: DIALECT,
                                    sources: service
                                        .declared_sources(DeclaredSources { instance: None })
                                        .into_iter()
                                        .map(SourceListing::from)
                                        .collect(),
                                })
                            }
                            "settings.projects" => {
                                let _: Empty = params(value)?;
                                reply(ProjectsReply {
                                    projects: service
                                        .authorized_projects()
                                        .into_iter()
                                        .map(|project| ProjectListing {
                                            root: project.root,
                                            cwd: project.cwd,
                                        })
                                        .collect(),
                                })
                            }
                            _ => unreachable!("registered settings management method"),
                        }
                    })
                }),
            )?;
            Ok(Effect::Done)
        })
    }
}
