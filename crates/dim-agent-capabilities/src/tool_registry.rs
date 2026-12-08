use crate::host::*;
use dim_agent_runtime::{
    AgentError, Names, Registration, Registrations, SessionConfig, SessionLifecycle, SessionScope,
};
use dim_agent_types::*;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, InstanceId, Key, TypeKey};
use rutis::{Ctx, Error, Event};
use rutis_bridge::session::{
    Error as BridgeError, HostDispatch, Reference, Reply, Value, host_key_in, settle,
};
use serde_json::json;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, Mutex, Weak},
};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

#[derive(serde::Serialize, serde::Deserialize)]
pub struct ToolProviderChanged {
    #[serde(skip)]
    pub name: String,
}
impl Event for ToolProviderChanged {
    const NAME: &'static str = "";
    type Value = ();
    fn name(&self) -> &str {
        &self.name
    }
}

pub fn tool_provider_changes(session: InstanceId) -> String {
    format!("dim/tools/{session}/provider-changed")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ToolConcurrency {
    Concurrent,
    Exclusive,
}

#[derive(Clone, Default)]
pub struct ToolCallPublication(watch::Sender<Option<BatchPosition>>);

#[derive(Clone)]
struct BatchPosition {
    sequence: u64,
    timeline: dim_agent_runtime::Timeline,
}

impl ToolCallPublication {
    pub(crate) fn assign(&self, timeline: &dim_agent_runtime::Timeline, sequence: u64) {
        let previous = self.0.send_replace(Some(BatchPosition {
            sequence,
            timeline: timeline.clone(),
        }));
        assert!(previous.is_none(), "a batch is assigned once");
    }

    pub fn is_published(&self) -> bool {
        self.0
            .borrow()
            .as_ref()
            .is_some_and(|batch| batch.timeline.publication_state().published >= batch.sequence)
    }

    pub async fn published(&self) -> bool {
        let mut assigned = self.0.subscribe();
        let batch = match assigned.wait_for(Option::is_some).await {
            Ok(position) => position.clone().expect("assigned batch"),
            Err(_) => return false,
        };
        batch.timeline.published(batch.sequence).await.is_ok()
    }
}

#[derive(Clone, Default)]
pub struct McpBindingOwner(Arc<Mutex<Option<crate::methods::Caller>>>);
impl McpBindingOwner {
    pub fn adopt(&self, caller: &crate::methods::Caller) {
        let mut owner = self.0.lock().unwrap();
        if owner.as_ref().is_none_or(|caller| caller.is_closed()) {
            *owner = Some(caller.clone());
        }
    }
    pub fn resolve(&self, recipient: &str) -> McpToolOwner {
        let owner = self.0.lock().unwrap();
        match owner.as_ref() {
            None => McpToolOwner::Unknown,
            Some(caller) if caller.is_closed() => McpToolOwner::Unknown,
            Some(caller) if caller.id() == recipient => McpToolOwner::Own,
            Some(_) => McpToolOwner::Other,
        }
    }
}

#[derive(Clone)]
pub struct McpToolProvenance {
    pub origin: McpToolOrigin,
    pub owner: Option<McpBindingOwner>,
}

pub trait ToolHandler: Send + Sync + 'static {
    fn resolve_write(&self, call: ToolCall, _: CancellationToken) -> HostFuture<'_, ToolCall> {
        Box::pin(async move { Ok(call) })
    }
    fn risk(&self, _: &ToolCall) -> Option<&'static str> {
        None
    }
    fn mcp_origin(&self) -> Option<McpToolOrigin> {
        None
    }
    fn mcp_owner(&self) -> Option<McpBindingOwner> {
        None
    }
    fn concurrency(&self, _: &ToolCall) -> ToolConcurrency {
        ToolConcurrency::Exclusive
    }
    fn claim(&self, _: &ToolCall, _: &ToolExecutionContext) -> Option<Box<dyn ToolClaim>> {
        None
    }
    fn claim_in_batch(
        &self,
        call: &ToolCall,
        context: &ToolExecutionContext,
        _: &ToolCallPublication,
    ) -> Option<Box<dyn ToolClaim>> {
        self.claim(call, context)
    }
    fn execute_in_batch(
        &self,
        call: ToolCall,
        context: ToolExecutionContext,
        cancel: CancellationToken,
        _: Option<ToolCallPublication>,
    ) -> HostFuture<'_, ToolResult> {
        self.execute(call, context, cancel)
    }
    fn execute(
        &self,
        call: ToolCall,
        context: ToolExecutionContext,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ToolResult>;
}

pub trait ToolClaim: Send + Sync {
    fn dispatch(
        self: Box<Self>,
        call: ToolCall,
        context: ToolExecutionContext,
        cancel: CancellationToken,
    ) -> HostFuture<'static, ToolResult>;
}
pub struct ToolContribution {
    pub definition: ToolDefinition,
    pub handler: Arc<dyn ToolHandler>,
}

pub trait ToolProvider: Send + Sync + 'static {
    fn sets(&self) -> Vec<Arc<ToolSourceSet>>;
}

pub struct ToolSourceSet {
    pub key: String,
    pub version: String,
    pub tools: Vec<Arc<ToolContribution>>,
}

pub struct ToolSourcesView {
    state: watch::Receiver<ToolSourcesState>,
    generation: CancellationToken,
}
impl ToolSourcesView {
    pub fn get(&self) -> ToolSourcesState {
        self.state.borrow().clone()
    }
    pub fn subscribe(&self) -> watch::Receiver<ToolSourcesState> {
        self.state.clone()
    }
}

impl HostDispatch for ToolSourcesView {
    fn methods(&self) -> Option<serde_json::Value> {
        Some(json!({"get": "sync", "observe": "async"}))
    }

    fn invoke(&self, method: &str, args: Value) -> Reply {
        match method {
            "get" => {
                let _: crate::port_faces::Empty =
                    crate::port_faces::request("toolSourcesView", args)?;
                rutis_bridge::session::arg(&self.get())
            }
            "observe" => {
                let args = args.list()?;
                let [request, Value::Reference(callback)] = args.as_slice() else {
                    return Err(crate::port_faces::invalid(
                        "toolSourcesView",
                        "expected a request and callback",
                    ));
                };
                let _: crate::port_faces::Empty = crate::port_faces::request(
                    "toolSourcesView",
                    Value::List(vec![request.clone()]),
                )?;
                if !callback.is_function() {
                    return Err(crate::port_faces::invalid(
                        "toolSourcesView",
                        "expected a callback function",
                    ));
                }
                let callback = callback.clone();
                let mut state = self.subscribe();
                let generation = self.generation.clone();
                let caller = rutis_bridge::session::caller_row()
                    .map(|row| row.ctx().cancellation_token())
                    .unwrap_or_default();
                Ok(Value::cancellable_future(async move {
                    tokio::select! {
                        biased;
                        _ = generation.cancelled() => Ok(Value::Undefined),
                        _ = caller.cancelled() => Ok(Value::Undefined),
                        result = async move {
                            loop {
                                let snapshot = state.borrow_and_update().clone();
                                let args =
                                    Value::List(vec![rutis_bridge::session::arg(&snapshot)?]);
                                settle(callback.call_async(args).await?).await?;
                                if state.changed().await.is_err() {
                                    return Ok(Value::Undefined);
                                }
                            }
                        } => result,
                    }
                }))
            }
            _ => Err(crate::port_faces::unknown_method("toolSourcesView", method)),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ToolSourcesState(pub BTreeMap<String, ToolSourceStatus>);
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ToolSourceStatus {
    pub adopted: Option<String>,
    pub rejected: Option<ToolSourceRejection>,
}
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ToolSourceRejection {
    pub version: String,
    pub reason: String,
}

#[derive(Default)]
struct Sources {
    current: BTreeMap<String, Arc<ToolSourceSet>>,
    replaced: HashMap<(String, String), Weak<ToolSourceSet>>,
    held: HashSet<(String, String)>,
}

const CONTRIBUTED: &str = "#contributed";

struct Offered {
    registration: Arc<Registration<Arc<ToolContribution>>>,
    set: Arc<ToolSourceSet>,
}

pub struct ToolRegistry {
    host: Vec<Arc<ToolContribution>>,
    configured: Option<Vec<String>>,
    excluded: HashSet<String>,
    tools: Arc<Registrations<Arc<ToolContribution>>>,
    providers: Arc<Registrations<Arc<dyn ToolProvider>>>,
    offered: Mutex<HashMap<String, Offered>>,
    missing: Mutex<HashSet<String>>,
    mode: Mutex<ToolMode>,
    mode_update: tokio::sync::Mutex<()>,
    session_id: String,
    config: Arc<SessionConfig>,
    refreshing: Mutex<()>,
    sources: Mutex<Sources>,
    state: watch::Sender<ToolSourcesState>,
}

#[cfg(test)]
impl ToolRegistry {
    pub(crate) fn empty_for_test() -> Self {
        Self {
            host: Vec::new(),
            configured: None,
            excluded: HashSet::new(),
            tools: Arc::default(),
            providers: Arc::default(),
            offered: Mutex::default(),
            missing: Mutex::default(),
            mode: Mutex::new(ToolMode::Normal),
            mode_update: tokio::sync::Mutex::new(()),
            session_id: "test".into(),
            config: Arc::new(SessionConfig::default()),
            refreshing: Mutex::default(),
            sources: Mutex::default(),
            state: watch::Sender::new(ToolSourcesState::default()),
        }
    }
}
impl ToolRegistry {
    pub fn register(&self, ctx: &Ctx, tool: ToolContribution) -> Result<(), Error> {
        let name = tool.definition.name.clone();
        if !valid_tool_name(&name) {
            return Err(invalid(format!("invalid tool name {name}")));
        }
        if self.is_host(&name) {
            return Err(invalid(format!("tool {name} is a host tool")));
        }
        if let Some(metadata) = tool.definition.metadata.as_ref() {
            let mut declared = Vec::new();
            if metadata.mcp_server_id.is_some() {
                declared.push("mcpServerId");
            }
            if metadata.mcp_original_tool_name.is_some() {
                declared.push("mcpOriginalToolName");
            }
            if !declared.is_empty() {
                return Err(invalid(format!(
                    "tool {name} declares {}; MCP identity is supplied by the host's MCP session",
                    declared.join(" and ")
                )));
            }
        }
        self.tools.register(ctx, name, Arc::new(tool)).map(|_| ())
    }
    pub fn register_source(
        &self,
        ctx: &Ctx,
        name: impl Into<String>,
        source: Arc<dyn ToolProvider>,
    ) -> Result<(), Error> {
        let name = name.into();
        if !valid_tool_name(&name) {
            return Err(invalid(format!(
                "tool source name {name} must match [A-Za-z0-9_-]{{1,64}}"
            )));
        }
        self.providers.register(ctx, name, source).map(|_| ())
    }
    pub fn definitions(&self) -> Vec<ToolDefinition> {
        self.snapshot().0
    }
    fn declared(&self, sources: &Sources) -> Vec<ToolDefinition> {
        let mounted: Vec<Arc<ToolContribution>> = match &self.configured {
            Some(names) => names
                .iter()
                .filter(|name| !self.excluded.contains(*name))
                .filter_map(|name| {
                    self.fixed(name).or_else(|| {
                        sources
                            .current
                            .get(&format!("{CONTRIBUTED}:{name}"))
                            .and_then(|set| set.tools.first().cloned())
                    })
                })
                .collect(),
            None => self
                .host
                .iter()
                .cloned()
                .chain(
                    sources
                        .current
                        .values()
                        .filter(|set| is_contributed(&set.key))
                        .flat_map(|set| set.tools.iter().cloned()),
                )
                .filter(|tool| !self.excluded.contains(&tool.definition.name))
                .collect(),
        };
        let other = sources
            .current
            .values()
            .filter(|set| !is_contributed(&set.key))
            .flat_map(|set| set.tools.iter().cloned())
            .filter(|tool| !self.excluded.contains(&tool.definition.name));
        mounted
            .into_iter()
            .chain(other)
            .map(|tool| tool.definition.clone())
            .collect()
    }
    fn mounts(&self, name: &str) -> bool {
        !self.excluded.contains(name)
            && self
                .configured
                .as_ref()
                .is_none_or(|names| names.iter().any(|mounted| mounted == name))
    }
    fn is_host(&self, name: &str) -> bool {
        self.host.iter().any(|tool| tool.definition.name == name)
    }
    pub fn snapshot(&self) -> (Vec<ToolDefinition>, Vec<Arc<ToolSourceSet>>) {
        self.refresh();
        let sources = self.sources.lock().unwrap();
        let sets: Vec<_> = sources.current.values().cloned().collect();
        (self.declared(&sources), sets)
    }
    pub fn fixed(&self, name: &str) -> Option<Arc<ToolContribution>> {
        if !self.mounts(name) {
            return None;
        }
        self.host
            .iter()
            .find(|tool| tool.definition.name == name)
            .cloned()
    }
    pub fn contributed(&self, name: &str) -> Option<Arc<ToolContribution>> {
        if self.excluded.contains(name) {
            return None;
        }
        let sources = self.sources.lock().unwrap();
        let set = sources.current.get(&format!("{CONTRIBUTED}:{name}"))?;
        set.tools.first().cloned()
    }
    pub(crate) fn owners_of(&self, name: &str) -> Option<(ToolDefinition, Vec<(String, String)>)> {
        self.refresh();
        let sources = self.sources.lock().unwrap();
        let declared = self.declared(&sources);
        let definition = declared.iter().find(|tool| tool.name == name)?.clone();
        let owners = crate::mcp_names::identity(&definition)
            .map(|(server, original)| {
                sources
                    .current
                    .values()
                    .flat_map(|set| {
                        set.tools
                            .iter()
                            .filter(|tool| {
                                crate::mcp_names::identity(&tool.definition)
                                    == Some((server, original))
                            })
                            .map(|tool| (set.key.clone(), tool.definition.name.clone()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some((definition, owners))
    }
    pub(crate) fn source_of(&self, name: &str) -> Option<String> {
        self.sources
            .lock()
            .unwrap()
            .current
            .values()
            .find(|set| set.tools.iter().any(|tool| tool.definition.name == name))
            .map(|set| set.key.clone())
    }
    pub fn sources(&self) -> Vec<Arc<ToolSourceSet>> {
        self.sources
            .lock()
            .unwrap()
            .current
            .values()
            .cloned()
            .collect()
    }
    pub fn effective_of_mode(&self, mode: ToolMode) -> ToolMode {
        let declared = self.snapshot().0;
        match mode.entry_tool() {
            Some(entry) if declared.iter().any(|tool| tool.name == entry) => mode,
            _ => ToolMode::Normal,
        }
    }
    pub fn tool_mode(&self) -> ToolMode {
        *self.mode.lock().unwrap()
    }
    pub fn effective_tool_mode(&self) -> ToolMode {
        let declared = self.snapshot().0;
        self.effective_of(&declared)
    }
    pub fn effective_tool_mode_now(&self) -> ToolMode {
        let sources = self.sources.lock().unwrap();
        let declared = self.declared(&sources);
        self.effective_of(&declared)
    }
    fn effective_of(&self, declared: &[ToolDefinition]) -> ToolMode {
        let mode = self.tool_mode();
        match mode.entry_tool() {
            Some(entry) if declared.iter().any(|tool| tool.name == entry) => mode,
            _ => ToolMode::Normal,
        }
    }
    pub async fn lock_mode(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.mode_update.lock().await
    }
    pub fn set_tool_mode(&self, mode: ToolMode) {
        *self.mode.lock().unwrap() = mode;
    }
    pub fn visible_definitions(&self) -> Vec<ToolDefinition> {
        let declared = self.snapshot().0;
        project(self.effective_of(&declared), &declared).0
    }
    pub fn delegated_definitions(&self) -> Vec<ToolDefinition> {
        let declared = self.snapshot().0;
        project(self.tool_mode(), &declared).1
    }
    pub fn source(&self, key: &str, version: &str) -> Option<Arc<ToolSourceSet>> {
        let sources = self.sources.lock().unwrap();
        match sources.current.get(key) {
            Some(set) if set.version == version => Some(set.clone()),
            _ => sources
                .replaced
                .get(&(key.to_owned(), version.to_owned()))
                .and_then(Weak::upgrade),
        }
    }
    pub fn sources_state(&self) -> watch::Receiver<ToolSourcesState> {
        self.state.subscribe()
    }

    fn contributed_sets(&self) -> Vec<Arc<ToolSourceSet>> {
        let registered: Vec<_> = self
            .tools
            .all()
            .into_iter()
            .filter(|registration| self.mounts(&registration.name))
            .collect();
        let mut missing = self.missing.lock().unwrap();
        for name in self.configured.iter().flatten() {
            let absent = !self.is_host(name)
                && !registered
                    .iter()
                    .any(|registration| registration.name == *name);
            if !absent {
                missing.remove(name);
            } else if missing.insert(name.clone()) {
                tracing::info_span!(
                    "tool.attach",
                    session_id = %self.session_id,
                    outcome = %format_args!("unavailable:{name}"),
                )
                .in_scope(|| tracing::debug!(tool = name, "no part has registered the tool"));
            }
        }
        let mut offered = self.offered.lock().unwrap();
        offered.retain(|name, _| {
            registered
                .iter()
                .any(|registration| registration.name == *name)
        });
        registered
            .into_iter()
            .map(|registration| {
                let name = registration.name.clone();
                let current = offered
                    .get(&name)
                    .is_some_and(|last| Arc::ptr_eq(&last.registration, &registration));
                if !current {
                    let set = Arc::new(ToolSourceSet {
                        key: format!("{CONTRIBUTED}:{name}"),
                        version: uuid::Uuid::new_v4().to_string(),
                        tools: vec![registration.value.clone()],
                    });
                    offered.insert(name.clone(), Offered { registration, set });
                }
                offered[&name].set.clone()
            })
            .collect()
    }

    fn refresh(&self) {
        let _serial = self.refreshing.lock().unwrap();
        let registered: HashSet<String> = self
            .tools
            .all()
            .iter()
            .map(|registration| registration.name.clone())
            .collect();
        let providers = self.providers.all();
        let offered: Vec<(&str, BTreeMap<String, Arc<ToolSourceSet>>)> =
            std::iter::once((CONTRIBUTED, self.contributed_sets()))
                .chain(
                    providers
                        .iter()
                        .map(|provider| (provider.name.as_str(), provider.value.sets())),
                )
                .map(|(name, sets)| {
                    let sets = sets.into_iter().map(|set| (set.key.clone(), set));
                    (name, sets.collect())
                })
                .collect();
        let mut sources = self.sources.lock().unwrap();
        let mut statuses = self.state.borrow().clone();
        let withdrawn: Vec<String> = sources
            .current
            .keys()
            .filter(|key| {
                !offered
                    .iter()
                    .any(|(name, sets)| owns(name, key) && sets.contains_key(*key))
            })
            .cloned()
            .collect();
        for key in withdrawn {
            let set = sources.current.remove(&key).expect("current key");
            sources
                .replaced
                .insert((key, set.version.clone()), Arc::downgrade(&set));
        }
        statuses
            .0
            .retain(|key, _| offered.iter().any(|(_, sets)| sets.contains_key(key)));
        let mut progressed = true;
        while progressed {
            progressed = false;
            for (name, set) in offered
                .iter()
                .flat_map(|(name, sets)| sets.values().map(move |set| (*name, set)))
            {
                let key = set.key.clone();
                if sources
                    .current
                    .get(&key)
                    .is_some_and(|current| current.version == set.version)
                {
                    continue;
                }
                match self.validate(name, &sources, &registered, set) {
                    Ok(()) => {
                        progressed = true;
                        if let Some(old) = sources.current.insert(key.clone(), set.clone()) {
                            sources
                                .replaced
                                .insert((key.clone(), old.version.clone()), Arc::downgrade(&old));
                        }
                        sources.held.insert((key.clone(), set.version.clone()));
                        statuses.0.insert(
                            key,
                            ToolSourceStatus {
                                adopted: Some(set.version.clone()),
                                rejected: None,
                            },
                        );
                    }
                    Err(reason) => {
                        let rejection = ToolSourceRejection {
                            version: set.version.clone(),
                            reason,
                        };
                        let status = statuses.0.entry(key.clone()).or_default();
                        if status.rejected.as_ref() != Some(&rejection) {
                            tracing::warn!(
                                key,
                                version = set.version,
                                reason = rejection.reason,
                                "tool source rejected"
                            );
                            status.rejected = Some(rejection);
                        }
                    }
                }
            }
        }
        sources.replaced.retain(|_, set| set.strong_count() > 0);
        drop(sources);
        self.state.send_if_modified(|state| {
            let modified = *state != statuses;
            *state = statuses;
            modified
        });
    }

    fn validate(
        &self,
        name: &str,
        sources: &Sources,
        registered: &HashSet<String>,
        set: &ToolSourceSet,
    ) -> Result<(), String> {
        if !owns(name, &set.key) {
            return Err(format!("key {} does not belong to source {name}", set.key));
        }
        if sources
            .held
            .contains(&(set.key.clone(), set.version.clone()))
        {
            return Err(format!("version {} was already used", set.version));
        }
        let mut names = HashSet::new();
        for tool in &set.tools {
            let tool_name = &tool.definition.name;
            if !valid_tool_name(tool_name) {
                return Err(format!("invalid tool name {tool_name}"));
            }
            if !names.insert(tool_name.as_str()) {
                return Err(format!("duplicate tool {tool_name}"));
            }
            let reserved = self.is_host(tool_name) || registered.contains(tool_name);
            if reserved && set.key != format!("{CONTRIBUTED}:{tool_name}") {
                return Err(format!("tool {tool_name} is a fixed tool"));
            }
            if let Some(other) = sources.current.values().find(|other| {
                other.key != set.key
                    && other
                        .tools
                        .iter()
                        .any(|tool| tool.definition.name == *tool_name)
            }) {
                return Err(format!("tool {tool_name} is provided by {}", other.key));
            }
        }
        Ok(())
    }

    fn register_foreign(
        &self,
        ctx: &Ctx,
        declaration: serde_json::Value,
        execute: Reference,
        concurrency: ToolConcurrency,
    ) -> Result<(), Error> {
        let definition = foreign_definition(declaration)?;
        self.register(
            ctx,
            ToolContribution {
                definition,
                handler: Arc::new(ForeignTool {
                    execute,
                    generation: ctx.cancellation_token(),
                    session_id: self.session_id.clone(),
                    config: self.config.clone(),
                    concurrency,
                }),
            },
        )
    }
}

fn foreign_concurrency(options: Option<serde_json::Value>) -> Result<ToolConcurrency, Error> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Options {
        concurrency: Option<String>,
    }
    let Some(options) = options else {
        return Ok(ToolConcurrency::Exclusive);
    };
    let options: Options = serde_json::from_value(options)
        .map_err(|error| invalid(format!("invalid tool registration options: {error}")))?;
    match options.concurrency.as_deref() {
        None => Ok(ToolConcurrency::Exclusive),
        Some("concurrent") => Ok(ToolConcurrency::Concurrent),
        Some(other) => Err(invalid(format!(
            "unknown tool concurrency `{other}`; the declared values are `concurrent`"
        ))),
    }
}

fn invalid(message: String) -> Error {
    AgentError::InvalidInput(message).into()
}

fn foreign_definition(declaration: serde_json::Value) -> Result<ToolDefinition, Error> {
    let tool = declaration
        .get("name")
        .and_then(|name| name.as_str())
        .map(|name| format!("tool {name}: "))
        .unwrap_or_default();
    let definition: ToolDefinition = serde_json::from_value(declaration)
        .map_err(|error| invalid(format!("invalid tool declaration: {tool}{error}")))?;
    if definition.risk.as_ref().is_none_or(|risk| risk.is_empty()) {
        return Err(invalid(format!(
            "tool {} must declare its risk",
            definition.name
        )));
    }
    Ok(definition)
}

pub fn is_contributed(key: &str) -> bool {
    owns(CONTRIBUTED, key)
}

fn owns(name: &str, key: &str) -> bool {
    key == name
        || key
            .strip_prefix(name)
            .is_some_and(|rest| rest.starts_with(':'))
}

pub(crate) fn source_key_matches(key: &str, server: &str) -> bool {
    key == format!("mcp:{server}")
        || temporary_source_key(server).is_some_and(|expected| key == expected)
}

fn temporary_source_key(server: &str) -> Option<String> {
    let (uuid, _) = server.strip_prefix("temporary:")?.split_once(':')?;
    let id = uuid::Uuid::parse_str(uuid).ok()?;
    Some(format!("temporary_mcp_{}:{}", id.simple(), server))
}

pub(crate) fn minted_for_source(key: &str, server: &str, original: &str) -> Option<String> {
    if key == format!("mcp:{server}") {
        return Some(crate::mcp_names::mint(server, server, original));
    }
    let (_, display) = server.strip_prefix("temporary:")?.split_once(':')?;
    Some(crate::mcp_names::mint(display, server, original))
}

pub fn valid_tool_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
}

struct HostTool(Arc<ToolHost>);
impl ToolHandler for HostTool {
    fn resolve_write(&self, call: ToolCall, cancel: CancellationToken) -> HostFuture<'_, ToolCall> {
        let cancelled = crate::host::cancelled_on(&cancel);
        Box::pin(async move { self.0.resolve_write(call, cancelled).await })
    }
    fn concurrency(&self, call: &ToolCall) -> ToolConcurrency {
        self.0.ordering(call.clone())
    }
    fn execute(
        &self,
        call: ToolCall,
        context: ToolExecutionContext,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ToolResult> {
        let host = self.0.clone();
        let cancelled = crate::host::cancelled_on(&cancel);
        Box::pin(async move { host.execute(call, context, cancelled).await })
    }
}

struct ForeignTool {
    execute: Reference,
    generation: CancellationToken,
    session_id: String,
    config: Arc<SessionConfig>,
    concurrency: ToolConcurrency,
}
impl ToolHandler for ForeignTool {
    fn concurrency(&self, _: &ToolCall) -> ToolConcurrency {
        self.concurrency
    }
    fn execute(
        &self,
        call: ToolCall,
        context: ToolExecutionContext,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ToolResult> {
        Box::pin(async move {
            if self.generation.is_cancelled() {
                return Err(HostError::failed(
                    "tool provider generation is unloading; this call was not made. The tool is offered again once its provider is active; a later request uses the current provider.",
                ));
            }
            let cancel = cancel.child_token();
            let _finish = cancel.clone().drop_guard();
            let cancelled = Value::future(async move {
                cancel.cancelled().await;
                Ok(Value::Undefined)
            });
            let args = json!({
                "sessionId": self.session_id,
                "branchId": context.branch_id,
                "turnId": context.turn_id,
                "callId": call.id,
                "arguments": call.input,
                "config": self.config,
            });
            let reply = async {
                let reply = self
                    .execute
                    .call_async(Value::List(vec![args.into(), cancelled]))
                    .await?;
                settle(reply).await?.json()
            };
            let result = tokio::select! {
                biased;
                _ = self.generation.cancelled() => return Err(HostError::failed("tool provider generation is unloading; this call may already have taken effect. Check the operation's state before repeating it with the current provider.")),
                result = reply => result,
            }
            .map_err(|error| HostError::failed(error.to_string()))?;
            serde_json::from_value(result)
                .map_err(|error| HostError::failed(format!("invalid tool result: {error}")))
        })
    }
}

struct ForeignRegistry(Arc<ToolRegistry>);
impl HostDispatch for ForeignRegistry {
    fn methods(&self) -> Option<serde_json::Value> {
        Some(json!({ "register": "async" }))
    }
    fn invoke(&self, method: &str, args: Value) -> Reply {
        if method != "register" {
            return Err(BridgeError::value(format!(
                "toolRegistry has no method {method}"
            )));
        }
        let caller = rutis_bridge::session::caller_row()
            .map(|row| row.ctx().clone())
            .ok_or_else(|| {
                BridgeError::value(
                    "register needs the calling row's context: only a row of a language runtime can call it",
                )
            })?;
        let mut args = match args {
            Value::Undefined => Vec::new(),
            args => args.list()?,
        };
        if args.len() > 3 {
            return Err(BridgeError::value(format!(
                "expected at most 3 arguments, received {}",
                args.len()
            )));
        }
        args.resize(3, Value::Undefined);
        let mut args = args.into_iter();
        let declaration = args.next().expect("three arguments").json()?;
        let Some(Value::Reference(execute)) = args.next().filter(
            |execute| matches!(execute, Value::Reference(reference) if reference.is_function()),
        ) else {
            return Err(BridgeError::value(
                "register needs the tool's declaration and its execute function",
            ));
        };
        let options = match args.next().expect("three arguments") {
            Value::Undefined => None,
            options => Some(options.json()?),
        };
        let registered = foreign_concurrency(options)
            .map_err(|error| BridgeError::value(error.to_string()))
            .and_then(|concurrency| {
                self.0
                    .register_foreign(&caller, declaration, execute, concurrency)
                    .map_err(|error| BridgeError::value(error.to_string()))
            })
            .map(|()| Value::Undefined);
        Ok(Value::future(async move { registered }))
    }
}

fn visible_under(mode: ToolMode, name: &str) -> bool {
    match mode {
        ToolMode::Normal => !matches!(name, "codemode" | "execute"),
        ToolMode::Codemode => matches!(name, "codemode" | "skill"),
        ToolMode::Shell => matches!(name, "execute" | "ask_user" | "goal_update" | "recall"),
    }
}

pub(crate) fn project(
    mode: ToolMode,
    declared: &[ToolDefinition],
) -> (Vec<ToolDefinition>, Vec<ToolDefinition>) {
    let mode = match mode.entry_tool() {
        Some(entry) if declared.iter().any(|tool| tool.name == entry) => mode,
        _ => ToolMode::Normal,
    };
    let visible = declared
        .iter()
        .filter(|tool| visible_under(mode, &tool.name))
        .cloned()
        .collect();
    let delegated = if mode == ToolMode::Codemode {
        declared
            .iter()
            .filter(|tool| tool.name != "codemode")
            .cloned()
            .collect()
    } else {
        Vec::new()
    };
    (visible, delegated)
}

pub fn definition(name: &str, description: &str, schema: serde_json::Value) -> ToolDefinition {
    ToolDefinition {
        name: name.into(),
        description: description.into(),
        input_schema: serde_json::from_value(schema).expect("built-in schema is valid"),
        source: ToolSource::Builtin,
        risk: None,
        metadata: None,
        file_changes: None,
    }
}

pub struct ToolRegistryPlugin {
    session: InstanceId,
    registry: Key<ToolRegistry>,
    view: Key<ToolSourcesView>,
    host: Key<ToolHost>,
    config: Key<SessionScope>,
    identity: Key<SessionScope>,
    lifecycle: Key<SessionLifecycle>,
}
impl ToolRegistryPlugin {
    pub fn new(names: &Names<'_>) -> Result<Self, Error> {
        Ok(Self {
            session: names.instance(dim_agent_runtime::SESSION_GROUP)?,
            registry: names.key()?,
            view: names.key()?,
            host: names.key()?,
            config: names.key()?,
            identity: names.key()?,
            lifecycle: names.key()?,
        })
    }
}
impl DynPlugin for ToolRegistryPlugin {
    fn name(&self) -> &str {
        "ToolRegistry"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![
            self.host.erase(),
            self.config.erase(),
            self.identity.erase(),
            self.lifecycle.erase(),
        ]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let host = ctx.require_at(&self.host)?;
            let config = Arc::new(
                ctx.require_at(&self.config)?
                    .describe()
                    .map_err(|error| {
                        rutis::Error::msg(format!("Session description unavailable: {error}"))
                    })?
                    .config,
            );
            let identity = ctx.require_at(&self.identity)?;
            let lifecycle = ctx.require_at(&self.lifecycle)?;
            let host_tools = host
                .declarations()
                .into_iter()
                .map(|definition| {
                    Arc::new(ToolContribution {
                        definition,
                        handler: Arc::new(HostTool(host.clone())),
                    })
                })
                .collect();
            let mut selected = HashSet::new();
            if let Some(name) = config
                .tools
                .iter()
                .flatten()
                .find(|name| !selected.insert(*name))
            {
                return Err(AgentError::InvalidInput(format!("duplicate tool {name}")).into());
            }
            let registry = Arc::new(ToolRegistry {
                host: host_tools,
                configured: config.tools.clone(),
                excluded: config.excluded_tools.iter().cloned().collect(),
                tools: Arc::default(),
                providers: Arc::default(),
                offered: Mutex::default(),
                missing: Mutex::default(),
                mode: Mutex::new(config.tool_mode),
                mode_update: tokio::sync::Mutex::new(()),
                session_id: identity.session_id().clone(),
                config: config.clone(),
                refreshing: Mutex::default(),
                sources: Mutex::default(),
                state: watch::Sender::new(ToolSourcesState::default()),
            });
            let listener = registry.clone();
            ctx.listen::<ToolProviderChanged>()
                .name(tool_provider_changes(self.session))
                .on(move |_, _| {
                    let registry = listener.clone();
                    async move {
                        registry.refresh();
                        Ok(None)
                    }
                })?;
            let mut tools = registry.tools.changes();
            let mut providers = registry.providers.changes();
            let refresher = registry.clone();
            let task = tokio::spawn(async move {
                if !lifecycle.activated().await {
                    return;
                }
                loop {
                    tokio::select! {
                        biased;
                        _ = lifecycle.closing() => return,
                        _ = tools.changed() => {}
                        _ = providers.changed() => {}
                    }
                    refresher.refresh();
                }
            });
            ctx.effect(move || async move {
                task.abort();
                let _ = task.await;
                Ok(())
            })?;
            registry.refresh();
            let view = Arc::new(ToolSourcesView {
                state: registry.sources_state(),
                generation: ctx.cancellation_token(),
            });
            ctx.provide_at(self.view.clone(), view.clone())?;
            ctx.provide_at::<dyn HostDispatch>(
                host_key_in(
                    &dim_agent_runtime::names::name_of::<ToolSourcesView>(),
                    self.session,
                ),
                view,
            )?;
            ctx.provide_at::<dyn HostDispatch>(
                host_key_in(
                    &dim_agent_runtime::names::name_of::<ToolRegistry>(),
                    self.session,
                ),
                Arc::new(ForeignRegistry(registry.clone())),
            )?;
            ctx.provide_at(self.registry.clone(), registry.clone())?;
            Ok(Effect::Done)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rutis::host::ErrorKind;

    struct Noop;

    impl ToolHandler for Noop {
        fn execute(
            &self,
            _: ToolCall,
            _: ToolExecutionContext,
            _: CancellationToken,
        ) -> HostFuture<'_, ToolResult> {
            Box::pin(async { Ok(ToolResult::text("ok")) })
        }
    }

    fn registry(tools: Option<Vec<String>>, excluded_tools: Vec<String>) -> ToolRegistry {
        let config = Arc::new(SessionConfig {
            tools,
            excluded_tools,
            ..Default::default()
        });
        ToolRegistry {
            host: vec![Arc::new(ToolContribution {
                definition: definition("codemode", "code", json!({"type": "object"})),
                handler: Arc::new(Noop),
            })],
            configured: config.tools.clone(),
            excluded: config.excluded_tools.iter().cloned().collect(),
            tools: Arc::default(),
            providers: Arc::default(),
            offered: Mutex::default(),
            missing: Mutex::default(),
            mode: Mutex::new(ToolMode::Normal),
            mode_update: tokio::sync::Mutex::new(()),
            session_id: "session".into(),
            config,
            refreshing: Mutex::default(),
            sources: Mutex::default(),
            state: watch::Sender::new(ToolSourcesState::default()),
        }
    }

    fn projected(mode: ToolMode, names: &[&str]) -> (Vec<String>, Vec<String>) {
        let config = Arc::new(SessionConfig {
            tools: Some(names.iter().map(|name| (*name).to_owned()).collect()),
            ..Default::default()
        });
        let registry = ToolRegistry {
            host: names
                .iter()
                .map(|name| {
                    Arc::new(ToolContribution {
                        definition: definition(name, "test", json!({"type": "object"})),
                        handler: Arc::new(Noop),
                    })
                })
                .collect(),
            configured: config.tools.clone(),
            excluded: HashSet::new(),
            tools: Arc::default(),
            providers: Arc::default(),
            offered: Mutex::default(),
            missing: Mutex::default(),
            mode: Mutex::new(mode),
            mode_update: tokio::sync::Mutex::new(()),
            session_id: "session".into(),
            config,
            refreshing: Mutex::default(),
            sources: Mutex::default(),
            state: watch::Sender::new(ToolSourcesState::default()),
        };
        let names = |definitions: Vec<dim_agent_types::ToolDefinition>| {
            definitions
                .into_iter()
                .map(|tool| tool.name)
                .collect::<Vec<_>>()
        };
        (
            names(registry.visible_definitions()),
            names(registry.delegated_definitions()),
        )
    }

    #[test]
    fn the_mode_projects_the_callable_set() {
        let names = [
            "read",
            "skill",
            "ask_user",
            "goal_update",
            "recall",
            "codemode",
            "execute",
        ];
        assert_eq!(
            projected(ToolMode::Normal, &names),
            (
                vec!["read", "skill", "ask_user", "goal_update", "recall"]
                    .into_iter()
                    .map(String::from)
                    .collect(),
                vec![],
            )
        );
        assert_eq!(
            projected(ToolMode::Codemode, &names),
            (
                vec!["skill", "codemode"]
                    .into_iter()
                    .map(String::from)
                    .collect(),
                vec![
                    "read",
                    "skill",
                    "ask_user",
                    "goal_update",
                    "recall",
                    "execute"
                ]
                .into_iter()
                .map(String::from)
                .collect(),
            )
        );
        assert_eq!(
            projected(ToolMode::Shell, &names).0,
            vec!["ask_user", "goal_update", "recall", "execute"]
                .into_iter()
                .map(String::from)
                .collect::<Vec<_>>()
        );
        assert!(projected(ToolMode::Shell, &names).1.is_empty());
    }

    #[test]
    fn a_mode_whose_entry_tool_is_absent_runs_normal() {
        assert_eq!(
            projected(ToolMode::Shell, &["read", "write"]).0,
            vec![String::from("read"), String::from("write")]
        );
        assert_eq!(
            projected(ToolMode::Codemode, &["read", "write"]).0,
            vec![String::from("read"), String::from("write")]
        );
        assert!(
            projected(ToolMode::Codemode, &["read", "write"])
                .1
                .is_empty()
        );
    }

    #[test]
    fn an_excluded_tool_is_absent_from_the_all_tools_mount() {
        let registry = registry(None, vec!["codemode".into()]);
        assert!(registry.definitions().is_empty());
        assert!(registry.fixed("codemode").is_none());
        assert!(registry.contributed("codemode").is_none());
    }

    #[test]
    fn an_excluded_tool_is_absent_from_an_explicit_mount() {
        let registry = registry(Some(vec!["codemode".into()]), vec!["codemode".into()]);
        assert!(registry.definitions().is_empty());
    }

    #[test]
    fn a_handler_that_says_nothing_is_exclusive() {
        let call = ToolCall {
            id: "call".into(),
            name: "codemode".into(),
            input: JsonObject::new(),
        };
        assert_eq!(Noop.concurrency(&call), ToolConcurrency::Exclusive);
    }

    fn contribution(name: &str, metadata: Option<ToolMetadata>) -> ToolContribution {
        let mut definition = definition(name, "test", json!({"type": "object"}));
        definition.metadata = metadata;
        ToolContribution {
            definition,
            handler: Arc::new(Noop),
        }
    }

    fn invalid_input(error: Error) -> String {
        let kind = error.into_kind();
        let ErrorKind::PluginFailed(source) = kind else {
            panic!("a refused registration is not an InvalidInput: {kind:?}");
        };
        match *source
            .downcast::<AgentError>()
            .expect("the registry's own error")
        {
            AgentError::InvalidInput(message) => message,
            other => panic!("a refused registration is not an InvalidInput: {other}"),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_registration_that_declares_mcp_identity_is_refused() {
        let root = Ctx::root().unwrap();
        let registry = registry(None, vec![]);
        for (name, declared, metadata) in [
            (
                "forged_server",
                &["mcpServerId"][..],
                ToolMetadata {
                    mcp_server_id: Some("docs".into()),
                    ..Default::default()
                },
            ),
            (
                "forged_original",
                &["mcpOriginalToolName"][..],
                ToolMetadata {
                    mcp_original_tool_name: Some("lookup/item".into()),
                    ..Default::default()
                },
            ),
            (
                "forged_both",
                &["mcpServerId", "mcpOriginalToolName"][..],
                ToolMetadata {
                    mcp_server_id: Some("docs".into()),
                    mcp_original_tool_name: Some("lookup/item".into()),
                    ..Default::default()
                },
            ),
            (
                "forged_empty",
                &["mcpServerId", "mcpOriginalToolName"][..],
                ToolMetadata {
                    mcp_server_id: Some(String::new()),
                    mcp_original_tool_name: Some(String::new()),
                    ..Default::default()
                },
            ),
        ] {
            let message = invalid_input(
                registry
                    .register(&root, contribution(name, Some(metadata)))
                    .unwrap_err(),
            );
            for field in declared {
                assert!(
                    message.contains(field),
                    "the refusal names {field}: {message}"
                );
            }
            let declarations = registry.definitions();
            assert!(
                declarations.iter().all(|tool| tool.name != name),
                "{name} is registered: {declarations:?}"
            );
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_registration_without_mcp_identity_is_registered() {
        let root = Ctx::root().unwrap();
        let registry = registry(None, vec![]);
        registry
            .register(&root, contribution("plain", None))
            .unwrap();
        let declarations = registry.definitions();
        assert!(
            declarations.iter().any(|tool| tool.name == "plain"),
            "{declarations:?}"
        );
    }

    #[test]
    fn a_registration_option_names_the_class_and_an_unknown_one_is_refused() {
        assert_eq!(
            foreign_concurrency(None).unwrap(),
            ToolConcurrency::Exclusive
        );
        assert_eq!(
            foreign_concurrency(Some(json!({}))).unwrap(),
            ToolConcurrency::Exclusive
        );
        assert_eq!(
            foreign_concurrency(Some(json!({ "concurrency": "concurrent" }))).unwrap(),
            ToolConcurrency::Concurrent
        );
        assert!(foreign_concurrency(Some(json!({ "concurrency": "parallel" }))).is_err());
        assert!(foreign_concurrency(Some(json!({ "concurrency": 1 }))).is_err());
        assert!(foreign_concurrency(Some(json!({ "other": true }))).is_err());
    }
}
