//! Structured MCP identity on the `v3+` product projection.

use super::*;
use dim_agent_runtime::Session;
use serde_json::Map;

struct CaptureTimeline {
    slot: Arc<std::sync::Mutex<Option<Arc<dim_agent_runtime::Timeline>>>>,
    timeline: rutis::host::Key<dim_agent_runtime::Timeline>,
}
impl CaptureTimeline {
    fn new(
        names: &dim_agent_runtime::Names<'_>,
        slot: Arc<std::sync::Mutex<Option<Arc<dim_agent_runtime::Timeline>>>>,
    ) -> rutis::Result<Self> {
        Ok(Self {
            slot,
            timeline: names.key()?,
        })
    }
}
impl rutis::host::DynPlugin for CaptureTimeline {
    fn name(&self) -> &str {
        "mcp-identity-timeline"
    }
    fn injects(&self) -> Vec<rutis::host::TypeKey> {
        vec![self.timeline.erase()]
    }
    fn apply<'a>(
        &'a self,
        ctx: &'a rutis::Ctx,
    ) -> rutis::host::BoxFuture<'a, rutis::Result<rutis::host::Effect>> {
        Box::pin(async move {
            let timeline = ctx.require_at(&self.timeline)?;
            *self.slot.lock().unwrap() = Some(timeline);
            Ok(rutis::host::Effect::Done)
        })
    }
}

const MCP_NAME: &str = "mcp_docs_lookup_abc";
const MCP_SERVER: &str = "docs";
const MCP_TOOL: &str = "lookup/item";

fn declaration(name: &str, metadata: Option<(&str, Option<&str>)>) -> ToolDefinition {
    let mut metadata_value = Map::new();
    if let Some((server, original)) = metadata {
        metadata_value.insert("mcpServerId".into(), server.into());
        if let Some(original) = original {
            metadata_value.insert("mcpOriginalToolName".into(), original.into());
        }
    }
    let mut value = json!({
        "name": name,
        "description": "",
        "inputSchema": {},
        "source": "dynamic",
    });
    if name == MCP_NAME {
        value["risk"] = "execute_process".into();
    }
    if !metadata_value.is_empty() {
        value["metadata"] = Value::Object(metadata_value);
    }
    serde_json::from_value(value).expect("a tool declaration")
}

struct DeclaredTools;
impl ToolDriver for DeclaredTools {
    fn definitions(&self) -> Vec<ToolDefinition> {
        vec![
            declaration(MCP_NAME, Some((MCP_SERVER, Some(MCP_TOOL)))),
            declaration("plain", None),
            declaration("half", Some((MCP_SERVER, None))),
        ]
    }
    fn execute(
        &self,
        _: ToolCall,
        _: ToolExecutionContext,
        _: CancellationToken,
    ) -> HostFuture<'_, ToolResult> {
        Box::pin(async { Ok(ToolResult::text("ok")) })
    }
}

struct Fixture {
    server: RunningServer,
    session: Session,
    client: Client,
    timeline: Arc<std::sync::Mutex<Option<Arc<dim_agent_runtime::Timeline>>>>,
}
impl Fixture {
    async fn new(version: u32, permitted: bool) -> Self {
        let timeline = Arc::new(std::sync::Mutex::new(None));
        let capture = timeline.clone();
        let (server, _) = launch_with(
            Arc::new(DeclaredTools),
            ServerConfig::default(),
            move |builder| {
                builder.require_feature(
                    Feature::new("mcp-identity-timeline")
                        .branch("mcp-identity-timeline", move |names| {
                            Ok(Box::new(CaptureTimeline::new(names, capture.clone())?))
                        }),
                );
            },
        )
        .await;
        let mut client = Client::new_version(&server, false, version).await;
        let policy = if permitted {
            json!({"preset":"full-access"})
        } else {
            json!({"preset":"workspace-write"})
        };
        let created = client
            .rpc(
                "session.create",
                json!({"cwd":std::env::temp_dir(),"tools":["branch","plain","half",MCP_NAME],"permissionPolicy":policy}),
            )
            .await;
        assert_ok(&created);
        let session = server
            .agent()
            .unwrap()
            .get_session(created["result"]["sessionId"].as_str().unwrap())
            .unwrap();
        assert_ok(
            &client
                .rpc("session.attach", json!({"sessionId":session.id()}))
                .await,
        );
        Self {
            server,
            session,
            client,
            timeline,
        }
    }
    fn append_configured_without_tools(&self) {
        let timeline = self
            .timeline
            .lock()
            .unwrap()
            .clone()
            .expect("the branch timeline");
        timeline
            .append(
                dim_agent_types::EventKind::ContextConfigured(
                    dim_agent_types::ContextConfiguredData {
                        timeline: "main".into(),
                        revision: "identity-rotation".into(),
                        previous: None,
                        prompt: None,
                        settings: Box::new(dim_agent_types::ModelConfiguration {
                            provider_id: "mock".into(),
                            model_id: "mock".into(),
                            capability_snapshot: None,
                            tools: None,
                            tool_sources: Vec::new(),
                            config: None,
                            metadata: None,
                        }),
                        system: None,
                        system_source: None,
                    },
                )
                .into(),
            )
            .unwrap();
    }
    fn append_configured(&self) {
        let timeline = self
            .timeline
            .lock()
            .unwrap()
            .clone()
            .expect("the branch timeline");
        timeline
            .append(
                dim_agent_types::EventKind::ContextConfigured(
                    dim_agent_types::ContextConfiguredData {
                        timeline: "main".into(),
                        revision: "identity-fixture".into(),
                        previous: None,
                        prompt: None,
                        settings: Box::new(dim_agent_types::ModelConfiguration {
                            provider_id: "mock".into(),
                            model_id: "mock".into(),
                            capability_snapshot: None,
                            tools: Some(vec![
                                declaration(MCP_NAME, Some((MCP_SERVER, Some(MCP_TOOL)))),
                                declaration("plain", None),
                                declaration("half", Some((MCP_SERVER, None))),
                            ]),
                            tool_sources: Vec::new(),
                            config: None,
                            metadata: None,
                        }),
                        system: None,
                        system_source: None,
                    },
                )
                .into(),
            )
            .unwrap();
    }
    async fn turn(&mut self, tool: &str) -> Vec<Value> {
        self.turn_on("main", tool).await
    }
    async fn turn_on(&mut self, branch: &str, tool: &str) -> Vec<Value> {
        assert_ok(
            &self
                .client
                .rpc(
                    "session.submit",
                    json!({"sessionId":self.session.id(),"branchId":branch,"text":format!("tool:{tool} {{}}")}),
                )
                .await,
        );
        assert_ok(
            &self
                .client
                .rpc(
                    "session.idle",
                    json!({"sessionId":self.session.id(),"branchId":branch}),
                )
                .await,
        );
        self.drain_turn().await
    }
    async fn drain_turn(&mut self) -> Vec<Value> {
        loop {
            if let Some(index) = self.client.notices.iter().position(|notice| {
                notice["method"] == "session.event"
                    && notice["params"]["event"]["type"] == "turn"
                    && notice["params"]["event"]["name"] == "end"
            }) {
                let drained: Vec<_> = self.client.notices.drain(..=index).collect();
                return drained
                    .into_iter()
                    .filter(|notice| notice["method"] == "session.event")
                    .collect();
            }
            let value = self.client.read("session.event").await;
            self.client.notices.push(value);
        }
    }
    async fn stop(self) {
        self.server.shutdown();
        self.server.join().await.unwrap();
    }
}

fn event<'a>(events: &'a [Value], name: &str) -> &'a Value {
    events
        .iter()
        .find(|notice| notice["params"]["event"]["name"] == name)
        .unwrap_or_else(|| panic!("{name} was not projected: {events:?}"))
        .get("params")
        .and_then(|params| params.get("event"))
        .expect("an event envelope")
}

fn expected() -> Value {
    json!({"serverId": MCP_SERVER, "toolName": MCP_TOOL})
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn v3_tool_projections_name_the_adopted_declaration() {
    let mut fixture = Fixture::new(3, true).await;
    fixture.append_configured();
    let events = fixture.turn(MCP_NAME).await;
    let start = event(&events, "tool-use-start");
    assert_eq!(start["data"]["mcp"], expected(), "{start}");
    let use_event = event(&events, "tool-use");
    assert_eq!(use_event["data"]["call"]["mcp"], expected(), "{use_event}");
    let batch = event(&events, "tool-call");
    assert_eq!(batch["data"]["calls"][0]["mcp"], expected(), "{batch}");
    let history = fixture
        .client
        .rpc(
            "session.history",
            json!({"sessionId":fixture.session.id(),"branchId":"main","after":0,"limit":256}),
        )
        .await;
    assert_ok(&history);
    let history_events = history["result"]["events"].as_array().unwrap();
    let configured = history_events
        .iter()
        .find(|event| event["type"] == "context" && event["name"] == "configured")
        .expect("the configured event is in history");
    let tools = configured["data"]["tools"].as_array().unwrap();
    let declared = tools
        .iter()
        .find(|tool| tool["name"] == MCP_NAME)
        .expect("the adopted declaration is projected");
    assert_eq!(declared["mcp"], expected(), "{configured}");
    assert_eq!(declared["source"], "dynamic");
    assert!(declared.get("inputSchema").is_none());
    assert!(declared.get("description").is_none());
    let history_use = history_events
        .iter()
        .find(|event| event["name"] == "tool-use")
        .expect("tool-use is in history");
    assert_eq!(
        history_use["data"]["call"]["mcp"],
        expected(),
        "{history_use}"
    );

    let call = &use_event["data"]["call"];
    let read = fixture
        .client
        .rpc(
            "session.tool.get",
            json!({
                "sessionId":fixture.session.id(),
                "branchId":"main",
                "requestId":use_event["data"]["request_id"],
                "callId":call["id"],
            }),
        )
        .await;
    assert_ok(&read);
    assert_eq!(read["result"]["call"]["call"]["mcp"], expected(), "{read}");

    fixture.append_configured_without_tools();
    fixture.turn(MCP_NAME).await;
    let history = fixture
        .client
        .rpc(
            "session.history",
            json!({"sessionId":fixture.session.id(),"branchId":"main","after":0,"limit":256}),
        )
        .await;
    assert_ok(&history);
    let uses: Vec<_> = history["result"]["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| event["name"] == "tool-use")
        .collect();
    assert_eq!(uses.len(), 2, "{uses:?}");
    assert_eq!(uses[0]["data"]["call"]["mcp"], expected(), "{uses:?}");
    assert!(
        uses[1]["data"]["call"].get("mcp").is_none(),
        "a call after the rotation uses the newer declaration: {uses:?}"
    );

    fixture.append_configured();
    let head = fixture.session.sequence("main").unwrap();
    let created = fixture
        .client
        .rpc(
            "session.branch_create",
            json!({"sessionId":fixture.session.id(),"parentBranchId":"main","at":head,"prompt":"child work"}),
        )
        .await;
    assert_ok(&created);
    let child = created["result"]["branch"]["branchId"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ok(
        &fixture
            .client
            .rpc(
                "session.idle",
                json!({"sessionId":fixture.session.id(),"branchId":child}),
            )
            .await,
    );
    fixture.turn_on(&child, MCP_NAME).await;
    let child_history = fixture
        .client
        .rpc(
            "session.history",
            json!({"sessionId":fixture.session.id(),"branchId":child,"after":0,"limit":256}),
        )
        .await;
    assert_ok(&child_history);
    let child_use = child_history["result"]["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|event| event["name"] == "tool-use")
        .expect("the child call is in its history");
    assert_eq!(child_use["data"]["call"]["mcp"], expected(), "{child_use}");
    assert_ok(
        &fixture
            .client
            .rpc(
                "session.branch_end",
                json!({"sessionId":fixture.session.id(),"branchId":child}),
            )
            .await,
    );
    let ended_history = fixture
        .client
        .rpc(
            "session.history",
            json!({"sessionId":fixture.session.id(),"branchId":child,"after":0,"limit":256}),
        )
        .await;
    assert_ok(&ended_history);
    let ended_use = ended_history["result"]["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|event| event["name"] == "tool-use")
        .expect("the ended child call is in its history");
    assert_eq!(ended_use["data"]["call"]["mcp"], expected(), "{ended_use}");

    fixture.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn non_mcp_and_incomplete_metadata_carry_no_identity() {
    let mut fixture = Fixture::new(3, true).await;
    for tool in ["plain", "half"] {
        let events = fixture.turn(tool).await;
        for projected in [
            event(&events, "tool-use-start"),
            event(&events, "tool-use"),
            event(&events, "tool-call"),
        ] {
            assert!(
                !serde_json::to_string(projected)
                    .unwrap()
                    .contains("\"mcp\""),
                "{tool}: {projected}"
            );
        }
    }
    fixture.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn v2_projection_has_no_mcp_or_tools() {
    let mut fixture = Fixture::new(2, true).await;
    let events = fixture.turn(MCP_NAME).await;
    for name in ["tool-use", "tool-call"] {
        let projected = event(&events, name);
        assert!(
            !serde_json::to_string(projected)
                .unwrap()
                .contains("\"mcp\""),
            "{projected}"
        );
    }
    assert!(
        !events
            .iter()
            .any(|notice| notice["params"]["event"]["name"] == "tool-use-start"),
        "tool-use-start is a v3 fact"
    );
    fixture.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn approval_and_attach_replay_name_the_identity() {
    let mut fixture = Fixture::new(3, false).await;
    assert_ok(
        &fixture
            .client
            .rpc(
                "session.submit",
                json!({"sessionId":fixture.session.id(),"branchId":"main","text":format!("tool:{MCP_NAME} {{}}")}),
            )
            .await,
    );
    let live = fixture.client.notice("approval.request").await;
    assert_eq!(live["params"]["call"]["mcp"], expected(), "{live}");

    let mut reconnect = Client::new_version(&fixture.server, true, 3).await;
    assert_ok(
        &reconnect
            .rpc("session.attach", json!({"sessionId":fixture.session.id()}))
            .await,
    );
    let replayed = reconnect.notice("approval.request").await;
    assert_eq!(replayed["params"], live["params"], "{replayed}");

    assert_ok(
        &fixture
            .client
            .rpc(
                "approval.respond",
                json!({
                    "sessionId":fixture.session.id(),
                    "branchId":"main",
                    "requestId":live["params"]["requestId"],
                    "decision":"allow",
                }),
            )
            .await,
    );
    let events = fixture.drain_turn().await;
    assert_eq!(
        event(&events, "tool-use")["data"]["call"]["mcp"],
        expected()
    );
    drop(reconnect);
    fixture.stop().await;
}
