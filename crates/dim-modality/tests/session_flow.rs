//! The Session side of [#2242]: one `modality` tool over the `modalityTasks`
//! data face, its declaration, permission tiers, read boundary and failure
//! vocabulary.
//!
//! [#2242]: https://github.com/arcships/dim/issues/2242
use dim_agent_capabilities::adapters::MockTools;
use dim_agent_capabilities::file_access::{FileAccessFacts, FileFacts, ReadFileAccessFacts};
use dim_agent_capabilities::host::{
    HostFuture, ModalityConnection, ModelChunk, ModelConnection, ModelDriver, ModelStopReason,
    ModelStream,
};
use dim_agent_capabilities::{defaults, host::ToolDriver};
use dim_agent_runtime::{AgentBuilder, AgentConfig, Feature, Names, SessionConfig};
use dim_agent_types::grant::GrantMode;
use dim_agent_types::{
    CatalogCapabilities, FileAccess, MessageContent, MessagePart, ModelId, ModelRequest,
    PermissionPolicy, PermissionPreset, Role, ToolCall, ToolContent, ToolDefinition,
};
use dim_app_server::{RunningServer, ServerConfig, serve};
use dim_modality::{
    AdapterError, AdapterFuture, AdapterOperation, AdapterOutput, Job, JobFile, ModalityAdapter,
    ModalityAdapterService, RealtimeEvent, RealtimeFrame, RealtimeOpened, RemoteCancel, Submitted,
};
use rutis::Ctx;
use rutis::Plugin;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use rutis_bridge::session::{HostDispatch, Value as BridgeValue, decode_value, host_key, settle};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio_util::sync::CancellationToken;

const PROVIDER: &str = "018ec73f-0000-7000-8000-0000000000cc";
const OPERATIONS: [&str; 3] = ["image.generate", "speech.transcribe", "video.generate"];

// ---------------------------------------------------------------------------
// A scripted model: queued tool batches, then text; keeps every request.
// ---------------------------------------------------------------------------
#[derive(Default)]
struct Script {
    batches: Mutex<VecDeque<Vec<ToolCall>>>,
    requests: Mutex<Vec<Arc<ModelRequest>>>,
}
impl Script {
    fn push(&self, calls: Vec<ToolCall>) {
        self.batches.lock().unwrap().push_back(calls);
    }
    fn count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }
    fn tool_names(&self) -> Vec<String> {
        self.requests
            .lock()
            .unwrap()
            .last()
            .and_then(|request| request.tools.as_ref())
            .map(|tools| tools.iter().map(|tool| tool.name.clone()).collect())
            .unwrap_or_default()
    }
    fn tool(&self, name: &str) -> Option<ToolDefinition> {
        self.requests
            .lock()
            .unwrap()
            .last()
            .and_then(|request| request.tools.as_ref())
            .and_then(|tools| tools.iter().find(|tool| tool.name == name).cloned())
    }
    fn tool_results(&self) -> Vec<MessageContent> {
        self.requests
            .lock()
            .unwrap()
            .last()
            .map(|request| {
                request
                    .messages
                    .iter()
                    .filter(|message| message.role == Role::ToolResult)
                    .map(|message| message.content.clone())
                    .collect()
            })
            .unwrap_or_default()
    }
}
impl ModelDriver for Script {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        _: ModelConnection,
        _: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        Box::pin(async move {
            self.requests.lock().unwrap().push(request);
            let id = format!("m{}", self.count());
            let mut chunks = vec![Ok(ModelChunk::MessageStart {
                message_id: id.clone(),
            })];
            let reason = match self.batches.lock().unwrap().pop_front() {
                Some(calls) => {
                    for call in calls {
                        chunks.push(Ok(ModelChunk::ToolStart {
                            id: call.id.clone(),
                            name: call.name.clone(),
                        }));
                        chunks.push(Ok(ModelChunk::ToolUse(call)));
                    }
                    ModelStopReason::ToolUse
                }
                None => {
                    chunks.push(Ok(ModelChunk::Text("done".into())));
                    chunks.push(Ok(ModelChunk::TextEnd));
                    ModelStopReason::EndTurn
                }
            };
            chunks.push(Ok(ModelChunk::MessageStop {
                message_id: id,
                reason,
            }));
            Ok(Box::pin(futures_util::stream::iter(chunks)) as ModelStream)
        })
    }
}

// ---------------------------------------------------------------------------
// A fixture adapter: image generation, transcription and video generation.
// ---------------------------------------------------------------------------
#[derive(Default)]
struct FixtureAdapter {
    jobs: Mutex<Vec<Job>>,
    /// A video task's remote cancellation is unsupported, as the relay's is.
    remote_unsupported: Mutex<bool>,
    /// A transcription's text.
    text: Mutex<Option<String>>,
    /// Held `wait` calls stay pending until this fires.
    hold: Mutex<Option<CancellationToken>>,
}
impl FixtureAdapter {
    fn jobs(&self) -> Vec<Job> {
        self.jobs.lock().unwrap().clone()
    }
    fn hold(&self) {
        *self.hold.lock().unwrap() = Some(CancellationToken::new());
    }
    fn release(&self) {
        if let Some(hold) = self.hold.lock().unwrap().take() {
            hold.cancel();
        }
    }
    fn job(&self, task_id: &str) -> Option<Job> {
        self.jobs
            .lock()
            .unwrap()
            .iter()
            .find(|job| job.task_id == task_id)
            .cloned()
    }
}
impl ModalityAdapter for FixtureAdapter {
    fn available(&self) -> bool {
        true
    }
    fn categories(&self) -> Vec<String> {
        vec!["image".into(), "speech".into(), "video".into()]
    }
    fn operations(
        &self,
        _: &ModelId,
        _: Option<dim_agent_types::ModelProtocol>,
    ) -> Vec<AdapterOperation> {
        OPERATIONS
            .iter()
            .map(|id| {
                let (category, operation) = id.split_once('.').unwrap();
                AdapterOperation {
                    category: category.into(),
                    operation: operation.into(),
                    params_schema: json!({}),
                }
            })
            .collect()
    }
    fn submit(
        &self,
        job: Job,
        _: ModalityConnection,
        _: CancellationToken,
    ) -> AdapterFuture<'_, Submitted> {
        let handle = format!("handle-{}", job.task_id);
        self.jobs.lock().unwrap().push(job);
        Box::pin(async move {
            Ok(Submitted {
                remote_handle: Some(handle),
            })
        })
    }
    fn wait(
        &self,
        task_id: &str,
        _: Option<&str>,
        _: ModalityConnection,
        _: dim_modality::ProgressSink,
        cancel: CancellationToken,
    ) -> AdapterFuture<'_, AdapterOutput> {
        let hold = self.hold.lock().unwrap().clone();
        let text = self.text.lock().unwrap().clone();
        let job = self.job(task_id);
        Box::pin(async move {
            if let Some(hold) = hold {
                tokio::select! {
                    _ = hold.cancelled() => {}
                    _ = cancel.cancelled() => return Err(AdapterError::unavailable("cancelled")),
                }
            }
            let Some(job) = job else {
                return Err(AdapterError::provider_error("unknown task"));
            };
            let (name, media_type, body, data) = match text {
                Some(text) => (
                    "transcript.txt".to_owned(),
                    "text/plain".to_owned(),
                    text.clone().into_bytes(),
                    Some(json!({ "text": text })),
                ),
                None => (
                    "image-1.png".to_owned(),
                    "image/png".to_owned(),
                    b"fixture image".to_vec(),
                    None,
                ),
            };
            let path = job.work_dir.join(&name);
            std::fs::write(&path, body)
                .map_err(|error| AdapterError::provider_error(error.to_string()))?;
            Ok(AdapterOutput {
                files: vec![JobFile {
                    name,
                    media_type,
                    path,
                }],
                data,
            })
        })
    }
    fn cancel_remote(&self, _: &str, _: ModalityConnection) -> AdapterFuture<'_, RemoteCancel> {
        let unsupported = *self.remote_unsupported.lock().unwrap();
        Box::pin(async move {
            Ok(if unsupported {
                RemoteCancel::Unsupported
            } else {
                RemoteCancel::Cancelled
            })
        })
    }
    fn realtime_open(
        &self,
        _: ModalityConnection,
        _: Value,
        _: tokio::sync::mpsc::Sender<RealtimeEvent>,
        _: CancellationToken,
    ) -> AdapterFuture<'_, RealtimeOpened> {
        Box::pin(async { Err(AdapterError::unavailable("no realtime")) })
    }
    fn realtime_send(
        &self,
        _: &str,
        _: RealtimeFrame,
        _: CancellationToken,
    ) -> AdapterFuture<'_, ()> {
        Box::pin(async { Err(AdapterError::unavailable("no realtime")) })
    }
    fn realtime_close(&self, _: &str) -> AdapterFuture<'_, ()> {
        Box::pin(async { Err(AdapterError::unavailable("no realtime")) })
    }
}

struct FixturePlugin(Arc<FixtureAdapter>);
impl Plugin for FixturePlugin {
    type Deps = ();
    fn name(&self) -> &str {
        "SessionFlowModality"
    }
    async fn apply(&self, ctx: &Ctx, (): ()) -> rutis::Result {
        ctx.provide(ModalityAdapterService(self.0.clone()))?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// A test file-access fact source: the workspace, and nothing else.
// ---------------------------------------------------------------------------
struct WorkspaceFacts(PathBuf);
impl ReadFileAccessFacts for WorkspaceFacts {
    fn facts(
        &self,
        _: &str,
        _: FileAccess,
        path: &Path,
        _: GrantMode,
        _: CancellationToken,
    ) -> HostFuture<'_, FileFacts> {
        let workspace = self.0.clone();
        let path = path.to_owned();
        Box::pin(async move {
            Ok(FileFacts {
                workspace: path.starts_with(&workspace),
                system: false,
                owned: false,
                grant: false,
                discovery_error: None,
            })
        })
    }
    fn workspace_roots(&self, _: &Path, _: CancellationToken) -> HostFuture<'_, Vec<PathBuf>> {
        Box::pin(async { Ok(vec![self.0.clone()]) })
    }
}

struct FactsPart {
    service: Key<FileAccessFacts>,
    facts: Arc<dyn ReadFileAccessFacts>,
}
impl FactsPart {
    fn new(names: &Names<'_>, facts: Arc<dyn ReadFileAccessFacts>) -> rutis::Result<Self> {
        Ok(Self {
            service: names.key()?,
            facts,
        })
    }
}
impl DynPlugin for FactsPart {
    fn name(&self) -> &str {
        "SessionFlowFacts"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            ctx.provide_at(
                self.service.clone(),
                Arc::new(FileAccessFacts(self.facts.clone())),
            )?;
            Ok(Effect::Done)
        })
    }
}

// ---------------------------------------------------------------------------
// The face probe: records the process context so a test can call
// `modalityTasks` over its wire form, without naming the owner's type.
// ---------------------------------------------------------------------------
struct FaceProbe(Arc<Mutex<Option<Ctx>>>);
impl Plugin for FaceProbe {
    type Deps = ();
    fn name(&self) -> &str {
        "SessionFlowFaceProbe"
    }
    async fn apply(&self, ctx: &Ctx, (): ()) -> rutis::Result {
        *self.0.lock().unwrap() = Some(ctx.clone());
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// The wire client: newline JSON-RPC over the Unix socket.
// ---------------------------------------------------------------------------
struct Client {
    stream: BufReader<UnixStream>,
    /// Bytes of a frame whose newline has not arrived yet: a cancelled read
    /// keeps what it had read here, so the 20 ms polls lose no frame.
    pending: Vec<u8>,
    id: u64,
    notices: Vec<Value>,
}
impl Client {
    async fn connect(server: &RunningServer) -> Self {
        let stream = UnixStream::connect(server.unix_path.as_ref().unwrap())
            .await
            .unwrap();
        let mut this = Self {
            stream: BufReader::new(stream),
            pending: vec![],
            id: 0,
            notices: vec![],
        };
        let hello = this
            .rpc("hello", json!({"protocolVersion":4,"clientKind":"other"}))
            .await;
        assert_eq!(hello["result"]["protocolVersion"], 4, "{hello}");
        this
    }
    async fn send(&mut self, method: &str, params: Value) -> u64 {
        self.id += 1;
        let text =
            json!({"jsonrpc":"2.0","id":self.id,"method":method,"params":params}).to_string();
        self.stream
            .get_mut()
            .write_all(text.as_bytes())
            .await
            .unwrap();
        self.stream.get_mut().write_all(b"\n").await.unwrap();
        self.id
    }
    async fn next(&mut self) -> Value {
        loop {
            if let Some(end) = self.pending.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = self.pending.drain(..=end).collect();
                let line = std::str::from_utf8(&line[..line.len() - 1]).unwrap();
                return serde_json::from_str(line).unwrap();
            }
            let mut chunk = [0u8; 8192];
            let count = self.stream.read(&mut chunk).await.unwrap();
            assert_ne!(count, 0);
            self.pending.extend_from_slice(&chunk[..count]);
        }
    }
    async fn rpc(&mut self, method: &str, params: Value) -> Value {
        let id = self.send(method, params).await;
        loop {
            let value = self.next().await;
            if value["id"] == json!(id) {
                return value;
            }
            self.notices.push(value);
        }
    }
    /// Reads until the `session.event` of step `name` that names `call_id` in
    /// its dispatched calls or in its results; notices read on the way stay in
    /// `notices`.
    async fn event(&mut self, name: &str, call_id: &str) -> Value {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(index) = self
                .notices
                .iter()
                .position(|value| names_call(value, name, call_id))
            {
                return self.notices.remove(index)["params"]["event"].clone();
            }
            match tokio::time::timeout_at(deadline, self.next()).await {
                Ok(value) => self.notices.push(value),
                Err(_) => panic!(
                    "the step {name} event of {call_id}: {} notices, last {:?}",
                    self.notices.len(),
                    self.notices.last().map(|value| &value["method"])
                ),
            }
        }
    }
    fn approval(&self) -> Option<&Value> {
        self.notices
            .iter()
            .find(|value| value["method"] == "approval.request")
    }
}

/// Whether `value` is the `session.event` of step `name` that names `call_id`
/// in its dispatched calls or in its results.
fn names_call(value: &Value, name: &str, call_id: &str) -> bool {
    let event = &value["params"]["event"];
    let data = &event["data"];
    let names = |items: &Value| {
        items.as_array().is_some_and(|items| {
            items
                .iter()
                .any(|item| item["id"] == call_id || item["call_id"] == call_id)
        })
    };
    value["method"] == "session.event"
        && event["type"] == "step"
        && event["name"] == name
        && (names(&data["calls"]) || names(&data["results"]))
}

/// The result of `call_id` in a `step/tool-result` event.
fn call_result(event: &Value, call_id: &str) -> Value {
    event["data"]["results"]
        .as_array()
        .and_then(|results| results.iter().find(|result| result["call_id"] == call_id))
        .cloned()
        .expect("the call's result")
}

// ---------------------------------------------------------------------------
// The harness.
// ---------------------------------------------------------------------------
/// Creates and selects the fixture provider: the Session's chat model and
/// the modality model, whose metadata declares the three operations.
async fn select_provider(client: &mut Client) {
    let caps = CatalogCapabilities::with_limits(128_000, 16_384);
    let models: Vec<Value> = ["alpha", "beta"]
        .iter()
        .map(|id| {
            json!({"modelId":id,"displayName":id,"status":"active","capabilities":caps,
                "metadata":{"raw":{"modalityCapabilities":OPERATIONS}}})
        })
        .collect();
    let created = client
        .rpc(
            "provider.create",
            json!({"providerId":PROVIDER,"displayName":"Fixture",
                "connection":{"driverKind":"openai-compatible","baseUrl":"http://127.0.0.1:1/v1","auth":{"type":"anonymous"}},
                "models":models,"enabled":true}),
        )
        .await;
    assert!(created.get("error").is_none(), "{created}");
    let selected = client
        .rpc(
            "provider.select",
            json!({"providerId":PROVIDER,"modelId":"alpha"}),
        )
        .await;
    assert!(selected.get("error").is_none(), "{selected}");
}

struct Session {
    server: RunningServer,
    client: Client,
    model: Arc<Script>,
    adapter: Arc<FixtureAdapter>,
    face: Arc<Mutex<Option<Ctx>>>,
    home: PathBuf,
    workspace: PathBuf,
    id: String,
}
impl Session {
    async fn start(preset: PermissionPreset, allowed: &[&str], install: bool) -> Self {
        let home = PathBuf::from("/tmp").join(format!("dm-session-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(home.join("work")).unwrap();
        let home = home.canonicalize().unwrap();
        let workspace = home.join("work").canonicalize().unwrap();
        let model = Arc::new(Script::default());
        let adapter = Arc::new(FixtureAdapter::default());
        let config = ServerConfig {
            product_home: Some(home.clone()),
            target_home: Some(home.join("native")),
            unix_path: Some(home.join("native/daemon.sock")),
            session_defaults: SessionConfig {
                tools: None,
                permission_policy: PermissionPolicy {
                    preset,
                    allowed_tools: allowed.iter().map(|name| (*name).to_owned()).collect(),
                    ..Default::default()
                },
                ..Default::default()
            },
            ..Default::default()
        };
        let facts = Arc::new(WorkspaceFacts(workspace.clone()));
        let fixture = adapter.clone();
        let face = Arc::new(Mutex::new(None));
        let probe = face.clone();
        let mut builder = AgentBuilder::new(AgentConfig::default());
        builder.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(Arc::new(
            dim_agent_runtime::MemoryTimelineStore::default(),
        )));
        defaults::install(&mut builder);
        defaults::mock_model_hosts_with_model(
            &mut builder,
            dim_agent_capabilities::history::HistoryRenderer::default(),
            model.clone(),
        );
        dim_agent_capabilities::defaults::tool_host(
            &mut builder,
            Arc::new(MockTools) as Arc<dyn ToolDriver>,
        );
        dim_app_server::collaboration::install(&mut builder);
        if install {
            dim_modality::install_with(&mut builder, Default::default());
        }
        builder.require_feature(
            Feature::new("SessionFlowFacts").session("SessionFlowFacts", move |names| {
                Ok(Box::new(FactsPart::new(names, facts.clone())?) as Box<dyn DynPlugin>)
            }),
        );
        builder.plugin(move |_| Ok(Box::new(FixturePlugin(fixture.clone()))));
        builder.plugin(move |_| Ok(Box::new(FaceProbe(probe.clone()))));
        let server = serve(builder, config).await.unwrap();
        let mut client = Client::connect(&server).await;
        select_provider(&mut client).await;
        let created = client.rpc("session.create", json!({"cwd":workspace})).await;
        assert!(created.get("error").is_none(), "{created}");
        let id = created["result"]["sessionId"].as_str().unwrap().to_owned();
        let attached = client.rpc("session.attach", json!({"sessionId":id})).await;
        assert!(attached.get("error").is_none(), "{attached}");
        Self {
            server,
            client,
            model,
            adapter,
            face,
            home,
            workspace,
            id,
        }
    }

    /// Submits one ordinary input and answers approval requests as they come;
    /// returns once the model has answered `turns` requests after `before`.
    async fn run(&mut self, before: usize, target: usize) -> Value {
        let submitted = self
            .client
            .rpc(
                "session.submit",
                json!({"sessionId":self.id,"branchId":"main","text":"go"}),
            )
            .await;
        assert!(submitted.get("error").is_none(), "{submitted}");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        let mut last = Value::Null;
        let _ = &last;
        loop {
            while let Some(approval) = self
                .client
                .notices
                .iter()
                .position(|value| value["method"] == "approval.request")
            {
                let approval = self.client.notices.remove(approval);
                last = self
                    .client
                    .rpc(
                        "approval.respond",
                        json!({"sessionId":self.id,"branchId":"main",
                            "requestId":approval["params"]["requestId"],"decision":"allow"}),
                    )
                    .await;
                if last.get("error").is_some() {
                    return last;
                }
            }
            if self.model.count() >= before + target {
                let idle = self
                    .client
                    .rpc(
                        "session.idle",
                        json!({"sessionId":self.id,"branchId":"main"}),
                    )
                    .await;
                if idle.get("error").is_none() {
                    return idle;
                }
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the turn did not end: requests {} notices {:?}",
                self.model.count(),
                self.client.notices
            );
            if let Ok(value) =
                tokio::time::timeout(Duration::from_millis(20), self.client.next()).await
            {
                self.client.notices.push(value);
            }
        }
    }

    /// One turn whose model answers `calls`, then text.
    async fn turn(&mut self, calls: Vec<ToolCall>) {
        let before = self.model.count();
        if calls.is_empty() {
            self.run(before, 1).await;
        } else {
            self.model.push(calls);
            self.run(before, 2).await;
        }
    }

    async fn cleanup(self) {
        self.server.shutdown();
        self.server.join().await.unwrap();
        std::fs::remove_dir_all(&self.home).unwrap();
    }
}

fn call(id: &str, input: Value) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: "modality".into(),
        input: input.as_object().unwrap().clone(),
    }
}

fn tool_text(session: &Session) -> String {
    let content = session
        .model
        .tool_results()
        .last()
        .cloned()
        .expect("a tool result");
    match content {
        MessageContent::Text(text) => text,
        MessageContent::Parts(parts) => {
            assert!(
                !parts
                    .iter()
                    .any(|part| matches!(part, MessagePart::Image { .. })),
                "the tool result carries no pixels"
            );
            parts
                .into_iter()
                .rev()
                .find_map(|part| match part {
                    MessagePart::ToolResult {
                        content: ToolContent::Text(text),
                        ..
                    } => Some(text),
                    _ => None,
                })
                .expect("a text tool result")
        }
    }
}

fn tool_task(session: &Session) -> String {
    tool_text(session)
        .lines()
        .find_map(|line| line.strip_prefix("task_id: "))
        .expect("the reply names the task")
        .to_owned()
}

// ---------------------------------------------------------------------------
// Scenario 2: the one tool, its declaration, and the five actions.
// ---------------------------------------------------------------------------
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_tool_declares_no_adapter_schema_and_answers_from_the_owner() {
    let mut session = Session::start(PermissionPreset::FullAccess, &[], true).await;
    session
        .turn(vec![call("c1", json!({"action":"capabilities"}))])
        .await;
    let tool = session
        .model
        .tool("modality")
        .expect("the tool is declared");
    assert_eq!(tool.risk.as_deref(), Some("network"));
    let schema = serde_json::to_value(&tool.input_schema).unwrap();
    let properties = schema["properties"].as_object().unwrap();
    assert!(
        !properties.contains_key("params_schema") && !properties.contains_key("categories"),
        "no adapter schema or category list is declared: {schema}"
    );
    assert_eq!(properties["params"]["type"], "object");
    assert_eq!(properties["params"]["additionalProperties"], true);
    let actions: Vec<&str> = schema["properties"]["action"]["enum"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap())
        .collect();
    assert_eq!(
        actions,
        ["capabilities", "submit", "status", "wait", "cancel"]
    );
    let names = session.model.tool_names();
    assert_eq!(names.iter().filter(|name| *name == "modality").count(), 1);
    assert!(!names.iter().any(|name| name.contains("image_")));
    let text = tool_text(&session);
    assert!(text.contains("\"revision\""), "{text}");
    assert!(text.contains("image"), "{text}");
    session.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_installation_without_modality_declares_no_tool() {
    let mut session = Session::start(PermissionPreset::FullAccess, &[], false).await;
    session.turn(vec![]).await;
    assert!(
        !session
            .model
            .tool_names()
            .iter()
            .any(|name| name == "modality")
    );
    session.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn submit_status_wait_and_cancel_read_the_task_and_its_result_paths() {
    let mut session = Session::start(PermissionPreset::FullAccess, &[], true).await;
    session
        .turn(vec![call(
            "c1",
            json!({"action":"submit","category":"image","operation":"generate","params":{"prompt":"a boat"},"clientTaskId":"k1"}),
        )])
        .await;
    let text = tool_text(&session);
    let task_id = tool_task(&session);
    assert!(
        text.contains("state: queued") || text.contains("state: running"),
        "{text}"
    );
    let job = session
        .adapter
        .job(&task_id)
        .expect("the owner submitted it");
    assert_eq!(job.params["prompt"], "a boat");
    session
        .turn(vec![call("c2", json!({"action":"wait","taskId":task_id}))])
        .await;
    let wait = tool_text(&session);
    assert!(wait.contains(&format!("task_id: {task_id}")), "{wait}");
    assert!(wait.contains("state: succeeded"), "{wait}");
    let path = wait
        .lines()
        .find_map(|line| line.split(" bytes ").nth(1))
        .expect("the reply names a result path");
    assert!(
        path.starts_with(&format!(
            "{}/modality/tasks/{task_id}/result/",
            session.home.display()
        )),
        "the result stays in Modality's files: {path}"
    );
    assert!(Path::new(path).is_file(), "the path reads: {path}");
    session
        .turn(vec![call(
            "c3",
            json!({"action":"status","taskId":task_id}),
        )])
        .await;
    assert!(tool_text(&session).contains("state: succeeded"));
    session
        .turn(vec![call(
            "c4",
            json!({"action":"cancel","taskId":task_id}),
        )])
        .await;
    assert!(tool_text(&session).contains("state: succeeded"));
    // A transcription's text reaches the reply, not a file copy.
    session
        .adapter
        .text
        .lock()
        .unwrap()
        .replace("hello there".into());
    std::fs::write(session.workspace.join("in.mp3"), b"x").unwrap();
    session
        .turn(vec![call(
            "c5",
            json!({"action":"submit","category":"speech","operation":"transcribe","params":{},
                "files":[{"name":"in.mp3","mediaType":"audio/mpeg","path":"in.mp3"}]}),
        )])
        .await;
    session
        .turn(vec![call(
            "c6",
            json!({"action":"wait","taskId":tool_task(&session)}),
        )])
        .await;
    let transcribe = tool_text(&session);
    assert!(transcribe.contains("transcript.txt"), "{transcribe}");
    assert!(transcribe.contains("hello there"), "{transcribe}");
    session.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_transcript_over_the_reply_limit_is_cut_on_a_character_boundary() {
    let mut session = Session::start(PermissionPreset::FullAccess, &[], true).await;
    let text = "字".repeat(11_000);
    session.adapter.text.lock().unwrap().replace(text.clone());
    std::fs::write(session.workspace.join("in.mp3"), b"x").unwrap();
    session
        .turn(vec![call(
            "c1",
            json!({"action":"submit","category":"speech","operation":"transcribe","params":{},
                "files":[{"name":"in.mp3","mediaType":"audio/mpeg","path":"in.mp3"}]}),
        )])
        .await;
    session
        .turn(vec![call(
            "c2",
            json!({"action":"wait","taskId":tool_task(&session)}),
        )])
        .await;
    let reply = tool_text(&session);
    let (head, rest) = reply
        .split_once("text:\n")
        .and_then(|(_, rest)| rest.split_once("\n[truncated at "))
        .expect("the reply truncates the text");
    assert!(head.len() <= 32 * 1024, "at most 32 KiB: {}", head.len());
    assert!(text.starts_with(head), "the cut left a character whole");
    assert!(
        rest.starts_with("32768 bytes; the full text is in "),
        "{rest}"
    );
    session.cleanup().await;
}

// ---------------------------------------------------------------------------
// Scenario 3: permission tiers and the read boundary.
// ---------------------------------------------------------------------------
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn workspace_write_asks_with_billing_and_video_facts_and_read_only_denies() {
    let mut session = Session::start(PermissionPreset::WorkspaceWrite, &[], true).await;
    let before = session.model.count();
    session
        .model
        .push(vec![call("c1", json!({"action":"capabilities"}))]);
    session
        .client
        .rpc(
            "session.submit",
            json!({"sessionId":session.id,"branchId":"main","text":"go"}),
        )
        .await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while session.client.approval().is_none() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the approval request"
        );
        if let Ok(value) =
            tokio::time::timeout(Duration::from_millis(20), session.client.next()).await
        {
            session.client.notices.push(value);
        }
    }
    let approval = session.client.approval().unwrap().clone();
    let reason = approval["params"]["reason"].as_str().unwrap();
    assert!(reason.contains("bills"), "{reason}");
    assert!(reason.contains("cannot be cancelled"), "{reason}");
    session.run(before, 1).await;
    session.cleanup().await;

    let mut denied = Session::start(PermissionPreset::ReadOnly, &[], true).await;
    denied
        .turn(vec![call("c1", json!({"action":"capabilities"}))])
        .await;
    let text = tool_text(&denied);
    assert!(text.contains("read-only preset"), "{text}");
    denied.cleanup().await;

    let mut allowed = Session::start(PermissionPreset::ReadOnly, &["modality"], true).await;
    allowed
        .turn(vec![call("c1", json!({"action":"capabilities"}))])
        .await;
    assert!(
        tool_text(&allowed).contains("\"revision\""),
        "allowedTools admits the tool"
    );
    allowed.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_local_input_outside_the_facts_is_refused_before_submission() {
    let mut session = Session::start(PermissionPreset::FullAccess, &[], true).await;
    let outside = session.home.join("outside.mp3");
    std::fs::write(&outside, b"x").unwrap();
    let link = session.workspace.join("link.mp3");
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    for path in [outside.to_string_lossy().into_owned(), "link.mp3".into()] {
        session
            .turn(vec![call(
                "c1",
                json!({"action":"submit","category":"speech","operation":"transcribe","params":{},
                    "files":[{"name":"in.mp3","mediaType":"audio/mpeg","path":path}]}),
            )])
            .await;
        let text = tool_text(&session);
        assert!(
            text.contains("outside the Session's file access"),
            "{path}: {text}"
        );
    }
    assert!(session.adapter.jobs().is_empty(), "nothing was submitted");
    session.cleanup().await;
}

// ---------------------------------------------------------------------------
// Scenario 4: the failure vocabulary, a cancelled wait and a remote cancel.
// ---------------------------------------------------------------------------
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn errors_keep_the_owner_codes() {
    let mut session = Session::start(PermissionPreset::FullAccess, &[], true).await;
    for (input, code) in [
        (
            json!({"action":"submit","category":"image","operation":"understand","params":{}}),
            "modality_unknown_operation",
        ),
        (
            json!({"action":"submit","category":"image","operation":"generate","params":"not an object"}),
            "invalid_input",
        ),
    ] {
        session.turn(vec![call("c1", input)]).await;
        let text = tool_text(&session);
        assert!(text.starts_with(code), "{code}: {text}");
    }
    session.cleanup().await;
}

fn never() -> BridgeValue {
    BridgeValue::callback(|_| Ok(BridgeValue::future(std::future::pending())))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_build_unavailable_operation_keeps_the_owner_code_on_the_data_face() {
    let session = Session::start(PermissionPreset::FullAccess, &[], true).await;
    let ctx = session
        .face
        .lock()
        .unwrap()
        .clone()
        .expect("the probe saw the process context");
    let face = ctx
        .get_at::<dyn HostDispatch>(&host_key("modalityTasks"))
        .expect("the modalityTasks face is registered");
    let reply = face
        .invoke("capabilities", BridgeValue::List(vec![never()]))
        .expect("capabilities is a face method");
    let snapshot: Value = decode_value(settle(reply).await.expect("capabilities answers")).unwrap();
    let reasons = snapshot["categories"]
        .as_array()
        .unwrap()
        .iter()
        .find(|category| category["category"] == "music")
        .and_then(|category| category["operations"].as_array())
        .and_then(|operations| {
            operations
                .iter()
                .find(|operation| operation["operation"] == "generate")
        })
        .map(|operation| operation["reasons"].as_array().unwrap().clone())
        .expect("music.generate is in the snapshot");
    let reply = face
        .invoke(
            "submit",
            BridgeValue::List(vec![
                json!({"category":"music","operation":"generate","params":{}}).into(),
                never(),
            ]),
        )
        .expect("submit is a face method");
    let error = settle(reply)
        .await
        .expect_err("the build does not implement music.generate");
    assert_eq!(error.code(), Some("modality_unavailable"), "{error}");
    let mut expected = "music.generate is unavailable.".to_owned();
    for reason in &reasons {
        expected.push('\n');
        expected.push_str(reason["dimension"].as_str().unwrap());
        expected.push_str(": ");
        expected.push_str(reason["detail"].as_str().unwrap());
    }
    assert_eq!(
        error.data(),
        Some(json!({"code":"modality_unavailable","message":expected})),
        "{error}"
    );
    drop(face);
    session.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_build_unavailable_operation_keeps_the_owner_code_and_reasons_in_the_tool() {
    let mut session = Session::start(PermissionPreset::FullAccess, &[], true).await;
    session
        .turn(vec![call("c1", json!({"action":"capabilities"}))])
        .await;
    let snapshot: Value = serde_json::from_str(&tool_text(&session)).unwrap();
    let reasons = snapshot["categories"]
        .as_array()
        .unwrap()
        .iter()
        .find(|category| category["category"] == "music")
        .and_then(|category| category["operations"].as_array())
        .and_then(|operations| {
            operations
                .iter()
                .find(|operation| operation["operation"] == "generate")
        })
        .map(|operation| operation["reasons"].as_array().unwrap().clone())
        .expect("music.generate is in the snapshot");
    session
        .turn(vec![call(
            "c2",
            json!({"action":"submit","category":"music","operation":"generate","params":{}}),
        )])
        .await;
    let mut expected = "modality_unavailable: music.generate is unavailable.".to_owned();
    for reason in &reasons {
        expected.push('\n');
        expected.push_str(reason["dimension"].as_str().unwrap());
        expected.push_str(": ");
        expected.push_str(reason["detail"].as_str().unwrap());
    }
    assert_eq!(tool_text(&session), expected);
    session.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cancelled_wait_releases_the_call_without_writing_the_record() {
    let mut session = Session::start(PermissionPreset::FullAccess, &[], true).await;
    // Held before the task is driven: the fixture's `wait` blocks, so the
    // record stays `running` and only the stop can end the waiting call.
    session.adapter.hold();
    session
        .turn(vec![call(
            "c1",
            json!({"action":"submit","category":"image","operation":"generate","params":{"prompt":"slow"}}),
        )])
        .await;
    let task_id = tool_task(&session);
    session.model.push(vec![call(
        "c2",
        json!({"action":"wait","taskId":task_id,"timeoutMs":60000}),
    )]);
    session
        .client
        .rpc(
            "session.submit",
            json!({"sessionId":session.id,"branchId":"main","text":"wait"}),
        )
        .await;
    session.client.event("tool-call", "c2").await;
    session
        .client
        .rpc(
            "session.stop",
            json!({"sessionId":session.id,"branchId":"main"}),
        )
        .await;
    let event = session.client.event("tool-result", "c2").await;
    let result = call_result(&event, "c2");
    let text = result["result"]["content"].as_str().unwrap_or_default();
    assert!(
        text.starts_with("operation_interrupted: "),
        "the stop reaches the owner's wait: {result}"
    );
    let status = session
        .client
        .rpc("modality.task.status", json!({"task_id":task_id}))
        .await;
    assert!(status.get("error").is_none(), "{status}");
    assert_eq!(
        status["result"]["task"]["state"], "running",
        "the record is untouched: {status}"
    );
    session.adapter.release();
    session.cleanup().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_video_remote_cancel_is_reported_as_unsupported() {
    let mut session = Session::start(PermissionPreset::FullAccess, &[], true).await;
    *session.adapter.remote_unsupported.lock().unwrap() = true;
    session.adapter.hold();
    session
        .turn(vec![call(
            "c1",
            json!({"action":"submit","category":"video","operation":"generate","params":{"prompt":"clip"}}),
        )])
        .await;
    let task_id = tool_task(&session);
    session
        .turn(vec![call(
            "c2",
            json!({"action":"cancel","taskId":task_id}),
        )])
        .await;
    let text = tool_text(&session);
    assert!(text.contains("remote_handle: handle-"), "{text}");
    assert!(text.contains("remote_cancel: unsupported"), "{text}");
    session.adapter.release();
    session.cleanup().await;
}
