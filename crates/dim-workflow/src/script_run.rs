//! Run operations of the script Workflow owner: start, submit, control and
//! status.
//!
//! Every operation reads and writes the run archive; only the run's own task
//! writes an executing run's record. The owner's in-memory run table holds one
//! control per executing run, so a control request reaches the runtime that is
//! running it and never a second one.

use crate::run_archive::{
    ActivityRecord, ActivityState, ArchiveError, CallerRef, MAX_ACTIVE_RUNS, ReportTarget,
    RunRecord, RunSource, RunState, ScriptSnapshot, StartedBy, now,
};
use crate::script_definition::{self, ScriptEntry};
use crate::script_engine::{EngineError, RunControl, RunOutcome};
use crate::script_owner::{Caller, Shared, WorkflowError};
use crate::script_report::truncate;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// The activity page and recent-run limit bound of one request.
pub const MAX_LIMIT: u32 = 50;
/// The default page size of one status read.
pub const DEFAULT_LIMIT: u32 = 50;
/// The result preview a status read carries.
pub const RESULT_PREVIEW_BYTES: usize = 4 * 1024;
/// The stage output preview an activity page carries.
pub const OUTPUT_PREVIEW_BYTES: usize = 2 * 1024;

/// The caller identity a management-started run records: no Session started it.
const MANAGEMENT_CALLER: &str = "management";

pub(crate) struct StartRun {
    pub name: String,
    pub source: Option<RunSource>,
    pub cwd: String,
    pub args: Value,
    pub report_to: Option<ReportTarget>,
    pub caller: CallerRef,
    pub started_by: StartedBy,
    /// Cancelled while the call is still pending: the run is not created.
    pub cancel: Option<CancellationToken>,
}

pub(crate) struct SubmitRun {
    pub script: String,
    pub args: Value,
    pub cwd: String,
    pub report_to: Option<ReportTarget>,
    pub caller: CallerRef,
    pub started_by: StartedBy,
    /// Cancelled while the call is still pending: the run is not created.
    pub cancel: Option<CancellationToken>,
}

/// Whether `caller` may read and control `run`.
///
/// A run started by a tool belongs to the Session that started it; any run
/// whose report target is the caller's Session is visible to that Session.
pub(crate) fn visible(run: &RunRecord, caller: &Caller) -> bool {
    (matches!(run.started_by, StartedBy::Tool) && run.caller.session_id == caller.session_id)
        || run
            .report_to
            .as_ref()
            .is_some_and(|to| to.session_id == caller.session_id)
}

/// Starts one saved script.
pub(crate) async fn start(
    shared: &Arc<Shared>,
    request: StartRun,
) -> Result<RunRecord, WorkflowError> {
    shared.available()?;
    let workspace = workspace(&request.cwd)?;
    let saved = script_definition::resolve_script(
        shared.archive.product(),
        workspace,
        &request.name,
        request.source,
    )?;
    let args = script_definition::args_json(&request.args)?;
    let mut run = RunRecord::new(
        run_id(),
        saved.definition.meta.name.clone(),
        saved.source,
        request.started_by,
        request.cwd,
        request.caller,
        ScriptSnapshot::new(saved.definition.source_hash.clone()),
    );
    run.report_to = request.report_to;
    create_and_run(
        shared,
        run,
        &saved.definition.source,
        &args,
        request.cancel.as_ref(),
    )
    .await
}

/// Starts one submitted script.
pub(crate) async fn submit(
    shared: &Arc<Shared>,
    request: SubmitRun,
) -> Result<RunRecord, WorkflowError> {
    shared.available()?;
    workspace(&request.cwd)?;
    let definition = script_definition::ScriptDefinition::parse(request.script.as_bytes())?;
    let args = script_definition::args_json(&request.args)?;
    let mut run = RunRecord::new(
        run_id(),
        definition.meta.name.clone(),
        RunSource::Submit,
        request.started_by,
        request.cwd,
        request.caller,
        ScriptSnapshot::new(definition.source_hash.clone()),
    );
    run.report_to = request.report_to;
    create_and_run(
        shared,
        run,
        &definition.source,
        &args,
        request.cancel.as_ref(),
    )
    .await
}

async fn create_and_run(
    shared: &Arc<Shared>,
    run: RunRecord,
    script: &str,
    args: &str,
    cancel: Option<&CancellationToken>,
) -> Result<RunRecord, WorkflowError> {
    let _admission = shared.admission.lock().await;
    if shared.closing.is_cancelled() {
        return Err(WorkflowError::service_reloading());
    }
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(WorkflowError::new("cancelled", "the start was cancelled"));
    }
    let active = active_runs(shared)?;
    if active >= MAX_ACTIVE_RUNS {
        return Err(WorkflowError::new(
            "limit_exceeded",
            format!("at most {MAX_ACTIVE_RUNS} runs may be running at once"),
        ));
    }
    shared.archive.create_run(&run, script, args)?;
    let _ = shared.archive.update_index(&run);
    shared.events.track(&run);
    if !spawn(shared, &run.run_id, Arc::new(RunControl::new())) {
        let mut failed = run.clone();
        failed.state = RunState::Failed;
        failed.error = Some(crate::run_archive::Failure {
            code: "service_reloading".into(),
            message: "the Workflow owner is unloading".into(),
        });
        failed.ended_at = Some(now());
        failed.updated_at = now();
        let _ = shared.archive.write_run(&failed);
        let _ = shared.archive.update_index(&failed);
        return Err(WorkflowError::service_reloading());
    }
    Ok(run)
}

/// Starts one run's task and registers its control.
fn spawn(shared: &Arc<Shared>, run_id: &str, control: Arc<RunControl>) -> bool {
    shared
        .runs
        .lock()
        .expect("workflow runs")
        .insert(run_id.to_string(), control.clone());
    let owner = shared.clone();
    let id = run_id.to_string();
    let spawned = shared.spawn(async move {
        let outcome = owner.engine.execute(&id, &control).await;
        owner.runs.lock().expect("workflow runs").remove(&id);
        match outcome {
            Ok(RunOutcome::Completed { .. }) | Ok(RunOutcome::Failed { .. }) => {
                if !owner.closing.is_cancelled() {
                    owner.reports.schedule(&id);
                }
            }
            Ok(_) => {}
            Err(EngineError::RunNotActive { .. }) => {}
            Err(error) => {
                tracing::warn!(run = %id, %error, "the workflow run did not execute");
            }
        }
    });
    if !spawned {
        shared.runs.lock().expect("workflow runs").remove(run_id);
    }
    spawned
}

/// The number of runs that count against admission.
fn active_runs(shared: &Shared) -> Result<usize, WorkflowError> {
    let index = shared.archive.read_index()?;
    let mut active: BTreeSet<String> = index
        .runs
        .iter()
        .filter(|entry| entry.state.is_active())
        .map(|entry| entry.run_id.clone())
        .collect();
    for run_id in shared.runs.lock().expect("workflow runs").keys() {
        active.insert(run_id.clone());
    }
    Ok(active.len())
}

/// The control actions a run accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Control {
    Pause,
    Resume,
    Stop,
}

/// Applies one control action and answers the run after it.
pub(crate) async fn control(
    shared: &Arc<Shared>,
    run_id: &str,
    action: Control,
    viewer: Option<&Caller>,
) -> Result<RunRecord, WorkflowError> {
    shared.available()?;
    let mut run = shared.archive.read_run(run_id)?;
    if let Some(viewer) = viewer
        && !visible(&run, viewer)
    {
        return Err(WorkflowError::run_not_found());
    }
    match action {
        Control::Pause => {
            require_state(&run, RunState::Running, action)?;
            let control = shared
                .runs
                .lock()
                .expect("workflow runs")
                .get(run_id)
                .cloned()
                .ok_or_else(|| {
                    WorkflowError::new(
                        "control_invalid",
                        "the run is not executing in this process",
                    )
                })?;
            control.pause();
            run.state = RunState::Paused;
            run.updated_at = now();
            write(shared, &run)?;
        }
        Control::Resume => {
            require_state(&run, RunState::Paused, action)?;
            if shared
                .runs
                .lock()
                .expect("workflow runs")
                .contains_key(run_id)
            {
                return Err(WorkflowError::new(
                    "control_invalid",
                    "the paused run is still settling its stages",
                ));
            }
            let _admission = shared.admission.lock().await;
            if shared.closing.is_cancelled() {
                return Err(WorkflowError::service_reloading());
            }
            if active_runs(shared)? >= MAX_ACTIVE_RUNS {
                return Err(WorkflowError::new(
                    "limit_exceeded",
                    format!("at most {MAX_ACTIVE_RUNS} runs may be running at once"),
                ));
            }
            run.state = RunState::Running;
            run.updated_at = now();
            shared.events.track(&run);
            write(shared, &run)?;
            if !spawn(shared, run_id, Arc::new(RunControl::new())) {
                return Err(WorkflowError::service_reloading());
            }
        }
        Control::Stop => {
            if !matches!(run.state, RunState::Running | RunState::Paused) {
                return Err(WorkflowError::new(
                    "control_invalid",
                    format!("a {} run cannot be stopped", run.state.name()),
                ));
            }
            if let Some(control) = shared.runs.lock().expect("workflow runs").get(run_id) {
                control.stop();
            }
            run.state = RunState::Stopping;
            run.updated_at = now();
            write(shared, &run)?;
            if !shared
                .runs
                .lock()
                .expect("workflow runs")
                .contains_key(run_id)
            {
                run.state = RunState::Stopped;
                run.ended_at = Some(now());
                run.updated_at = now();
                write(shared, &run)?;
            }
        }
    }
    Ok(run)
}

fn require_state(
    run: &RunRecord,
    expected: RunState,
    action: Control,
) -> Result<(), WorkflowError> {
    if run.state == expected {
        return Ok(());
    }
    Err(WorkflowError::new(
        "control_invalid",
        format!(
            "a {} run cannot be {}",
            run.state.name(),
            match action {
                Control::Pause => "paused",
                Control::Resume => "resumed",
                Control::Stop => "stopped",
            }
        ),
    ))
}

fn write(shared: &Shared, run: &RunRecord) -> Result<(), WorkflowError> {
    shared.archive.write_run(run)?;
    let _ = shared.archive.update_index(run);
    shared.events.run_changed(run);
    Ok(())
}

/// One run's summary and one page of its activities.
pub(crate) fn status(
    shared: &Shared,
    run_id: &str,
    cursor: Option<&str>,
    limit: Option<u32>,
    viewer: Option<&Caller>,
) -> Result<Value, WorkflowError> {
    let run = shared.archive.read_run(run_id)?;
    if let Some(viewer) = viewer
        && !visible(&run, viewer)
    {
        return Err(WorkflowError::run_not_found());
    }
    let activities = shared.archive.list_activities(run_id)?;
    Ok(json!({
        "run": summary(shared, &run),
        "activities": page(&activities, cursor, limit)?,
    }))
}

/// The recent runs a status read without a run id answers.
pub(crate) fn recent(
    shared: &Shared,
    limit: Option<u32>,
    viewer: Option<&Caller>,
) -> Result<Value, WorkflowError> {
    let limit = limit_value(limit)? as usize;
    let index = shared.archive.read_index()?;
    let mut runs = Vec::new();
    let mut visible_total = 0usize;
    for entry in &index.runs {
        let Ok(run) = shared.archive.read_run(&entry.run_id) else {
            continue;
        };
        if viewer.is_some_and(|caller| !visible(&run, caller)) {
            continue;
        }
        visible_total += 1;
        if runs.len() < limit {
            runs.push(summary(shared, &run));
        }
    }
    Ok(json!({
        "runs": runs,
        "total": visible_total,
        "truncated": visible_total > runs.len(),
    }))
}

/// The saved scripts of one workspace.
pub(crate) fn listing(shared: &Shared, cwd: &str) -> Result<Value, WorkflowError> {
    let workspace = workspace(cwd)?;
    let scripts: Vec<ScriptEntry> =
        script_definition::list_scripts(shared.archive.product(), workspace)?;
    let invalid = scripts
        .iter()
        .filter(|entry| entry.problem.is_some())
        .count();
    Ok(json!({"scripts": scripts, "invalid": invalid}))
}

/// One run's summary, without its activities.
pub(crate) fn summary(shared: &Shared, run: &RunRecord) -> Value {
    json!({
        "run_id": run.run_id,
        "name": run.name,
        "state": run.state,
        "cwd": run.cwd,
        "created_at": run.created_at,
        "updated_at": run.updated_at,
        "ended_at": run.ended_at,
        "event_sequence": shared.events.sequence(&run.run_id),
        "report": {"state": run.report.state},
        "result": result(shared, run),
        "error": run.error,
    })
}

fn result(shared: &Shared, run: &RunRecord) -> Value {
    if run.result_file.is_none() {
        return Value::Null;
    }
    let Ok(result) = shared.archive.read_result(&run.run_id) else {
        return Value::Null;
    };
    let text = serde_json::to_string(&result.value).unwrap_or_default();
    json!({
        "preview": truncate(&text, RESULT_PREVIEW_BYTES),
        "truncated": text.len() > RESULT_PREVIEW_BYTES,
        "bytes": result.bytes,
    })
}

fn page(
    activities: &[ActivityRecord],
    cursor: Option<&str>,
    limit: Option<u32>,
) -> Result<Value, WorkflowError> {
    let limit = limit_value(limit)? as usize;
    let after = match cursor {
        Some(cursor) => Some(parse_cursor(cursor)?),
        None => None,
    };
    let remaining: Vec<&ActivityRecord> = activities
        .iter()
        .filter(|activity| match after {
            Some((call_index, attempt)) => {
                (activity.call_index, activity.attempt) > (call_index, attempt)
            }
            None => true,
        })
        .collect();
    let shown = &remaining[..remaining.len().min(limit)];
    let items: Vec<Value> = shown
        .iter()
        .map(|activity| activity_value(activity))
        .collect();
    let truncated = remaining.len() > shown.len();
    let next_cursor = truncated
        .then(|| shown.last())
        .flatten()
        .map(|activity| format!("{}:{}", activity.call_index, activity.attempt));
    Ok(json!({
        "items": items,
        "next_cursor": next_cursor,
        "total": activities.len(),
        "truncated": truncated,
    }))
}

fn activity_value(activity: &ActivityRecord) -> Value {
    let output = activity.output.as_deref().unwrap_or_default();
    json!({
        "call_index": activity.call_index,
        "attempt": activity.attempt,
        "label": activity.label,
        "phase": activity.phase,
        "state": activity.state,
        "session_id": activity.session_id,
        "output_preview": truncate(output, OUTPUT_PREVIEW_BYTES),
        "output_truncated": output.len() > OUTPUT_PREVIEW_BYTES,
        "error": activity.error,
        "started_at": activity.created_at,
        "ended_at": terminal(activity.state).then(|| activity.updated_at.clone()),
    })
}

fn terminal(state: ActivityState) -> bool {
    matches!(
        state,
        ActivityState::Completed
            | ActivityState::Failed
            | ActivityState::Cancelled
            | ActivityState::Lost
    )
}

fn parse_cursor(cursor: &str) -> Result<(u32, u32), WorkflowError> {
    let (call_index, attempt) = cursor.split_once(':').ok_or_else(cursor_error)?;
    let call_index = call_index.parse().map_err(|_| cursor_error())?;
    let attempt = attempt.parse().map_err(|_| cursor_error())?;
    Ok((call_index, attempt))
}

fn cursor_error() -> WorkflowError {
    WorkflowError::invalid_params("the cursor must be <call_index>:<attempt>")
}

fn limit_value(limit: Option<u32>) -> Result<u32, WorkflowError> {
    let limit = limit.unwrap_or(DEFAULT_LIMIT);
    if !(1..=MAX_LIMIT).contains(&limit) {
        return Err(WorkflowError::invalid_params(format!(
            "limit must be 1 to {MAX_LIMIT}"
        )));
    }
    Ok(limit)
}

pub(crate) fn workspace(cwd: &str) -> Result<&Path, WorkflowError> {
    let path = Path::new(cwd);
    if !path.is_absolute() {
        return Err(WorkflowError::invalid_params(
            "cwd must be an absolute directory path",
        ));
    }
    Ok(path)
}

fn run_id() -> String {
    format!("run-{}", uuid::Uuid::new_v4())
}

/// The caller identity of a run that no Session started.
pub(crate) fn management_caller() -> CallerRef {
    CallerRef {
        session_id: MANAGEMENT_CALLER.into(),
        branch_id: MANAGEMENT_CALLER.into(),
        call_id: MANAGEMENT_CALLER.into(),
    }
}

impl From<ArchiveError> for WorkflowError {
    fn from(error: ArchiveError) -> Self {
        Self::new(error.code(), error.to_string())
    }
}

impl From<script_definition::ScriptDefinitionError> for WorkflowError {
    fn from(error: script_definition::ScriptDefinitionError) -> Self {
        Self::new(error.code(), error.to_string())
    }
}

impl From<EngineError> for WorkflowError {
    fn from(error: EngineError) -> Self {
        Self::new(error.code(), error.to_string())
    }
}
