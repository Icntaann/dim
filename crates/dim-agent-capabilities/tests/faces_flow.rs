use dim_agent_capabilities::{
    adapters::{DefaultPrepareModelPlugin, EchoModel, MockTools},
    approval::{AdmitRequest, Approval},
    defaults,
    host::*,
    input_queue::{InputQueue, InputUpdateRequest, PendingRequest},
    permission::{
        AdmitDecisionRequest, AdviceReply, Decision, DecisionReply, DecisionRequest, Permission,
    },
    wait::{Wait, WaitCallError, WaitCallRequest, WaitResult},
};
use dim_agent_runtime::testing::MinimalHost;
use dim_agent_runtime::*;
use dim_agent_types::*;
use rutis::Ctx;
use rutis::host::diagnostics::RuntimeDiagnostics;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, InstanceId, TypeKey};
use rutis_bridge::session::{HostDispatch, Value as BridgeValue, decode_value, host_key, settle};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

fn cancelled_fn(token: &CancellationToken) -> dim_agent_capabilities::host::CancelledFn {
    let token = token.clone();
    std::sync::Arc::new(move || {
        let token = token.clone();
        Box::pin(async move {
            token.cancelled().await;
            Ok(())
        })
    })
}

struct HandsItsContext {
    name: &'static str,
    slot: Arc<Mutex<Option<Ctx>>>,
}
impl DynPlugin for HandsItsContext {
    fn name(&self) -> &str {
        self.name
    }
    fn injects(&self) -> Vec<TypeKey> {
        Vec::new()
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            *self.slot.lock().unwrap() = Some(ctx.clone());
            Ok(Effect::Done)
        })
    }
}

struct Fixture {
    host: MinimalHost,
    session: Session,
    session_ctx: Ctx,
    branch_ctx: Ctx,
    session_instance: InstanceId,
    branch_instance: InstanceId,
}

fn group_instance(diagnostics: &RuntimeDiagnostics, scope: &str) -> InstanceId {
    let scope = diagnostics
        .plugins
        .iter()
        .find(|plugin| plugin.name == scope)
        .unwrap_or_else(|| panic!("no {scope} part"));
    let group = scope.parent.expect("a scope part runs in a group");
    diagnostics
        .plugins
        .iter()
        .find(|plugin| plugin.id == group)
        .expect("the scope group")
        .instance
}

async fn fixture(tools: Arc<dyn ToolDriver>) -> Fixture {
    let session_ctx = Arc::new(Mutex::new(None));
    let branch_ctx = Arc::new(Mutex::new(None));
    let mut builder = AgentBuilder::new(AgentConfig::default());
    builder
        .process_value(Arc::new(ModelHost(Arc::new(EchoModel))))
        .session_value(Arc::new(ToolHost::new(tools)))
        .session_value(Arc::new(
            dim_agent_capabilities::history::HistoryRenderer::default(),
        ))
        .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
        .session_value(Arc::new(ContextModelHost(None)))
        .session_value(Arc::new(CompactionStrategyHost(None)))
        .require_feature(
            Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
            }),
        );
    let sessions = session_ctx.clone();
    let branches = branch_ctx.clone();
    builder.require_feature(
        Feature::new("FaceProbe")
            .session("FaceProbeSession", move |_| {
                Ok(Box::new(HandsItsContext {
                    name: "FaceProbeSession",
                    slot: sessions.clone(),
                }))
            })
            .branch("FaceProbeBranch", move |_| {
                Ok(Box::new(HandsItsContext {
                    name: "FaceProbeBranch",
                    slot: branches.clone(),
                }))
            }),
    );
    defaults::install(&mut builder);
    builder.require_feature(Feature::new("Wait").branch("WaitBranch", |names| {
        Ok(Box::new(
            dim_agent_capabilities::wait::WaitBranchPlugin::new(names)?,
        ))
    }));
    let host = MinimalHost::start(&builder).await.unwrap();
    let session = host
        .create_session(
            SessionConfig {
                permission_policy: PermissionPolicy {
                    preset: PermissionPreset::WorkspaceWrite,
                    ..Default::default()
                },
                ..Default::default()
            },
            Default::default(),
        )
        .await
        .unwrap();
    let session_instance = group_instance(&session.diagnostics().unwrap(), "SessionScope");
    let branch_instance =
        group_instance(&session.branch_diagnostics("main").unwrap(), "BranchScope");
    let session_ctx = session_ctx
        .lock()
        .unwrap()
        .take()
        .expect("the Session probe");
    let branch_ctx = branch_ctx.lock().unwrap().take().expect("the branch probe");
    Fixture {
        host,
        session,
        session_ctx,
        branch_ctx,
        session_instance,
        branch_instance,
    }
}

async fn call(
    ctx: &Ctx,
    instance: InstanceId,
    name: &str,
    method: &str,
    args: Vec<BridgeValue>,
) -> Value {
    let dispatch = ctx
        .get_at::<dyn HostDispatch>(&host_key(name).instance(instance))
        .unwrap_or_else(|| panic!("{name} is not a face in this instance"));
    let reply = dispatch
        .invoke(method, BridgeValue::List(args))
        .unwrap_or_else(|error| panic!("{name}.{method}: {error}"));
    decode_value(settle(reply).await.unwrap()).unwrap()
}

fn never() -> BridgeValue {
    BridgeValue::callback(|_| Ok(BridgeValue::future(std::future::pending())))
}

fn never_cancelled() -> CancelledFn {
    Arc::new(|| Box::pin(std::future::pending()))
}

#[tokio::test]
async fn approval_decide_answers_the_admission_the_typed_service_started() {
    let Fixture {
        host,
        session,
        branch_ctx,
        branch_instance,
        ..
    } = fixture(Arc::new(MockTools)).await;
    let approval = session
        .line("main")
        .and_then(|owner| owner.service::<Approval>())
        .unwrap();
    let admitted = {
        let approval = approval.clone();
        tokio::spawn(async move {
            approval
                .admit(
                    AdmitRequest::new(
                        ApprovalCallData {
                            name: "echo".into(),
                            input: Default::default(),
                        },
                        BranchSource::Host {
                            operation_id: "faces".into(),
                        },
                        None,
                    ),
                    cancelled_fn(&CancellationToken::new()),
                )
                .await
        })
    };
    let mut pending = Vec::new();
    for _ in 0..200 {
        pending = approval.pending();
        if !pending.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(pending.len(), 1, "the admission asks for one approval");

    let typed = serde_json::to_value(approval.pending()).unwrap();
    let wire = call(
        &branch_ctx,
        branch_instance,
        "approval",
        "pending",
        Vec::new(),
    )
    .await;
    assert_eq!(typed, wire, "the face lists what the owner holds");

    let summary = approval.pending_summary();
    assert_eq!(summary.count, 1);
    assert_eq!(
        call(
            &branch_ctx,
            branch_instance,
            "approval",
            "pendingSummary",
            Vec::new()
        )
        .await,
        serde_json::to_value(summary).unwrap()
    );

    let approval_id = pending[0].approval_id.clone();
    call(
        &branch_ctx,
        branch_instance,
        "approval",
        "decide",
        vec![json!({"approvalId": approval_id, "decision": "allow"}).into()],
    )
    .await;
    admitted
        .await
        .unwrap()
        .expect("the wire decision admitted the call the typed service started");
    assert!(approval.pending().is_empty());
    assert_eq!(
        call(
            &branch_ctx,
            branch_instance,
            "approval",
            "pending",
            Vec::new()
        )
        .await,
        json!([])
    );
    host.close().await.unwrap();
}

#[tokio::test]
async fn permission_decide_and_update_match_the_typed_service() {
    let Fixture {
        host,
        session,
        branch_ctx,
        branch_instance,
        ..
    } = fixture(Arc::new(MockTools)).await;
    let permission = session
        .line("main")
        .and_then(|owner| owner.service::<Permission>())
        .unwrap();
    let request = DecisionRequest {
        call: ApprovalCallData {
            name: "echo".into(),
            input: Default::default(),
        },
        risk: None,
    };
    let typed = permission
        .decide(request.clone(), cancelled_fn(&CancellationToken::new()))
        .await
        .unwrap();
    let wire = call(
        &branch_ctx,
        branch_instance,
        "permission",
        "decide",
        vec![json!(&request).into(), never()],
    )
    .await;
    assert_eq!(serde_json::to_value(&typed).unwrap(), wire);
    let policy = PermissionPolicy {
        preset: PermissionPreset::FullAccess,
        ..Default::default()
    };
    let wire_version = call(
        &branch_ctx,
        branch_instance,
        "permission",
        "update",
        vec![json!(0).into(), json!(&policy).into()],
    )
    .await;
    let expected = session
        .line("main")
        .unwrap()
        .get::<dim_agent_capabilities::permission::PermissionState>()
        .unwrap();
    assert_eq!(wire_version, json!(expected.version));
    assert_eq!(expected.policy, policy);
    let after = call(
        &branch_ctx,
        branch_instance,
        "permission",
        "decide",
        vec![json!(&request).into(), never()],
    )
    .await;
    assert_eq!(after, json!({"decision": "allow"}));
    host.close().await.unwrap();
}

#[tokio::test]
async fn permission_admit_decision_and_advise_match_the_typed_service() {
    let Fixture {
        host,
        session,
        branch_ctx,
        branch_instance,
        ..
    } = fixture(Arc::new(MockTools)).await;
    let permission = session
        .line("main")
        .and_then(|owner| owner.service::<Permission>())
        .unwrap();
    permission
        .update(
            0,
            PermissionPolicy {
                preset: PermissionPreset::FullAccess,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    permission
        .advise(&branch_ctx, "faces-advisor".into(), |request| {
            let name = request.call.name;
            Box::pin(async move {
                Ok(AdviceReply::Ask {
                    reason: format!("advisor asked for {name}"),
                })
            })
        })
        .unwrap();

    let plain_request = DecisionRequest {
        call: ApprovalCallData {
            name: "echo".into(),
            input: Default::default(),
        },
        risk: None,
    };
    assert_eq!(
        permission
            .decide(
                plain_request.clone(),
                cancelled_fn(&CancellationToken::new())
            )
            .await
            .unwrap(),
        Decision::Allow
    );
    assert_eq!(
        call(
            &branch_ctx,
            branch_instance,
            "permission",
            "decide",
            vec![json!(&plain_request).into(), never()],
        )
        .await,
        json!({"decision": "allow"})
    );

    let admit_request = AdmitDecisionRequest {
        call: plain_request.call,
        risk: None,
        source: BranchSource::Host {
            operation_id: "faces".into(),
        },
    };
    let typed = permission
        .admit_decision(
            admit_request.clone(),
            cancelled_fn(&CancellationToken::new()),
        )
        .await
        .unwrap();
    assert_eq!(
        typed,
        DecisionReply {
            decision: Decision::Ask {
                reason: "advisor asked for echo".into(),
            },
            advisor_approval: true,
        }
    );
    let wire = call(
        &branch_ctx,
        branch_instance,
        "permission",
        "admitDecision",
        vec![json!(&admit_request).into(), never()],
    )
    .await;
    assert_eq!(serde_json::to_value(&typed).unwrap(), wire);

    let dispatch = branch_ctx
        .get_at::<dyn HostDispatch>(&host_key("permission").instance(branch_instance))
        .unwrap();
    let methods = dispatch.methods().unwrap();
    for method in ["decide", "admitDecision", "advise", "update"] {
        assert!(methods.get(method).is_some(), "missing {method}: {methods}");
    }
    let advise_error = dispatch
        .invoke(
            "advise",
            BridgeValue::List(vec![
                json!("wire-advisor").into(),
                BridgeValue::callback(|_| Ok(json!({"advice": "none"}).into())),
            ]),
        )
        .unwrap_err();
    assert!(
        advise_error
            .to_string()
            .contains("advise needs the calling row's context"),
        "permission.advise must be wired on HostDispatch with caller-row enforcement: {advise_error}"
    );
    host.close().await.unwrap();
}

#[tokio::test]
async fn approval_admit_matches_the_typed_service() {
    let Fixture {
        host,
        session,
        branch_ctx,
        branch_instance,
        ..
    } = fixture(Arc::new(MockTools)).await;
    let approval = session
        .line("main")
        .and_then(|owner| owner.service::<Approval>())
        .unwrap();
    let dispatch = branch_ctx
        .get_at::<dyn HostDispatch>(&host_key("approval").instance(branch_instance))
        .unwrap();
    let methods = dispatch.methods().unwrap();
    for method in ["admit", "decide", "pending", "pendingSummary"] {
        assert!(methods.get(method).is_some(), "missing {method}: {methods}");
    }
    let request = AdmitRequest::new(
        ApprovalCallData {
            name: "echo".into(),
            input: Default::default(),
        },
        BranchSource::Host {
            operation_id: "faces-wire-admit".into(),
        },
        None,
    );
    let wire_admit = {
        let dispatch = dispatch.clone();
        let request = request.clone();
        tokio::spawn(async move {
            let reply = dispatch
                .invoke(
                    "admit",
                    BridgeValue::List(vec![json!(&request).into(), never()]),
                )
                .unwrap();
            settle(reply).await
        })
    };
    let mut pending = Vec::new();
    for _ in 0..200 {
        pending = approval.pending();
        if !pending.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(pending.len(), 1);
    approval
        .decide(dim_agent_capabilities::approval::DecideRequest::new(
            pending[0].approval_id.clone(),
            ApprovalDecision::Allow,
        ))
        .await
        .unwrap();
    let settled = wire_admit.await.unwrap().unwrap();
    assert_eq!(decode_value::<Value>(settled).unwrap(), Value::Null);

    let wire_deny = {
        let dispatch = dispatch.clone();
        let request = request.clone();
        tokio::spawn(async move {
            let reply = dispatch
                .invoke(
                    "admit",
                    BridgeValue::List(vec![json!(&request).into(), never()]),
                )
                .unwrap();
            settle(reply).await
        })
    };
    let mut pending = Vec::new();
    for _ in 0..200 {
        pending = approval.pending();
        if !pending.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(pending.len(), 1);
    approval
        .decide(dim_agent_capabilities::approval::DecideRequest::new(
            pending[0].approval_id.clone(),
            ApprovalDecision::Deny,
        ))
        .await
        .unwrap();
    let denied = wire_deny.await.unwrap().unwrap_err();
    assert!(
        denied.to_string().contains("denied by user"),
        "expected denied error: {denied}"
    );

    let cancelled =
        BridgeValue::callback(|_| Ok(BridgeValue::future(async { Ok(json!(null).into()) })));
    let cancel_reply = dispatch
        .invoke(
            "admit",
            BridgeValue::List(vec![json!(&request).into(), cancelled]),
        )
        .unwrap();
    let cancelled_error = settle(cancel_reply).await.unwrap_err();
    assert!(
        cancelled_error.to_string().contains("cancelled"),
        "expected cancelled error: {cancelled_error}"
    );
    host.close().await.unwrap();
}

#[tokio::test]
async fn input_queue_withdraws_as_the_typed_service_does() {
    let Fixture {
        host,
        session,
        branch_ctx,
        branch_instance,
        ..
    } = fixture(Arc::new(MockTools)).await;
    let queue = session
        .line("main")
        .and_then(|owner| owner.service::<InputQueue>())
        .unwrap();
    let missing = InputWithdrawData {
        input_id: "not-held".into(),
        reason: None,
        steer: None,
    };
    let typed = queue.withdraw(missing.clone()).await.unwrap();
    let wire = call(
        &branch_ctx,
        branch_instance,
        "inputQueue",
        "withdraw",
        vec![json!(&missing).into()],
    )
    .await;
    assert_eq!(
        serde_json::to_value(typed).unwrap(),
        wire,
        "neither call writes for an input the queue does not hold"
    );
    assert_eq!(
        wire,
        json!({"status": "notHeld"}),
        "a withdrawal the queue does not hold answers its decision at the top level: {wire}"
    );
    for submission_id in ["faces-unknown", "rejected-steer"] {
        let mut replacement = InputMessageData::text("unchecked", Some(InputMode::Steer));
        replacement.submission_id = Some(submission_id.into());
        let command = InputWithdrawData {
            steer: Some(replacement),
            ..missing.clone()
        };
        let accepted = queue.withdraw(command.clone()).await.unwrap();
        assert!(matches!(
            accepted.withdrawal,
            dim_agent_capabilities::input_queue::Withdrawal::NotHeld
        ));
        let dispatch = branch_ctx
            .get_at::<dyn HostDispatch>(&host_key("inputQueue").instance(branch_instance))
            .unwrap();
        let reply = dispatch
            .invoke("withdraw", BridgeValue::List(vec![json!(command).into()]))
            .unwrap();
        let wire: serde_json::Value =
            decode_value(settle(reply).await.expect("the wire face answers"))
                .expect("the reply is data");
        assert_eq!(wire["status"], "notHeld", "{wire}");
    }
    assert!(
        session
            .lookup("main", "rejected-steer")
            .await
            .unwrap()
            .is_none()
    );
    host.close().await.unwrap();
}

#[tokio::test]
async fn input_queue_pending_answers_as_the_typed_service_does() {
    let Fixture {
        host,
        session,
        branch_ctx,
        branch_instance,
        ..
    } = fixture(Arc::new(MockTools)).await;
    let queue = session
        .line("main")
        .and_then(|owner| owner.service::<InputQueue>())
        .unwrap();
    let typed = queue
        .pending(PendingRequest {
            input_id: "not-held".into(),
            published_cutoff: None,
        })
        .await
        .unwrap();
    let wire = call(
        &branch_ctx,
        branch_instance,
        "inputQueue",
        "pending",
        vec![json!({"inputId": "not-held"}).into()],
    )
    .await;
    assert_eq!(serde_json::to_value(typed).unwrap(), wire);
    assert_eq!(wire, json!({"pending": false}));
    host.close().await.unwrap();
}

#[tokio::test]
async fn input_queue_update_answers_as_the_typed_service_does() {
    let Fixture {
        host,
        session,
        branch_ctx,
        branch_instance,
        ..
    } = fixture(Arc::new(MockTools)).await;
    let queue = session
        .line("main")
        .and_then(|owner| owner.service::<InputQueue>())
        .unwrap();
    let missing = InputUpdateRequest {
        input_id: "not-held".into(),
        user: UserInput {
            content: vec![ContentBlock::Text {
                text: "edited".into(),
            }],
        },
    };
    let typed = queue.update(missing.clone()).await.unwrap();
    let wire = call(
        &branch_ctx,
        branch_instance,
        "inputQueue",
        "update",
        vec![json!(&missing).into()],
    )
    .await;
    assert_eq!(serde_json::to_value(&typed).unwrap(), wire);
    assert_eq!(wire, json!({"status": "notHeld"}));
    host.close().await.unwrap();
}

#[tokio::test]
async fn wait_returns_the_typed_result() {
    let Fixture {
        host,
        session,
        branch_ctx,
        branch_instance,
        ..
    } = fixture(Arc::new(MockTools)).await;
    let wait = session
        .line("main")
        .and_then(|owner| owner.service::<Wait>())
        .unwrap();
    let typed = wait
        .wait(WaitCallRequest {
            task_id: None,
            timeout_ms: 1,
        })
        .await
        .unwrap();
    let wire = call(
        &branch_ctx,
        branch_instance,
        "wait",
        "wait",
        vec![json!({"timeoutMs": 1}).into()],
    )
    .await;
    let WaitResult::Timeout { .. } = typed else {
        panic!("the typed wait timed out: {typed:?}");
    };
    assert_eq!(
        serde_json::to_value(&typed).unwrap()["reason"],
        wire["reason"],
        "both callers read the same end"
    );
    assert!(wire["waitedMs"].is_number(), "{wire}");
    let dispatch = branch_ctx
        .get_at::<dyn HostDispatch>(&host_key("wait").instance(branch_instance))
        .expect("wait is a face in the branch instance");
    let mut subscribed = dim_agent_capabilities::wait::subscribe(&wait);
    let mut wire_pending = Box::pin(settle(
        dispatch
            .invoke(
                "wait",
                BridgeValue::List(vec![json!({"timeoutMs": 300_000}).into()]),
            )
            .unwrap(),
    ));
    tokio::select! {
        result = &mut wire_pending => panic!("pending wire wait ended early: {result:?}"),
        _ = subscribed.subscribed() => {},
    }
    let duplicate = settle(
        dispatch
            .invoke(
                "wait",
                BridgeValue::List(vec![json!({"timeoutMs": 1}).into()]),
            )
            .unwrap(),
    )
    .await
    .expect_err("the pending wire wait owns the slot");
    assert_eq!(duplicate.code(), Some("AlreadyWaiting"));
    drop(wire_pending);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        match wait
            .wait(WaitCallRequest {
                task_id: None,
                timeout_ms: 1,
            })
            .await
        {
            Ok(WaitResult::Timeout { .. }) => break,
            Err(WaitCallError::AlreadyWaiting) if tokio::time::Instant::now() < deadline => {
                tokio::task::yield_now().await;
            }
            other => panic!("dropping the wire call must release the single-wait slot: {other:?}"),
        }
    }
    let mut pending = Box::pin(wait.wait(WaitCallRequest {
        task_id: None,
        timeout_ms: 300_000,
    }));
    std::future::poll_fn(|cx| {
        assert!(std::future::Future::poll(pending.as_mut(), cx).is_pending());
        std::task::Poll::Ready(())
    })
    .await;
    assert_eq!(
        wait.wait(WaitCallRequest {
            task_id: None,
            timeout_ms: 1,
        })
        .await,
        Err(WaitCallError::AlreadyWaiting),
        "the pending native call must own the slot"
    );
    drop(pending);
    assert!(
        matches!(
            wait.wait(WaitCallRequest {
                task_id: None,
                timeout_ms: 1,
            })
            .await
            .unwrap(),
            WaitResult::Timeout { .. }
        ),
        "dropping the native call must release the single-wait slot"
    );
    host.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_line_takes_input_only_while_its_head_stands() {
    fn input(id: &str, text: &str) -> InputMessageData {
        InputMessageData {
            submission_id: Some(id.into()),
            ..InputMessageData::text(text, Some(InputMode::Queue))
        }
    }
    let Fixture { host, session, .. } = fixture(Arc::new(MockTools)).await;
    let head = session.sequence("main").unwrap();

    let written = session
        .line_of("main")
        .unwrap()
        .context()
        .input_if_head(input("test:head", "one"), head)
        .await
        .expect("the line's face takes inputIfHead");
    let written = serde_json::to_value(&*written.expect("a standing head commits")).unwrap();
    assert!(
        written["sequence"].is_u64(),
        "a standing head commits the input: {written}"
    );
    let sequence = written["sequence"].as_u64().unwrap();
    assert!(
        sequence > head,
        "the input commits behind the head the caller named: head {head}, event {written}"
    );
    let native = session
        .line_of("main")
        .unwrap()
        .context()
        .input(input("test:head", "one"))
        .await
        .unwrap()
        .event;
    assert_eq!(
        written,
        serde_json::to_value(&*native).unwrap(),
        "the face answers the event the binding answers"
    );

    let moved = session
        .line_of("main")
        .unwrap()
        .context()
        .input_if_head(input("test:moved", "two"), head)
        .await
        .expect("the face answers");
    assert!(
        moved.is_none(),
        "a fact behind the expected head writes nothing"
    );
    assert!(
        session
            .lookup("main", "test:moved")
            .await
            .unwrap()
            .is_none()
    );
    host.close().await.unwrap();
}

#[tokio::test]
async fn tool_host_executes_as_the_typed_port_does() {
    struct FaceTools;
    impl ToolDriver for FaceTools {
        fn definitions(&self) -> Vec<ToolDefinition> {
            MockTools.definitions()
        }
        fn resolve_write(
            &self,
            mut call: ToolCall,
            cancel: CancellationToken,
        ) -> HostFuture<'_, ToolCall> {
            Box::pin(async move {
                if call.name == "hold" {
                    cancel.cancelled().await;
                    return Err(HostError::Cancelled("resolve cancelled".into()));
                }
                call.input.insert("resolved".into(), json!(true));
                Ok(call)
            })
        }
        fn concurrency(
            &self,
            call: &ToolCall,
        ) -> dim_agent_capabilities::tool_registry::ToolConcurrency {
            if call.name == "echo" {
                dim_agent_capabilities::tool_registry::ToolConcurrency::Concurrent
            } else {
                dim_agent_capabilities::tool_registry::ToolConcurrency::Exclusive
            }
        }
        fn execute(
            &self,
            call: ToolCall,
            context: ToolExecutionContext,
            cancel: CancellationToken,
        ) -> HostFuture<'_, ToolResult> {
            MockTools.execute(call, context, cancel)
        }
    }

    let tools = Arc::new(FaceTools);
    let Fixture {
        host,
        session_ctx,
        session_instance,
        ..
    } = fixture(tools.clone()).await;
    let typed_host = ToolHost::new(tools);
    let call_data = ToolCall {
        id: "call-1".into(),
        name: "echo".into(),
        input: json!({"text": "faces"}).as_object().unwrap().clone(),
    };
    let context = ToolExecutionContext {
        turn_id: "turn-1".into(),
        request_id: "request-1".into(),
        branch_id: "main".into(),
    };

    let typed = typed_host
        .execute(call_data.clone(), context.clone(), never_cancelled())
        .await
        .unwrap();
    let wire = call(
        &session_ctx,
        session_instance,
        "toolHost",
        "execute",
        vec![json!(&call_data).into(), json!(&context).into(), never()],
    )
    .await;
    assert_eq!(serde_json::to_value(&typed).unwrap(), wire);

    let typed_declarations = typed_host.declarations();
    let wire_declarations = call(
        &session_ctx,
        session_instance,
        "toolHost",
        "declarations",
        vec![],
    )
    .await;
    assert_eq!(
        serde_json::to_value(&typed_declarations).unwrap(),
        wire_declarations
    );

    let typed_resolved = typed_host
        .resolve_write(call_data.clone(), never_cancelled())
        .await
        .unwrap();
    let wire_resolved = call(
        &session_ctx,
        session_instance,
        "toolHost",
        "resolveWrite",
        vec![json!(&call_data).into(), never()],
    )
    .await;
    assert_eq!(
        serde_json::to_value(&typed_resolved).unwrap(),
        wire_resolved
    );
    assert_eq!(wire_resolved["input"]["resolved"], json!(true));

    let hold_call = ToolCall {
        id: "call-hold".into(),
        name: "hold".into(),
        input: serde_json::Map::new(),
    };
    let cancelled =
        BridgeValue::callback(|_| Ok(BridgeValue::future(async { Ok(json!(null).into()) })));
    let dispatch = session_ctx
        .get_at::<dyn HostDispatch>(&host_key("toolHost").instance(session_instance))
        .expect("toolHost is a face in the Session instance");
    let wire_cancelled = settle(
        dispatch
            .invoke(
                "resolveWrite",
                BridgeValue::List(vec![json!(&hold_call).into(), cancelled]),
            )
            .unwrap(),
    )
    .await
    .expect_err("resolveWrite respects caller cancellation");
    assert_eq!(wire_cancelled.code(), Some("Cancelled"));

    for sample in [call_data, hold_call] {
        let typed_order = typed_host.ordering(sample.clone());
        let wire_order = call(
            &session_ctx,
            session_instance,
            "toolHost",
            "ordering",
            vec![json!(&sample).into()],
        )
        .await;
        assert_eq!(serde_json::to_value(typed_order).unwrap(), wire_order);
    }

    host.close().await.unwrap();
}
