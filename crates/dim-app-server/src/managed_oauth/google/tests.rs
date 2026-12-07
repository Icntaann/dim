use super::super::CredentialLease;
use super::*;
use axum::{
    Json, Router,
    body::Body,
    extract::State,
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::post,
};
use dim_agent_aimux::AimuxPlugin;
use dim_agent_capabilities::{
    adapters::MockTools,
    file_storage::{FileStorage, FileStoragePlugin},
    host::{
        CredentialRecoveryPhase, CredentialRejection, HostError, HostErrorKind,
        HttpModelConnection, ModelChunk, ModelConnection, ModelHost, ModelProtocol,
        ModelStopReason, ModelStream, RecoverModelConnection, RecoveredModelConnection,
        ResolvedModelConnection, ToolDriver, ToolExecutionContext,
    },
    model_provider::{RecoveryContext, RetryObserver, invoke_with_recovery},
};
use dim_agent_types::{Message, MessageContent, MessagePart, ModelRequest, Role, ToolContent};
use futures_util::StreamExt;
use ring::signature::{ECDSA_P256_SHA256_FIXED, UnparsedPublicKey};
use rutis::{
    Ctx,
    host::{CtxHost, FiberState},
};
use serde_json::json;
use std::{collections::HashMap, sync::Mutex};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Grant {
    nonce: String,
    challenge: String,
    public_key: Vec<u8>,
    token_url: String,
    refreshed: bool,
    refreshes: usize,
}

async fn token(
    State(state): State<FixtureState>,
    headers: HeaderMap,
    body: String,
) -> axum::response::Response {
    let form: HashMap<_, _> = url::form_urlencoded::parse(body.as_bytes())
        .into_owned()
        .collect();
    let mut g = state.grant.lock().unwrap();
    assert_eq!(form["client_id"], "fixture-client");
    assert_eq!(form["client_secret"], "fixture-secret");
    let parts: Vec<_> = headers["dpop"].to_str().unwrap().split('.').collect();
    let decode = |s: &str| serde_json::from_slice::<Value>(&B64.decode(s).unwrap()).unwrap();
    let hdr = decode(parts[0]);
    assert_eq!(hdr["typ"], "dpop+jwt");
    assert_eq!(hdr["alg"], "ES256");
    let jwk = &hdr["jwk"];
    let mut point = vec![4];
    for k in ["x", "y"] {
        point.extend(B64.decode(jwk[k].as_str().unwrap()).unwrap());
    }
    UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, &point)
        .verify(
            parts[..2].join(".").as_bytes(),
            &B64.decode(parts[2]).unwrap(),
        )
        .unwrap();
    let claims = decode(parts[1]);
    assert_eq!(claims["htu"], g.token_url);
    assert_eq!(claims["htm"], "POST");
    if form["grant_type"] == "authorization_code" {
        assert_eq!(
            claims["jti"],
            B64.encode(Sha256::digest(form["code"].as_bytes()))
        );
        assert_eq!(
            g.challenge,
            B64.encode(Sha256::digest(form["code_verifier"].as_bytes()))
        );
        let id = json!({"iss":ISSUER,"aud":"fixture-client","nonce":g.nonce,"sub":"user-subject","exp":Service::now()/1000+3600});
        let scope = if form["code"] == "denied" {
            "openid"
        } else {
            SCOPE
        };
        g.public_key = point;
        return Json(json!({"id_token":format!("e30.{}.fixture", B64.encode(id.to_string())),"access_token":"access","refresh_token":"refresh","token_type":"Bearer","scope":scope,"expires_in":3600})).into_response();
    }
    assert_eq!(form["grant_type"], "refresh_token");
    assert_eq!(form["refresh_token"], "refresh");
    assert_eq!(g.public_key, point);
    if claims["nonce"].is_null() {
        return (
            StatusCode::BAD_REQUEST,
            [("DPoP-Nonce", "challenge")],
            Json(json!({"error":"use_dpop_nonce"})),
        )
            .into_response();
    }
    assert_eq!(claims["nonce"], "challenge");
    g.refreshed = true;
    g.refreshes += 1;
    Json(json!({"access_token":"renewed","expires_in":3600})).into_response()
}

#[tokio::test]
async fn google_plan_browser_grant_refresh_and_logout() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let cfg = config("fixture-client");
    let fixture = super::super::Config {
        issuer: base.clone(),
        authorization: Some(base.join("/authorize").unwrap()),
        token: base.join("/token").unwrap(),
        relay: base.join("/v1beta").unwrap(),
        ..cfg.clone()
    };
    let grant = Arc::new(Mutex::new(Grant {
        token_url: fixture.token.to_string(),
        ..Default::default()
    }));
    let server = tokio::spawn(
        axum::serve(
            listener,
            Router::new()
                .route("/token", post(token))
                .with_state(FixtureState {
                    grant: grant.clone(),
                    relay: Arc::new(Mutex::new(PlanRelay::default())),
                }),
        )
        .into_future(),
    );
    let home = tempfile::tempdir().unwrap();
    let root = Ctx::root().unwrap();
    let files = root.plugin(FileStoragePlugin::new(vec![
        home.path().canonicalize().unwrap(),
    ]));
    let mut watch = files.watch();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while watch.borrow().state != FiberState::Active {
            assert_ne!(watch.borrow().state, FiberState::Failed);
            watch.changed().await.unwrap();
        }
    })
    .await
    .unwrap();
    let service = Service::new(
        root.get::<FileStorage>().unwrap(),
        root.clone(),
        0,
        "googleAiUltra",
        fixture,
        &cfg,
        Some("fixture-secret".into()),
    )
    .unwrap();
    let cancel = CancellationToken::new();
    let redirect = "http://127.0.0.1:9876/auth/callback";
    assert!(
        service
            .google_begin("https://example.org/auth/callback", &cancel)
            .await
            .is_err()
    );
    for code in ["unauthorized_client", "denied", "granted"] {
        let begin = service.google_begin(redirect, &cancel).await.unwrap();
        let query: HashMap<_, _> = begin.authorization_url.query_pairs().into_owned().collect();
        assert_eq!(query["code_challenge_method"], "S256");
        assert_eq!(query["redirect_uri"], redirect);
        {
            let mut g = grant.lock().unwrap();
            g.nonce = query["nonce"].clone();
            g.challenge = query["code_challenge"].clone();
        }
        let mut callback = Url::parse(redirect).unwrap();
        callback
            .query_pairs_mut()
            .append_pair(
                if code == "unauthorized_client" {
                    "error"
                } else {
                    "code"
                },
                code,
            )
            .append_pair("state", &query["state"]);
        let outcome = service
            .complete_browser(begin.attempt_id, callback, &cancel)
            .await;
        if code != "granted" {
            assert!(matches!(outcome, Err(OAuthError::InvalidResponse(_))));
            assert!(
                service
                    .google_status(&cancel)
                    .await
                    .unwrap()
                    .account
                    .is_none()
            );
        } else {
            outcome.unwrap();
        }
    }
    let account = service.google_status(&cancel).await.unwrap();
    assert_eq!(account.account.as_ref().unwrap().subject, "user-subject");
    let lease = service.credential(None, &cancel).await.unwrap();
    let renewed = service.credential(Some(&lease), &cancel).await.unwrap();
    assert_eq!(renewed.bearer(), "renewed");
    assert_eq!(renewed.google_account(), account);
    assert!(grant.lock().unwrap().refreshed);
    service.logout(&cancel).await.unwrap();
    assert!(
        service
            .google_status(&cancel)
            .await
            .unwrap()
            .account
            .is_none()
    );
    service.close().await;
    files.dispose().await.unwrap();
    server.abort();
}

#[derive(Default)]
struct PlanRelay {
    requests: Vec<(HeaderMap, Value)>,
    fallback: Vec<String>,
}

#[derive(Clone)]
struct FixtureState {
    grant: Arc<Mutex<Grant>>,
    relay: Arc<Mutex<PlanRelay>>,
}

fn plan_sse(frames: &[Value]) -> Response {
    let body = frames
        .iter()
        .map(|frame| format!("data: {frame}\n\n"))
        .collect::<String>();
    Response::builder()
        .header("content-type", "text/event-stream")
        .body(Body::from(body))
        .unwrap()
}

fn plan_reply(text: &str) -> Response {
    plan_sse(&[
        json!({"event_type":"step.start","index":0,"step":{"type":"model_output"}}),
        json!({"event_type":"step.delta","index":0,"delta":{"type":"text","text":text}}),
        json!({"event_type":"step.stop","index":0}),
        json!({"event_type":"interaction.completed","interaction":{"status":"completed"}}),
    ])
}

fn plan_call() -> Response {
    plan_sse(&[
        json!({"event_type":"step.start","index":0,"step":{"type":"function_call","id":"call-fixture","name":"echo"}}),
        json!({"event_type":"step.delta","index":0,"delta":{"type":"arguments_delta","arguments":"{\"text\":\"synthetic-tool-input\"}"}}),
        json!({"event_type":"step.stop","index":0}),
        json!({"event_type":"interaction.completed","interaction":{"status":"requires_action"}}),
    ])
}

fn plan_refusal() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({"error":{"code":401,"message":"plan access rejected","status":"UNAUTHENTICATED"}})),
    )
        .into_response()
}

/// The synthetic plan endpoint answers by the turn's own prompt: the tool
/// result proves the function result came back, and the renewal and rejection
/// turns show which bearer the transport sent.
async fn plan(
    State(state): State<FixtureState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    state
        .relay
        .lock()
        .unwrap()
        .requests
        .push((headers.clone(), body.clone()));
    let authorization = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    let prompt = body["input"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|step| step["type"] == "user_input")
        .flat_map(|step| step["content"].as_array().into_iter().flatten())
        .filter_map(|part| part["text"].as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let result = body["input"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|step| step["type"] == "function_result")
        .and_then(|step| step["result"].as_str())
        .map(str::to_owned);
    if let Some(result) = result {
        return plan_reply(&format!("tool result: {result}"));
    }
    if prompt.contains("continue after renewal") {
        return if authorization == "Bearer renewed" {
            plan_reply("renewed answer")
        } else {
            plan_refusal()
        };
    }
    if prompt.contains("reject after renewal") {
        return plan_refusal();
    }
    plan_call()
}

async fn plan_fallback(State(state): State<FixtureState>, uri: Uri) -> Response {
    state
        .relay
        .lock()
        .unwrap()
        .fallback
        .push(uri.path().to_owned());
    StatusCode::NOT_FOUND.into_response()
}

#[derive(Debug, Default)]
struct Turn {
    text: String,
    calls: Vec<dim_agent_types::ToolCall>,
    content: Option<Vec<MessagePart>>,
    stop: Option<ModelStopReason>,
}

/// A retried attempt replaces the failed one, as the model flow does.
impl RetryObserver for Turn {
    fn retrying(&mut self) {
        *self = Self::default();
    }
}

fn consume_turn<'a>(
    mut stream: ModelStream,
    turn: &'a mut Turn,
    _: CancellationToken,
    _: &'a mut bool,
) -> futures_util::future::BoxFuture<'a, std::result::Result<(), HostError>> {
    Box::pin(async move {
        while let Some(chunk) = stream.next().await {
            match chunk? {
                ModelChunk::Text(text) => turn.text.push_str(&text),
                ModelChunk::ToolUse(call) => turn.calls.push(call),
                ModelChunk::Content(parts) => turn.content = Some(parts),
                ModelChunk::MessageStop { reason, .. } => turn.stop = Some(reason),
                _ => {}
            }
        }
        Ok(())
    })
}

fn plan_connection(lease: &CredentialLease) -> ModelConnection {
    ModelConnection::Http(HttpModelConnection {
        protocol: ModelProtocol::Gemini,
        base_url: lease.relay_base_url.clone(),
        headers: HashMap::new(),
        network: Default::default(),
        bearer: Some(lease.bearer().into()),
        api_key: None,
        preset: Some("google-ai-ultra".into()),
    })
}

struct PlanRecovery {
    service: Arc<Service>,
    lease: CredentialLease,
}

/// The product's rejection rule for a managed OAuth credential: the first 401
/// refreshes once, a rejection after that refresh is terminal.
impl RecoverModelConnection for PlanRecovery {
    fn rejection(&self, error: &HostError, phase: CredentialRecoveryPhase) -> CredentialRejection {
        if !matches!(
            error,
            HostError::Failed {
                kind: HostErrorKind::Http {
                    status: Some(401),
                    ..
                },
                ..
            }
        ) {
            return CredentialRejection::Unrelated;
        }
        match phase {
            CredentialRecoveryPhase::Initial => CredentialRejection::Recoverable,
            CredentialRecoveryPhase::Recovered => CredentialRejection::Terminal,
        }
    }
    fn recover(
        &self,
        cancel: CancellationToken,
    ) -> dim_agent_capabilities::host::HostFuture<'_, RecoveredModelConnection> {
        let service = self.service.clone();
        let rejected = self.lease.clone();
        Box::pin(async move {
            let lease = service
                .credential(Some(&rejected), &cancel)
                .await
                .map_err(|error| HostError::failed(error.to_string()))?;
            Ok(RecoveredModelConnection {
                connection: plan_connection(&lease),
                recovery: Arc::new(Self { service, lease }),
            })
        })
    }
    fn finish_rejected(
        &self,
        cancel: CancellationToken,
    ) -> dim_agent_capabilities::host::HostFuture<'_, ()> {
        let service = self.service.clone();
        let lease = self.lease.clone();
        Box::pin(async move {
            service
                .finish_rejected(&lease, &cancel)
                .await
                .map_err(|error| HostError::failed(error.to_string()))
        })
    }
}

async fn run_turn(
    host: &ModelHost,
    request: ModelRequest,
    resolved: ResolvedModelConnection,
    cancel: &CancellationToken,
) -> std::result::Result<Turn, HostError> {
    let request = Arc::new(request);
    let mut turn = Turn::default();
    invoke_with_recovery(
        host,
        &request,
        RecoveryContext::Standalone,
        resolved,
        cancel,
        &mut turn,
        consume_turn,
    )
    .await?;
    Ok(turn)
}

#[tokio::test]
async fn google_ultra_plan_entry_tool_turn_renewal_and_rejection_have_no_paid_fallback() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let cfg = config("fixture-client");
    let fixture = super::super::Config {
        issuer: base.clone(),
        authorization: Some(base.join("/authorize").unwrap()),
        token: base.join("/token").unwrap(),
        relay: base.join("/v1beta").unwrap(),
        ..cfg.clone()
    };
    let grant = Arc::new(Mutex::new(Grant {
        token_url: fixture.token.to_string(),
        ..Default::default()
    }));
    let relay = Arc::new(Mutex::new(PlanRelay::default()));
    let server = tokio::spawn(
        axum::serve(
            listener,
            Router::new()
                .route("/token", post(token))
                .route("/v1beta/interactions:createPerUserQuota", post(plan))
                .fallback(plan_fallback)
                .with_state(FixtureState {
                    grant: grant.clone(),
                    relay: relay.clone(),
                }),
        )
        .into_future(),
    );
    let home = tempfile::tempdir().unwrap();
    let root = Ctx::root().unwrap();
    let files = root.plugin(FileStoragePlugin::new(vec![
        home.path().canonicalize().unwrap(),
    ]));
    let mut watch = files.watch();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while watch.borrow().state != FiberState::Active {
            assert_ne!(watch.borrow().state, FiberState::Failed);
            watch.changed().await.unwrap();
        }
    })
    .await
    .unwrap();
    let service = Service::new(
        root.get::<FileStorage>().unwrap(),
        root.clone(),
        0,
        "googleAiUltra",
        fixture,
        &cfg,
        Some("fixture-secret".into()),
    )
    .unwrap();
    let cancel = CancellationToken::new();
    let redirect = "http://127.0.0.1:9876/auth/callback";

    let begin = service.google_begin(redirect, &cancel).await.unwrap();
    let query: HashMap<_, _> = begin.authorization_url.query_pairs().into_owned().collect();
    assert_eq!(query["client_id"], "fixture-client");
    assert_eq!(query["code_challenge_method"], "S256");
    assert_eq!(query["redirect_uri"], redirect);
    assert!(
        query["scope"]
            .split_ascii_whitespace()
            .any(|scope| scope == SCOPE)
    );
    {
        let mut g = grant.lock().unwrap();
        g.nonce = query["nonce"].clone();
        g.challenge = query["code_challenge"].clone();
    }
    let mut callback = Url::parse(redirect).unwrap();
    callback
        .query_pairs_mut()
        .append_pair("code", "granted")
        .append_pair("state", &query["state"]);
    service
        .complete_browser(begin.attempt_id, callback, &cancel)
        .await
        .unwrap();
    let account = service.google_status(&cancel).await.unwrap();
    assert_eq!(account.account.as_ref().unwrap().subject, "user-subject");

    let models = super::models();
    let model_id = models
        .first()
        .expect("the plan account lists a model")
        .entry
        .model_id
        .clone();
    let model_root = Ctx::root().unwrap();
    model_root.plugin(AimuxPlugin::default()).await.unwrap();
    let host = model_root.get::<ModelHost>().unwrap();
    let lease = service.credential(None, &cancel).await.unwrap();
    assert_eq!(lease.bearer(), "access");

    let request = |text: &str| {
        let mut request = ModelRequest::new(
            "google-ai-ultra",
            model_id.clone(),
            vec![Message::text(Role::User, text)],
        );
        request.tools = Some(MockTools.definitions().into());
        request
    };
    let resolved = |lease: &CredentialLease| ResolvedModelConnection {
        connection: plan_connection(lease),
        failure_policy: None,
        recovery: Some(Arc::new(PlanRecovery {
            service: service.clone(),
            lease: lease.clone(),
        })),
    };

    // The signed-in account runs an ordinary coding turn: the plan model asks
    // for a local tool, the tool runs, and its result goes back on the plan
    // route.
    let first = run_turn(
        &host,
        request("use the echo tool"),
        resolved(&lease),
        &cancel,
    )
    .await
    .unwrap();
    assert_eq!(first.calls.len(), 1);
    assert_eq!(first.calls[0].name, "echo");
    assert_eq!(first.calls[0].input["text"], "synthetic-tool-input");
    assert_eq!(first.stop, Some(ModelStopReason::ToolUse));
    let call = first.calls[0].clone();
    let result = MockTools
        .execute(
            call.clone(),
            ToolExecutionContext {
                turn_id: "turn-fixture".into(),
                request_id: "request-fixture".into(),
                branch_id: "branch-fixture".into(),
            },
            cancel.clone(),
        )
        .await
        .unwrap();
    let ToolContent::Text(output) = result.content else {
        panic!("the synthetic tool returned text")
    };
    assert_eq!(output, "synthetic-tool-input");
    let mut second = ModelRequest::new(
        "google-ai-ultra",
        model_id.clone(),
        vec![
            Message::text(Role::User, "use the echo tool"),
            Message {
                role: Role::Assistant,
                content: MessageContent::Parts(first.content.unwrap()),
                response_output: None,
            },
            Message {
                role: Role::ToolResult,
                content: MessageContent::Parts(vec![MessagePart::ToolResult {
                    tool_use_id: call.id,
                    content: ToolContent::Text(output),
                    structured_content: None,
                    is_error: None,
                }]),
                response_output: None,
            },
        ],
    );
    second.tools = Some(MockTools.definitions().into());
    let tool_turn = run_turn(&host, second, resolved(&lease), &cancel)
        .await
        .unwrap();
    assert_eq!(tool_turn.text, "tool result: synthetic-tool-input");
    assert_eq!(tool_turn.stop, Some(ModelStopReason::EndTurn));

    // The plan route rejects the credential. The product refreshes it once and
    // continues on the renewed bearer, without any paid route.
    let renewed_turn = run_turn(
        &host,
        request("continue after renewal"),
        resolved(&lease),
        &cancel,
    )
    .await
    .unwrap();
    assert_eq!(renewed_turn.text, "renewed answer");
    assert_eq!(grant.lock().unwrap().refreshes, 1);
    // A rejection after the refresh is terminal: it clears the stored
    // account and never falls back to another transport.
    let renewed = service.credential(None, &cancel).await.unwrap();
    assert_eq!(renewed.bearer(), "renewed");
    let error = run_turn(
        &host,
        request("reject after renewal"),
        resolved(&renewed),
        &cancel,
    )
    .await
    .unwrap_err();
    assert!(
        matches!(
            error,
            HostError::Failed {
                kind: HostErrorKind::Http {
                    status: Some(401),
                    ..
                },
                ..
            }
        ),
        "{error}"
    );
    assert!(
        error.to_string().contains("plan access rejected"),
        "{error}"
    );
    assert!(
        service
            .google_status(&cancel)
            .await
            .unwrap()
            .account
            .is_none()
    );
    assert!(matches!(
        service.credential(None, &cancel).await,
        Err(OAuthError::Missing)
    ));
    assert_eq!(grant.lock().unwrap().refreshes, 2);

    {
        let relay = relay.lock().unwrap();
        assert_eq!(relay.requests.len(), 6, "one plan request per attempt");
        assert!(relay.fallback.is_empty(), "no paid route was contacted");
        for (headers, body) in &relay.requests {
            assert!(!headers.contains_key("x-goog-api-key"));
            assert_eq!(body["store"], false);
            assert_eq!(body["model"], model_id);
        }
        let sent = relay
            .requests
            .iter()
            .map(|(headers, _)| {
                headers["authorization"]
                    .to_str()
                    .unwrap()
                    .trim_start_matches("Bearer ")
                    .to_owned()
            })
            .collect::<Vec<_>>();
        assert_eq!(
            sent,
            [
                "access", "access", "access", "renewed", "renewed", "renewed"
            ]
        );
    }

    service.close().await;
    files.dispose().await.unwrap();
    server.abort();
}
