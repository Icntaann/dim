use crate::{Error, ObjectResult, Progress, Result, TaskReport, TaskState, TaskStatus};
use dim_agent_capabilities::file_storage::{
    Bytes, FileError, FileStorage, PathRequest, Permissions, ReadRequest, RootRef, UpdateRequest,
    WriteRequest, process_owns_marker, process_started_at,
};
use rutis::{Ctx, host::CtxHost};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::watch;

#[derive(Clone)]
pub(crate) struct Ledger {
    pub files: Arc<FileStorage>,
    home: PathBuf,
    progress: watch::Sender<Option<Progress>>,
}

/// One snapshot-run declaration: the process that owns the run and when it
/// declared it. A declaration whose process is gone is reclaimed.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RunDeclaration {
    pid: u32,
    started_at: u64,
    nonce: String,
}

const RELEASED: &str = "released";

/// Nonces owned by live guards in this process. A declaration left by a
/// previous generation is stale even though its PID and start time are ours.
static ACTIVE: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

/// Holds a run declaration for the duration of one migration task. Dropping
/// it releases the declaration under its nonce; a process that dies leaves it
/// for the next run to reclaim.
pub(crate) struct RunGuard {
    files: Arc<FileStorage>,
    path: String,
    nonce: String,
}

impl Drop for RunGuard {
    fn drop(&mut self) {
        ACTIVE.lock().unwrap().remove(&self.nonce);
        let files = self.files.clone();
        let path = self.path.clone();
        let nonce = self.nonce.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let released = RunDeclaration {
                    pid: 0,
                    started_at: 0,
                    nonce: RELEASED.into(),
                };
                let Ok(bytes) = serde_json::to_vec(&released) else {
                    return;
                };
                let bytes = Arc::new(std::sync::Mutex::new(Some(bytes)));
                let _ = files
                    .update(
                        &Ctx::root().unwrap(),
                        UpdateRequest {
                            path,
                            claim_id: None,
                        },
                        move |current| {
                            let bytes = bytes.clone();
                            let nonce = nonce.clone();
                            Box::pin(async move {
                                let Some(current) = current else {
                                    return Ok(None);
                                };
                                let current = current.decode().map_err(|error| {
                                    FileError::rejected("invalid", error.to_string())
                                })?;
                                let held = serde_json::from_slice::<RunDeclaration>(&current)
                                    .map(|held| held.nonce == nonce)
                                    .unwrap_or(false);
                                if !held {
                                    return Err(FileError::rejected(
                                        "nonce",
                                        "the migration run declaration changed",
                                    ));
                                }
                                Ok(bytes.lock().unwrap().take().map(Bytes::new))
                            })
                        },
                    )
                    .await;
            });
        }
    }
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// A declaration whose process is gone is dead; a released one is too.
fn declaration_live(declaration: &RunDeclaration) -> bool {
    if declaration.nonce == RELEASED {
        return false;
    }
    process_owns_marker(declaration.pid, declaration.started_at).unwrap_or(true)
}

pub(crate) async fn acquire_run(files: &Arc<FileStorage>, path: String) -> Result<RunGuard> {
    let started_at = process_started_at(std::process::id()).unwrap_or_else(|_| now_millis());
    let nonce = uuid::Uuid::new_v4().to_string();
    let declaration = RunDeclaration {
        pid: std::process::id(),
        started_at,
        nonce: nonce.clone(),
    };
    let bytes = serde_json::to_vec(&declaration)
        .map_err(|_| Error::Source("Migration run declaration cannot be encoded".into()))?;
    ACTIVE.lock().unwrap().insert(nonce.clone());
    let bytes = Arc::new(Mutex::new(Some(bytes)));
    let updated = files
        .update(
            &Ctx::root().unwrap(),
            UpdateRequest {
                path: path.clone(),
                claim_id: None,
            },
            move |current| {
                let bytes = bytes.clone();
                let declaration = declaration.clone();
                Box::pin(async move {
                    if let Some(current) = current {
                        let current = current
                            .decode()
                            .map_err(|error| FileError::rejected("invalid", error.to_string()))?;
                        let live = serde_json::from_slice::<RunDeclaration>(&current).is_ok_and(
                            |previous| {
                                if previous.pid == declaration.pid
                                    && previous.started_at == declaration.started_at
                                {
                                    ACTIVE.lock().unwrap().contains(&previous.nonce)
                                } else {
                                    declaration_live(&previous)
                                }
                            },
                        );
                        if live {
                            return Err(FileError::rejected(
                                "locked",
                                "another migration run holds the task",
                            ));
                        }
                    }
                    Ok(bytes.lock().unwrap().take().map(Bytes::new))
                })
            },
        )
        .await;
    if updated.is_err() {
        ACTIVE.lock().unwrap().remove(&nonce);
    }
    updated.map_err(|error| match error {
        FileError::Rejected { reason, .. } if reason == "locked" => {
            Error::Object("Another migration run holds this task".into())
        }
        error => error.into(),
    })?;
    Ok(RunGuard {
        files: files.clone(),
        path,
        nonce,
    })
}

impl Ledger {
    pub async fn open(
        files: Arc<FileStorage>,
        progress: watch::Sender<Option<Progress>>,
    ) -> Result<Self> {
        let home = PathBuf::from(files.root_path(RootRef { root: 0 }).await?.path);
        let ledger = Self {
            files,
            home,
            progress,
        };
        for path in ["migration", "migration/tasks", "migration/snapshots"] {
            ledger.create_directory(path).await?;
        }
        Ok(ledger)
    }

    fn relative(&self, id: &str, name: &str) -> Result<PathBuf> {
        uuid::Uuid::parse_str(id).map_err(|_| Error::Object("Task id must be a UUID".into()))?;
        Ok(PathBuf::from("migration/tasks").join(id).join(name))
    }

    fn at(&self, relative: impl AsRef<Path>) -> String {
        self.home.join(relative).to_string_lossy().into_owned()
    }

    async fn create_directory(&self, relative: impl AsRef<Path>) -> Result<()> {
        self.files
            .create_directory(PathRequest {
                path: self.at(relative),
            })
            .await?;
        Ok(())
    }

    async fn write(&self, relative: impl AsRef<Path>, bytes: Vec<u8>) -> Result<()> {
        let bytes = Arc::new(std::sync::Mutex::new(Some(bytes)));
        self.files
            .write(
                &Ctx::root().unwrap(),
                WriteRequest {
                    path: self.at(relative),
                    permissions: Permissions::Preserve,
                },
                move || {
                    let bytes = bytes.clone();
                    Box::pin(async move { Ok(bytes.lock().unwrap().take().map(Bytes::new)) })
                },
            )
            .await?;
        Ok(())
    }

    async fn read_bytes(&self, relative: impl AsRef<Path>) -> Result<Option<Vec<u8>>> {
        let reply = self
            .files
            .read(ReadRequest {
                path: self.at(relative),
                offset: None,
                length: None,
            })
            .await?;
        match reply.data {
            None => Ok(None),
            Some(data) => Ok(Some(
                data.decode()
                    .map_err(|error| Error::Source(error.to_string()))?,
            )),
        }
    }

    pub async fn create(&self, id: &str) -> Result<()> {
        self.relative(id, "state.json")?;
        self.create_directory(PathBuf::from("migration/tasks").join(id))
            .await?;
        self.create_directory(self.relative(id, "results")?).await?;
        Ok(())
    }

    /// Declares this process as the run's owner. A declaration of a live
    /// process refuses a second run; a dead one is reclaimed.
    pub async fn lock(&self, id: &str) -> Result<RunGuard> {
        let path = self.at(self.relative(id, "run")?);
        acquire_run(&self.files, path).await
    }

    pub async fn save(&self, task: &TaskState) -> Result<()> {
        let bytes = serde_json::to_vec(task)
            .map_err(|_| Error::Source("Task state cannot be encoded".into()))?;
        self.write(self.relative(&task.id, "state.json")?, bytes)
            .await
    }

    async fn read<T: DeserializeOwned>(&self, relative: impl AsRef<Path>) -> Result<T> {
        let bytes = self
            .read_bytes(relative)
            .await?
            .ok_or_else(|| Error::Source("Migration record is missing".into()))?;
        serde_json::from_slice(&bytes).map_err(|_| {
            Error::Source("Migration record has an unsupported or damaged format".into())
        })
    }

    async fn state_opt(&self, id: &str) -> Result<Option<TaskState>> {
        let relative = self.relative(id, "state.json")?;
        let Some(bytes) = self.read_bytes(&relative).await? else {
            return Ok(None);
        };
        let mut task: TaskState = serde_json::from_slice(&bytes).map_err(|_| {
            Error::Source("Migration record has an unsupported or damaged format".into())
        })?;
        if task.format != 1 || task.id != id {
            return Err(Error::Source(
                "Migration task identity or format does not match".into(),
            ));
        }
        if task.status == TaskStatus::Running && !self.run_is_live(id).await? {
            task.status = TaskStatus::Interrupted;
        }
        Ok(Some(task))
    }

    async fn run_is_live(&self, id: &str) -> Result<bool> {
        let Some(bytes) = self.read_bytes(self.relative(id, "run")?).await? else {
            return Ok(false);
        };
        let Ok(declaration) = serde_json::from_slice::<RunDeclaration>(&bytes) else {
            return Ok(false);
        };
        Ok(declaration_live(&declaration))
    }

    pub async fn state(&self, id: &str) -> Result<TaskState> {
        self.state_opt(id)
            .await?
            .ok_or_else(|| Error::Source("Migration task state is missing".into()))
    }

    pub async fn object(&self, id: &str, result: &ObjectResult) -> Result<()> {
        let digest = crate::source::fingerprint(&(result.kind.as_str(), result.id.as_str()))?;
        let bytes = serde_json::to_vec(result)
            .map_err(|_| Error::Source("Object result cannot be encoded".into()))?;
        self.write(self.relative(id, &format!("results/{digest}.json"))?, bytes)
            .await?;
        self.progress.send_modify(|progress| {
            if let Some(progress) = progress
                && progress.task.id == id
            {
                progress.recent.push_back(result.clone());
                if progress.recent.len() > 8 {
                    progress.recent.pop_front();
                }
            }
        });
        Ok(())
    }

    pub async fn report(&self, id: &str) -> Result<TaskReport> {
        let task = self.state(id).await?;
        let directory = PathBuf::from("migration/tasks").join(id).join("results");
        let listing = self
            .files
            .list(PathRequest {
                path: self.at(&directory),
            })
            .await?;
        let mut objects = Vec::new();
        for entry in listing.entries {
            let name = entry
                .name
                .to_str()
                .ok_or_else(|| Error::Source("Migration result path is not UTF-8".into()))?;
            if !name.ends_with(".json") {
                return Err(Error::Source("Unexpected migration result entry".into()));
            }
            objects.push(self.read(directory.join(name)).await?);
        }
        objects
            .sort_by(|a: &ObjectResult, b: &ObjectResult| (&a.kind, &a.id).cmp(&(&b.kind, &b.id)));
        Ok(TaskReport { task, objects })
    }

    pub async fn list(&self) -> Result<Vec<TaskState>> {
        let mut tasks = Vec::new();
        let listing = self
            .files
            .list(PathRequest {
                path: self.at("migration/tasks"),
            })
            .await?;
        for entry in listing.entries {
            let id = entry
                .name
                .to_str()
                .ok_or_else(|| Error::Source("Migration task path is not UTF-8".into()))?;
            match self.state_opt(id).await {
                Ok(Some(task)) => tasks.push(task),
                Ok(None) => {
                    let results = self
                        .files
                        .list(PathRequest {
                            path: self
                                .at(PathBuf::from("migration/tasks").join(id).join("results")),
                        })
                        .await;
                    match results {
                        Ok(listing) if listing.entries.is_empty() => {}
                        Ok(_) => {
                            return Err(Error::Source(
                                "Migration task results lack their durable task state".into(),
                            ));
                        }
                        Err(error) => return Err(error.into()),
                    }
                }
                Err(error) => return Err(error),
            }
        }
        tasks.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(tasks)
    }

    pub async fn request_cancel(&self, id: &str) -> Result<()> {
        self.write(self.relative(id, "cancel")?, b"true".to_vec())
            .await
    }

    pub async fn cancelled(&self, id: &str) -> Result<bool> {
        match self.read_bytes(self.relative(id, "cancel")?).await? {
            None => Ok(false),
            Some(value) if value == b"true" => Ok(true),
            Some(_) => Err(Error::Source(
                "Migration cancellation record is invalid".into(),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn declaration(pid: u32, started_at: u64, nonce: &str) -> RunDeclaration {
        RunDeclaration {
            pid,
            started_at,
            nonce: nonce.into(),
        }
    }

    #[test]
    fn a_released_declaration_is_dead() {
        assert!(!declaration_live(&declaration(
            std::process::id(),
            now_millis(),
            RELEASED
        )));
    }

    #[test]
    fn this_process_owns_its_declaration() {
        let started_at = process_started_at(std::process::id()).unwrap();
        assert!(declaration_live(&declaration(
            std::process::id(),
            started_at,
            "live"
        )));
    }

    #[test]
    fn a_reused_pid_started_later_does_not_own_the_declaration() {
        let started_at = process_started_at(std::process::id()).unwrap();
        assert!(!declaration_live(&declaration(
            std::process::id(),
            started_at.saturating_sub(1),
            "live"
        )));
    }
}
