//! `dimcode import` reads an export and writes it as Sessions without a daemon.

use rusqlite::Connection;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

const EXPORT: &str = r#"
[
  {
    "id": "chat-1",
    "title": "Reiskocher",
    "chat": {
      "history": {
        "currentId": "m1",
        "messages": {
          "m1": { "id": "m1", "parentId": null, "role": "user", "content": "Welcher Reis?", "timestamp": 1700000000 }
        }
      }
    }
  }
]
"#;

#[test]
fn an_export_is_written_as_a_session_without_a_daemon() {
    let directory = std::env::temp_dir().join(format!("dim-import-cli-{}", std::process::id()));
    let _ = fs::remove_dir_all(&directory);
    fs::create_dir_all(directory.join("home/rust")).unwrap();
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(
        &directory.join("home/rust"),
        fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    let workspace = directory.join("work");
    fs::create_dir_all(&workspace).unwrap();
    let export = directory.join("export.json");
    fs::write(&export, EXPORT).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_dimcode"))
        .arg("--home")
        .arg(directory.join("home"))
        .arg("import")
        .arg("openwebui")
        .arg(&export)
        .arg(&workspace)
        .env("DIMCODE_UPDATE_CHECK", "0")
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("chat-1"), "{stdout}");

    let stored = Connection::open(directory.join("home/rust/dimcode.sqlite")).unwrap();
    let (sessions, origin): (i64, String) = stored
        .query_row(
            "SELECT COUNT(*), MIN(origin) FROM agent_sessions",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(sessions, 1);
    assert_eq!(origin, "unknown");

    let _ = fs::remove_dir_all(&directory);
}

#[test]
fn a_relative_workspace_is_refused() {
    let directory =
        std::env::temp_dir().join(format!("dim-import-cli-relative-{}", std::process::id()));
    let _ = fs::remove_dir_all(&directory);
    fs::create_dir_all(directory.join("home/rust")).unwrap();
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(
        &directory.join("home/rust"),
        fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    let export = directory.join("export.json");
    fs::write(&export, EXPORT).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_dimcode"))
        .arg("--home")
        .arg(directory.join("home"))
        .arg("import")
        .arg("openwebui")
        .arg(&export)
        .arg("relative/path")
        .env("DIMCODE_UPDATE_CHECK", "0")
        .output()
        .unwrap();

    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("absolute"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let _ = fs::remove_dir_all(&directory);
}
