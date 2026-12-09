use crate::{
    clock::Clock,
    document::{Job, MAX_TOOL_JOBS_PER_SESSION, Mode, Origin, Schedule, Target, canonical_instant},
    loops::Lookup,
    runs::{self, Delivery, DeliveryState, SchedulerError, SessionOrigin, stamp},
};
use dim_agent_capabilities::{
    methods::{
        Caller as MethodCaller, Handler, Interruption, MethodCall, MethodDecl, Progress, RpcError,
        params,
    },
    settings::{SettingsChanged, SettingsScope, settings_changes},
};
use dim_agent_runtime::{Names, PartRegistry, PartScope};
use dim_agent_types::{InputMode, ModelId, PermissionPreset};
use dim_app_server::{
    LaunchModelRequest, ProcessActivity, ProcessActivityError,
    methods::ManagementMethods,
    plugin_files::PluginFiles,
    settings::{BusinessDocument, Settings, SettingsError},
};
use jiff::{SignedDuration, Timestamp};
use rutis::Ctx;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use rutis_bridge::session::{
    Error as BridgeError, HostDispatch, Reference, Reply, Value as BridgeValue, host_key,
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{collections::HashSet, sync::Arc};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

const NAMESPACE: &str = "schedule";
const DEFAULT_HISTORY_LIMIT: u32 = 20;
const MAX_HISTORY_LIMIT: u32 = 50;

#[derive(Clone, Default)]
pub(crate) struct DeliveryHolds {
    inner: Arc<DeliveryHoldsInner>,
}

#[derive(Default)]
struct DeliveryHoldsInner {
    host: std::sync::Mutex<Option<(Ctx, Arc<ProcessActivity>)>>,
    entries: std::sync::Mutex<std::collections::HashMap<String, Arc<DeliveryEntry>>>,
    tasks: TaskTracker,
}

pub(crate) struct DeliveryEntry {
    release: tokio_util::sync::DropGuard,
    task: tokio::task::JoinHandle<()>,
}

impl DeliveryEntry {
    async fn release(self) {
        let Self { release, task } = self;
        drop(release);
        let _ = task.await;
    }
}

pub(crate) struct PendingDelivery {
    entry: Option<DeliveryEntry>,
}

impl PendingDelivery {
    pub(crate) async fn release(mut self) {
        if let Some(entry) = self.entry.take() {
            entry.release().await;
        }
    }
}

impl DeliveryHolds {
    fn bind(&self, ctx: Ctx, activity: Arc<ProcessActivity>) {
        *self.inner.host.lock().expect("delivery host") = Some((ctx, activity));
    }

    async fn clear(&self) {
        *self.inner.host.lock().expect("delivery host") = None;
        let entries: Vec<Arc<DeliveryEntry>> = self
            .inner
            .entries
            .lock()
            .expect("delivery admission")
            .drain()
            .map(|(_, entry)| entry)
            .collect();
        drop(entries);
        self.inner.tasks.close();
        self.inner.tasks.wait().await;
    }

    pub(crate) async fn begin(
        &self,
        fallback_ctx: &Ctx,
        fallback_activity: &Arc<ProcessActivity>,
    ) -> Option<PendingDelivery> {
        let (ctx, activity) = self
            .inner
            .host
            .lock()
            .expect("delivery host")
            .clone()
            .unwrap_or_else(|| (fallback_ctx.clone(), fallback_activity.clone()));
        let (admitted_tx, admitted_rx) = tokio::sync::oneshot::channel::<bool>();
        let token = CancellationToken::new();
        let wait = token.clone();
        let release = token.drop_guard();
        let task = self.inner.tasks.spawn(async move {
            let _ = ProcessActivity::keep_typed(&activity, &ctx, move || async move {
                let _ = admitted_tx.send(true);
                wait.cancelled().await;
            })
            .await;
        });
        if !admitted_rx.await.unwrap_or(false) {
            drop(release);
            let _ = task.await;
            return None;
        }
        Some(PendingDelivery {
            entry: Some(DeliveryEntry { release, task }),
        })
    }

    pub(crate) async fn attach(
        &self,
        run_id: String,
        mut pending: PendingDelivery,
    ) -> Arc<DeliveryEntry> {
        let entry = pending.entry.take().expect("pending delivery");
        let (kept, extra) = {
            let mut holds = self.inner.entries.lock().expect("delivery admission");
            if let Some(existing) = holds.get(&run_id) {
                (existing.clone(), Some(entry))
            } else {
                let entry = Arc::new(entry);
                holds.insert(run_id, entry.clone());
                (entry, None)
            }
        };
        if let Some(extra) = extra {
            extra.release().await;
        }
        kept
    }

    pub(crate) async fn reconcile(
        &self,
        active: &[Delivery],
        fallback_ctx: &Ctx,
        fallback_activity: &Arc<ProcessActivity>,
    ) {
        let stale: Vec<Arc<DeliveryEntry>> = {
            let mut holds = self.inner.entries.lock().expect("delivery admission");
            let remove: Vec<String> = holds
                .keys()
                .filter(|id| {
                    !active
                        .iter()
                        .any(|run| run.run_id == **id && run.state == DeliveryState::Delivering)
                })
                .cloned()
                .collect();
            remove
                .into_iter()
                .filter_map(|id| holds.remove(&id))
                .collect()
        };
        for entry in stale {
            release_delivery_entry(entry).await;
        }
        for run in active
            .iter()
            .filter(|run| run.state == DeliveryState::Delivering)
        {
            let present = self
                .inner
                .entries
                .lock()
                .expect("delivery admission")
                .contains_key(&run.run_id);
            if !present && let Some(pending) = self.begin(fallback_ctx, fallback_activity).await {
                self.attach(run.run_id.clone(), pending).await;
            }
        }
    }

    pub(crate) async fn settle(&self, run_id: &str) {
        let removed = self
            .inner
            .entries
            .lock()
            .expect("delivery admission")
            .remove(run_id);
        if let Some(entry) = removed {
            release_delivery_entry(entry).await;
        }
    }
}

pub(crate) async fn release_delivery_entry(entry: Arc<DeliveryEntry>) {
    if let Ok(entry) = Arc::try_unwrap(entry) {
        entry.release().await;
    }
}

pub(crate) struct SchedulerDeliveryHost {
    activity: Key<ProcessActivity>,
    deliveries: DeliveryHolds,
}

impl SchedulerDeliveryHost {
    pub(crate) fn new(names: &Names<'_>, deliveries: DeliveryHolds) -> rutis::Result<Self> {
        Ok(Self {
            activity: names.key()?,
            deliveries,
        })
    }
}

impl DynPlugin for SchedulerDeliveryHost {
    fn name(&self) -> &str {
        "SchedulerDeliveryHost"
    }

    fn injects(&self) -> Vec<TypeKey> {
        vec![self.activity.erase()]
    }

    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let activity = ctx.require_at(&self.activity)?;
            self.deliveries.bind(ctx.clone(), activity);
            let deliveries = self.deliveries.clone();
            ctx.effect(move || async move {
                deliveries.clear().await;
                Ok(())
            })?;
            Ok(Effect::Done)
        })
    }
}

pub struct SchedulerPlugin {
    activity: Key<ProcessActivity>,
    pub(crate) deliveries: DeliveryHolds,
    settings: Key<Settings>,
    files: Key<dim_app_server::plugin_files::PluginFiles>,
    methods: Key<ManagementMethods>,
    sessions: Key<dyn HostDispatch>,
    parts: Key<PartRegistry>,
    texts: Arc<crate::SchedulerTexts>,
    clock: Arc<dyn Clock>,
    #[cfg(feature = "testing")]
    testing: Option<crate::testing::TestingOptions>,
}

impl SchedulerPlugin {
    pub fn new(names: &Names<'_>, texts: Arc<crate::SchedulerTexts>) -> rutis::Result<Self> {
        Ok(Self {
            activity: names.key()?,
            deliveries: Default::default(),
            settings: names.key()?,
            files: names.key()?,
            methods: names.key()?,
            sessions: host_key("sessions"),
            parts: names.key()?,
            texts,
            clock: Arc::new(crate::clock::SystemClock),
            #[cfg(feature = "testing")]
            testing: None,
        })
    }

    #[cfg(feature = "testing")]
    pub fn new_with_testing(
        names: &Names<'_>,
        texts: Arc<crate::SchedulerTexts>,
        testing: crate::testing::TestingOptions,
    ) -> rutis::Result<Self> {
        Ok(Self {
            clock: testing.clock.clone(),
            testing: Some(testing),
            ..Self::new(names, texts)?
        })
    }
}

impl DynPlugin for SchedulerPlugin {
    fn name(&self) -> &str {
        "Scheduler"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![
            self.activity.erase(),
            self.settings.erase(),
            self.files.erase(),
            self.methods.erase(),
            self.sessions.erase(),
            self.parts.erase(),
        ]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let activity = ctx.require_at(&self.activity)?;
            let settings = ctx.require_at(&self.settings)?;
            let files = ctx.require_at(&self.files)?;
            let methods = ctx.require_at(&self.methods)?;
            let sessions = ctx.require_at(&self.sessions)?;
            let parts = ctx.require_at(&self.parts)?;
            let apply_ctx = ctx.clone();
            let apply_activity = activity.clone();
            let clock = self.clock.clone();
            let deliveries = self.deliveries.clone();
            let texts = self.texts.clone();
            #[cfg(feature = "testing")]
            let testing = self.testing.clone();
            ProcessActivity::keep_typed(&activity, ctx, || async move {
                dim_app_server::settings::register_typed::<crate::document::ScheduleDocument>(
                    &settings, &apply_ctx,
                )?;
                let shared = Arc::new(Shared {
                    ctx: apply_ctx.clone(),
                    activity: apply_activity.clone(),
                    clock,
                    deliveries,
                    sessions,
                    settings,
                    files,
                    pruning: tokio::sync::Mutex::new(()),
                    settling: tokio::sync::Mutex::new(()),
                    loops: tokio::sync::Mutex::new(()),
                    live_loops: std::sync::atomic::AtomicBool::new(false),
                    loop_lookup: std::sync::atomic::AtomicBool::new(false),
                    stop: apply_ctx.cancellation_token(),
                    tasks: TaskTracker::new(),
                    retention: Default::default(),
                    watch: crate::watch::Watchers::default(),
                    #[cfg(feature = "testing")]
                    holds: testing.as_ref().map(|testing| testing.holds.clone()),
                    #[cfg(feature = "testing")]
                    signals: testing.as_ref().map(|testing| testing.signals.clone()),
                });
                let cleanup = shared.clone();
                apply_ctx.effect(move || async move {
                    cleanup.stop.cancel();
                    cleanup.tasks.close();
                    cleanup.tasks.wait().await;
                    Ok(())
                })?;
                {
                    let shared = shared.clone();
                    apply_ctx
                        .listen::<SettingsChanged>()
                        .name(settings_changes(
                            crate::document::ScheduleDocument::NAMESPACE,
                        ))
                        .on(move |_, _| {
                            let shared = shared.clone();
                            async move {
                                shared.watch.jobs();
                                Ok(None)
                            }
                        })?;
                }
                let jobs = Arc::new(ScheduleJobs {
                    shared: shared.clone(),
                });
                apply_ctx.provide_as::<ScheduleJobs>(jobs.clone())?;
                apply_ctx.provide_at(host_key("scheduleJobs"), Arc::new(ScheduleJobsFace(jobs)))?;
                let loops = Arc::new(crate::loops::Loops {
                    shared: shared.clone(),
                });
                apply_ctx.provide_as::<crate::loops::Loops>(loops.clone())?;
                apply_ctx.provide_at(
                    host_key("loops"),
                    Arc::new(crate::loops::LoopsFace(loops.clone())),
                )?;
                ManagementMethods::register_handler(
                    &methods,
                    &apply_ctx,
                    NAMESPACE,
                    vec![
                        MethodDecl::new("schedule.list", false, Interruption::Report),
                        MethodDecl::new("schedule.save", true, Interruption::Drain),
                        MethodDecl::new("schedule.delete", true, Interruption::Drain),
                        MethodDecl::new("schedule.set_enabled", true, Interruption::Drain),
                        MethodDecl::new("schedule.history", false, Interruption::Report),
                        MethodDecl::new("schedule.run_now", true, Interruption::Drain),
                        MethodDecl {
                            progress: true,
                            ..MethodDecl::new("schedule.watch", false, Interruption::Report)
                        },
                    ],
                    handler(shared.clone()),
                )?;
                let active = runs::read(&shared.files).await.map_err(|error| {
                    rutis::Error::from(rutis::host::ErrorKind::PluginFailed(
                        format!("scheduler delivery history: {error}").into(),
                    ))
                })?;
                shared
                    .deliveries
                    .reconcile(&active, &apply_ctx, &apply_activity)
                    .await;
                let looped = crate::loops::read(&shared.files).await.map_err(|error| {
                    rutis::Error::from(rutis::host::ErrorKind::PluginFailed(
                        format!("scheduler loops: {error}").into(),
                    ))
                })?;
                loops.note_live(&looped);
                crate::engine::recover(
                    &shared,
                    active
                        .iter()
                        .filter(|run| run.has_stop_timer())
                        .cloned()
                        .collect(),
                );
                {
                    let startup = shared.clone();
                    let loops_startup = loops.clone();
                    shared.spawn(async move {
                        #[cfg(feature = "testing")]
                        if let Some(signals) = &startup.signals {
                            signals.startup_waiting();
                        }
                        if !startup.activated().await {
                            return;
                        }
                        crate::engine::settle_delivering(&startup).await;
                        note_loop_lookup(&startup, loops_startup.settle_delivering().await);
                    });
                }
                {
                    let owner = shared.clone();
                    shared.spawn(async move {
                        if !owner.activated().await {
                            return;
                        }
                        crate::engine::prune(owner).await;
                    });
                }
                parts.register(
                    &apply_ctx,
                    PartScope::Session,
                    "SchedulerSession",
                    move |mount| {
                        Ok(Some(Box::new(crate::SchedulerSession::new(
                            mount.names,
                            texts.description.clone(),
                        )?)))
                    },
                )?;
                let timer = shared.clone();
                shared.spawn(async move {
                    if !timer.activated().await {
                        return;
                    }
                    let mut ticks = 0u32;
                    loop {
                        let until = timer.now() + std::time::Duration::from_secs(1);
                        #[cfg(feature = "testing")]
                        if let Some(signals) = &timer.signals {
                            signals.timer_wait(u64::from(ticks), until);
                        }
                        if !timer.pause_until(until).await {
                            break;
                        }
                        if let Err(error) = crate::engine::tick(&timer).await {
                            tracing::warn!(%error, "scheduler tick failed");
                        }
                        if let Err(error) = loops.evaluate().await {
                            tracing::warn!(%error, "scheduler loop pass failed");
                        }
                        ticks += 1;
                        let minute = ticks.is_multiple_of(60);
                        if minute {
                            crate::engine::settle_delivering(&timer).await;
                        }
                        if minute || timer.loop_lookup_pending() {
                            note_loop_lookup(&timer, loops.settle_delivering().await);
                        }
                        if minute && timer.retention_pending() {
                            crate::engine::prune(timer.clone()).await;
                        }
                        #[cfg(feature = "testing")]
                        if let Some(signals) = &timer.signals {
                            signals.tick();
                        }
                    }
                });
                Ok(Effect::Done)
            })
            .await
            .map_err(|error| {
                rutis::Error::from(rutis::host::ErrorKind::PluginFailed(
                    error.to_string().into(),
                ))
            })?
        })
    }
}

pub(crate) struct Shared {
    pub(crate) ctx: Ctx,
    pub(crate) activity: Arc<ProcessActivity>,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) deliveries: DeliveryHolds,
    pub(crate) sessions: Arc<dyn HostDispatch>,
    pub(crate) settings: Arc<Settings>,
    pub(crate) files: Arc<PluginFiles>,
    pub(crate) pruning: tokio::sync::Mutex<()>,
    pub(crate) settling: tokio::sync::Mutex<()>,
    pub(crate) loops: tokio::sync::Mutex<()>,
    pub(crate) live_loops: std::sync::atomic::AtomicBool,
    pub(crate) loop_lookup: std::sync::atomic::AtomicBool,
    pub(crate) stop: CancellationToken,
    pub(crate) tasks: TaskTracker,
    pub(crate) retention: std::sync::atomic::AtomicBool,
    pub(crate) watch: crate::watch::Watchers,
    #[cfg(feature = "testing")]
    pub(crate) holds: Option<Arc<crate::testing::Holds>>,
    #[cfg(feature = "testing")]
    pub(crate) signals: Option<Arc<crate::testing::Signals>>,
}

pub(crate) fn admission_error(error: ProcessActivityError) -> SchedulerError {
    match error {
        ProcessActivityError::Paused { message } => {
            SchedulerError::new("service_reloading", message)
        }
        ProcessActivityError::Cancelled { message } => SchedulerError::new("cancelled", message),
        ProcessActivityError::WorkFailed { message, .. } => SchedulerError::new("failed", message),
    }
}

impl Shared {
    pub(crate) fn spawn(&self, task: impl Future<Output = ()> + Send + 'static) {
        if !self.stop.is_cancelled() {
            self.tasks.spawn(task);
        }
    }

    pub(crate) fn retention_pending(&self) -> bool {
        self.retention.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub(crate) fn loop_lookup_pending(&self) -> bool {
        self.loop_lookup.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub(crate) async fn default_branch(&self, session_id: &str) -> Result<String, SchedulerError> {
        let answer = crate::engine::sessions(
            self.sessions.as_ref(),
            "defaultBranchId",
            json!({ "sessionId": session_id }),
        )
        .await;
        let value = match answer {
            Ok(Ok(Some(value))) => value,
            Ok(Ok(None)) => {
                return Err(SchedulerError::new(
                    "service_unavailable",
                    "the sessions service answered no default branch",
                ));
            }
            Ok(Err(refusal)) => {
                let code = refusal.recorded();
                return Err(SchedulerError::new(
                    sessions_code(code),
                    format!("the Session's default branch was not read: {code}"),
                ));
            }
            Err(message) => return Err(SchedulerError::new("service_unavailable", message)),
        };
        value["defaultBranchId"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| {
                SchedulerError::new(
                    "service_unavailable",
                    "the sessions service answered no default branch",
                )
            })
    }

    pub(crate) async fn pause(&self, delay: std::time::Duration) -> bool {
        self.pause_until(self.now() + SignedDuration::try_from(delay).unwrap())
            .await
    }

    pub(crate) async fn pause_until(&self, until: Timestamp) -> bool {
        self.clock.wait_until(until, &self.stop).await
    }

    pub(crate) fn now(&self) -> Timestamp {
        self.clock.now()
    }

    pub(crate) async fn activated(&self) -> bool {
        tokio::select! {
            biased;
            _ = self.stop.cancelled() => false,
            activated = self.activity.activated() => activated,
        }
    }
}

fn sessions_code(code: &str) -> &'static str {
    match code {
        "session_closed" | "no_session" => "session_closed",
        "reloading" | "session_reloading" | "session_closing" => "service_reloading",
        _ => "service_unavailable",
    }
}

fn note_loop_lookup(shared: &Shared, answer: Result<Lookup, SchedulerError>) {
    let tick = match answer {
        Ok(Lookup::NextTick) => true,
        Ok(Lookup::Settled | Lookup::NextMinute) => false,
        Err(error) => {
            tracing::warn!(%error, "scheduler loop lookup pass failed");
            false
        }
    };
    shared
        .loop_lookup
        .store(tick, std::sync::atomic::Ordering::Release);
    #[cfg(feature = "testing")]
    if let Some(signals) = &shared.signals {
        signals.loop_lookup_done();
    }
}

fn handler(shared: Arc<Shared>) -> Handler {
    Arc::new(move |call, cancel, progress| {
        let MethodCall {
            method,
            params: value,
            origin,
        } = call;
        let shared = shared.clone();
        Box::pin(async move {
            dispatch(&shared, &method, value, origin.caller, progress, &cancel).await
        })
    })
}

impl From<SchedulerError> for RpcError {
    fn from(error: SchedulerError) -> Self {
        RpcError::service(error.code, error.message)
    }
}

fn read_failure(error: SettingsError) -> SchedulerError {
    match error {
        SettingsError::Invalid(_)
        | SettingsError::Document(_)
        | SettingsError::DocumentShape { .. } => SchedulerError::invalid_data(error.to_string()),
        error => SchedulerError::new("service_unavailable", error.to_string()),
    }
}

fn write_failure(error: SettingsError) -> SchedulerError {
    match error {
        SettingsError::Conflict => SchedulerError::new("schedule_conflict", error.to_string()),
        SettingsError::Invalid(_)
        | SettingsError::Document(_)
        | SettingsError::DocumentShape { .. } => {
            SchedulerError::new("schedule_invalid", error.to_string())
        }
        error => SchedulerError::new("service_unavailable", error.to_string()),
    }
}

pub(crate) async fn read_document(
    shared: &Shared,
    cancel: &CancellationToken,
) -> Result<
    dim_app_server::settings::SettingsSnapshot<crate::document::ScheduleDocument>,
    SchedulerError,
> {
    dim_app_server::settings::read_typed::<crate::document::ScheduleDocument>(
        &shared.settings,
        SettingsScope::User,
        cancel,
    )
    .await
    .map_err(read_failure)
}

async fn dispatch(
    shared: &Arc<Shared>,
    method: &str,
    value: Value,
    caller: Option<MethodCaller>,
    progress: Progress,
    cancel: &CancellationToken,
) -> Result<Value, RpcError> {
    match method {
        "schedule.watch" => {
            let _: ListParams = params(value)?;
            if let Some(caller) = caller {
                shared.watch.watch(caller, progress, cancel).await;
            }
            Ok(json!({}))
        }
        "schedule.list" => {
            let _: ListParams = params(value)?;
            Ok(list(shared, cancel).await?)
        }
        "schedule.save" => {
            let input: SaveParams = params(value)?;
            Ok(save(shared, input, cancel).await?)
        }
        "schedule.delete" => {
            let input: DeleteParams = params(value)?;
            Ok(delete(shared, input, cancel).await?)
        }
        "schedule.set_enabled" => {
            let input: SetEnabledParams = params(value)?;
            Ok(json!({ "job": set_enabled(shared, input, cancel).await?.reported() }))
        }
        "schedule.history" => {
            let input: HistoryParams = params(value)?;
            Ok(history(shared, input).await?)
        }
        "schedule.run_now" => {
            let input: RunNowParams = params(value)?;
            let run = crate::engine::accept(shared.clone(), &input.job_id).await?;
            Ok(serde_json::to_value(run).expect("deliveries serialize"))
        }
        _ => Err(RpcError::unknown_method()),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListParams {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SaveParams {
    job: ManagementPatch,
    #[serde(default)]
    revision: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ManagementPatch {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    schedule: Option<Schedule>,
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default)]
    target: Option<TargetInput>,
}

#[derive(Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum TargetInput {
    Session {
        session_id: String,
        #[serde(default)]
        branch_id: Option<String>,
        #[serde(default)]
        input_mode: InputMode,
    },
    Launch {
        cwd: String,
        #[serde(default)]
        agent_id: Option<String>,
        #[serde(default, deserialize_with = "dim_agent_types::optional_non_null")]
        model: Option<ModelId>,
        #[serde(default, deserialize_with = "dim_agent_types::optional_non_null")]
        reasoning_effort: Option<String>,
        #[serde(default)]
        policy: Option<PermissionPreset>,
        #[serde(default = "crate::document::default_max_run_minutes")]
        max_run_minutes: u32,
    },
}

impl TargetInput {
    async fn resolve(self, shared: &Shared) -> Result<Target, SchedulerError> {
        Ok(match self {
            Self::Session {
                session_id,
                branch_id,
                input_mode,
            } => {
                if session_id.is_empty() {
                    return Err(invalid("a session target needs a Session and a branch"));
                }
                Target::Session {
                    branch_id: match branch_id {
                        Some(branch_id) => branch_id,
                        None => shared.default_branch(&session_id).await?,
                    },
                    session_id,
                    input_mode,
                }
            }
            Self::Launch {
                cwd,
                agent_id,
                model,
                reasoning_effort,
                policy,
                max_run_minutes,
            } => Target::Launch {
                cwd,
                agent_id,
                model,
                reasoning_effort,
                policy,
                max_run_minutes,
            },
        })
    }
}

struct JobInput {
    name: String,
    schedule: Schedule,
    prompt: String,
    target: Option<Target>,
    enabled: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteParams {
    job_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetEnabledParams {
    job_id: String,
    enabled: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunNowParams {
    job_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HistoryParams {
    job_id: String,
    #[serde(default)]
    limit: Option<u32>,
}

fn not_found(job_id: &str) -> SchedulerError {
    SchedulerError::new("schedule_not_found", format!("no job {job_id}"))
}

pub(crate) fn window_after(shared: &Shared, job: &Job, runs: &[Delivery]) -> Timestamp {
    let last = runs
        .iter()
        .filter(|run| run.job_id == job.id)
        .filter_map(|run| canonical_instant(&run.window))
        .max();
    if last.is_none() && matches!(job.schedule, Schedule::At(_)) {
        return Timestamp::MIN;
    }
    last.or_else(|| {
        job.enabled_at
            .as_deref()
            .and_then(canonical_instant)
            .map(|anchor| anchor - SignedDuration::from_millis(1))
    })
    .unwrap_or_else(|| shared.now())
}

async fn list(shared: &Shared, cancel: &CancellationToken) -> Result<Value, SchedulerError> {
    let document = read_document(shared, cancel).await?.document;
    let runs = runs::read(&shared.files).await?;
    let jobs = document
        .jobs
        .iter()
        .map(|job| {
            let mut own: Vec<&Delivery> = runs.iter().filter(|run| run.job_id == job.id).collect();
            own.sort_by(|a, b| {
                b.created_at
                    .cmp(&a.created_at)
                    .then(b.run_id.cmp(&a.run_id))
            });
            let (next, issue) = match job.next_window(window_after(shared, job, &runs)) {
                Ok(next) => (next.map(stamp), None),
                Err(error) => (None, Some(error)),
            };
            let mut value = job.reported();
            value["next_window"] = json!(next);
            if let Some(issue) = issue {
                value["schedule_error"] = json!(issue);
            }
            value["last_run"] = own
                .first()
                .map(|run| serde_json::to_value(run).expect("deliveries serialize"))
                .unwrap_or(Value::Null);
            value
        })
        .collect::<Vec<_>>();
    Ok(json!({ "jobs": jobs, "launch_model_overrides": true }))
}

fn build_job(
    input: JobInput,
    previous: Option<&Job>,
    origin: Origin,
    now: Timestamp,
) -> Result<Job, SchedulerError> {
    let target = input
        .target
        .or_else(|| previous.and_then(|before| before.target.clone()));
    let policy_cap = previous.and_then(|before| before.policy_cap.clone());
    let enabled = input
        .enabled
        .unwrap_or_else(|| previous.is_none_or(|before| before.enabled));
    let enabled_at = match (enabled, previous) {
        (false, _) => None,
        (true, Some(before)) if before.enabled => before.enabled_at.clone(),
        (true, _) => Some(stamp(now)),
    };
    let job = Job {
        id: previous
            .map(|before| before.id.clone())
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
        name: input.name,
        schedule: input.schedule,
        prompt: input.prompt,
        target,
        disabled_reason: None,
        enabled,
        enabled_at,
        revision: previous.map_or(1, |before| before.revision + 1),
        created_by: previous
            .map(|before| before.created_by.clone())
            .unwrap_or(origin),
        mode: previous.and_then(|before| before.mode.clone()),
        session_id: previous.and_then(|before| before.session_id.clone()),
        cwd: previous.and_then(|before| before.cwd.clone()),
        model: previous.and_then(|before| before.model.clone()),
        agent_id: previous.and_then(|before| before.agent_id.clone()),
        policy: previous.and_then(|before| before.policy),
        policy_cap,
        max_run_minutes: previous.and_then(|before| before.max_run_minutes),
    };
    job.validate()
        .map_err(|error| SchedulerError::new("schedule_invalid", error.to_string()))?;
    Ok(job)
}

async fn release_owned_runs(shared: &Shared, job: &Job) -> Result<(), SchedulerError> {
    if job.mode != Some(Mode::Reuse) {
        return Ok(());
    }
    let Some(session_id) = job.session_id.clone() else {
        return Ok(());
    };
    #[cfg(feature = "testing")]
    if shared
        .holds
        .as_ref()
        .is_some_and(|holds| holds.take_release_failure())
    {
        return Err(SchedulerError::new("io", "injected release failure"));
    }
    let job_id = job.id.clone();
    runs::update(&shared.files, move |history| {
        let retire: HashSet<String> = history
            .iter()
            .filter(|run| {
                run.job_id == job_id
                    && run.session_origin == Some(SessionOrigin::Launch)
                    && run.session_id.as_deref() == Some(session_id.as_str())
            })
            .map(|run| run.run_id.clone())
            .collect();
        Ok((runs::retire_launch_ownership(history, &retire), ()))
    })
    .await?;
    Ok(())
}

async fn save_job(
    shared: &Shared,
    cancel: &CancellationToken,
    id: Option<&str>,
    expected: Option<u64>,
    origin: Origin,
    admit: impl FnOnce(&[Job]) -> Result<(), SchedulerError>,
    make: impl FnOnce(Option<&Job>) -> Result<JobInput, SchedulerError>,
) -> Result<(Job, Option<Job>), SchedulerError> {
    let snapshot = read_document(shared, cancel).await?;
    let mut document = snapshot.document;
    admit(&document.jobs)?;
    let position = id
        .map(|id| {
            document
                .jobs
                .iter()
                .position(|job| job.id == id)
                .ok_or_else(|| not_found(id))
        })
        .transpose()?;
    if let (Some(index), Some(expected)) = (position, expected)
        && document.jobs[index].revision != expected
    {
        return Err(SchedulerError::new(
            "schedule_conflict",
            format!("job revision is {}", document.jobs[index].revision),
        ));
    }
    let previous = position.map(|index| document.jobs[index].clone());
    let input = make(previous.as_ref())?;
    let job = build_job(input, previous.as_ref(), origin, shared.now())?;
    if let Some(Target::Launch {
        cwd,
        agent_id,
        model,
        reasoning_effort,
        ..
    }) = &job.target
        && (model.is_some() || reasoning_effort.is_some())
    {
        let request = LaunchModelRequest {
            cwd: cwd.clone(),
            agent: agent_id.clone(),
            model: model.clone(),
            reasoning_effort: reasoning_effort.clone(),
        };
        let answer = tokio::select! {
            _ = cancel.cancelled() => return Err(SchedulerError::new("service_reloading", "Launch model validation was interrupted")),
            answer = crate::engine::sessions(shared.sessions.as_ref(), "validateLaunchModel", json!(request)) => answer,
        };
        match answer {
            Ok(Ok(Some(Value::Null))) => {}
            Ok(Ok(_)) => {
                return Err(SchedulerError::new(
                    "service_unavailable",
                    "Launch model validation answered no result",
                ));
            }
            Ok(Err(refusal)) => {
                let code = match refusal.recorded() {
                    "rejected" | "agent_unknown" => "schedule_invalid",
                    code => sessions_code(code),
                };
                return Err(SchedulerError::new(code, refusal.message));
            }
            Err(message) => return Err(SchedulerError::new("service_unavailable", message)),
        }
    }
    match position {
        Some(index) => document.jobs[index] = job.clone(),
        None => document.jobs.push(job.clone()),
    }
    document.update_version();
    dim_app_server::settings::replace_typed(
        &shared.settings,
        SettingsScope::User,
        &snapshot.revision,
        document,
        cancel,
    )
    .await
    .map_err(write_failure)?;
    Ok((job, previous))
}

async fn save(
    shared: &Arc<Shared>,
    input: SaveParams,
    cancel: &CancellationToken,
) -> Result<Value, SchedulerError> {
    let id = input.job.id.clone();
    let target = match &input.job.target {
        Some(target) => Some(target.clone().resolve(shared).await?),
        None => None,
    };
    let (job, previous) = save_job(
        shared,
        cancel,
        id.as_deref(),
        input.revision,
        Origin::User,
        |_| Ok(()),
        move |previous| merge(previous, input.job, target),
    )
    .await?;
    if job.replaced_reuse_binding()
        && previous
            .as_ref()
            .is_none_or(|before| before.target != job.target)
        && let Err(error) = release_owned_runs(shared, &job).await
    {
        tracing::warn!(%error, "scheduler ownership release failed");
        shared.spawn(crate::engine::prune(shared.clone()));
    }
    Ok(json!({ "job": job.reported() }))
}

fn merge(
    previous: Option<&Job>,
    patch: ManagementPatch,
    target: Option<Target>,
) -> Result<JobInput, SchedulerError> {
    let ManagementPatch {
        name,
        schedule,
        prompt,
        enabled,
        ..
    } = patch;
    match previous {
        None => {
            let (Some(name), Some(schedule), Some(prompt), Some(target)) =
                (name, schedule, prompt, target)
            else {
                return Err(invalid(
                    "a new job needs a name, a schedule, a prompt and a target",
                ));
            };
            Ok(JobInput {
                name,
                schedule,
                prompt,
                target: Some(target),
                enabled,
            })
        }
        Some(before) => Ok(JobInput {
            name: name.unwrap_or_else(|| before.name.clone()),
            schedule: schedule.unwrap_or_else(|| before.schedule.clone()),
            prompt: prompt.unwrap_or_else(|| before.prompt.clone()),
            target: target.or_else(|| before.target.clone()),
            enabled,
        }),
    }
}

async fn delete(
    shared: &Arc<Shared>,
    input: DeleteParams,
    cancel: &CancellationToken,
) -> Result<Value, SchedulerError> {
    let snapshot = read_document(shared, cancel).await?;
    let mut document = snapshot.document;
    let index = document
        .jobs
        .iter()
        .position(|job| job.id == input.job_id)
        .ok_or_else(|| not_found(&input.job_id))?;
    let job = document.jobs[index].clone();
    if job.replaced_reuse_binding() {
        release_owned_runs(shared, &job).await?;
    }
    document.jobs.remove(index);
    document.update_version();
    dim_app_server::settings::replace_typed(
        &shared.settings,
        SettingsScope::User,
        &snapshot.revision,
        document,
        cancel,
    )
    .await
    .map_err(write_failure)?;
    shared.spawn(crate::engine::prune(shared.clone()));
    Ok(json!({ "job_id": input.job_id }))
}

async fn set_enabled(
    shared: &Shared,
    input: SetEnabledParams,
    cancel: &CancellationToken,
) -> Result<Job, SchedulerError> {
    let snapshot = read_document(shared, cancel).await?;
    let mut document = snapshot.document;
    let index = document
        .jobs
        .iter()
        .position(|job| job.id == input.job_id)
        .ok_or_else(|| not_found(&input.job_id))?;
    let now = shared.now();
    let job = &mut document.jobs[index];
    job.enabled_at = match (input.enabled, job.enabled) {
        (false, _) => None,
        (true, true) => job.enabled_at.take(),
        (true, false) => Some(stamp(now)),
    };
    job.enabled = input.enabled;
    if input.enabled {
        job.disabled_reason = None;
    }
    job.revision += 1;
    let job = job.clone();
    dim_app_server::settings::replace_typed(
        &shared.settings,
        SettingsScope::User,
        &snapshot.revision,
        document,
        cancel,
    )
    .await
    .map_err(write_failure)?;
    Ok(job)
}

async fn history(shared: &Shared, input: HistoryParams) -> Result<Value, SchedulerError> {
    let limit = input.limit.unwrap_or(DEFAULT_HISTORY_LIMIT);
    if !(1..=MAX_HISTORY_LIMIT).contains(&limit) {
        return Err(SchedulerError::new(
            "schedule_invalid",
            format!("limit must be between 1 and {MAX_HISTORY_LIMIT}"),
        ));
    }
    let mut own: Vec<Delivery> = runs::read(&shared.files)
        .await?
        .into_iter()
        .filter(|run| run.job_id == input.job_id)
        .collect();
    own.sort_by(|a, b| {
        b.created_at
            .cmp(&a.created_at)
            .then(b.run_id.cmp(&a.run_id))
    });
    own.truncate(limit as usize);
    Ok(json!({ "runs": own }))
}

pub struct ScheduleJobs {
    shared: Arc<Shared>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolRequest {
    action: ToolAction,
    #[serde(default)]
    job_id: Option<String>,
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    limit: Option<u32>,
    #[serde(default)]
    job: Option<JobPatch>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ToolAction {
    List,
    Get,
    Create,
    Update,
    Delete,
    SetEnabled,
    RunNow,
    History,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct JobPatch {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    schedule: Option<Schedule>,
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default)]
    input_mode: Option<InputMode>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Caller {
    pub session_id: String,
    pub branch_id: String,
    pub cwd: String,
}

pub struct JobReply {
    pub content: String,
    pub records: Value,
}

pub(crate) const PROMPT_PREVIEW_BYTES: usize = 4 * 1024;
const NAME_PREVIEW_BYTES: usize = 256;
const DETAIL_PREVIEW_BYTES: usize = 512;

fn invalid(message: &str) -> SchedulerError {
    SchedulerError::new("schedule_invalid", message)
}

fn tool_merge(
    previous: Option<&Job>,
    patch: JobPatch,
    caller: &Caller,
) -> Result<JobInput, SchedulerError> {
    let JobPatch {
        name,
        schedule,
        prompt,
        input_mode,
    } = patch;
    match previous {
        None => {
            let (Some(name), Some(schedule), Some(prompt)) = (name, schedule, prompt) else {
                return Err(invalid("a new job needs a name, a schedule and a prompt"));
            };
            Ok(JobInput {
                name,
                schedule,
                prompt,
                target: Some(Target::Session {
                    session_id: caller.session_id.clone(),
                    branch_id: caller.branch_id.clone(),
                    input_mode: input_mode.unwrap_or_default(),
                }),
                enabled: Some(true),
            })
        }
        Some(before) => {
            let target = match (input_mode, before.effective_target()) {
                (
                    Some(input_mode),
                    Some(Target::Session {
                        session_id,
                        branch_id,
                        ..
                    }),
                ) => Some(Target::Session {
                    session_id,
                    branch_id,
                    input_mode,
                }),
                _ => before.target.clone(),
            };
            Ok(JobInput {
                name: name.unwrap_or_else(|| before.name.clone()),
                schedule: schedule.unwrap_or_else(|| before.schedule.clone()),
                prompt: prompt.unwrap_or_else(|| before.prompt.clone()),
                target,
                enabled: Some(before.enabled),
            })
        }
    }
}

fn run_preview(run: &Value) -> Value {
    let mut run = run.clone();
    if let Some(detail) = run["detail"].as_str() {
        run["detail"] = json!(truncate(detail, DETAIL_PREVIEW_BYTES));
    }
    run
}

fn job_preview(job: &Job) -> Value {
    let mut value = job.reported();
    let prompt = truncate(&job.prompt, PROMPT_PREVIEW_BYTES);
    value["prompt_truncated"] = json!(prompt.len() < job.prompt.len());
    value["prompt"] = json!(prompt);
    value["name"] = json!(truncate(&job.name, NAME_PREVIEW_BYTES));
    value
}

impl ScheduleJobs {
    pub async fn call(
        &self,
        request: ToolRequest,
        caller: Caller,
    ) -> Result<JobReply, SchedulerError> {
        ProcessActivity::keep_typed(&self.shared.activity, &self.shared.ctx, || {
            Self::call_inner(self.shared.clone(), request, caller)
        })
        .await
        .map_err(admission_error)?
    }

    async fn call_inner(
        shared: Arc<Shared>,
        request: ToolRequest,
        caller: Caller,
    ) -> Result<JobReply, SchedulerError> {
        let shared_ref = &*shared;
        let cancel = CancellationToken::new();
        match request.action {
            ToolAction::Create | ToolAction::Update => {
                let patch = request.job.ok_or_else(|| invalid("job is required"))?;
                let id = match request.action {
                    ToolAction::Update => Some(
                        request
                            .job_id
                            .clone()
                            .ok_or_else(|| invalid("job_id is required"))?,
                    ),
                    _ => None,
                };
                let create = request.action == ToolAction::Create;
                let origin = Origin::Tool {
                    session_id: caller.session_id.clone(),
                    branch_id: caller.branch_id.clone(),
                };
                let session_id = caller.session_id.clone();
                let (job, _previous) = save_job(
                    shared_ref,
                    &cancel,
                    id.as_deref(),
                    None,
                    origin,
                    move |jobs| {
                        if !create {
                            return Ok(());
                        }
                        let own = jobs
                            .iter()
                            .filter(|job| {
                                matches!(
                                    &job.created_by,
                                    Origin::Tool { session_id: saved, .. } if *saved == session_id
                                )
                            })
                            .count();
                        if own >= MAX_TOOL_JOBS_PER_SESSION {
                            return Err(invalid("a Session may save at most 16 jobs"));
                        }
                        Ok(())
                    },
                    move |previous| tool_merge(previous, patch, &caller),
                )
                .await?;
                Ok(JobReply {
                    content: json!({ "job": job_preview(&job) }).to_string(),
                    records: json!({ "job": job.reported() }),
                })
            }
            ToolAction::Get => {
                let job_id = request
                    .job_id
                    .ok_or_else(|| invalid("job_id is required"))?;
                let document = read_document(shared_ref, &cancel).await?.document;
                let job = document
                    .jobs
                    .iter()
                    .find(|job| job.id == job_id)
                    .ok_or_else(|| not_found(&job_id))?;
                Ok(JobReply {
                    content: json!({ "job": job_preview(job) }).to_string(),
                    records: json!({ "job": job.reported() }),
                })
            }
            ToolAction::List => {
                let value = list(shared_ref, &cancel).await?;
                let jobs = value["jobs"].as_array().into_iter().flatten().map(|job| {
                    let mut job = job.clone();
                    if let Some(object) = job.as_object_mut() {
                        object.remove("prompt");
                    }
                    if let Some(name) = job["name"].as_str() {
                        job["name"] = json!(truncate(name, NAME_PREVIEW_BYTES));
                    }
                    if let Some(issue) = job["schedule_error"].as_str() {
                        job["schedule_error"] = json!(truncate(issue, DETAIL_PREVIEW_BYTES));
                    }
                    if !job["last_run"].is_null() {
                        job["last_run"] = run_preview(&job["last_run"]);
                    }
                    job
                });
                Ok(JobReply {
                    content: json!({ "jobs": jobs.collect::<Vec<_>>() }).to_string(),
                    records: value,
                })
            }
            ToolAction::Delete => {
                let job_id = request
                    .job_id
                    .ok_or_else(|| invalid("job_id is required"))?;
                let value = delete(&shared, DeleteParams { job_id }, &cancel).await?;
                Ok(JobReply {
                    content: value.to_string(),
                    records: value,
                })
            }
            ToolAction::SetEnabled => {
                let job_id = request
                    .job_id
                    .ok_or_else(|| invalid("job_id is required"))?;
                let enabled = request
                    .enabled
                    .ok_or_else(|| invalid("enabled is required"))?;
                let job =
                    set_enabled(shared_ref, SetEnabledParams { job_id, enabled }, &cancel).await?;
                Ok(JobReply {
                    content: json!({ "job": job_preview(&job) }).to_string(),
                    records: json!({ "job": job.reported() }),
                })
            }
            ToolAction::History => {
                let job_id = request
                    .job_id
                    .ok_or_else(|| invalid("job_id is required"))?;
                let value = history(
                    shared_ref,
                    HistoryParams {
                        job_id,
                        limit: request.limit,
                    },
                )
                .await?;
                let runs = value["runs"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(run_preview);
                Ok(JobReply {
                    content: json!({ "runs": runs.collect::<Vec<_>>() }).to_string(),
                    records: value,
                })
            }
            ToolAction::RunNow => {
                let job_id = request
                    .job_id
                    .ok_or_else(|| invalid("job_id is required"))?;
                let run = crate::engine::accept(shared, &job_id).await?;
                let value = serde_json::to_value(&run).expect("deliveries serialize");
                Ok(JobReply {
                    content: run_preview(&value).to_string(),
                    records: value,
                })
            }
        }
    }
}

pub(crate) fn truncate(text: &str, limit: usize) -> &str {
    if text.len() <= limit {
        return text;
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

pub(crate) struct ScheduleJobsFace(Arc<ScheduleJobs>);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct JobRequestWire {
    action: ToolAction,
    #[serde(default, rename = "job_id")]
    job_id: Option<String>,
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    limit: Option<u32>,
    #[serde(default)]
    job: Option<JobPatch>,
    caller: Caller,
}

impl HostDispatch for ScheduleJobsFace {
    fn methods(&self) -> Option<Value> {
        Some(json!({ "call": "async" }))
    }

    fn invoke(&self, method: &str, args: BridgeValue) -> Reply {
        if method != "call" {
            return Err(BridgeError::value(format!(
                "unknown scheduleJobs method {method}"
            )));
        }
        let (request, cancelled) = match face_arguments::<JobRequestWire>(args, "schedule_invalid")
        {
            Ok(args) => args,
            Err(error) => return face_failure(error),
        };
        let jobs = self.0.clone();
        let interruptible = matches!(
            request.action,
            ToolAction::List | ToolAction::Get | ToolAction::History
        );
        Ok(face_call(
            &jobs.shared.clone(),
            cancelled,
            interruptible,
            async move {
                let reply = jobs
                    .call(
                        ToolRequest {
                            action: request.action,
                            job_id: request.job_id,
                            enabled: request.enabled,
                            limit: request.limit,
                            job: request.job,
                        },
                        request.caller,
                    )
                    .await?;
                Ok(json!({ "content": reply.content, "records": reply.records }))
            },
        ))
    }
}

pub(crate) fn face_arguments<T: DeserializeOwned>(
    args: BridgeValue,
    code: &'static str,
) -> Result<(T, Option<Reference>), SchedulerError> {
    let invalid = |error: String| SchedulerError::new(code, error);
    let mut args = args
        .list()
        .map_err(|error| invalid(error.to_string()))?
        .into_iter();
    let request = args
        .next()
        .ok_or_else(|| invalid("request is required".into()))?;
    let cancelled = match args.next() {
        None | Some(BridgeValue::Signal) => None,
        Some(BridgeValue::Reference(reference)) if reference.is_future() => Some(reference),
        Some(_) => return Err(invalid("expected a cancellation signal or promise".into())),
    };
    if args.next().is_some() {
        return Err(invalid("too many arguments".into()));
    }
    let request = request.json().map_err(|error| invalid(error.to_string()))?;
    Ok((
        serde_json::from_value(request).map_err(|error| invalid(error.to_string()))?,
        cancelled,
    ))
}

pub(crate) fn face_failure(error: SchedulerError) -> Reply {
    Ok(json!({"code": error.code, "message": error.message}).into())
}

pub(crate) fn face_call(
    shared: &Arc<Shared>,
    cancelled: Option<Reference>,
    interruptible: bool,
    operation: impl Future<Output = Result<serde_json::Value, SchedulerError>> + Send + 'static,
) -> BridgeValue {
    let cancel = shared.stop.child_token();
    let guard = cancel.clone().drop_guard();
    let stopped = cancel.clone();
    let shared = shared.clone();
    BridgeValue::cancellable_future(async move {
        let _guard = guard;
        let signal = async {
            match cancelled {
                Some(reference) => {
                    let _ = reference.wait_async().await;
                }
                None => std::future::pending::<()>().await,
            }
        };
        let task = async move {
            let task = shared.tasks.spawn(async move {
                if stopped.is_cancelled() {
                    return Err(SchedulerError::new("cancelled", "call cancelled before handover"));
                }
                if interruptible {
                    tokio::select! {
                        biased;
                        _ = stopped.cancelled() => Err(SchedulerError::new("cancelled", "call cancelled")),
                        result = operation => result,
                    }
                } else {
                    operation.await
                }
            });
            task.await
        };
        let mut task = std::pin::pin!(task);
        let result = tokio::select! {
            biased;
            _ = signal => {
                cancel.cancel();
                task.await
            }
            result = &mut task => result,
        };
        match result {
            Ok(Ok(reply)) => Ok(reply.into()),
            Ok(Err(error)) => face_failure(error),
            Err(error) => Err(BridgeError::value(error.to_string())),
        }
    })
}
