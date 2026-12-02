//! The stage runner of the script runtime: one stage is one non-interactive
//! Session of the process `sessions` service.
//!
//! A stage Session is launched under the run's `submission_id` as its
//! `launchId`, so relaunching an activity whose Session was created but not
//! recorded answers that same Session instead of creating a second one. The
//! input carries the same submission id, which makes delivery, lookup and
//! withdrawal idempotent across a resume.
//!
//! The Session is non-interactive, so the `workflow` tool is refused inside a
//! stage and a stage cannot start another workflow.

use crate::engine::{self, publication_unknown, reloading, uncertain_delivery};
use crate::run_archive::{MAX_STAGE_OUTPUT_BYTES, RunArchive, RunRecord, StartedBy};
use crate::script_engine::{
    StageError, StageFuture, StageLaunch, StageReference, StageRequest, StageRunner, StageSession,
};
use dim_agent_types::markup::escaped;
use dim_agent_types::{
    ContentBlock, DEFAULT_BRANCH_ID, InputBlock, InputMessageData, InputMode, ModelId,
    PermissionPolicy, UserInput,
};
use rutis_bridge::session::HostDispatch;
use serde::Serialize;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

const POLL: Duration = Duration::from_secs(1);
const HISTORY_LIMIT: u64 = 256;

/// Runs stages as Sessions of the process `sessions` service.
pub struct SessionStages {
    archive: Arc<RunArchive>,
    sessions: Arc<dyn HostDispatch>,
}

impl SessionStages {
    pub fn new(archive: Arc<RunArchive>, sessions: Arc<dyn HostDispatch>) -> Self {
        Self { archive, sessions }
    }

    async fn launch_session(
        &self,
        run: &RunRecord,
        request: &StageRequest,
        cancel: &CancellationToken,
    ) -> StageLaunch {
        if cancel.is_cancelled() {
            return StageLaunch::Failed(StageError::Cancelled);
        }
        let args = match serde_json::to_value(stage_launch(run, request)) {
            Ok(args) => args,
            Err(error) => {
                return StageLaunch::Failed(StageError::failed(format!(
                    "the stage launch cannot be serialized: {error}"
                )));
            }
        };
        match engine::sessions(self.sessions.as_ref(), "launch", args).await {
            Ok(Ok(Some(value))) => {
                let Some(session_id) = value["sessionId"].as_str() else {
                    return StageLaunch::Failed(StageError::failed(
                        "the launch reply has no session",
                    ));
                };
                let policy =
                    match serde_json::from_value::<PermissionPolicy>(value["policy"].clone()) {
                        Ok(policy) => policy,
                        Err(error) => {
                            return StageLaunch::Failed(StageError::failed(format!(
                                "the launch reply has no effective policy: {error}"
                            )));
                        }
                    };
                StageLaunch::Session {
                    session: StageSession {
                        submission_id: request.submission_id.clone(),
                        session_id: session_id.to_string(),
                    },
                    policy: Some(policy),
                }
            }
            Ok(Ok(None)) => {
                StageLaunch::Failed(StageError::failed("the launch reply has no session"))
            }
            Ok(Err(error)) => StageLaunch::Failed(StageError::failed(format!(
                "the stage Session was not launched: {}",
                error.detail()
            ))),
            Err(message) => StageLaunch::Failed(StageError::failed(message)),
        }
    }

    async fn session_exists(&self, session_id: &str) -> Option<bool> {
        match engine::sessions(
            self.sessions.as_ref(),
            "exists",
            json!({"sessionId": session_id}),
        )
        .await
        {
            Ok(Ok(Some(value))) => value["exists"].as_bool(),
            _ => None,
        }
    }

    /// Delivers the stage input unless the Session already holds it.
    async fn ensure_input(
        &self,
        session_id: &str,
        request: &StageRequest,
    ) -> Result<(), StageError> {
        match engine::lookup(
            self.sessions.as_ref(),
            session_id,
            DEFAULT_BRANCH_ID,
            &request.submission_id,
        )
        .await
        {
            Ok(Some(_)) => return Ok(()),
            Ok(None) => {}
            Err(error) if reloading(&error.code) => {}
            Err(error) if error.code == "no_session" || error.code == "no_line" => {
                return Err(StageError::Lost);
            }
            Err(error) => return Err(StageError::failed(error.message)),
        }
        let input = InputMessageData {
            submission_id: Some(request.submission_id.clone()),
            mode: Some(InputMode::Queue),
            blocks: vec![InputBlock::Raw {
                text: stage_marker(request),
                key: None,
                retire: false,
            }],
            user: Some(UserInput {
                content: vec![ContentBlock::Text {
                    text: request.input.prompt.clone(),
                }],
            }),
            handover: None,
        };
        match engine::deliver(
            self.sessions.as_ref(),
            session_id,
            DEFAULT_BRANCH_ID,
            input,
            None,
        )
        .await
        {
            Ok(_) => Ok(()),
            Err(error) => Err(StageError::failed(error.message)),
        }
    }

    async fn wait(
        &self,
        session: StageSession,
        cancel: CancellationToken,
    ) -> Result<String, StageError> {
        let input_id = self.input_id(&session, &cancel).await?;
        let mut history = Turn {
            input_id,
            after: 0,
            through: None,
            applied: false,
            consumed: false,
            deleted: false,
            interrupted: false,
            turn: None,
            text: String::new(),
            outcome: None,
        };
        loop {
            if cancel.is_cancelled() {
                history
                    .cancel(self.sessions.as_ref(), &session.session_id)
                    .await;
                return Err(StageError::Cancelled);
            }
            match history
                .read(self.sessions.as_ref(), &session.session_id)
                .await
            {
                Ok(()) => {}
                Err(error) if reloading(&error.code) || publication_unknown(&error.code) => {}
                Err(error) if error.code == "session_closed" || error.code == "no_session" => {
                    return Err(StageError::Lost);
                }
                Err(error) => {
                    return Err(StageError::failed(format!(
                        "the stage history cannot be read: {}",
                        error.recorded()
                    )));
                }
            }
            if let Some(outcome) = history.outcome.take() {
                return outcome;
            }
            tokio::select! {
                _ = cancel.cancelled() => {
                    history.cancel(self.sessions.as_ref(), &session.session_id).await;
                    return Err(StageError::Cancelled);
                }
                _ = tokio::time::sleep(POLL) => {}
            }
        }
    }

    /// The input event the stage Session holds for this submission id.
    async fn input_id(
        &self,
        session: &StageSession,
        cancel: &CancellationToken,
    ) -> Result<String, StageError> {
        loop {
            if cancel.is_cancelled() {
                return Err(StageError::Cancelled);
            }
            match engine::lookup(
                self.sessions.as_ref(),
                &session.session_id,
                DEFAULT_BRANCH_ID,
                &session.submission_id,
            )
            .await
            {
                Ok(Some(input_id)) => return Ok(input_id),
                Ok(None) => return Err(StageError::Lost),
                Err(error) if reloading(&error.code) || uncertain_delivery(&error.code) => {}
                Err(error) if error.code == "session_closed" || error.code == "no_session" => {
                    return Err(StageError::Lost);
                }
                Err(error) => {
                    return Err(StageError::failed(format!(
                        "the stage input cannot be found: {}",
                        error.code
                    )));
                }
            }
            tokio::select! {
                _ = cancel.cancelled() => return Err(StageError::Cancelled),
                _ = tokio::time::sleep(POLL) => {}
            }
        }
    }
}

impl StageRunner for SessionStages {
    fn launch<'a>(
        &'a self,
        request: StageRequest,
        prior: Option<StageReference>,
        cancel: CancellationToken,
    ) -> StageFuture<'a, StageLaunch> {
        Box::pin(async move {
            let run = match self.archive.read_run(&request.run_id) {
                Ok(run) => run,
                Err(error) => {
                    return StageLaunch::Failed(StageError::failed(format!(
                        "the run record cannot be read: {}",
                        error.code()
                    )));
                }
            };
            let (session, policy) = match &prior {
                Some(prior) => match &prior.session_id {
                    Some(session_id) => match self.session_exists(session_id).await {
                        Some(true) => (
                            StageSession {
                                submission_id: request.submission_id.clone(),
                                session_id: session_id.clone(),
                            },
                            None,
                        ),
                        Some(false) => return StageLaunch::Absent,
                        None => {
                            return StageLaunch::Failed(StageError::failed(
                                "the stage Session cannot be checked",
                            ));
                        }
                    },
                    None => match self.launch_session(&run, &request, &cancel).await {
                        StageLaunch::Session { session, policy } => (session, policy),
                        other => return other,
                    },
                },
                None => match self.launch_session(&run, &request, &cancel).await {
                    StageLaunch::Session { session, policy } => (session, policy),
                    other => return other,
                },
            };
            if let Err(error) = self.ensure_input(&session.session_id, &request).await {
                return StageLaunch::Failed(error);
            }
            StageLaunch::Session { session, policy }
        })
    }

    fn settle<'a>(
        &'a self,
        session: StageSession,
        cancel: CancellationToken,
    ) -> StageFuture<'a, Result<String, StageError>> {
        Box::pin(async move { self.wait(session, cancel).await })
    }
}

/// The `<dim-workflow kind="stage">` block the stage Session's input carries
/// before its prompt: the Session guide explains it, and it tells the stage it
/// is one stage of a run rather than the operator's request.
///
/// The display attributes are absent when the script set none, and the marker
/// is not part of the stage input hash: it repeats what the activity record
/// already holds.
fn stage_marker(request: &StageRequest) -> String {
    let mut marker = format!(
        "<dim-workflow kind=\"stage\" run=\"{}\" call=\"{}\"",
        escaped(&request.run_id),
        request.call_index
    );
    if let Some(phase) = &request.phase {
        marker.push_str(&format!(" phase=\"{}\"", escaped(phase)));
    }
    if let Some(label) = &request.label {
        marker.push_str(&format!(" label=\"{}\"", escaped(label)));
    }
    marker.push_str("></dim-workflow>");
    marker
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Launch {
    launch_id: String,
    cwd: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    agent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<ModelId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    skills: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    policy: Option<PermissionPolicy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    starter: Option<Starter>,
}

/// The launch one stage asks for.
///
/// The stage options are the activity's own: the Session it creates declares
/// the requested tools and offers the requested Skills, and the effective
/// policy still caps what may run.
///
/// The first stage of a tool-started run names the starting branch, so the
/// Session service caps it by that branch's current policy; the run then
/// records the effective policy and every later stage carries it instead. A
/// later change of the starting branch's policy therefore cannot raise a stage.
fn stage_launch(run: &RunRecord, request: &StageRequest) -> Launch {
    let policy = run.policy_cap.clone();
    let starter = match run.started_by {
        StartedBy::Tool if policy.is_none() => Some(Starter {
            session_id: run.caller.session_id.clone(),
            branch_id: run.caller.branch_id.clone(),
        }),
        _ => None,
    };
    Launch {
        launch_id: request.submission_id.clone(),
        cwd: run.cwd.clone(),
        agent: request.input.agent.clone(),
        model: request.input.model.clone(),
        tools: request.input.tools.clone(),
        skills: request.input.skills.clone(),
        policy,
        starter,
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Starter {
    session_id: String,
    branch_id: String,
}

/// One stage's turn as the Session history reports it.
struct Turn {
    input_id: String,
    after: u64,
    through: Option<u64>,
    applied: bool,
    consumed: bool,
    deleted: bool,
    interrupted: bool,
    turn: Option<String>,
    text: String,
    outcome: Option<Result<String, StageError>>,
}

impl Turn {
    async fn read(
        &mut self,
        service: &dyn HostDispatch,
        session_id: &str,
    ) -> Result<(), engine::ReplyError> {
        loop {
            let mut args = json!({
                "sessionId": session_id,
                "branchId": DEFAULT_BRANCH_ID,
                "after": self.after,
                "limit": HISTORY_LIMIT,
            });
            if let Some(through) = self.through {
                args["through"] = json!(through);
            }
            let page = match engine::sessions(service, "history", args).await {
                Ok(Ok(Some(page))) => page,
                Ok(Ok(None)) => return Err(closed()),
                Ok(Err(error)) => return Err(error),
                Err(_) => return Err(closed()),
            };
            let through = page["through"].as_u64().unwrap_or(self.after);
            self.through = Some(through);
            let events = page["events"].as_array().cloned().unwrap_or_default();
            for event in &events {
                self.after = event["sequence"].as_u64().unwrap_or(self.after);
                self.apply(event);
            }
            if events.is_empty() || self.after >= through {
                self.after = through;
                self.through = None;
                if !self.consumed && (self.deleted || (self.applied && self.interrupted)) {
                    self.outcome = Some(Err(StageError::Cancelled));
                }
                return Ok(());
            }
        }
    }

    fn apply(&mut self, event: &Value) {
        let kind = event["type"].as_str().unwrap_or_default();
        let name = event["name"].as_str().unwrap_or_default();
        let data = &event["data"];
        if kind == "input" && data["input_id"].as_str() == Some(self.input_id.as_str()) {
            match name {
                "applied" => self.applied = true,
                "consumed" => self.consumed = true,
                "deleted" => self.deleted = true,
                _ => {}
            }
        }
        if self.applied && !self.consumed && kind == "stop" && name == "interrupt" {
            self.interrupted = true;
        }
        if !self.consumed || self.outcome.is_some() {
            return;
        }
        if kind == "step" && name == "model-start" {
            self.turn = data["turn_id"].as_str().map(str::to_string);
            self.text.clear();
        }
        if kind == "step"
            && name == "text"
            && data["turn_id"].as_str() == self.turn.as_deref()
            && let Some(delta) = data["delta"].as_str()
            && self.text.len() <= MAX_STAGE_OUTPUT_BYTES
        {
            self.text.push_str(delta);
        }
        if kind == "turn" && name == "end" {
            self.outcome = Some(match data["status"].as_str() {
                Some("completed") => Ok(self.text.clone()),
                Some("failed") => Err(StageError::failed(
                    data["error"]
                        .as_str()
                        .unwrap_or("the stage turn failed")
                        .to_string(),
                )),
                _ => Err(StageError::Cancelled),
            });
        }
    }

    /// Releases the stage Session: an unread input is withdrawn, a running
    /// turn is stopped.
    async fn cancel(&self, service: &dyn HostDispatch, session_id: &str) {
        if !self.consumed {
            let _ = engine::withdraw(service, session_id, DEFAULT_BRANCH_ID, &self.input_id).await;
        }
        let _ =
            engine::stop_line(service, session_id, DEFAULT_BRANCH_ID, "workflow stopping").await;
    }
}

fn closed() -> engine::ReplyError {
    engine::ReplyError {
        code: "session_closed".into(),
        message: "the stage Session is closed".into(),
        retryable: false,
        owner_code: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run_archive::{CallerRef, RunSource, ScriptSnapshot};
    use crate::script_engine::StageInput;
    use dim_agent_types::PermissionPreset;

    fn run(started_by: StartedBy, cap: Option<PermissionPolicy>) -> RunRecord {
        let mut run = RunRecord::new(
            "run-1",
            "review-changes",
            RunSource::Submit,
            started_by,
            "/workspace",
            CallerRef {
                session_id: "session-1".into(),
                branch_id: "main".into(),
                call_id: "call-1".into(),
            },
            ScriptSnapshot::new("a".repeat(64)),
        );
        run.policy_cap = cap;
        run
    }

    fn request() -> StageRequest {
        StageRequest {
            run_id: "run-1".into(),
            call_index: 0,
            attempt: 0,
            submission_id: "run-1:0:0".into(),
            label: None,
            phase: None,
            input: StageInput {
                prompt: "Review a".into(),
                ..StageInput::default()
            },
        }
    }

    #[test]
    fn the_first_stage_names_the_starter_and_later_stages_carry_the_recorded_policy() {
        let first = stage_launch(&run(StartedBy::Tool, None), &request());
        assert!(
            first.starter.is_some(),
            "the first launch is capped by its starter"
        );
        assert!(first.policy.is_none());
        assert_eq!(first.launch_id, "run-1:0:0");

        let cap = PermissionPolicy {
            preset: PermissionPreset::FullAccess,
            ..PermissionPolicy::default()
        };
        let later = stage_launch(&run(StartedBy::Tool, Some(cap.clone())), &request());
        assert!(
            later.starter.is_none(),
            "a stage after the cap is not re-capped by the starter's current policy"
        );
        assert_eq!(later.policy, Some(cap));
    }

    #[test]
    fn a_management_started_stage_never_names_a_starter() {
        let launch = stage_launch(&run(StartedBy::Management, None), &request());
        assert!(launch.starter.is_none());
        assert!(launch.policy.is_none());
    }

    #[test]
    fn the_stage_input_opens_with_the_marker_its_record_names() {
        let mut request = request();
        request.label = Some("review:a".into());
        request.phase = Some("Review".into());
        assert_eq!(
            stage_marker(&request),
            "<dim-workflow kind=\"stage\" run=\"run-1\" call=\"0\" phase=\"Review\" label=\"review:a\"></dim-workflow>"
        );

        request.label = None;
        request.phase = None;
        assert_eq!(
            stage_marker(&request),
            "<dim-workflow kind=\"stage\" run=\"run-1\" call=\"0\"></dim-workflow>"
        );
    }

    #[test]
    fn the_stage_options_reach_the_launch_the_stage_session_creates() {
        let mut request = request();
        request.input.agent = Some("reviewer".into());
        request.input.tools = Some(vec!["read".into(), "exec".into()]);
        request.input.skills = Some(vec!["review".into()]);
        let launch = stage_launch(&run(StartedBy::Management, None), &request);
        assert_eq!(launch.agent.as_deref(), Some("reviewer"));
        assert_eq!(launch.tools, Some(vec!["read".into(), "exec".into()]));
        assert_eq!(launch.skills, Some(vec!["review".into()]));
    }
}
