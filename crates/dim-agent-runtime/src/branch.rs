use crate::*;
use dim_agent_types::{AgentEvent, InputMessageData};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio::sync::watch;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BranchStatus {
    pub running: bool,
    pub stopping: bool,
    pub closed: bool,
    pub failure: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputCommit {
    Written,
    Existing,
}

#[derive(Clone)]
pub struct Branch(pub(crate) Arc<BranchRuntime>);
impl Branch {
    pub fn id(&self) -> &str {
        self.0.id()
    }
    pub fn is_closing(&self) -> bool {
        self.0.is_closing()
    }
    pub fn ended(&self) -> bool {
        self.0.ended()
    }
    pub fn state(&self) -> Result<BranchStatus> {
        self.0.state()
    }
    pub fn watch(&self) -> watch::Receiver<()> {
        self.0.watch()
    }
    pub fn dispatch(&self) -> crate::core::DispatchSnapshot {
        self.0.dispatch()
    }
    pub fn publication(&self) -> Publication {
        Publication(self.0.timeline().clone())
    }
    pub async fn input(&self, data: InputMessageData) -> Result<Arc<AgentEvent>> {
        self.0.input(data).await
    }
    pub async fn input_if_head(
        &self,
        data: InputMessageData,
        head: u64,
    ) -> Result<Option<Arc<AgentEvent>>> {
        self.0.input_if_head(data, head).await
    }
    pub async fn inputs(&self, inputs: Vec<InputMessageData>) -> Result<Vec<Arc<AgentEvent>>> {
        self.0.inputs(inputs).await
    }
    pub async fn lookup(&self, id: &str) -> Result<Option<Arc<AgentEvent>>> {
        self.0.lookup(id).await
    }
    pub fn interrupt(&self, reason: String) -> Result<u64> {
        self.0.interrupt(reason)
    }
    pub fn stop(&self, reason: String) -> BoxFuture<'static, Result<u64>> {
        self.0.stop(reason)
    }
    pub fn close(&self) -> BoxFuture<'static, Result<()>> {
        self.0.close()
    }
    pub async fn idle(&self) -> Result<u64> {
        self.0.idle().await
    }
    pub async fn configure(&self, update: ConfigureUpdate) -> Result<ConfigureOutcome> {
        self.0.configure(update).await
    }
    pub fn get<S: Clone + Send + Sync + 'static>(&self) -> Option<S> {
        self.0.state_cell::<S>().map(|s| s.get())
    }
    pub fn on<S: Clone + Send + Sync + 'static>(&self) -> Option<watch::Receiver<S>> {
        self.0.state_cell::<S>().map(|s| s.subscribe())
    }
    pub fn service<T: ?Sized + PublicService>(&self) -> Result<Arc<T>> {
        self.0.public::<T>()
    }
    pub fn diagnostics(&self) -> rutis::host::diagnostics::RuntimeDiagnostics {
        self.0.diagnostics()
    }
    pub fn sequence(&self) -> u64 {
        self.0.timeline().sequence()
    }
    pub async fn batch_end(&self, sequence: u64) -> Result<()> {
        self.0.timeline().batch_end(sequence).await
    }
    pub async fn query(&self, query: TimelineQuery) -> Result<TimelineQueryReply> {
        if query.include_publishing {
            return Err(AgentError::InvalidInput(
                "a facade read stops at the published head".into(),
            ));
        }
        self.0.timeline().query(query).await
    }
}
