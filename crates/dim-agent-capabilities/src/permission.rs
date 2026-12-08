use crate::{
    file_access::FileAccessFacts,
    host::{CancelledFn, HostError, HostFuture, call_until_cancelled, read_until_cancelled},
    host_platform::HostPlatform,
    mcp_names::LegacyAlias,
    tool_binding::ToolBinding,
    workspace_tools::files::{Access, canonical_prefix, resolve_path},
};
use dim_agent_runtime::{
    AgentError, Dispatcher, Names, QueryComparison, QueryFilter, QueryOperand, QueryOutput,
    QueryPage, QueryPick, QuerySelect, QuerySpec, QueryValue, Registration, Registrations,
    SessionScope, StateCell, Timeline, TimelineQuery, TimelineQueryScope,
};
use dim_agent_types::{
    AgentEvent, ApprovalCallData, BranchSource, COMMAND_SEPARATORS, CommandMatch, CommandRule,
    CommandRuleDecision, EventKind, FileAccess, PermissionChangedData, PermissionPolicy,
    PermissionPreset, PermissionRisk, grant::GrantMode,
};
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use rutis::{Ctx, Error};
use std::{
    collections::HashMap,
    num::NonZeroU64,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "decision", rename_all = "lowercase")]
pub enum Decision {
    Allow,
    Ask { reason: String },
    Deny { reason: String },
}

pub struct ToolAdmission {
    pub decision: Decision,
    pub advisor_approval: bool,
}

const CANCELLED: &str = "Tool execution cancelled.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdmissionDecision {
    Allow,
    Ask,
}

#[derive(Clone, Debug)]
pub struct ToolAdviceRequest {
    pub source: BranchSource,
    pub call: ApprovalCallData,
    pub risk: Option<String>,
    pub decision: AdmissionDecision,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolAdviceReply {
    None,
    Allow,
    Ask { reason: String },
    Deny { reason: String },
}

pub trait AdviseTool: Send + Sync + 'static {
    fn advise(
        &self,
        request: ToolAdviceRequest,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ToolAdviceReply>;
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct PermissionState {
    pub version: u64,
    pub policy: PermissionPolicy,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PermissionUpdateError {
    #[error("permission version conflict; current version is {current}")]
    Conflict { current: u64 },
    #[error("branch is closed")]
    Closed,
    #[error("{0}")]
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PermissionRulesReply {
    pub rules: Vec<CommandRule>,
}

#[derive(Debug, serde::Serialize, thiserror::Error)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum PermissionRulesError {
    #[error("{message}")]
    Failed { message: String },
    #[error("{message}")]
    Cancelled { message: String },
}

impl From<HostError> for PermissionRulesError {
    fn from(error: HostError) -> Self {
        match error {
            HostError::Cancelled(message) => Self::Cancelled { message },
            HostError::Failed { message, .. } => Self::Failed { message },
        }
    }
}

pub trait ReadCommandRules: Send + Sync + 'static {
    fn rules(&self, cancel: CancellationToken) -> HostFuture<'_, Vec<CommandRule>>;
}

pub struct PermissionRules(Arc<dyn ReadCommandRules>);

impl PermissionRules {
    pub fn new(read: Arc<dyn ReadCommandRules>) -> Self {
        Self(read)
    }

    pub fn empty() -> Self {
        struct Empty;
        impl ReadCommandRules for Empty {
            fn rules(&self, _: CancellationToken) -> HostFuture<'_, Vec<CommandRule>> {
                Box::pin(async { Ok(Vec::new()) })
            }
        }
        Self(Arc::new(Empty))
    }
}

impl dim_agent_runtime::PublicService for PermissionRules {}

#[rutis::service(name = "permissionRules")]
impl PermissionRules {
    pub async fn rules(
        &self,
        cancelled: CancelledFn,
    ) -> std::result::Result<PermissionRulesReply, PermissionRulesError> {
        let rules = read_until_cancelled(
            cancelled,
            || HostError::Cancelled("command rules read cancelled".into()),
            |cancel| self.0.rules(cancel),
        )
        .await
        .map_err(PermissionRulesError::from)?;
        Ok(PermissionRulesReply { rules })
    }
}

#[derive(Default)]
struct Inner {
    closed: bool,
    written: u64,
    waiters: HashMap<String, oneshot::Sender<u64>>,
}

pub struct Permission {
    timeline: Arc<Timeline>,
    state: Arc<StateCell<PermissionState>>,
    rules: Arc<PermissionRules>,
    ctx: Ctx,
    facts: Key<FileAccessFacts>,
    platform: Key<HostPlatform>,
    binding: Key<ToolBinding>,
    session_id: String,
    cwd: PathBuf,
    inner: Mutex<Inner>,
    advisors: Arc<Registrations<Arc<dyn AdviseTool>>>,
}

fn legacy_alias(binding: Option<&Arc<ToolBinding>>, name: &str) -> LegacyAlias {
    match binding {
        Some(binding) => binding.current_alias(name),
        None => LegacyAlias::None,
    }
}
#[rutis::service]
impl Permission {
    pub async fn check(
        &self,
        call: ApprovalCallData,
        risk: Option<String>,
        cancelled: CancelledFn,
    ) -> Result<Decision, HostError> {
        let cancel = CancellationToken::new();
        let _dropped = cancel.clone().drop_guard();
        call_until_cancelled(
            cancelled,
            cancel.clone(),
            self.decide(&call, risk.as_deref(), &cancel),
        )
        .await
    }

    #[service(skip)]
    pub fn register_advice(
        &self,
        ctx: &Ctx,
        name: &str,
        advise: Arc<dyn AdviseTool>,
    ) -> Result<(), Error> {
        self.advisors.register(ctx, name, advise).map(|_| ())
    }

    #[service(skip)]
    pub async fn admit_decision(
        &self,
        call: &ApprovalCallData,
        source: &BranchSource,
        risk: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<ToolAdmission, HostError> {
        self.admit_decision_pinned(call, source, risk, cancel, &None)
            .await
    }

    pub(crate) async fn admit_decision_pinned(
        &self,
        call: &ApprovalCallData,
        source: &BranchSource,
        risk: Option<&str>,
        cancel: &CancellationToken,
        pinned: &Option<LegacyAlias>,
    ) -> Result<ToolAdmission, HostError> {
        let decision = self.decide_pinned(call, risk, cancel, pinned).await?;
        let own = match decision {
            Decision::Deny { .. } => {
                return Ok(ToolAdmission {
                    decision,
                    advisor_approval: false,
                });
            }
            Decision::Allow => AdmissionDecision::Allow,
            Decision::Ask { .. } => AdmissionDecision::Ask,
        };
        let (mut allow, mut ask, mut deny) = (false, None, None);
        for registration in self.advisors.all() {
            if cancel.is_cancelled() {
                return Err(HostError::Cancelled(CANCELLED.into()));
            }
            let request = ToolAdviceRequest {
                source: source.clone(),
                call: call.clone(),
                risk: risk.map(str::to_owned),
                decision: own,
            };
            let advised = tokio::select! {
                biased;
                advised = registration.value.advise(request, cancel.clone()) => Some(advised),
                _ = withdrawn(&self.advisors, &registration) => None,
                _ = cancel.cancelled() => {
                    return Err(HostError::Cancelled(CANCELLED.into()));
                }
            };
            if cancel.is_cancelled() {
                return Err(HostError::Cancelled(CANCELLED.into()));
            }
            match advised {
                None | Some(Err(_)) | Some(Ok(ToolAdviceReply::None)) => {}
                Some(Ok(ToolAdviceReply::Deny { reason })) => {
                    deny.get_or_insert(reason);
                }
                Some(Ok(ToolAdviceReply::Ask { reason })) => {
                    ask.get_or_insert(reason);
                }
                Some(Ok(ToolAdviceReply::Allow)) => allow = true,
            }
        }
        Ok(ToolAdmission {
            advisor_approval: ask.is_some(),
            decision: match (deny, ask) {
                (Some(reason), _) => Decision::Deny { reason },
                (None, Some(reason)) => Decision::Ask { reason },
                (None, None) if allow => Decision::Allow,
                (None, None) => decision,
            },
        })
    }

    #[service(skip)]
    pub async fn decide(
        &self,
        call: &ApprovalCallData,
        risk: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<Decision, HostError> {
        self.decide_pinned(call, risk, cancel, &None).await
    }

    pub(crate) async fn decide_pinned(
        &self,
        call: &ApprovalCallData,
        risk: Option<&str>,
        cancel: &CancellationToken,
        pinned: &Option<LegacyAlias>,
    ) -> Result<Decision, HostError> {
        let category = PermissionRisk::of(risk);
        let write = category == PermissionRisk::WriteFilesystem;
        let needs_home = write || category == PermissionRisk::ReadFilesystem;
        let home = match (needs_home, self.ctx.get_at(&self.platform)) {
            (true, Some(platform)) => Some(PathBuf::from(
                platform
                    .info()
                    .await
                    .map_err(|error| HostError::failed(error.to_string()))?
                    .home,
            )),
            _ => None,
        };
        let read_facts = (category == PermissionRisk::ReadFilesystem)
            .then(|| self.ctx.get_at(&self.facts))
            .flatten();
        let path = call
            .input
            .get("path")
            .and_then(|path| path.as_str())
            .filter(|path| !path.is_empty());
        let target = self
            .resolve_target(category, path, home, read_facts.is_some(), cancel)
            .await?;
        let command = match (category, call.input.get("command")) {
            (PermissionRisk::ExecuteProcess, Some(serde_json::Value::String(command))) => {
                Some(command.as_str())
            }
            _ => None,
        };
        let rules = match command {
            Some(_) => match self.rules.rules(crate::host::cancelled_on(cancel)).await {
                Ok(reply) => Some(Ok(reply.rules)),
                Err(PermissionRulesError::Cancelled { message }) => {
                    return Err(HostError::Cancelled(message));
                }
                Err(PermissionRulesError::Failed { message }) => {
                    Some(Err(HostError::failed(message)))
                }
            },
            None => None,
        };
        let legacy = match pinned {
            Some(pinned) => pinned.clone(),
            None => legacy_alias(self.ctx.get_at(&self.binding).as_ref(), &call.name),
        };
        let dispatched = self.state.get();
        let policy = dispatched.policy;
        let access = policy.preset.file_access();
        let name = &call.name;
        let alias = legacy.spelling();
        let unique = legacy.unique();
        let matches_allow = |item: &String| {
            (item == name && !crate::mcp_names::is_legacy_spelling(item))
                || Some(item.as_str()) == unique
        };
        let matches_deny = |item: &String| item == name || Some(item.as_str()) == alias;
        if policy.disallowed_tools.iter().any(matches_deny) {
            return Ok(Decision::Deny {
                reason: format!("Tool `{name}` is disallowed by the permission policy"),
            });
        }
        if write
            && let decision @ Decision::Deny { .. } = decide(&policy, name, risk, &matches_allow)
        {
            return Ok(decision);
        }
        if write && access == FileAccess::ReadOnly {
            return Ok(Decision::Deny {
                reason: "File writes are not allowed by the read-only preset".into(),
            });
        }
        if write && access != FileAccess::Unrestricted {
            let facts = self.ctx.get_at(&self.facts);
            if let (Some(Ok((_, target))), Some(facts)) = (&target, facts) {
                let facts = tokio::select! {
                    result = facts.0.facts(
                        &self.session_id,
                        access,
                        target,
                        GrantMode::Write,
                        cancel.clone(),
                    ) =>
                        result,
                    _ = cancel.cancelled() => return Err(HostError::Cancelled(CANCELLED.into())),
                };
                let facts = match facts {
                    Ok(facts) => facts,
                    Err(HostError::Cancelled(reason)) => {
                        return Err(HostError::Cancelled(reason));
                    }
                    Err(error) => {
                        return Ok(Decision::Deny {
                            reason: format!("File access facts could not be read: {error}"),
                        });
                    }
                };
                if self.state.get().version != dispatched.version {
                    return Box::pin(self.decide_pinned(call, risk, cancel, pinned)).await;
                }
                let scope = match access {
                    FileAccess::ReadOnly => "the read-only preset",
                    FileAccess::WorkspaceReadWrite => "the workspace-write preset",
                    FileAccess::Unrestricted => unreachable!("unrestricted skips the facts"),
                };
                if facts.system {
                    return Ok(Decision::Deny {
                        reason: format!("Writing to a system path is not allowed by {scope}"),
                    });
                }
                if facts.owned {
                    return Ok(Decision::Deny {
                        reason: format!(
                            "Writing to a session-owned file is not allowed by {scope}"
                        ),
                    });
                }
                if access == FileAccess::WorkspaceReadWrite {
                    if facts.workspace || facts.grant {
                        return Ok(decide(&policy, name, risk, &matches_allow));
                    }
                    return Ok(Decision::Ask {
                        reason: format!(
                            "Writing outside the session workspace requires approval: {}{}",
                            target.display(),
                            facts
                                .discovery_error
                                .as_ref()
                                .map(|error| format!(" (worktree discovery: {error})"))
                                .unwrap_or_default()
                        ),
                    });
                }
            } else if access == FileAccess::WorkspaceReadWrite {
                return Ok(match target {
                    Some(Ok((workspace, target))) if target.starts_with(&workspace) => {
                        decide(&policy, name, risk, &matches_allow)
                    }
                    Some(Ok((_, target))) => Decision::Ask {
                        reason: format!(
                            "Writing outside the session workspace requires approval: {}",
                            target.display()
                        ),
                    },
                    Some(Err(reason)) => Decision::Deny { reason },
                    None => Decision::Ask {
                        reason:
                            "A file write without a verified workspace target requires approval"
                                .into(),
                    },
                });
            }
        }
        if category == PermissionRisk::ReadFilesystem
            && access != FileAccess::Unrestricted
            && path.is_some()
            && let Some(facts) = &read_facts
        {
            let target = match &target {
                Some(Ok((_, target))) => target,
                Some(Err(reason)) => {
                    return Ok(Decision::Deny {
                        reason: reason.clone(),
                    });
                }
                None => {
                    return Ok(Decision::Deny {
                        reason: "A file read without a resolved target cannot be allowed".into(),
                    });
                }
            };
            let facts = tokio::select! {
                result = facts.0.facts(
                    &self.session_id,
                    access,
                    target,
                    GrantMode::Read,
                    cancel.clone(),
                ) =>
                    result,
                _ = cancel.cancelled() => return Err(HostError::Cancelled(CANCELLED.into())),
            };
            let facts = match facts {
                Ok(facts) => facts,
                Err(HostError::Cancelled(reason)) => {
                    return Err(HostError::Cancelled(reason));
                }
                Err(error) => {
                    return Ok(Decision::Deny {
                        reason: format!("File access facts could not be read: {error}"),
                    });
                }
            };
            if self.state.get().version != dispatched.version {
                return Box::pin(self.decide_pinned(call, risk, cancel, pinned)).await;
            }
            if !(facts.workspace || facts.system || facts.owned || facts.grant) {
                return Ok(Decision::Ask {
                    reason: format!(
                        "Reading outside the session workspace requires approval: {}{}",
                        target.display(),
                        facts
                            .discovery_error
                            .as_ref()
                            .map(|error| format!(" (worktree discovery: {error})"))
                            .unwrap_or_default()
                    ),
                });
            }
        }
        let (Some(command), Some(rules)) = (command, rules) else {
            return Ok(decide(&policy, name, risk, &matches_allow));
        };
        let rules = match rules {
            Ok(rules) => rules,
            Err(error) => {
                return Ok(Decision::Deny {
                    reason: format!("Command rules could not be read: {error}"),
                });
            }
        };
        if let Some(rule) = rules.iter().find(|rule| {
            rule.decision == CommandRuleDecision::Deny
                && command
                    .split(COMMAND_SEPARATORS)
                    .any(|segment| matches(rule, segment))
        }) {
            let matching = match rule.matching {
                CommandMatch::Exact => "exact",
                CommandMatch::Prefix => "prefix",
            };
            return Ok(Decision::Deny {
                reason: format!(
                    "Command denied by command rule `{}` ({matching})",
                    rule.command
                ),
            });
        }
        Ok(match decide(&policy, name, risk, &matches_allow) {
            Decision::Ask { .. }
                if !command.contains(COMMAND_SEPARATORS)
                    && rules.iter().any(|rule| {
                        rule.decision == CommandRuleDecision::Allow && matches(rule, command)
                    }) =>
            {
                Decision::Allow
            }
            decision => decision,
        })
    }

    async fn resolve_target(
        &self,
        category: PermissionRisk,
        path: Option<&str>,
        home: Option<PathBuf>,
        facts: bool,
        cancel: &CancellationToken,
    ) -> Result<Option<Result<(PathBuf, PathBuf), String>>, HostError> {
        let resolvable = match category {
            PermissionRisk::WriteFilesystem => {
                path.is_some_and(|path| home.is_some() || std::path::Path::new(path).is_absolute())
            }
            PermissionRisk::ReadFilesystem => path.is_some_and(|path| {
                facts && (home.is_some() || std::path::Path::new(path).is_absolute())
            }),
            _ => false,
        };
        let Some(path) = path.filter(|_| resolvable) else {
            return Ok(None);
        };
        if self.state.get().policy.preset.file_access() == FileAccess::Unrestricted {
            return Ok(None);
        }
        let (cwd, path) = (self.cwd.clone(), path.to_owned());
        let target = tokio::task::spawn_blocking(move || {
            let workspace = std::fs::canonicalize(&cwd).map_err(|error| {
                format!("Failed to resolve workspace {}: {error}", cwd.display())
            })?;
            let target: Result<PathBuf, String> = match home {
                Some(home) => {
                    resolve_path(&cwd, &home, None, Access::Write, &path).map_err(String::from)
                }
                None => canonical_prefix(PathBuf::from(path)),
            };
            target.map(|target| (workspace, target))
        });
        let target = tokio::select! {
            result = target => result.map_err(|error| HostError::failed(error.to_string()))?,
            _ = cancel.cancelled() => return Err(HostError::Cancelled(CANCELLED.into())),
        };
        Ok(Some(target))
    }

    #[service(skip)]
    pub async fn update(
        &self,
        expected: u64,
        policy: PermissionPolicy,
    ) -> Result<u64, PermissionUpdateError> {
        let (waiter, dispatched) = oneshot::channel();
        let (mut conflict, mut registered) = (None, None);
        let committed = self.timeline.append_registered(
            EventKind::PermissionChanged(PermissionChangedData { policy }).into(),
            |event| {
                let mut inner = self.inner.lock().unwrap();
                if inner.closed {
                    return Err(AgentError::Closed("Permission".into()));
                }
                if inner.written != expected {
                    conflict = Some(inner.written);
                    return Err(AgentError::InvalidInput(
                        "permission version conflict".into(),
                    ));
                }
                inner.written = event.sequence;
                inner.waiters.insert(event.id.clone(), waiter);
                registered = Some(event.id.clone());
                Ok(())
            },
        );
        if let Err(error) = committed {
            if let Some(id) = registered {
                let mut inner = self.inner.lock().unwrap();
                inner.written = expected;
                inner.waiters.remove(&id);
            }
            return Err(match (conflict, error) {
                (Some(current), _) => PermissionUpdateError::Conflict { current },
                (None, AgentError::Closed(_) | AgentError::Cancelled(_)) => {
                    PermissionUpdateError::Closed
                }
                (None, error) => PermissionUpdateError::Failed(error.to_string()),
            });
        }
        dispatched.await.map_err(|_| PermissionUpdateError::Closed)
    }
    async fn rebuild(&self) -> dim_agent_runtime::Result<u64> {
        let reply = self
            .timeline
            .query(TimelineQuery {
                scope: TimelineQueryScope::Chain,
                from: None,
                through: Some(self.timeline.committed()),
                include_publishing: true,
                query: QuerySpec {
                    filter: Some(QueryFilter::Compare {
                        left: QueryOperand::Field {
                            path: "kind".into(),
                        },
                        comparison: QueryComparison::Eq,
                        right: QueryOperand::Value {
                            value: "permission/changed".into(),
                        },
                    }),
                    select: QuerySelect::Fields {
                        fields: vec![
                            "data.policy".into(),
                            "position.branch_id".into(),
                            "position.sequence".into(),
                        ],
                    },
                    group_by: Vec::new(),
                    pick: Some(QueryPick::Last),
                    order_by: Vec::new(),
                },
                page: Some(QueryPage {
                    limit: NonZeroU64::MIN,
                    after: None,
                }),
            })
            .await?;
        let QueryOutput::Rows { rows } = reply.result else {
            unreachable!("permission recovery selects the latest policy and position")
        };
        let mut state = self.state.get();
        if let Some(row) = rows.into_iter().next() {
            let Ok(
                [
                    QueryValue::Value { value: policy },
                    QueryValue::Value {
                        value: serde_json::Value::String(branch_id),
                    },
                    QueryValue::Value {
                        value: serde_json::Value::Number(sequence),
                    },
                ],
            ) = <[_; 3]>::try_from(row.values)
            else {
                return Err(AgentError::fault(
                    "Permission",
                    "a policy change has no policy or position",
                ));
            };
            state.policy = serde_json::from_value(policy)
                .map_err(|error| AgentError::fault("Permission", error.to_string()))?;
            if branch_id == self.timeline.branch_id() {
                state.version = sequence
                    .as_u64()
                    .expect("policy versions are unsigned sequences");
            }
        }
        self.inner.lock().unwrap().written = state.version;
        self.state.set(state);
        Ok(reply.through)
    }
    fn consume(&self, event: &AgentEvent) {
        let EventKind::PermissionChanged(data) = &event.kind else {
            return;
        };
        let mut inner = self.inner.lock().unwrap();
        self.state.set(PermissionState {
            version: event.sequence,
            policy: data.policy.clone(),
        });
        if let Some(waiter) = inner.waiters.remove(&event.id) {
            let _ = waiter.send(event.sequence);
        }
    }
}

async fn withdrawn(
    advisors: &Registrations<Arc<dyn AdviseTool>>,
    registration: &Arc<Registration<Arc<dyn AdviseTool>>>,
) {
    let mut changes = advisors.changes();
    loop {
        if !advisors
            .get(&registration.name)
            .is_some_and(|current| Arc::ptr_eq(&current, registration))
        {
            return;
        }
        if changes.changed().await.is_err() {
            return;
        }
    }
}

fn matches(rule: &CommandRule, command: &str) -> bool {
    let expected: Vec<_> = rule.command.split_whitespace().collect();
    let words: Vec<_> = command.split_whitespace().collect();
    match rule.matching {
        CommandMatch::Exact => words == expected,
        CommandMatch::Prefix => words.starts_with(&expected),
    }
}

fn decide(
    policy: &PermissionPolicy,
    name: &str,
    risk: Option<&str>,
    matches_allow: &dyn Fn(&String) -> bool,
) -> Decision {
    if policy.allowed_tools.iter().any(matches_allow) {
        return Decision::Allow;
    }
    let risk = PermissionRisk::of(risk);
    let (preset, verdict) = match policy.preset {
        PermissionPreset::FullAccess => return Decision::Allow,
        PermissionPreset::ReadOnly => (
            "read-only",
            match risk {
                PermissionRisk::ReadFilesystem | PermissionRisk::Session => return Decision::Allow,
                _ => false,
            },
        ),
        PermissionPreset::WorkspaceWrite => (
            "workspace-write",
            match risk {
                PermissionRisk::ReadFilesystem
                | PermissionRisk::WriteFilesystem
                | PermissionRisk::Session => return Decision::Allow,
                _ => true,
            },
        ),
    };
    let what = risk.describe();
    if verdict {
        Decision::Ask {
            reason: format!("Tool `{name}` requires approval for {what} under the {preset} preset"),
        }
    } else {
        Decision::Deny {
            reason: format!("Tool `{name}` is not allowed by the {preset} preset ({what})"),
        }
    }
}

pub struct PermissionPlugin {
    state: Key<StateCell<PermissionState>>,
    permission: Key<Permission>,
    config: Key<SessionScope>,
    rules: Key<PermissionRules>,
    facts: Key<FileAccessFacts>,
    identity: Key<SessionScope>,
    platform: Key<HostPlatform>,
    binding: Key<ToolBinding>,
    timeline: Key<Timeline>,
    dispatcher: Key<Dispatcher>,
}
impl PermissionPlugin {
    pub fn new(names: &Names<'_>) -> Result<Self, Error> {
        Ok(Self {
            state: names.state_cell()?,
            permission: names.key()?,
            config: names.key()?,
            rules: names.key()?,
            facts: names.key()?,
            identity: names.key()?,
            platform: names.key()?,
            binding: names.key()?,
            timeline: names.key()?,
            dispatcher: names.key()?,
        })
    }
}
impl DynPlugin for PermissionPlugin {
    fn name(&self) -> &str {
        "Permission"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![
            self.config.erase(),
            self.rules.erase(),
            self.identity.erase(),
            self.timeline.erase(),
            self.dispatcher.erase(),
        ]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let config = Arc::new(
                ctx.require_at(&self.config)?
                    .describe()
                    .map_err(|error| {
                        rutis::Error::msg(format!("Session description unavailable: {error}"))
                    })?
                    .config,
            );
            let rules = ctx.require_at(&self.rules)?;
            let identity = ctx.require_at(&self.identity)?;
            let timeline = ctx.require_at(&self.timeline)?;
            let dispatcher = ctx.require_at(&self.dispatcher)?;
            let service = Arc::new(Permission {
                timeline,
                state: Arc::new(StateCell::new(PermissionState {
                    version: 0,
                    policy: config.permission_policy.clone(),
                })),
                rules,
                ctx: ctx.clone(),
                facts: self.facts.clone(),
                platform: self.platform.clone(),
                binding: self.binding.clone(),
                session_id: identity.session_id().clone(),
                cwd: PathBuf::from(&config.cwd),
                inner: Mutex::new(Inner::default()),
                advisors: Arc::new(Registrations::default()),
            });
            let closing = service.clone();
            ctx.effect(move || async move {
                let mut inner = closing.inner.lock().unwrap();
                inner.closed = true;
                inner.waiters.clear();
                Ok(())
            })?;
            let rebuild = service.clone();
            let live = service.clone();
            dispatcher
                .consume(
                    ctx,
                    "Permission".into(),
                    ["permission/changed"].map(String::from).to_vec(),
                    Arc::new(move || {
                        let rebuild = rebuild.clone();
                        Box::pin(async move { rebuild.rebuild().await })
                    }),
                    Arc::new(move |event| {
                        let live = live.clone();
                        Box::pin(async move {
                            live.consume(&event);
                            Ok(())
                        })
                    }),
                )
                .await?;
            ctx.provide_at(self.state.clone(), service.state.clone())?;
            ctx.provide_at(self.permission.clone(), service)?;
            Ok(Effect::Done)
        })
    }
}
