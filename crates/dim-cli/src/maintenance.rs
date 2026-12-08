//! `dimcode daemon vacuum` and `dimcode daemon migrate`: one-shot offline
//! maintenance via the App Server binary, without starting a daemon (#600, #2403).
use crate::{Result, args::Options, client};
use std::{path::Path, process::Stdio};

pub async fn vacuum(options: &Options, database: Option<&Path>) -> Result<()> {
    run_offline(options, database, "--vacuum").await
}

pub async fn migrate(options: &Options, database: Option<&Path>) -> Result<()> {
    run_offline(options, database, "--migrate").await
}

async fn run_offline(options: &Options, database: Option<&Path>, flag: &str) -> Result<()> {
    let server = client::server(options)?;
    if !server.program.is_file() {
        return Err(format!(
            "App Server binary is missing at {}; build dim-app-server or supply --server PATH",
            server.program.display()
        )
        .into());
    }
    let database = database
        .map(Path::to_path_buf)
        .unwrap_or_else(|| options.home.join("rust").join("dimcode.sqlite"));
    let output = tokio::process::Command::new(&server.program)
        .args(server.subcommand())
        .arg(flag)
        .arg("--database")
        .arg(&database)
        .stdout(Stdio::inherit())
        .stderr(Stdio::piped())
        .spawn()?
        .wait_with_output()
        .await?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let message = stderr.trim();
    Err(match message.strip_prefix("Error: ") {
        Some(message) => message.to_owned(),
        None if message.is_empty() => format!("Timeline maintenance failed ({})", output.status),
        None => message.to_owned(),
    }
    .into())
}
