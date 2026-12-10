//! `dimcode import`: reads a foreign export and writes it as Sessions through the offline lease.

use crate::{Result, args::Options};
use dim_migration::{Migration, MigrationPlugin};
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub(crate) struct Command {
    pub export: PathBuf,
    /// The workspace the imported Sessions record.
    pub cwd: PathBuf,
}

const USAGE: &str = "Use import openwebui EXPORT WORKSPACE";

pub(crate) fn parse(
    args: &mut std::iter::Peekable<impl Iterator<Item = String>>,
) -> Result<crate::args::Action> {
    let source = args.next().ok_or(USAGE)?;
    if source != "openwebui" {
        return Err(USAGE.into());
    }
    let export = args.next().ok_or(USAGE)?;
    let cwd = args.next().ok_or(USAGE)?;
    Ok(crate::args::Action::Import(Command {
        export: export.into(),
        cwd: cwd.into(),
    }))
}

/// Converts the export and writes each chat as a Session, the way `migration run` writes a legacy
/// home: the same lease, the same tables, the same receipts.
pub(crate) async fn run(
    root: &rutis::Ctx,
    options: &Options,
    command: &Command,
) -> Result<i32> {
    if !command.cwd.is_absolute() {
        return Err("the workspace must be an absolute path".into());
    }
    std::fs::create_dir_all(&options.home)?;
    let themes = std::iter::once("system")
        .chain(
            crate::ui::theme::themes::THEMES
                .iter()
                .map(|theme| theme.id),
        )
        .map(str::to_owned)
        .collect();
    let plugin = root.plugin(MigrationPlugin::new(
        options.home.clone(),
        PathBuf::from("rust"),
        themes,
    ));
    (&plugin).await.map_err(crate::plugin_error)?;
    let service = root
        .get::<Migration>()
        .ok_or("Migration plugin provided no service")?;

    let result = async {
        let export = std::fs::read_to_string(&command.export)?;
        let cwd = command.cwd.to_string_lossy().into_owned();
        let transcripts =
            dim_import_openwebui::parse_export(&export, &cwd).map_err(|error| error.to_string())?;
        let outcomes = service.import_transcripts(transcripts).await?;
        for (id, outcome) in &outcomes {
            println!("{id}\t{outcome:?}");
        }
        Ok(0)
    }
    .await;
    plugin.dispose().await?;
    result
}
