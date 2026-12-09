use crate::ServerError;
use rutis::host::BoxFuture;
use rutis::{Ctx, Plugin};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

type ShutdownReply = Box<dyn FnOnce(bool) -> BoxFuture<'static, ()> + Send>;

pub struct ProcessActivity {
    count: Arc<AtomicUsize>,
    foreign: Mutex<ActivityState>,
    ready: watch::Receiver<bool>,
    shutdown: CancellationToken,
}

const PAUSED: usize = 1 << (usize::BITS - 1);

#[derive(Default)]
struct ActivityState {
    next: u64,
    holds: std::collections::HashMap<u64, ProcessHold>,
}

impl Default for ProcessActivity {
    fn default() -> Self {
        Self::observing(watch::channel(true).1, CancellationToken::new())
    }
}

impl ProcessActivity {
    fn observing(ready: watch::Receiver<bool>, shutdown: CancellationToken) -> Self {
        Self {
            count: Default::default(),
            foreign: Default::default(),
            ready,
            shutdown,
        }
    }
}

#[rutis::service]
impl ProcessActivity {
    pub async fn activated(&self) -> bool {
        let mut ready = self.ready.clone();
        tokio::select! {
            biased;
            _ = self.shutdown.cancelled() => false,
            result = ready.wait_for(|ready| *ready) => result.is_ok(),
        }
    }

    #[must_use = "dropping the hold releases admission"]
    #[rutis::service(skip)]
    pub fn take_hold(&self) -> Option<ProcessHold> {
        self.count
            .try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count & PAUSED == 0).then_some(count + 1)
            })
            .ok()?;
        Some(ProcessHold(self.count.clone()))
    }

    pub fn hold(&self) -> Option<u64> {
        let hold = self.take_hold()?;
        let mut state = self.foreign.lock().expect("process activity");
        state.next += 1;
        let id = state.next;
        state.holds.insert(id, hold);
        Some(id)
    }

    pub fn release(&self, id: u64) -> bool {
        self.foreign
            .lock()
            .expect("process activity")
            .holds
            .remove(&id)
            .is_some()
    }

    #[rutis::service(skip)]
    pub(crate) fn pause(&self) -> Option<ProcessPause> {
        self.count
            .compare_exchange(0, PAUSED, Ordering::AcqRel, Ordering::Acquire)
            .ok()?;
        Some(ProcessPause(Some(self.count.clone())))
    }
}

pub struct ProcessHold(Arc<AtomicUsize>);

impl Drop for ProcessHold {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

pub(crate) struct ProcessPause(Option<Arc<AtomicUsize>>);

impl ProcessPause {
    fn commit(mut self) {
        self.0.take();
    }
}

impl Drop for ProcessPause {
    fn drop(&mut self) {
        if let Some(count) = &self.0 {
            count.store(0, Ordering::Release);
        }
    }
}

pub struct ServerControl {
    ready: watch::Sender<bool>,
    shutdown: CancellationToken,
    force: AtomicBool,
    fault: Mutex<Option<ServerError>>,
    shutdown_replies: Mutex<Vec<ShutdownReply>>,
    pub(crate) activity: Arc<ProcessActivity>,
    paused: Mutex<Vec<dim_agent_runtime::SessionPause>>,
}
impl ServerControl {
    fn new() -> Self {
        Self::with_shutdown(CancellationToken::new())
    }
    fn with_shutdown(shutdown: CancellationToken) -> Self {
        let (ready, activity_ready) = watch::channel(false);
        let activity = Arc::new(ProcessActivity::observing(activity_ready, shutdown.clone()));
        Self {
            ready,
            shutdown,
            force: AtomicBool::new(false),
            fault: Mutex::new(None),
            shutdown_replies: Mutex::new(Vec::new()),
            activity,
            paused: Mutex::new(Vec::new()),
        }
    }
    pub(crate) fn keep_paused(
        &self,
        pause: ProcessPause,
        sessions: Vec<dim_agent_runtime::SessionPause>,
    ) {
        *self.paused.lock().expect("process pause") = sessions;
        pause.commit();
    }
    pub(crate) fn defer_shutdown_reply(&self, reply: ShutdownReply) {
        self.shutdown_replies
            .lock()
            .expect("shutdown replies")
            .push(reply);
    }
    pub(crate) async fn complete_shutdown(&self, success: bool) {
        self.paused.lock().expect("process pause").clear();
        let replies = std::mem::take(&mut *self.shutdown_replies.lock().expect("shutdown replies"));
        futures_util::future::join_all(replies.into_iter().map(|reply| reply(success))).await;
    }
    pub(crate) fn open(&self) {
        self.ready.send_replace(true);
    }
    pub(crate) async fn opened(&self) -> bool {
        self.activity.activated().await
    }
    pub(crate) fn is_ready(&self) -> bool {
        *self.ready.borrow() && !self.shutdown.is_cancelled()
    }
    pub(crate) fn shutdown(&self) -> &CancellationToken {
        &self.shutdown
    }
    pub(crate) fn force(&self) {
        self.force.store(true, Ordering::Release);
    }
    pub(crate) fn forced(&self) -> bool {
        self.force.load(Ordering::Acquire)
    }
    pub(crate) fn fail(&self, error: ServerError) {
        self.fault
            .lock()
            .expect("server fault")
            .get_or_insert(error);
        self.shutdown.cancel();
    }
    pub(crate) fn take_fault(&self) -> Option<ServerError> {
        self.fault.lock().expect("server fault").take()
    }
}

#[derive(Clone)]
pub(crate) struct ServerControlPlugin(pub Arc<ServerControl>);
impl ServerControlPlugin {
    pub fn new() -> Self {
        Self(Arc::new(ServerControl::new()))
    }
    #[cfg(feature = "testing")]
    pub fn with_shutdown(shutdown: CancellationToken) -> Self {
        Self(Arc::new(ServerControl::with_shutdown(shutdown)))
    }
}
impl Plugin for ServerControlPlugin {
    type Deps = ();
    fn name(&self) -> &str {
        "ServerControl"
    }
    async fn apply(&self, ctx: &Ctx, (): Self::Deps) -> rutis::Result {
        ctx.provide_as::<ProcessActivity>(self.0.activity.clone())?;
        ctx.provide_as::<ServerControl>(self.0.clone())?;
        Ok(())
    }
}

#[cfg(feature = "testing")]
#[derive(Debug, Default)]
pub struct PublicationHold {
    pub waiting: tokio::sync::Notify,
    pub release: tokio::sync::Notify,
    pub shutdown: CancellationToken,
}

#[cfg(feature = "testing")]
impl PublicationHold {
    pub async fn wait(&self) {
        self.waiting.notify_one();
        tokio::select! {
            _ = self.shutdown.cancelled() => {}
            _ = self.release.notified() => {}
        }
    }

    pub fn release(&self) {
        self.release.notify_one();
    }
}

#[cfg(feature = "testing")]
#[derive(Default)]
pub struct AssemblyProbe {
    provider_reached: tokio::sync::Notify,
    provider_release: tokio::sync::Notify,
    agents_applied: tokio::sync::Notify,
}

#[cfg(feature = "testing")]
impl std::fmt::Debug for AssemblyProbe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AssemblyProbe").finish()
    }
}

#[cfg(feature = "testing")]
impl AssemblyProbe {
    pub async fn provider_reached(&self) {
        self.provider_reached.notified().await;
    }

    pub fn release_provider(&self) {
        self.provider_release.notify_one();
    }

    pub async fn agents_applied(&self) {
        self.agents_applied.notified().await;
    }

    pub(crate) async fn hold_provider(&self) {
        self.provider_reached.notify_one();
        self.provider_release.notified().await;
    }

    pub(crate) fn note_agents_applied(&self) {
        self.agents_applied.notify_one();
    }
}
