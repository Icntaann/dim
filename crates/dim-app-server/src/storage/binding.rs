use super::sqlite::storage;
use dim_agent_runtime::Result;
use rusqlite::Connection;
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use uuid::Uuid;

fn marker(database: &Path) -> PathBuf {
    let mut path = database.as_os_str().to_owned();
    path.push(".session-store");
    path.into()
}

fn bound_store(database: &Path) -> Result<Option<Uuid>> {
    let bytes = match fs::read(marker(database)) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(storage(err)),
    };
    Uuid::from_slice(&bytes)
        .map(Some)
        .map_err(|_| storage("Invalid local Session store binding"))
}

pub(super) fn check_import(database: &Path, id: &str) -> Result<()> {
    needs_binding(database, Some(id)).map(|_| ())
}

pub(super) fn needs_binding(database: &Path, id: Option<&str>) -> Result<bool> {
    let expected = id.map(Uuid::parse_str).transpose().map_err(storage)?;
    match (bound_store(database)?, expected) {
        (Some(stored), Some(requested)) if stored == requested => Ok(false),
        (Some(_), _) => Err(storage(
            "This local store belongs to a PostgreSQL Session database. Its authoritative Session records are in the originally bound PostgreSQL database.",
        )),
        (None, requested) => Ok(requested.is_some()),
    }
}

pub(super) fn require_empty_sessions(db: &Connection) -> Result<()> {
    let occupied: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM agent_sessions) OR EXISTS(SELECT 1 FROM agents)
                 OR EXISTS(SELECT 1 FROM session_launch_keys) OR EXISTS(SELECT 1 FROM session_files)
                 OR EXISTS(SELECT 1 FROM worktree_directories)",
            [],
            |row| row.get(0),
        )
        .map_err(storage)?;
    if occupied {
        return Err(storage(
            "The local SQLite store contains Session records. Stop the daemon and run app-server --import-postgres before starting PostgreSQL Session storage.",
        ));
    }
    Ok(())
}

/// Binds the local file tree while its caller owns the native database lease.
/// A repeated claim for the same PostgreSQL database is idempotent.
pub(super) fn claim(database: &Path, id: &str) -> Result<()> {
    if !needs_binding(database, Some(id))? {
        return Ok(());
    }
    let id = Uuid::parse_str(id).map_err(storage)?;
    let directory = database
        .parent()
        .ok_or_else(|| storage("Missing database directory"))?;
    let mut file = tempfile::NamedTempFile::new_in(directory).map_err(storage)?;
    file.write_all(id.as_bytes()).map_err(storage)?;
    file.as_file().sync_all().map_err(storage)?;
    file.persist_noclobber(marker(database))
        .map_err(|err| storage(err.error))?;
    #[cfg(unix)]
    fs::File::open(directory)
        .and_then(|dir| dir.sync_all())
        .map_err(storage)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{SqliteStorage, backup_store, export_timeline, vacuum_store};

    #[tokio::test]
    async fn local_session_files_cannot_change_backend_on_reopen() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("dimcode.sqlite");
        let id = Uuid::new_v4().to_string();
        let open = |id: &str| SqliteStorage::open_reporting(path.clone(), None, None, Some(id));
        open(&id).unwrap().close().await.unwrap();
        assert!(SqliteStorage::open(path.clone()).is_err());
        assert!(open(&Uuid::new_v4().to_string()).is_err());
        assert!(backup_store(path.clone(), home.path().join("stale-backup")).is_err());
        assert!(vacuum_store(path.clone()).is_err());
        let mut exported = Vec::new();
        let err = export_timeline(path.clone(), "old-session", &mut exported)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("PostgreSQL"));
        assert!(exported.is_empty());
        open(&id).unwrap().close().await.unwrap();
    }

    #[tokio::test]
    async fn switching_a_populated_sqlite_store_requires_import() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("dimcode.sqlite");
        SqliteStorage::open(path.clone())
            .unwrap()
            .close()
            .await
            .unwrap();
        Connection::open(&path).unwrap().execute(
            "INSERT INTO agent_sessions(session_id,config,created_at_ms) VALUES ('original','{}',1)",
            [],
        ).unwrap();
        let id = Uuid::new_v4().to_string();
        let error = SqliteStorage::open_reporting(path.clone(), None, None, Some(&id))
            .err()
            .unwrap();
        assert!(error.to_string().contains("--import-postgres"));
        SqliteStorage::open(path.clone())
            .unwrap()
            .close()
            .await
            .unwrap();
        let count: i64 = Connection::open(path)
            .unwrap()
            .query_row("SELECT count(*) FROM agent_sessions", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 1);
    }
}
