use dim_agent_capabilities::methods::{
    Accepted, CallSite, Check, ForeignMethods, MethodDecl, MethodProvider, MethodTable, Owner,
    ReservedMethods, RpcError, SessionMethods, valid_name, within,
};
use dim_agent_runtime::Session;
use rutis::host::{CtxHost, ErrorKind, FiberState, Key, Snapshot};
use rutis::{Ctx, Error, Plugin};
use rutis_bridge::session::{HostDispatch, host_key};
use rutis_loader::Loader;
use rutis_loader::report::EntryStatus;
use serde::Deserialize;
use serde_json::Value;
use std::{ops::Deref, sync::Arc};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SelectionScope {
    #[serde(default, deserialize_with = "crate::protocol::optional_non_null")]
    pub cwd: Option<String>,
}

pub struct ManagementMethods(pub Arc<MethodTable>);
impl Deref for ManagementMethods {
    type Target = MethodTable;
    fn deref(&self) -> &MethodTable {
        &self.0
    }
}

impl ManagementMethods {
    pub(crate) fn check_namespace(namespace: &str) -> Result<(), Error> {
        if !valid_name(namespace)
            || ["hello", "daemon", "agent", "approval", "session"]
                .iter()
                .any(|reserved| within(namespace, reserved))
            || namespace
                .split('.')
                .scan(String::new(), |prefix, part| {
                    if !prefix.is_empty() {
                        prefix.push('.');
                    }
                    prefix.push_str(part);
                    Some(crate::protocol::is_builtin_method(prefix))
                })
                .any(|reserved| reserved)
        {
            return Err(rutis::Error::from(ErrorKind::PluginFailed(
                "Invalid management namespace".into(),
            )));
        }
        Ok(())
    }

    fn check() -> Check {
        Arc::new(|namespace, declarations| {
            Self::check_namespace(namespace)?;
            if declarations.iter().any(|decl| {
                crate::protocol::is_builtin_method(&decl.name)
                    || decl
                        .notifications
                        .iter()
                        .any(|name| crate::protocol::is_builtin_notification(name))
            }) {
                return Err(rutis::Error::from(ErrorKind::PluginFailed(
                    "Invalid management contribution".into(),
                )));
            }
            Ok(())
        })
    }
}

pub struct ManagementMethodsPlugin {
    table: Key<ManagementMethods>,
}
impl ManagementMethodsPlugin {
    pub fn new(names: &dim_agent_runtime::Names<'_>) -> Result<Self, Error> {
        Ok(Self {
            table: names.key()?,
        })
    }
    pub fn typed(catalog: &dim_agent_runtime::names::ServiceCatalog) -> Result<Self, Error> {
        let build = Default::default();
        let plugin = Self::new(&dim_agent_runtime::Names::copy(catalog, &build))?;
        Ok(plugin)
    }
}
impl Plugin for ManagementMethodsPlugin {
    type Deps = ();
    fn name(&self) -> &str {
        "ManagementMethods"
    }
    async fn apply(&self, ctx: &Ctx, (): ()) -> rutis::Result {
        let table = Arc::new(MethodTable::new(ManagementMethods::check()));
        ctx.provide_at::<dyn HostDispatch>(
            host_key(&dim_agent_runtime::names::name_of::<ManagementMethods>()),
            Arc::new(ForeignMethods(table.clone())),
        )?;
        ctx.provide_at(self.table.clone(), Arc::new(ManagementMethods(table)))?;
        Ok(())
    }
}

pub(crate) fn reserved_for_sessions() -> ReservedMethods {
    ReservedMethods::new(Arc::new(|namespace, declarations| {
        let overlaps = |other: &str| within(namespace, other) || within(other, namespace);
        if !valid_name(namespace)
            || ["hello", "daemon", "agent", "approval"]
                .iter()
                .any(|root| within(namespace, root))
            || crate::protocol::builtin_methods().any(overlaps)
            || declarations.iter().any(|decl| {
                decl.notifications
                    .iter()
                    .any(|name| crate::protocol::is_builtin_notification(name))
            })
        {
            return Err(rutis::Error::from(ErrorKind::PluginFailed(
                format!("invalid Session namespace {namespace}").into(),
            )));
        }
        Ok(())
    }))
}

fn unavailable() -> RpcError {
    RpcError::app(
        -32000,
        "service_unavailable",
        "Service is unavailable until it is fixed or restarted",
    )
}

fn not_active(status: EntryStatus) -> Result<(), RpcError> {
    match status {
        EntryStatus::Disabled => Err(RpcError::unknown_method()),
        EntryStatus::Inactive => Err(RpcError::reloading()),
        EntryStatus::Running(Snapshot { state, .. }) => match state {
            FiberState::Pending | FiberState::Loading | FiberState::Unloading => {
                Err(RpcError::reloading())
            }
            FiberState::Active => Ok(()),
            FiberState::Failed | FiberState::Disposed => Err(unavailable()),
        },
        EntryStatus::Unresolved(_) | EntryStatus::Stopped => Err(unavailable()),
        _ => Err(unavailable()),
    }
}

pub(crate) fn management_provider(
    table: &ManagementMethods,
    loader: &Loader,
    method: &str,
) -> Result<Arc<MethodProvider>, RpcError> {
    match table.owner(method) {
        Owner::Active(provider) => Ok(provider),
        Owner::Left { row } => {
            let row = row
                .and_then(|row| loader.get(&row))
                .ok_or_else(RpcError::unknown_method)?;
            not_active(row.status)?;
            match table.owner(method) {
                Owner::Active(provider) => Ok(provider),
                _ => Err(RpcError::unknown_method()),
            }
        }
        Owner::None => Err(RpcError::unknown_method()),
    }
}

pub(crate) fn dispatch(
    table: &ManagementMethods,
    loader: &Loader,
    method: String,
    params: Value,
    site: Option<CallSite>,
    entry_stopping: CancellationToken,
    progress: impl Fn(Value) + Send + Sync + 'static,
) -> Result<Accepted, RpcError> {
    let provider = management_provider(table, loader, &method)?;
    provider.accept(method, params, site, entry_stopping, progress)
}

pub(crate) fn session_provider(
    loader: &Loader,
    session: &Session,
    method: &str,
) -> Result<Arc<MethodProvider>, RpcError> {
    let table = session.session_service::<SessionMethods>()?;
    match table.owner(method) {
        Owner::Active(provider) => Ok(provider),
        Owner::Left { row } => {
            let instance = session.instance()?;
            let copy = row.and_then(|row| {
                loader.entries().into_iter().find(|entry| {
                    entry.id == row
                        && entry
                            .instance
                            .as_ref()
                            .and_then(|copy| copy.chain.first())
                            .is_some_and(|(_, id)| *id == instance)
                })
            });
            if let Some(copy) = copy {
                not_active(copy.status)?;
            }
            match table.owner(method) {
                Owner::Active(provider) => Ok(provider),
                _ => Err(RpcError::reloading()),
            }
        }
        Owner::None => Err(RpcError::unknown_method()),
    }
}

pub(crate) fn session_listed(
    management: &ManagementMethods,
    session: &Session,
) -> Result<Vec<MethodDecl>, RpcError> {
    Ok(session
        .session_service::<SessionMethods>()
        .map_err(RpcError::from_session_read)?
        .listed()
        .into_iter()
        .filter(|decl| !management.holds(&decl.name))
        .collect())
}

#[cfg(test)]
mod tests;
