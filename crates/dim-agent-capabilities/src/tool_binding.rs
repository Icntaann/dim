//! ToolBinding: a branch's adopted tool set and each request's tools, see
//! `docs/architecture/rust-agent/plugins/ToolExecution.md#toolbinding` and
//! `tool-contributions.md` §7.
//!
//! The branch adopts the registry's current tool set as the tool part of its
//! configuration, pins the source sets its prefix may still declare, and
//! fixes each request's handlers when Loop binds it, so a call always runs
//! the implementation of the version its request declared.
use crate::{
    context_preparation::ToolSetAdoption,
    host::{ModelSettings, ToolExecutionContext},
    prompt::{Prompt, ToolAdoptOutcome},
    tool_registry::{
        ToolCallPublication, ToolClaim, ToolContribution, ToolRegistry, ToolSourceSet, project,
    },
};
use dim_agent_runtime::{
    AgentError, BRANCH_GROUP, BranchLifecycle, BranchOpening, Dispatcher, Names, QueryFilter,
    QueryOperand, QueryOutput, QueryPage, QueryPick, QuerySelect, QuerySpec, QueryValue, Timeline,
    TimelineQuery, TimelineQueryScope,
};
use dim_agent_types::*;
use futures_util::FutureExt;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use rutis::{Ctx, Error};
use std::{
    collections::{HashMap, HashSet},
    panic::AssertUnwindSafe,
    sync::{Arc, Mutex},
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

struct Snapshot {
    tools: HashMap<String, Arc<ToolContribution>>,
    /// The request's declarations: top-level calls may name only these.
    visible: HashSet<String>,
    /// The names a Code Mode child may call; empty outside `codemode`.
    delegated: HashSet<String>,
    /// Keeps the versions this request declared alive until it is released.
    _sets: Vec<Arc<ToolSourceSet>>,
    /// The former spelling each bound tool answered to when the request was
    /// bound: a later registration change cannot flip an in-flight call.
    legacy: HashMap<String, crate::mcp_names::LegacyAlias>,
    /// What the request's handlers claimed before their batch was published,
    /// by call id, released with this snapshot.
    claims: HashMap<String, Box<dyn ToolClaim>>,
}

#[derive(Default)]
struct State {
    /// Sets this branch adopted at a local sequence (0: before this
    /// generation) that a later request prefix may still declare.
    pins: Vec<(u64, Vec<Arc<ToolSourceSet>>)>,
    /// The tool part this branch adopted last.
    adopted: Option<ToolSetAdoption>,
    /// Whether the adopted configuration carries a tool part. Without one,
    /// each request declares the registry's current host and contributed
    /// tools (`bind_current`), so only another source's tools need adoption.
    declares_tools: bool,
    snapshots: HashMap<String, Snapshot>,
}

/// Why a call may not use the request's binding.
#[derive(Debug)]
pub enum AdmitError {
    /// The request has no active binding.
    Unbound(String),
    /// The name is outside the request's visible or delegated set.
    Unoffered(String),
}

pub struct ToolBinding {
    registry: Arc<ToolRegistry>,
    /// The first holder of each MCP identity in this branch's persisted
    /// configurations. Rebuilt from the branch's own chain, never written by
    /// a live registry observation.
    origins: Arc<crate::mcp_names::LegacyOrigins>,
    state: Mutex<State>,
    changed: tokio::sync::Notify,
}

/// Shortest suggestable tail segment; below this the match is noise.
const MIN_SUGGESTION_SEGMENT: usize = 3;
/// Cap on names listed for an ambiguous miss, so the error stays readable.
const MAX_SUGGESTIONS: usize = 3;

/// `Unknown tool: <name>`, plus the closest names of the set the call may use,
/// matched on the trailing `_`-delimited segments of the missed name — the
/// part a model reproduces most reliably when it mis-transcribes a long name —
/// and, as a final pass, on everything before the missed name's last segment:
/// a miss that copies the readable part and garbles only the suffix matches
/// the name it started from. Purely advisory: it shapes the error text and
/// never selects a tool.
fn unknown_tool(name: &str, candidates: &HashSet<String>) -> String {
    let mut segments: Vec<&str> = Vec::new();
    for boundary in ["__", "_"] {
        let Some(index) = name.rfind(boundary) else {
            continue;
        };
        let segment = &name[index + boundary.len()..];
        if segment.len() >= MIN_SUGGESTION_SEGMENT && !segments.contains(&segment) {
            segments.push(segment);
        }
    }
    segments.sort_by_key(|segment| std::cmp::Reverse(segment.len()));
    let mut matches: Vec<&str> = Vec::new();
    for segment in segments {
        let mut hits: Vec<&str> = candidates
            .iter()
            .map(String::as_str)
            .filter(|candidate| {
                *candidate != name
                    && !matches.contains(candidate)
                    && (*candidate == segment || candidate.ends_with(&format!("_{segment}")))
            })
            .collect();
        hits.sort_unstable();
        matches.extend(hits);
    }
    if let Some((prefix, _)) = name.rsplit_once('_') {
        let mut hits: Vec<&str> = candidates
            .iter()
            .map(String::as_str)
            .filter(|candidate| {
                *candidate != name
                    && !matches.contains(candidate)
                    && candidate
                        .rsplit_once('_')
                        .is_some_and(|(head, _)| !head.is_empty() && head == prefix)
            })
            .collect();
        hits.sort_unstable();
        matches.extend(hits);
    }
    match matches.len() {
        0 => format!("Unknown tool: {name}"),
        1 => format!("Unknown tool: {name}. Did you mean {}?", matches[0]),
        _ => format!(
            "Unknown tool: {name}. Closest available: {}",
            matches[..matches.len().min(MAX_SUGGESTIONS)].join(", ")
        ),
    }
}

/// The registry's tool part and the sets it was built from.
fn current(registry: &ToolRegistry) -> (ToolSetAdoption, Vec<Arc<ToolSourceSet>>) {
    let (tools, sets) = registry.snapshot();
    let adoption = ToolSetAdoption {
        tools,
        tool_sources: sets
            .iter()
            .map(|set| ToolSourceVersion {
                key: set.key.clone(),
                version: set.version.clone(),
            })
            .collect(),
    };
    (adoption, sets)
}

impl ToolBinding {
    /// The mode in force for a step with no open turn.
    pub fn effective_mode(&self) -> ToolMode {
        self.registry.effective_tool_mode_now()
    }

    /// Fixes the handlers of `request_id` to the tools its prefix (through
    /// `through`) adopted, then releases the pins no later prefix declares.
    pub fn bind(
        &self,
        request_id: &str,
        through: u64,
        tools: &[ToolDefinition],
        tool_sources: &[ToolSourceVersion],
        mode: ToolMode,
    ) -> Result<Vec<ToolDefinition>, String> {
        let sets = tool_sources
            .iter()
            .map(|source| {
                self.registry
                    .source(&source.key, &source.version)
                    .ok_or_else(|| {
                        format!(
                            "tool source {}@{} is unavailable",
                            source.key, source.version
                        )
                    })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mode = match mode.entry_tool() {
            Some(entry) if tools.iter().any(|tool| tool.name == entry) => mode,
            _ => ToolMode::Normal,
        };
        let (visible, delegated) = project(mode, tools);
        self.bind_snapshot(request_id, &visible, &delegated, sets)?;
        let mut state = self.state.lock().unwrap();
        if let Some(newest) = state
            .pins
            .iter()
            .map(|(sequence, _)| *sequence)
            .filter(|sequence| *sequence <= through)
            .max()
        {
            state.pins.retain(|(sequence, _)| *sequence >= newest);
        }
        Ok(visible)
    }

    /// Binds a request whose configuration declares no tool part: declares
    /// the registry's current tools, or checks `declared` against them.
    /// Returns the declaration.
    pub fn bind_current(
        &self,
        request_id: &str,
        mode: ToolMode,
        declared: Option<&[ToolDefinition]>,
    ) -> Result<Vec<ToolDefinition>, String> {
        let (definitions, sets) = self.registry.snapshot();
        let tools = declared.unwrap_or(&definitions);
        let (visible, delegated) = project(self.registry.effective_of_mode(mode), tools);
        self.bind_snapshot(request_id, &visible, &delegated, sets)?;
        Ok(visible)
    }

    pub(crate) fn prepare(
        &self,
        request_id: &str,
        mode: ToolMode,
        prepare: impl FnOnce(&[ToolDefinition]) -> dim_agent_runtime::Result<ModelSettings>,
    ) -> dim_agent_runtime::Result<ModelSettings> {
        let (definitions, sets) = self.registry.snapshot();
        let (available, delegated) = project(mode, &definitions);
        let settings = prepare(&available)?;
        let visible = settings.tools.as_deref().unwrap_or_default();
        self.bind_snapshot(request_id, visible, &delegated, sets)
            .map_err(AgentError::InvalidInput)?;
        Ok(settings)
    }

    fn bind_snapshot(
        &self,
        request_id: &str,
        visible: &[ToolDefinition],
        delegated: &[ToolDefinition],
        sets: Vec<Arc<ToolSourceSet>>,
    ) -> Result<(), String> {
        let mut bound = HashMap::new();
        for tool in visible.iter().chain(delegated.iter()) {
            let handler = self
                .registry
                .fixed(&tool.name)
                .filter(|candidate| candidate.definition == *tool)
                .or_else(|| {
                    sets.iter()
                        .flat_map(|set| set.tools.iter())
                        .find(|candidate| candidate.definition == *tool)
                        .cloned()
                })
                .ok_or_else(|| format!("tool {} has no handler", tool.name))?;
            bound.insert(tool.name.clone(), handler);
        }
        let mut legacy = HashMap::new();
        for tool in visible.iter().chain(delegated.iter()) {
            let alias = match crate::mcp_names::identity(tool) {
                Some((server, original)) => {
                    let owners: Vec<(Option<&str>, &str)> = sets
                        .iter()
                        .flat_map(|set| {
                            set.tools.iter().filter_map(|candidate| {
                                (crate::mcp_names::identity(&candidate.definition)
                                    == Some((server, original)))
                                .then_some((
                                    Some(set.key.as_str()),
                                    candidate.definition.name.as_str(),
                                ))
                            })
                        })
                        .collect();
                    let origin = self.origins.get(server, original);
                    crate::mcp_names::legacy_alias(tool, owners, origin.as_ref())
                }
                None => crate::mcp_names::LegacyAlias::None,
            };
            legacy.insert(tool.name.clone(), alias);
        }
        let mut state = self.state.lock().unwrap();
        register(
            &mut state, request_id, bound, sets, legacy, visible, delegated,
        )
    }

    /// The tool a call of `request_id` runs: its definition (for admission)
    /// and its handler, from the request's snapshot only.
    pub fn handler(&self, request_id: &str, name: &str) -> Result<Arc<ToolContribution>, String> {
        let state = self.state.lock().unwrap();
        let snapshot = state
            .snapshots
            .get(request_id)
            .ok_or_else(|| format!("request {request_id} has no active tool binding"))?;
        snapshot.tools.get(name).cloned().ok_or_else(|| {
            let candidates: HashSet<String> = snapshot
                .visible
                .union(&snapshot.delegated)
                .cloned()
                .collect();
            unknown_tool(name, &candidates)
        })
    }

    /// Every visible declaration the request pinned, sorted by name, from the
    /// request's snapshot only.
    pub fn definitions(&self, request_id: &str) -> Result<Vec<ToolDefinition>, String> {
        self.definitions_where(request_id, |snapshot, name| snapshot.visible.contains(name))
    }

    /// Every delegated declaration the request pinned, sorted by name.
    pub fn delegated_definitions(&self, request_id: &str) -> Result<Vec<ToolDefinition>, String> {
        self.definitions_where(request_id, |snapshot, name| {
            snapshot.delegated.contains(name)
        })
    }

    /// Every declaration the request pinned, visible and delegated, sorted by
    /// name: the set its Hooks read to decide an MCP identity's ownership.
    pub(crate) fn bound_definitions(
        &self,
        request_id: &str,
    ) -> Result<Vec<ToolDefinition>, String> {
        self.definitions_where(request_id, |_, _| true)
    }

    /// The former spelling `name` answered to when this request was bound:
    /// fixed at binding, so admission, a pending approval, a `before` hook
    /// that narrowed the visible set and a retry all read one judgment.
    pub(crate) fn legacy_alias(
        &self,
        request_id: &str,
        name: &str,
    ) -> crate::mcp_names::LegacyAlias {
        let state = self.state.lock().unwrap();
        state
            .snapshots
            .get(request_id)
            .and_then(|snapshot| snapshot.legacy.get(name))
            .cloned()
            .unwrap_or(crate::mcp_names::LegacyAlias::None)
    }

    /// The former spelling `name` answers to now: the current declarations
    /// and this branch's own records decide, so the permission face's unpinned
    /// path reads the same ownership a bound request derives.
    pub(crate) fn current_alias(&self, name: &str) -> crate::mcp_names::LegacyAlias {
        let Some((definition, owners)) = self.registry.owners_of(name) else {
            return crate::mcp_names::LegacyAlias::None;
        };
        let Some((server, original)) = crate::mcp_names::identity(&definition) else {
            return crate::mcp_names::LegacyAlias::None;
        };
        let origin = self.origins.get(server, original);
        let owners: Vec<(Option<&str>, &str)> = owners
            .iter()
            .map(|(key, name)| (Some(key.as_str()), name.as_str()))
            .collect();
        crate::mcp_names::legacy_alias(&definition, owners, origin.as_ref())
    }

    /// Whether this branch's record says the declaration `name` of this
    /// identity is the original holder, checking the source key when the set
    /// is still current.
    pub(crate) fn origin_selects(&self, server: &str, original: &str, name: &str) -> bool {
        let Some(origin) = self.origins.get(server, original) else {
            return false;
        };
        origin.owns(self.registry.source_of(name).as_deref(), name)
    }

    fn definitions_where(
        &self,
        request_id: &str,
        include: impl Fn(&Snapshot, &str) -> bool,
    ) -> Result<Vec<ToolDefinition>, String> {
        let state = self.state.lock().unwrap();
        let snapshot = state
            .snapshots
            .get(request_id)
            .ok_or_else(|| format!("request {request_id} has no active tool binding"))?;
        let mut definitions = snapshot
            .tools
            .values()
            .filter(|tool| include(snapshot, &tool.definition.name))
            .map(|tool| tool.definition.clone())
            .collect::<Vec<_>>();
        definitions.sort_by(|left, right| left.name.cmp(&right.name));
        Ok(definitions)
    }

    /// Whether a call may name `name`: a top-level call only inside the
    /// request's visible set, a Code Mode child only inside its delegated set.
    pub fn admit(&self, request_id: &str, name: &str, child: bool) -> Result<(), AdmitError> {
        let state = self.state.lock().unwrap();
        let snapshot = state.snapshots.get(request_id).ok_or_else(|| {
            AdmitError::Unbound(format!("request {request_id} has no active tool binding"))
        })?;
        let allowed = if child {
            &snapshot.delegated
        } else {
            &snapshot.visible
        };
        if allowed.contains(name) {
            Ok(())
        } else {
            Err(AdmitError::Unoffered(unknown_tool(name, allowed)))
        }
    }

    /// Narrows a bound request's visible set to the tool list its
    /// `model/call` actually committed: before-commit hooks may narrow or
    /// replace the declaration after the snapshot was taken, and only what
    /// the model was finally offered may execute at the top level. Names the
    /// final list added cannot enter the snapshot — nothing in it could serve
    /// them. The delegated set is untouched: it is not part of the top-level
    /// declaration a hook edits.
    pub fn constrain(&self, request_id: &str, tools: Option<&[ToolDefinition]>) {
        let mut state = self.state.lock().unwrap();
        if let Some(snapshot) = state.snapshots.get_mut(request_id) {
            let offered: HashSet<&str> = tools
                .map(|tools| tools.iter().map(|tool| tool.name.as_str()).collect())
                .unwrap_or_default();
            snapshot
                .visible
                .retain(|name| offered.contains(name.as_str()));
        }
    }

    /// Moves a request's snapshot to its budget recovery request.
    pub fn transfer(&self, from: &str, to: &str) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        let snapshot = state
            .snapshots
            .remove(from)
            .ok_or_else(|| format!("request {from} has no active tool binding"))?;
        state.snapshots.insert(to.to_owned(), snapshot);
        Ok(())
    }

    pub fn release(&self, request_id: &str) {
        self.state.lock().unwrap().snapshots.remove(request_id);
    }

    /// Keeps only the snapshot of `request_id`.
    pub fn retain_only(&self, request_id: Option<&str>) {
        self.state
            .lock()
            .unwrap()
            .snapshots
            .retain(|id, _| Some(id.as_str()) == request_id);
    }

    /// Has each call's handler take what a client needs before the batch is
    /// published, and holds the claims with the request's snapshot: every
    /// release of that snapshot drops them.
    ///
    /// A call whose handler takes nothing, or whose handler is not in the
    /// request's snapshot, takes nothing here. This does not admit execution:
    /// ToolExecutor still checks the pinned handler and approval for a live call.
    pub fn claim(
        &self,
        request_id: &str,
        calls: &[ToolCall],
        context: &ToolExecutionContext,
    ) -> ToolCallPublication {
        let publication = ToolCallPublication::default();
        let mut state = self.state.lock().unwrap();
        let Some(snapshot) = state.snapshots.get_mut(request_id) else {
            return publication;
        };
        let claims: Vec<_> = calls
            .iter()
            .filter_map(|call| {
                if !snapshot.visible.contains(&call.name) {
                    return None;
                }
                let tool = snapshot.tools.get(&call.name)?;
                Some((
                    call.id.clone(),
                    tool.handler.claim_in_batch(call, context, &publication)?,
                ))
            })
            .collect();
        snapshot.claims.extend(claims);
        publication
    }

    /// The claim a handler made for `call`, if the request holds one. It is
    /// removed: the claim keeps the registration until it settles.
    pub fn take_claim(&self, request_id: &str, call_id: &str) -> Option<Box<dyn ToolClaim>> {
        self.state
            .lock()
            .unwrap()
            .snapshots
            .get_mut(request_id)?
            .claims
            .remove(call_id)
    }

    /// Rebuilds the ownership cache from the first declaration each MCP
    /// identity has in this branch's persisted configurations, oldest first.
    /// The cache is replaced, never merged: the chain is the only source, so a
    /// restart cannot let a source that reconnected first take an identity the
    /// branch's history already named. Called at branch opening, after an
    /// adoption commits. Reads
    /// the `name`, MCP metadata and `tool_sources` of `settings`: the same
    /// event carries the source keys the declarations came from, so an old
    /// declaration minted a former spelling resolves to the holder and the
    /// readable name it answers to now.
    async fn restore_origins(&self, timeline: &Timeline) -> dim_agent_runtime::Result<()> {
        // One published cutoff for the whole scan: a publication between two
        // pages must not move the cursor's binding, and a failed scan can be
        // retried from the same prefix.
        let through = timeline.sequence();
        let mut after = None;
        let mut origins = Vec::new();
        let mut recorded: HashSet<(String, String)> = HashSet::new();
        loop {
            let reply = timeline
                .query(TimelineQuery {
                    scope: TimelineQueryScope::Chain,
                    from: None,
                    through: Some(through),
                    include_publishing: false,
                    query: QuerySpec {
                        filter: Some(QueryFilter::In {
                            value: QueryOperand::Field {
                                path: "kind".into(),
                            },
                            values: vec!["context/configured".into()],
                        }),
                        select: QuerySelect::Fields {
                            fields: [
                                "data.settings.tools[].name",
                                "data.settings.tools[].metadata.mcpServerId",
                                "data.settings.tools[].metadata.mcpOriginalToolName",
                                "data.settings.toolSources[].key",
                            ]
                            .map(String::from)
                            .to_vec(),
                        },
                        group_by: vec![],
                        pick: None,
                        order_by: vec![],
                    },
                    page: Some(QueryPage {
                        limit: std::num::NonZeroU64::new(128)
                            .expect("a page keeps at least one event"),
                        after,
                    }),
                })
                .await?;
            let QueryOutput::Rows { rows } = reply.result else {
                unreachable!("field selection returns rows")
            };
            for row in rows {
                let [names, servers, originals, sources]: [_; 4] =
                    row.values.try_into().expect("configured identity fields");
                let elements = |value: QueryValue| match value {
                    QueryValue::Missing => Vec::new(),
                    QueryValue::Elements { values } => values,
                    _ => unreachable!("optional configured array"),
                };
                let names = elements(names);
                let servers = elements(servers);
                let originals = elements(originals);
                let sources: Vec<String> = elements(sources)
                    .into_iter()
                    .map(|value| match value {
                        QueryValue::Value {
                            value: serde_json::Value::String(key),
                        } => key,
                        _ => unreachable!("a source key is a string"),
                    })
                    .collect();
                let text = |value: &QueryValue| match value {
                    QueryValue::Value {
                        value: serde_json::Value::String(value),
                    } => Some(value.clone()),
                    QueryValue::Missing => None,
                    _ => unreachable!("optional tool identity string"),
                };
                let mut owners: HashMap<(String, String), HashSet<&str>> = HashMap::new();
                for (index, name) in names.iter().enumerate() {
                    let QueryValue::Value {
                        value: serde_json::Value::String(name),
                    } = name
                    else {
                        unreachable!("tool name")
                    };
                    let server = servers.get(index).and_then(&text);
                    let original = originals.get(index).and_then(&text);
                    let Some((server, original)) = server.zip(original) else {
                        continue;
                    };
                    owners
                        .entry((server, original))
                        .or_default()
                        .insert(name.as_str());
                }
                for (identity, names) in owners {
                    if !recorded.insert(identity.clone()) {
                        continue;
                    }
                    let origin = if names.len() == 1 {
                        backfilled_origin(
                            &identity.0,
                            &identity.1,
                            names.into_iter().next().expect("one name"),
                            &sources,
                        )
                    } else {
                        crate::mcp_names::LegacyOrigin::Undetermined
                    };
                    origins.push((identity, origin));
                }
            }
            after = reply.next;
            if after.is_none() {
                break;
            }
        }
        self.origins.restore(origins);
        Ok(())
    }

    /// Matches the adopted configuration's tool part with the registry once a
    /// model configuration exists. Without one the branch prepares requests
    /// through PrepareModelHost and binds them with `bind_current`.
    async fn reconcile(
        &self,
        prompt: &Prompt,
        timeline: &Timeline,
        cancel: &CancellationToken,
    ) -> dim_agent_runtime::Result<()> {
        self.restore_origins(timeline).await?;
        let (adoption, sets) = current(&self.registry);
        let reply = timeline
            .query(TimelineQuery {
                scope: TimelineQueryScope::Chain,
                from: None,
                through: Some(timeline.sequence()),
                include_publishing: false,
                query: QuerySpec {
                    filter: Some(QueryFilter::In {
                        value: QueryOperand::Field {
                            path: "kind".into(),
                        },
                        values: vec!["context/configured".into()],
                    }),
                    select: QuerySelect::Fields {
                        fields: vec!["data.settings".into()],
                    },
                    group_by: vec![],
                    pick: Some(QueryPick::Last),
                    order_by: vec![],
                },
                page: Some(QueryPage {
                    limit: std::num::NonZeroU64::MIN,
                    after: None,
                }),
            })
            .await?;
        let QueryOutput::Rows { rows } = reply.result else {
            unreachable!("configuration settings fields")
        };
        let Some(row) = rows.into_iter().next() else {
            return Ok(());
        };
        let [QueryValue::Value { value }] =
            <[_; 1]>::try_from(row.values).expect("one settings field")
        else {
            unreachable!("configuration has settings")
        };
        let configuration: ModelConfiguration =
            serde_json::from_value(value).expect("settings follow their event contract");
        let declared = match &configuration.tools {
            Some(tools) => {
                *tools == adoption.tools && configuration.tool_sources == adoption.tool_sources
            }
            None => only_contributed(&adoption),
        };
        self.state.lock().unwrap().declares_tools = configuration.tools.is_some();
        if declared {
            let mut state = self.state.lock().unwrap();
            if state.adopted.is_none() {
                if state.declares_tools {
                    state.pins.push((0, sets));
                }
                state.adopted = Some(adoption);
            }
            Ok(())
        } else {
            self.adopt(prompt, timeline, cancel).await
        }
    }

    /// Adopts the registry's current tool part when it differs from the last
    /// adopted one, and pins its sets at the adoption's sequence. A new
    /// `context/configured` may name an MCP identity for the first time, so the
    /// branch rebuilds its ownership cache from the chain after it commits.
    async fn adopt(
        &self,
        prompt: &Prompt,
        timeline: &Timeline,
        cancel: &CancellationToken,
    ) -> dim_agent_runtime::Result<()> {
        let (adoption, sets) = current(&self.registry);
        {
            let mut state = self.state.lock().unwrap();
            if state.adopted.as_ref() == Some(&adoption) {
                return Ok(());
            }
            if !state.declares_tools && only_contributed(&adoption) {
                state.adopted = Some(adoption);
                return Ok(());
            }
        }
        match crate::prompt::adopt_tools(prompt, adoption.clone(), cancel.clone()).await? {
            ToolAdoptOutcome::Adopted { sequence } => {
                {
                    let mut state = self.state.lock().unwrap();
                    state.pins.push((sequence, sets));
                    state.declares_tools = true;
                    // The rebuild decides the records this adoption's
                    // configuration just changed; until it succeeds the
                    // branch has not adopted the set, so a retry runs the
                    // rebuild instead of taking the early return.
                    state.adopted = None;
                }
                self.restore_origins(timeline).await?;
                self.state.lock().unwrap().adopted = Some(adoption);
            }
            ToolAdoptOutcome::Unchanged => {
                {
                    let mut state = self.state.lock().unwrap();
                    state.pins.push((0, sets));
                }
                self.restore_origins(timeline).await?;
                self.state.lock().unwrap().adopted = Some(adoption);
            }
            ToolAdoptOutcome::Superseded => {}
        }
        Ok(())
    }
}

fn only_contributed(adoption: &ToolSetAdoption) -> bool {
    adoption
        .tool_sources
        .iter()
        .all(|source| crate::tool_registry::is_contributed(&source.key))
}

/// The record one persisted configuration gives an identity it declares once.
/// An old declaration (the former opaque spelling) names no readable tool, so
/// the event's own source keys decide: exactly one key naming the server
/// yields the holder and the readable name it mints now, while no key or
/// several leave the identity undetermined. A declaration already in the
/// readable scheme keeps its name and takes a source key when one names it.
fn backfilled_origin(
    server: &str,
    original: &str,
    name: &str,
    source_keys: &[String],
) -> crate::mcp_names::LegacyOrigin {
    let keys: Vec<&str> = source_keys
        .iter()
        .map(String::as_str)
        .filter(|key| crate::tool_registry::source_key_matches(key, server))
        .collect();
    if name == crate::mcp_names::legacy(server, original) {
        return match keys.as_slice() {
            [key] => crate::mcp_names::LegacyOrigin::Bound {
                source_key: Some((*key).to_owned()),
                tool_name: crate::tool_registry::minted_for_source(key, server, original)
                    .expect("a matched source key names one configured or temporary source"),
            },
            _ => crate::mcp_names::LegacyOrigin::Undetermined,
        };
    }
    match keys.as_slice() {
        [key] => crate::mcp_names::LegacyOrigin::Bound {
            source_key: Some((*key).to_owned()),
            tool_name: name.to_owned(),
        },
        [] => crate::mcp_names::LegacyOrigin::Bound {
            source_key: None,
            tool_name: name.to_owned(),
        },
        _ => crate::mcp_names::LegacyOrigin::Undetermined,
    }
}

fn register(
    state: &mut State,
    request_id: &str,
    tools: HashMap<String, Arc<ToolContribution>>,
    sets: Vec<Arc<ToolSourceSet>>,
    legacy: HashMap<String, crate::mcp_names::LegacyAlias>,
    visible: &[ToolDefinition],
    delegated: &[ToolDefinition],
) -> Result<(), String> {
    if state.snapshots.contains_key(request_id) {
        return Err(format!("request {request_id} is already bound"));
    }
    state.snapshots.insert(
        request_id.to_owned(),
        Snapshot {
            tools,
            visible: visible.iter().map(|tool| tool.name.clone()).collect(),
            delegated: delegated.iter().map(|tool| tool.name.clone()).collect(),
            _sets: sets,
            legacy,
            claims: HashMap::new(),
        },
    );
    Ok(())
}

pub struct ToolBindingPlugin {
    binding: Key<ToolBinding>,
    registry: Key<ToolRegistry>,
    prompt: Key<Prompt>,
    timeline: Key<Timeline>,
    phase: Key<BranchLifecycle>,
    opening: Key<BranchOpening>,
    dispatcher: Key<Dispatcher>,
}
impl ToolBindingPlugin {
    pub fn new(names: &Names<'_>) -> std::result::Result<Self, Error> {
        Ok(Self {
            binding: names.key()?,
            registry: names.key()?,
            prompt: names.key()?,
            timeline: names.key()?,
            phase: names.key()?,
            opening: Key::of().instance(names.instance(BRANCH_GROUP)?),
            dispatcher: names.key()?,
        })
    }
}
impl DynPlugin for ToolBindingPlugin {
    fn name(&self) -> &str {
        "ToolBinding"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![
            self.registry.erase(),
            self.prompt.erase(),
            self.timeline.erase(),
            self.phase.erase(),
            self.opening.erase(),
            self.dispatcher.erase(),
        ]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let registry = ctx.require_at(&self.registry)?;
            let prompt = ctx.require_at(&self.prompt)?;
            let timeline = ctx.require_at(&self.timeline)?;
            let phase = ctx.require_at(&self.phase)?;
            let dispatcher = ctx.require_at(&self.dispatcher)?;
            let opening = ctx.require_at(&self.opening)?;
            let binding = Arc::new(ToolBinding {
                registry: registry.clone(),
                origins: Arc::new(crate::mcp_names::LegacyOrigins::default()),
                state: Mutex::default(),
                changed: tokio::sync::Notify::new(),
            });
            let lifecycle = ctx.cancellation_token();
            let tasks = TaskTracker::new();
            let opening_tasks = tasks.clone();
            let mut sources = registry.sources_state();
            let (forward, forward_cancel) = (binding.clone(), lifecycle.clone());
            tasks.spawn(async move {
                loop {
                    tokio::select! {
                        _ = forward_cancel.cancelled() => return,
                        changed = sources.changed() => match changed {
                            Ok(()) => forward.changed.notify_one(),
                            Err(_) => return,
                        },
                    }
                }
            });
            let (owner, opening_prompt, opening_timeline, opening_cancel) = (
                binding.clone(),
                prompt.clone(),
                timeline.clone(),
                lifecycle.clone(),
            );
            dispatcher.listen(
                ctx,
                "ToolBinding".to_owned(),
                vec!["branch/start".to_owned(), "branch/resume".to_owned()],
                Arc::new(move |_| {
                    let (owner, prompt, timeline, cancel) = (
                        owner.clone(),
                        opening_prompt.clone(),
                        opening_timeline.clone(),
                        opening_cancel.clone(),
                    );
                    let (reply, receipt) = tokio::sync::oneshot::channel();
                    let registered = opening.admit(Box::pin(async move {
                        receipt
                            .await
                            .map_err(|_| AgentError::Closed("ToolBinding".into()))?
                    }));
                    if registered.is_ok() {
                        opening_tasks.spawn(async move {
                            let result = AssertUnwindSafe(async {
                                crate::prompt::initial_completion(&prompt).await?;
                                owner.reconcile(&prompt, &timeline, &cancel).await
                            })
                            .catch_unwind()
                            .await
                            .unwrap_or_else(|panic| {
                                Err(AgentError::fault(
                                    "ToolBinding opening",
                                    crate::host::panic_message(panic),
                                ))
                            });
                            let _ = reply.send(result);
                        });
                    }
                    Box::pin(async move { registered.map_err(Into::into) })
                }),
            )?;
            binding.reconcile(&prompt, &timeline, &lifecycle).await?;
            let (watcher, watcher_timeline, cancel) =
                (binding.clone(), timeline.clone(), lifecycle.clone());
            tasks.spawn(async move {
                tokio::select! {
                    _ = cancel.cancelled() => return,
                    active = phase.activated() => if !active { return },
                }
                loop {
                    tokio::select! {
                        _ = cancel.cancelled() => return,
                        _ = phase.closing() => return,
                        _ = watcher.changed.notified() => {},
                    }
                    if let Err(error) = watcher.adopt(&prompt, &watcher_timeline, &cancel).await {
                        if matches!(error, AgentError::Closed(_)) {
                            return;
                        }
                        tracing::warn!(%error, "tool set adoption failed");
                    }
                }
            });
            ctx.effect(move || async move {
                tasks.close();
                tasks.wait().await;
                Ok(())
            })?;
            ctx.provide_at(self.binding.clone(), binding)?;
            Ok(Effect::Done)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dim_agent_runtime::Result as TimelineResult;
    use dim_agent_runtime::{
        MemoryTimelineStore, PublishCallback, QueryResult, SessionConfig, StoredBranch,
        StoredEvent, TimelineKey, TimelineReadScope, TimelineStore, TimelineTrace,
    };
    use dim_agent_types::{
        ContextConfiguredData, ModelConfiguration, RecoverySnapshot, ToolMetadata,
        ToolSourceVersion,
    };
    use std::sync::atomic::{AtomicBool, Ordering};

    /// A `context/configured` record: `tools` and `sources` name one holder of
    /// each MCP identity the record declares.
    fn configured(
        revision: u64,
        tools: Option<Vec<ToolDefinition>>,
        tool_sources: Vec<ToolSourceVersion>,
    ) -> EventDraft {
        EventKind::ContextConfigured(ContextConfiguredData {
            timeline: ROOT_BRANCH_ID.into(),
            revision: format!("revision-{revision}"),
            previous: None,
            prompt: None,
            settings: Box::new(ModelConfiguration {
                provider_id: "test".into(),
                model_id: "test".into(),
                capability_snapshot: None,
                tools,
                tool_sources,
                config: None,
                metadata: None,
            }),
            system: None,
            system_source: None,
        })
        .into()
    }

    fn declared(name: &str, server: &str, original: &str) -> ToolDefinition {
        ToolDefinition {
            name: name.into(),
            description: original.into(),
            input_schema: serde_json::from_value(serde_json::json!({"type":"object"})).unwrap(),
            source: ToolSource::Dynamic,
            risk: None,
            file_changes: None,
            metadata: Some(ToolMetadata {
                mcp_server_id: Some(server.into()),
                mcp_original_tool_name: Some(original.into()),
                ..Default::default()
            }),
        }
    }

    /// One store two pages of one scan read through: the first
    /// configured-identity page waits until the test published on the same
    /// Timeline, then answers the page the caller asked for.
    #[derive(Default)]
    struct PagedStore {
        memory: MemoryTimelineStore,
        armed: AtomicBool,
        fired: AtomicBool,
        entered: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
        release: Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
    }

    impl PagedStore {
        fn arm(
            &self,
        ) -> (
            tokio::sync::oneshot::Receiver<()>,
            tokio::sync::oneshot::Sender<()>,
        ) {
            let (entered, entered_rx) = tokio::sync::oneshot::channel();
            let (release, release_rx) = tokio::sync::oneshot::channel();
            *self.entered.lock().unwrap() = Some(entered);
            *self.release.lock().unwrap() = Some(release_rx);
            self.armed.store(true, Ordering::SeqCst);
            (entered_rx, release)
        }
    }

    impl TimelineStore for PagedStore {
        fn query<'a>(
            &'a self,
            scope: &'a TimelineReadScope,
            query: &'a QuerySpec,
            page: Option<&'a QueryPage>,
        ) -> BoxFuture<'a, TimelineResult<QueryResult>> {
            let first_configured_page = self.armed.load(Ordering::SeqCst)
                && matches!(&query.select, QuerySelect::Fields { fields }
                    if fields.iter().any(|field| field == "data.settings.tools[].name"))
                && !self.fired.swap(true, Ordering::SeqCst);
            if !first_configured_page {
                return self.memory.query(scope, query, page);
            }
            let entered = self.entered.lock().unwrap().take();
            let release = self.release.lock().unwrap().take();
            Box::pin(async move {
                if let Some(entered) = entered {
                    let _ = entered.send(());
                }
                if let Some(release) = release {
                    let _ = release.await;
                }
                self.memory.query(scope, query, page).await
            })
        }
        fn create_session<'a>(
            &'a self,
            session_id: &'a str,
            config: &'a SessionConfig,
        ) -> BoxFuture<'a, TimelineResult<()>> {
            self.memory.create_session(session_id, config)
        }
        fn rollback_session<'a>(
            &'a self,
            session_id: &'a str,
        ) -> BoxFuture<'a, TimelineResult<()>> {
            self.memory.rollback_session(session_id)
        }
        fn release_session<'a>(&'a self, session_id: &'a str) -> BoxFuture<'a, TimelineResult<()>> {
            self.memory.release_session(session_id)
        }
        fn session_config<'a>(
            &'a self,
            session_id: &'a str,
        ) -> BoxFuture<'a, TimelineResult<Option<SessionConfig>>> {
            self.memory.session_config(session_id)
        }
        fn branches<'a>(
            &'a self,
            session_id: &'a str,
        ) -> BoxFuture<'a, TimelineResult<Vec<StoredBranch>>> {
            self.memory.branches(session_id)
        }
        fn head<'a>(&'a self, key: &'a TimelineKey) -> BoxFuture<'a, TimelineResult<u64>> {
            self.memory.head(key)
        }
        fn append(
            &self,
            key: TimelineKey,
            events: Vec<StoredEvent>,
            publish: PublishCallback,
        ) -> TimelineResult<()> {
            self.memory.append(key, events, publish)
        }
        fn batch_end<'a>(
            &'a self,
            key: &'a TimelineKey,
            sequence: u64,
        ) -> BoxFuture<'a, TimelineResult<()>> {
            self.memory.batch_end(key, sequence)
        }
        fn trace<'a>(
            &'a self,
            key: &'a TimelineKey,
            sequence: u64,
        ) -> BoxFuture<'a, TimelineResult<Option<TimelineTrace>>> {
            self.memory.trace(key, sequence)
        }
        fn save_snapshot<'a>(
            &'a self,
            key: &'a TimelineKey,
            snapshot: RecoverySnapshot,
        ) -> BoxFuture<'a, TimelineResult<()>> {
            self.memory.save_snapshot(key, snapshot)
        }
        fn latest_snapshot<'a>(
            &'a self,
            key: &'a TimelineKey,
            through: u64,
            interpreter: &'a str,
        ) -> BoxFuture<'a, TimelineResult<Option<RecoverySnapshot>>> {
            self.memory.latest_snapshot(key, through, interpreter)
        }
    }

    /// One scan reads one fixed prefix of the branch: a publication between
    /// its pages changes the branch's sequence, but the next page keeps the
    /// cutoff the scan started with and the rebuilt ownership stays the
    /// prefix's.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_scan_reads_the_prefix_it_started_on_across_pages() {
        let store = Arc::new(PagedStore::default());
        store
            .create_session("saved", &SessionConfig::default())
            .await
            .unwrap();
        let timeline = Timeline::new(
            rutis::Ctx::root().unwrap(),
            TimelineKey {
                session_id: "saved".into(),
                branch_id: ROOT_BRANCH_ID.into(),
            },
            vec![],
            store.clone(),
        );
        let minted = crate::mcp_names::mint("docs", "docs", "lookup/item");
        let mut records = vec![configured(
            0,
            Some(vec![declared(&minted, "docs", "lookup/item")]),
            vec![ToolSourceVersion {
                key: "mcp:docs".into(),
                version: "1".into(),
            }],
        )];
        for revision in 1..=129 {
            records.push(configured(revision, None, vec![]));
        }
        timeline
            .append_batch_registered(records, |_| Ok(()))
            .unwrap();
        let binding = Arc::new(ToolBinding {
            registry: Arc::new(ToolRegistry::empty_for_test()),
            origins: Arc::new(crate::mcp_names::LegacyOrigins::default()),
            state: Mutex::default(),
            changed: tokio::sync::Notify::new(),
        });
        let (entered, release) = store.arm();
        let scan = tokio::spawn({
            let binding = binding.clone();
            let timeline = timeline.clone();
            async move { binding.restore_origins(&timeline).await }
        });
        entered.await.unwrap();
        timeline
            .append(configured(
                130,
                Some(vec![declared("rival_tool", "rival", "lookup/item")]),
                vec![ToolSourceVersion {
                    key: "mcp:rival".into(),
                    version: "1".into(),
                }],
            ))
            .unwrap();
        release.send(()).unwrap();
        scan.await
            .unwrap()
            .expect("the rebuild reads the prefix its scan started on");
        assert_eq!(
            binding.origins.get("docs", "lookup/item"),
            Some(crate::mcp_names::LegacyOrigin::Bound {
                source_key: Some("mcp:docs".into()),
                tool_name: minted,
            })
        );
        assert_eq!(
            binding.origins.get("rival", "lookup/item"),
            None,
            "a declaration after the fixed prefix is not part of the rebuild"
        );
    }
}
