use crate::{
    catalog::Declaration,
    error::{EventHubError, SessionsFailure, TRANSPORT, sessions_code},
    hub::Shared,
    model::{INLINE_BODY_LIMIT_BYTES, PREVIEW_BYTES, PublishRequest, Target, validate_publish},
    state::{InstanceState, KeyedLock, MAX_DELIVERIES_IN_FLIGHT},
    store::{Document, GuideRecord, LastFailure, Store, Subscription},
    subscribe::{refresh_submission, write_live_guide},
    text::{digest, preview, stamp},
};
use dim_agent_capabilities::host::{SessionFiles, StoredSessionFile};
use dim_agent_types::{InputMode, markup::escaped};
use futures_util::{StreamExt, stream};
use jiff::Timestamp;
use rutis::Ctx;
use rutis::host::CtxHost;
use rutis_bridge::session::{HostDispatch, settle};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
};

const EVENT_FILE: &str = "event.txt";

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Receipt {
    pub event_id: String,
    pub deliveries: Vec<Delivery>,
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub(crate) enum Delivery {
    #[serde(rename_all = "camelCase")]
    Delivered {
        session_id: String,
        branch_id: String,
        subscription_ids: Vec<String>,
        input_id: String,
        sequence: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        truncated: Option<bool>,
        #[serde(skip_serializing_if = "Option::is_none")]
        repeated: Option<bool>,
    },
    #[serde(rename_all = "camelCase")]
    Gone {
        session_id: String,
        branch_id: String,
        subscription_ids: Vec<String>,
        code: String,
    },
    #[serde(rename_all = "camelCase")]
    Failed {
        session_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        branch_id: Option<String>,
        subscription_ids: Vec<String>,
        code: String,
        message: String,
    },
}

struct PlannedTarget {
    session_id: String,
    branch_id: String,
    subscription_ids: Vec<String>,
    explicit_mode: Option<InputMode>,
    effective_modes: Vec<InputMode>,
    mode: InputMode,
}

impl PlannedTarget {
    fn target(&self) -> Target {
        Target {
            session_id: self.session_id.clone(),
            branch_id: self.branch_id.clone(),
        }
    }
}

struct GuideRefresh {
    source: String,
}

enum Planned {
    Already(Delivery),
    Dispatch(DeliveryJob),
}

pub(crate) async fn publish(
    shared: Arc<Shared>,
    ctx: &Ctx,
    request: PublishRequest,
) -> Result<Value, EventHubError> {
    validate_publish(&request)?;
    let owner = ctx.instance();
    let activity = shared.activity.clone();
    let keep_ctx = shared.state.admission_ctx(&shared.ctx);
    tokio::spawn(async move {
        dim_app_server::ProcessActivity::keep_typed(&activity, &keep_ctx, move || async move {
            let declaration = shared
                .state
                .catalog()
                .held_by(&request.source, owner)
                .ok_or_else(|| {
                    EventHubError::unknown_source(format!(
                        "the calling row holds no source {}",
                        request.source
                    ))
                })?;
            let declared_mode = declaration
                .types
                .get(&request.r#type)
                .map(|declared| declared.mode)
                .ok_or_else(|| {
                    EventHubError::unknown_type(format!(
                        "source {} declares no type {}",
                        request.source, request.r#type
                    ))
                })?;
            let (to, unresolved) = resolved_to(&shared, request.to).await;
            let request = PublishRequest { to, ..request };
            publish_to_completion(shared, request, unresolved, declaration, declared_mode).await
        })
        .await
        .map_err(crate::hub::admission_error)?
    })
    .await
    .map_err(|error| EventHubError::transport(format!("the publish task ended: {error}")))?
}

#[derive(Clone)]
struct UnresolvedTarget {
    session_id: String,
    code: String,
    message: String,
}

async fn resolved_to(
    shared: &Shared,
    to: Vec<crate::model::ToTarget>,
) -> (Vec<crate::model::ToTarget>, Vec<UnresolvedTarget>) {
    let mut defaults: HashMap<String, Result<String, UnresolvedTarget>> = HashMap::new();
    let mut resolved = Vec::with_capacity(to.len());
    let mut unresolved = Vec::new();
    for mut target in to {
        if target.branch_id.is_none() {
            let answer = match defaults.get(&target.session_id) {
                Some(answer) => answer.clone(),
                None => {
                    let permit = shared.state.delivery_permit().await;
                    let answer = shared.default_branch(&target.session_id).await;
                    drop(permit);
                    let answer = match answer {
                        Ok(branch_id) => Ok(branch_id),
                        Err(error) => Err(UnresolvedTarget {
                            session_id: target.session_id.clone(),
                            code: error.code.to_owned(),
                            message: error.message,
                        }),
                    };
                    defaults.insert(target.session_id.clone(), answer.clone());
                    answer
                }
            };
            match answer {
                Ok(branch_id) => target.branch_id = Some(branch_id),
                Err(failure) => {
                    if !unresolved
                        .iter()
                        .any(|seen: &UnresolvedTarget| seen.session_id == failure.session_id)
                    {
                        unresolved.push(failure);
                    }
                    continue;
                }
            }
        }
        resolved.push(target);
    }
    (resolved, unresolved)
}

async fn publish_to_completion(
    shared: Arc<Shared>,
    request: PublishRequest,
    unresolved: Vec<UnresolvedTarget>,
    declaration: Declaration,
    declared_mode: InputMode,
) -> Result<Value, EventHubError> {
    let event_id = request
        .id
        .clone()
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let submission = submission_id(&request.source, &event_id);
    let event = shared.state.event_lock(&submission).await;
    let document = shared.store.document();
    let plans = plan_targets(&document.subscriptions, &request, declared_mode);
    let truncated = request.body.len() > INLINE_BODY_LIMIT_BYTES;
    let guide_digest = digest(&declaration.guide);
    let (repeated, lookup_failed) = looked_up(&shared, &plans, &submission).await;
    let pending: Vec<&PlannedTarget> = plans
        .iter()
        .filter(|plan| !repeated.contains_key(&(plan.session_id.clone(), plan.branch_id.clone())))
        .collect();
    let files = if truncated {
        overflow_files(&shared, &pending, &lookup_failed, &request.body, &event).await
    } else {
        HashMap::new()
    };
    let planned: Vec<Planned> = plans
        .iter()
        .map(|plan| {
            if let Some((input_id, sequence)) =
                repeated.get(&(plan.session_id.clone(), plan.branch_id.clone()))
            {
                return Planned::Already(Delivery::Delivered {
                    session_id: plan.session_id.clone(),
                    branch_id: plan.branch_id.clone(),
                    subscription_ids: plan.subscription_ids.clone(),
                    input_id: input_id.clone(),
                    sequence: *sequence,
                    truncated: None,
                    repeated: Some(true),
                });
            }
            let file = if lookup_failed.contains(&(plan.session_id.clone(), plan.branch_id.clone()))
            {
                None
            } else {
                files.get(&plan.session_id).and_then(Option::as_ref)
            };
            let text = event_text(request.title.as_deref(), &request.body, truncated);
            Planned::Dispatch(DeliveryJob {
                session_id: plan.session_id.clone(),
                branch_id: plan.branch_id.clone(),
                subscription_ids: plan.subscription_ids.clone(),
                mode: plan.mode,
                submission_id: submission.clone(),
                marker: marker(
                    &request.source,
                    &request.r#type,
                    &event_id,
                    &request.attributes,
                    file,
                    truncated,
                    &text,
                ),
                truncated: truncated && file.is_none(),
                refresh: guide_refresh(&document, plan, &request.source, &guide_digest),
            })
        })
        .collect();
    let service = shared.sessions.clone();
    let store = shared.store.clone();
    let state = shared.state.clone();
    let width = planned.len().max(1);
    let outcomes: Vec<(Delivery, Option<GuideRecord>)> = stream::iter(planned)
        .map(|planned| {
            let service = service.clone();
            let store = store.clone();
            let state = state.clone();
            async move {
                match planned {
                    Planned::Already(delivery) => (delivery, None),
                    Planned::Dispatch(job) => {
                        let _permit = state.delivery_permit().await;
                        deliver(service, store, state, job).await
                    }
                }
            }
        })
        .buffered(width)
        .collect()
        .await;
    let (mut deliveries, refreshes): (Vec<Delivery>, Vec<Option<GuideRecord>>) =
        outcomes.into_iter().unzip();
    deliveries.extend(unresolved.into_iter().map(|target| Delivery::Failed {
        session_id: target.session_id,
        branch_id: None,
        subscription_ids: Vec::new(),
        code: target.code,
        message: target.message,
    }));
    let refreshes: Vec<GuideRecord> = refreshes.into_iter().flatten().collect();
    reconcile_closed(&shared, &deliveries).await;
    if let Err(error) = apply_changes(&shared, &deliveries, &refreshes).await {
        tracing::warn!(%error, "EventHub could not record a publish's subscription changes");
    }
    Ok(json!(Receipt {
        event_id,
        deliveries,
    }))
}

fn plan_targets(
    subscriptions: &[Subscription],
    request: &PublishRequest,
    declared_mode: InputMode,
) -> Vec<PlannedTarget> {
    let mut plans: Vec<PlannedTarget> = Vec::new();
    let find = |plans: &mut Vec<PlannedTarget>, session_id: &str, branch_id: &str| {
        if let Some(index) = plans
            .iter()
            .position(|plan| plan.session_id == session_id && plan.branch_id == branch_id)
        {
            return index;
        }
        plans.push(PlannedTarget {
            session_id: session_id.to_owned(),
            branch_id: branch_id.to_owned(),
            subscription_ids: Vec::new(),
            explicit_mode: None,
            effective_modes: Vec::new(),
            mode: InputMode::Queue,
        });
        plans.len() - 1
    };
    for target in &request.to {
        let index = find(
            &mut plans,
            &target.session_id,
            target
                .branch_id
                .as_deref()
                .expect("publish targets resolve their branch before planning"),
        );
        if plans[index].explicit_mode.is_none() {
            plans[index].explicit_mode = target.mode;
        }
    }
    for subscription in subscriptions {
        if !subscription.selects(&request.source, &request.r#type, &request.attributes) {
            continue;
        }
        let index = find(
            &mut plans,
            &subscription.target.session_id,
            &subscription.target.branch_id,
        );
        plans[index].subscription_ids.push(subscription.id.clone());
        plans[index]
            .effective_modes
            .push(subscription.effective_mode(declared_mode));
    }
    for plan in &mut plans {
        plan.mode = plan
            .explicit_mode
            .or_else(|| strongest(&plan.effective_modes))
            .unwrap_or(declared_mode);
    }
    plans
}

fn strongest(modes: &[InputMode]) -> Option<InputMode> {
    modes.iter().copied().max_by_key(|mode| match mode {
        InputMode::Steer => 3,
        InputMode::Queue => 2,
        InputMode::Append => 1,
    })
}

enum Lookup {
    Held(String, u64),
    NotHeld,
    Failed,
}

async fn looked_up(
    shared: &Shared,
    plans: &[PlannedTarget],
    submission: &str,
) -> (
    HashMap<(String, String), (String, u64)>,
    HashSet<(String, String)>,
) {
    let jobs: Vec<(String, String)> = plans
        .iter()
        .map(|plan| (plan.session_id.clone(), plan.branch_id.clone()))
        .collect();
    let answers: Vec<((String, String), Lookup)> = stream::iter(jobs)
        .map(|(session_id, branch_id)| {
            let submission = submission.to_owned();
            async move {
                let key = (session_id.clone(), branch_id.clone());
                let answer = lookup_branch(shared, session_id, branch_id, submission).await;
                (key, answer)
            }
        })
        .buffered(MAX_DELIVERIES_IN_FLIGHT)
        .collect()
        .await;
    let mut held = HashMap::new();
    let mut failed = HashSet::new();
    for (key, answer) in answers {
        match answer {
            Lookup::Held(input_id, sequence) => {
                held.insert(key, (input_id, sequence));
            }
            Lookup::NotHeld => {}
            Lookup::Failed => {
                failed.insert(key);
            }
        }
    }
    (held, failed)
}

async fn lookup_branch(
    shared: &Shared,
    session_id: String,
    branch_id: String,
    submission: String,
) -> Lookup {
    let _permit = shared.state.delivery_permit().await;
    let answer = line(
        shared.sessions.as_ref(),
        &session_id,
        &branch_id,
        "lookup",
        vec![json!(submission)],
    )
    .await;
    match answer {
        Ok(Ok(Some(Value::Null))) => Lookup::NotHeld,
        Ok(Ok(Some(event))) => match (event["id"].as_str(), event["sequence"].as_u64()) {
            (Some(input_id), Some(sequence)) => Lookup::Held(input_id.to_owned(), sequence),
            _ => Lookup::NotHeld,
        },
        Ok(Ok(None)) => Lookup::Failed,
        _ => Lookup::Failed,
    }
}

async fn overflow_files(
    shared: &Shared,
    plans: &[&PlannedTarget],
    lookup_failed: &HashSet<(String, String)>,
    body: &str,
    event: &KeyedLock,
) -> HashMap<String, Option<StoredSessionFile>> {
    let mut sessions: Vec<String> = Vec::new();
    for plan in plans {
        if lookup_failed.contains(&(plan.session_id.clone(), plan.branch_id.clone())) {
            continue;
        }
        if !sessions.contains(&plan.session_id) {
            sessions.push(plan.session_id.clone());
        }
    }
    let Some(service) = shared.ctx.get::<SessionFiles>() else {
        return sessions
            .into_iter()
            .map(|session| (session, None))
            .collect();
    };
    let body = body.to_owned();
    stream::iter(sessions)
        .map(|session_id| {
            let service = service.clone();
            let body = body.clone();
            let cancel = shared.stop.clone();
            async move {
                if let Some(file) = event.files().get(&session_id).cloned() {
                    return (session_id, Some(file));
                }
                let stored = service
                    .0
                    .put(
                        session_id.clone(),
                        EVENT_FILE.to_owned(),
                        body.into_bytes(),
                        cancel,
                    )
                    .await
                    .ok();
                if let Some(file) = &stored {
                    event.files().insert(session_id.clone(), file.clone());
                }
                (session_id, stored)
            }
        })
        .buffered(MAX_DELIVERIES_IN_FLIGHT)
        .collect()
        .await
}

fn guide_refresh(
    document: &Document,
    plan: &PlannedTarget,
    source: &str,
    digest: &str,
) -> Option<GuideRefresh> {
    if plan.subscription_ids.is_empty() {
        return None;
    }
    match document.guide(&plan.target(), source) {
        Some(record) if record.digest == digest => None,
        _ => Some(GuideRefresh {
            source: source.to_owned(),
        }),
    }
}

struct DeliveryJob {
    session_id: String,
    branch_id: String,
    subscription_ids: Vec<String>,
    mode: InputMode,
    submission_id: String,
    marker: String,
    truncated: bool,
    refresh: Option<GuideRefresh>,
}

async fn deliver(
    service: Arc<dyn HostDispatch>,
    store: Arc<Store>,
    state: Arc<InstanceState>,
    job: DeliveryJob,
) -> (Delivery, Option<GuideRecord>) {
    let refreshed = match &job.refresh {
        Some(refresh) => refresh_guide(&service, &store, &state, &job, refresh).await,
        None => None,
    };
    let (session_id, branch_id, subscription_ids) = (
        job.session_id.clone(),
        job.branch_id.clone(),
        job.subscription_ids.clone(),
    );
    let write = json!({
        "submission_id": job.submission_id,
        "mode": job.mode,
        "blocks": [{ "type": "raw", "text": job.marker }],
    });
    let delivery = match write_published(service.as_ref(), &session_id, &branch_id, write).await {
        Ok(Ok((input_id, sequence))) => Delivery::Delivered {
            session_id: session_id.clone(),
            branch_id: branch_id.clone(),
            subscription_ids: subscription_ids.clone(),
            input_id,
            sequence,
            truncated: job.truncated.then_some(true),
            repeated: None,
        },
        Ok(Err(failure)) => {
            let gone = matches!(
                sessions_code(&failure.code),
                "branch_missing" | "branch_ended"
            );
            if gone {
                Delivery::Gone {
                    session_id: session_id.clone(),
                    branch_id: branch_id.clone(),
                    subscription_ids: subscription_ids.clone(),
                    code: sessions_code(&failure.code).to_owned(),
                }
            } else {
                Delivery::Failed {
                    session_id: session_id.clone(),
                    branch_id: Some(branch_id.clone()),
                    subscription_ids: subscription_ids.clone(),
                    code: sessions_code(&failure.code).to_owned(),
                    message: failure.message,
                }
            }
        }
        Err(message) => Delivery::Failed {
            session_id: session_id.clone(),
            branch_id: Some(branch_id.clone()),
            subscription_ids: subscription_ids.clone(),
            code: TRANSPORT.into(),
            message,
        },
    };
    (delivery, refreshed)
}

async fn refresh_guide(
    service: &Arc<dyn HostDispatch>,
    store: &Arc<Store>,
    state: &Arc<InstanceState>,
    job: &DeliveryJob,
    refresh: &GuideRefresh,
) -> Option<GuideRecord> {
    let target = Target {
        session_id: job.session_id.clone(),
        branch_id: job.branch_id.clone(),
    };
    let _session = state.session_lock(&job.session_id).await;
    if !store.document().names_source(&target, &refresh.source) {
        return None;
    }
    let declaration = state.catalog().source(&refresh.source)?;
    let digest = digest(&declaration.guide);
    match write_live_guide(
        service.as_ref(),
        &target,
        refresh_submission(&refresh.source),
        &refresh.source,
        &declaration.guide,
    )
    .await
    {
        Ok(()) => Some(GuideRecord {
            target,
            source: refresh.source.clone(),
            digest,
        }),
        Err(_) => None,
    }
}

async fn apply_changes(
    shared: &Shared,
    deliveries: &[Delivery],
    refreshes: &[GuideRecord],
) -> Result<(), EventHubError> {
    let mut removed: HashSet<String> = HashSet::new();
    let mut cleared: HashSet<String> = HashSet::new();
    let mut failed: HashMap<String, String> = HashMap::new();
    for delivery in deliveries {
        match delivery {
            Delivery::Delivered {
                subscription_ids, ..
            } => cleared.extend(subscription_ids.iter().cloned()),
            Delivery::Gone {
                subscription_ids, ..
            } => removed.extend(subscription_ids.iter().cloned()),
            Delivery::Failed {
                subscription_ids,
                code,
                ..
            } => failed.extend(subscription_ids.iter().map(|id| (id.clone(), code.clone()))),
        }
    }
    if removed.is_empty() && cleared.is_empty() && failed.is_empty() && refreshes.is_empty() {
        return Ok(());
    }
    let now = stamp(Timestamp::now());
    let refreshes = refreshes.to_vec();
    shared
        .store
        .change(move |document| {
            let before = document.subscriptions.len();
            document
                .subscriptions
                .retain(|subscription| !removed.contains(subscription.id.as_str()));
            let mut changed = document.subscriptions.len() != before;
            for subscription in &mut document.subscriptions {
                if let Some(code) = failed.get(subscription.id.as_str()) {
                    if subscription
                        .last_failure
                        .as_ref()
                        .map(|failure| failure.code.as_str())
                        != Some(code.as_str())
                    {
                        subscription.last_failure = Some(LastFailure {
                            code: (*code).to_owned(),
                            at: now.clone(),
                        });
                        changed = true;
                    }
                } else if cleared.contains(subscription.id.as_str())
                    && subscription.last_failure.is_some()
                {
                    subscription.last_failure = None;
                    changed = true;
                }
            }
            for record in &refreshes {
                if document.names_source(&record.target, &record.source) {
                    changed |= document.set_guide(&record.target, &record.source, &record.digest);
                }
            }
            Ok((changed, ()))
        })
        .await
}

async fn reconcile_closed(shared: &Shared, deliveries: &[Delivery]) {
    let mut sessions: Vec<String> = Vec::new();
    for delivery in deliveries {
        if let Delivery::Failed {
            session_id, code, ..
        } = delivery
            && code == "session_closed"
            && !sessions.contains(session_id)
        {
            sessions.push(session_id.clone());
        }
    }
    for session_id in sessions {
        if session_exists(shared, &session_id).await == SessionPresence::Missing {
            shared.remove_session(&session_id).await;
        }
    }
}

pub(crate) async fn reconcile(shared: Arc<Shared>) {
    let _ = dim_app_server::ProcessActivity::keep_typed(&shared.activity, &shared.ctx, || async {
        let mut sessions: Vec<String> = Vec::new();
        for subscription in shared.store.read() {
            if !sessions.contains(&subscription.target.session_id) {
                sessions.push(subscription.target.session_id);
            }
        }
        stream::iter(sessions)
            .map(|session_id| {
                let shared = shared.clone();
                async move {
                    if !shared.stop.is_cancelled()
                        && session_exists(&shared, &session_id).await == SessionPresence::Missing
                    {
                        shared.remove_session(&session_id).await;
                    }
                }
            })
            .buffered(MAX_DELIVERIES_IN_FLIGHT)
            .collect::<Vec<()>>()
            .await;
    })
    .await;
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SessionPresence {
    Exists,
    Missing,
    Unknown,
}

async fn session_exists(shared: &Shared, session_id: &str) -> SessionPresence {
    match sessions(
        shared.sessions.as_ref(),
        "exists",
        json!({ "sessionId": session_id }),
    )
    .await
    {
        Ok(Ok(Some(value))) => match value["exists"].as_bool() {
            Some(true) => SessionPresence::Exists,
            Some(false) => SessionPresence::Missing,
            None => SessionPresence::Unknown,
        },
        _ => SessionPresence::Unknown,
    }
}

pub(crate) fn submission_id(source: &str, event_id: &str) -> String {
    format!("eventhub:{source}:{event_id}")
}

fn event_text(title: Option<&str>, body: &str, truncated: bool) -> String {
    let body = if truncated {
        preview(body, PREVIEW_BYTES)
    } else {
        body
    };
    match title {
        Some(title) => format!("{title}\n{body}"),
        None => body.to_owned(),
    }
}

fn marker(
    source: &str,
    event_type: &str,
    event_id: &str,
    attributes: &BTreeMap<String, String>,
    file: Option<&dim_agent_capabilities::host::StoredSessionFile>,
    truncated: bool,
    text: &str,
) -> String {
    let mut marker = format!(
        "<dim-event source=\"{}\" type=\"{}\" id=\"{}\"",
        escaped(source),
        escaped(event_type),
        escaped(event_id)
    );
    for (name, value) in attributes {
        marker.push_str(&format!(" {name}=\"{}\"", escaped(value)));
    }
    if let Some(file) = file {
        marker.push_str(&format!(
            " file=\"{}\" bytes=\"{}\"",
            escaped(&file.path.to_string_lossy()),
            file.bytes
        ));
    }
    if truncated && file.is_none() {
        marker.push_str(" truncated=\"true\"");
    }
    marker.push('>');
    marker.push_str(&escaped(text));
    marker.push_str("</dim-event>");
    marker
}

pub(crate) async fn sessions(
    service: &dyn HostDispatch,
    method: &str,
    args: Value,
) -> Result<Result<Option<Value>, SessionsFailure>, String> {
    let call = service
        .invoke(method, json!([args]).into())
        .map_err(|error| error.to_string())?;
    let envelope = settle(call)
        .await
        .map_err(|error| error.to_string())?
        .json()
        .map_err(|error| error.to_string())?;
    if envelope["ok"] == json!(true) {
        return Ok(Ok(envelope.get("value").cloned()));
    }
    let error = &envelope["error"];
    let code = error["owner_code"]
        .as_str()
        .or_else(|| error["code"].as_str())
        .unwrap_or("failed");
    Ok(Err(SessionsFailure::new(
        code,
        error["message"]
            .as_str()
            .unwrap_or("the sessions service refused the input"),
    )))
}

async fn line(
    service: &dyn HostDispatch,
    session_id: &str,
    branch_id: &str,
    method: &str,
    args: Vec<Value>,
) -> Result<Result<Option<Value>, SessionsFailure>, String> {
    sessions(
        service,
        "call",
        json!({
            "sessionId": session_id,
            "lineId": branch_id,
            "service": "timelineContext",
            "method": method,
            "args": args,
        }),
    )
    .await
}

pub(crate) async fn write_published(
    service: &dyn HostDispatch,
    session_id: &str,
    branch_id: &str,
    input: Value,
) -> Result<Result<(String, u64), SessionsFailure>, String> {
    let reply = match line(service, session_id, branch_id, "input", vec![input]).await? {
        Ok(Some(reply)) => reply,
        Ok(None) => return Err("input answered no write".to_owned()),
        Err(failure) => return Ok(Err(failure)),
    };
    let event = &reply["event"];
    let (Some(input_id), Some(sequence)) = (event["id"].as_str(), event["sequence"].as_u64())
    else {
        return Err("input reply has no committed event".to_owned());
    };
    match line(
        service,
        session_id,
        branch_id,
        "waitPublished",
        vec![json!(sequence)],
    )
    .await?
    {
        Ok(_) => Ok(Ok((input_id.to_owned(), sequence))),
        Err(failure) => Ok(Err(SessionsFailure {
            code: "publication_unknown".to_owned(),
            message: format!(
                "the input's publication was not confirmed: {}",
                failure.message
            ),
        })),
    }
}
