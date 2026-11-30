//! The `/settings` panel (port of the TS scrollback settings list, limited to
//! what the native interface runs): sections of rows with their value in a
//! column on the right. A switch flips with Enter, ←/→ or Space and is
//! saved at once; a row ending in `›` opens its picker, and closing the
//! picker comes back here.
//!
//! ```text
//! ╭──────────────────────────────────────────────╮
//! │ Settings                           esc close │
//! │   Interface                                  │
//! │ › Theme                  System ›            │
//! │   Language               简体中文 ›           │
//! │   Startup UI form        fullscreen          │
//! │   Default send mode      queue               │
//! │   Tool details           collapsed           │
//! │   Thinking details       collapsed           │
//! │   Mouse                  on                  │
//! │   Notify when agent ...  on                  │
//! │   Show ACP sessions      off                 │
//! │   Prompt suggestion      off                 │
//! │   Permissions                                │
//! │   Permission             Workspace write ›   │
//! │   Process isolation      ›                   │
//! │   Tools                                      │
//! │   Tool mode              Normal ›            │
//! │ 1 / 11 · ↑↓ move · enter select · ←→/space change · esc close │
//! ╰──────────────────────────────────────────────╯
//! ```

use crate::model::session::{PromptField, PromptSetting, SubmitMode};
use crate::ui::i18n::{t, tf};
use crate::ui::line_input::LineInput;
use crate::ui::list_panel::{Event, Item, ListPanel};
use crate::ui::prompts::Effect;
use crate::ui::terminal::{KeyCode, KeyEvent};
use crate::ui::theme::Palette;
use crate::ui::transcript::tool_group::Detail;
use dim_agent_types::compaction_settings::CompactionWindowSpec;

/// The values the rows show, read when the panel opens.
pub struct Values {
    pub theme: String,
    pub language: String,
    pub fullscreen_default: bool,
    pub default_send_mode: SubmitMode,
    pub tool_detail: Detail,
    pub thinking_expanded: bool,
    pub mouse: bool,
    pub notify: bool,
    pub acp_sessions: bool,
    /// Whether the daemon lists the suggestion methods: without them the row
    /// is absent.
    pub prompt_suggestion_supported: bool,
    /// The compaction row's state: `Some` is the row as the daemon's
    /// document resolves it for the current model, and `None` is a read
    /// that has not happened or failed, which the row shows as unavailable
    /// (#2235 PR 1b).
    pub compaction: Option<CompactionRow>,
    /// `Some` is the switch as the daemon reported it; `None` is a read that
    /// has not happened or failed, which the row shows rather than a value.
    pub prompt_suggestion: Option<bool>,
    /// The `prompts` source's fields: `Some(custom)` is an override, and
    /// `None` is a read that has not happened or failed.
    pub prompts: [Option<bool>; 3],
    pub permission: String,
    pub tool_mode: String,
}

/// The compaction row's read state for the current model: the window in
/// force at the document's own resolution order — the exact
/// `<provider>/<model>` key first, then the bare `<model>` key, then
/// `default` — and the exact key's configured window when the document
/// carries one, which editing writes and deleting targets (#2235 PR 1b).
///
/// `capacity` is the context window the model shapes its compaction with,
/// when the daemon could read it; the startup fields are the adopted
/// Session's compaction choice (#2235 PR 1b r4): an explicit startup window
/// exempts the model from the document, and the row says so beside the
/// value rather than reading the document as the window in force.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CompactionRow {
    pub effective: CompactionWindowSpec,
    pub entry: Option<CompactionWindowSpec>,
    /// The model's context window in tokens, when the read could shape
    /// against one.
    pub capacity: Option<u64>,
    /// The adopted startup compaction window in tokens; with
    /// `startup_window_explicit` it holds no value because an explicit
    /// `auto` carries no number.
    pub startup_window: Option<u64>,
    /// The startup choice was an explicit `auto` (#2235 PR 1b).
    pub startup_window_explicit: bool,
}

/// The window in force as one comparable value: `auto` when the model
/// derives it, else the tokens it fires at.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Window {
    Auto,
    Tokens(u64),
}

impl Window {
    fn text(&self) -> String {
        match self {
            Window::Auto => "auto".to_owned(),
            Window::Tokens(tokens) => tokens.to_string(),
        }
    }
}

impl CompactionRow {
    /// The window the document resolves for the model after shaping, and
    /// the reason shaping changed it when it did. Both are `None` when the
    /// capacity needed to shape is unknown.
    fn shaped_saved(&self) -> (Option<Window>, Option<&'static str>) {
        use dim_agent_types::compaction_settings::ShapedWindow;
        let Some(capacity) = self.capacity else {
            return (None, None);
        };
        match dim_agent_types::compaction_settings::shape_compaction_window(
            self.effective,
            capacity,
        ) {
            ShapedWindow::ModelDerived => match self.effective {
                CompactionWindowSpec::Tokens(_) => (Some(Window::Auto), Some("over capacity")),
                _ => (Some(Window::Auto), None),
            },
            ShapedWindow::Shaped {
                tokens,
                raised_from,
            } => (
                Some(Window::Tokens(tokens)),
                raised_from.map(|_| "raised to the floor"),
            ),
        }
    }

    /// The window the literal means without shaping: `auto` and a token
    /// count resolve, a percentage does not without its capacity.
    fn literal_window(&self) -> Option<Window> {
        match self.effective {
            CompactionWindowSpec::Auto => Some(Window::Auto),
            CompactionWindowSpec::Tokens(tokens) => Some(Window::Tokens(tokens)),
            CompactionWindowSpec::Percent(_) => None,
        }
    }

    /// The row's detail: the window in force, and — when the saved
    /// preference is not what runs — the saved literal with why (#2235 PR
    /// 1b): the startup override wins over it, the floor raised it, or it
    /// fell back to the model's default over capacity. One value only when
    /// the two are the same.
    pub fn detail(&self) -> String {
        let literal = self.effective.display();
        let (shaped, shape_reason) = self.shaped_saved();
        let startup = if self.startup_window_explicit {
            Some(Window::Auto)
        } else {
            self.startup_window.map(Window::Tokens)
        };
        let Some(window) = startup.or(shaped).or_else(|| self.literal_window()) else {
            return literal;
        };
        let effective = window.text();
        match startup {
            None => match shape_reason {
                None => effective,
                Some(reason) => tf(
                    "{effective} · saved {literal} ({reason})",
                    &[
                        ("effective", &effective),
                        ("literal", &literal),
                        ("reason", t(reason)),
                    ],
                ),
            },
            Some(_) => {
                let saved = shaped.or_else(|| self.literal_window());
                if saved == Some(window) {
                    return effective;
                }
                tf(
                    "{effective} · saved {literal} ({reason})",
                    &[
                        ("effective", &effective),
                        ("literal", &literal),
                        ("reason", t("set at startup")),
                    ],
                )
            }
        }
    }
}

/// One row: a switch flips in place, a link opens its picker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Setting {
    Theme,
    Language,
    StartupForm,
    DefaultSendMode,
    ToolDetails,
    ThinkingDetails,
    Mouse,
    Notify,
    AcpSessions,
    PromptSuggestion,
    Compaction,
    BasePrompt,
    SummaryPrompt,
    SkillsPrompt,
    Permission,
    Isolation,
    ToolMode,
    RemoteAccess,
}

const ROWS: [(Setting, &str); 18] = [
    (Setting::Theme, "theme"),
    (Setting::Language, "language"),
    (Setting::StartupForm, "startup-form"),
    (Setting::DefaultSendMode, "default-send-mode"),
    (Setting::ToolDetails, "tool-details"),
    (Setting::ThinkingDetails, "thinking-details"),
    (Setting::Mouse, "mouse"),
    (Setting::Notify, "notify"),
    (Setting::AcpSessions, "acp-sessions"),
    (Setting::PromptSuggestion, "prompt-suggestion"),
    (Setting::Compaction, "compaction"),
    (Setting::BasePrompt, "base-prompt"),
    (Setting::SummaryPrompt, "summary-prompt"),
    (Setting::SkillsPrompt, "skills-prompt"),
    (Setting::Permission, "permission"),
    (Setting::Isolation, "isolation"),
    (Setting::ToolMode, "tool-mode"),
    (Setting::RemoteAccess, "remote-access"),
];

impl Setting {
    pub fn id(self) -> &'static str {
        ROWS.iter()
            .find(|(s, _)| *s == self)
            .map_or("", |(_, id)| id)
    }

    fn of(id: &str) -> Option<Self> {
        ROWS.iter().find(|(_, i)| *i == id).map(|(s, _)| *s)
    }

    /// Flips in place rather than opening a picker.
    fn switch(self) -> bool {
        matches!(
            self,
            Self::StartupForm
                | Self::DefaultSendMode
                | Self::ToolDetails
                | Self::ThinkingDetails
                | Self::Mouse
                | Self::Notify
                | Self::AcpSessions
                | Self::PromptSuggestion
        )
    }

    fn prompt_field(self) -> Option<PromptField> {
        match self {
            Self::BasePrompt => Some(PromptField::Base),
            Self::SummaryPrompt => Some(PromptField::Summary),
            Self::SkillsPrompt => Some(PromptField::Skills),
            _ => None,
        }
    }
}

fn prompt_row(field: PromptField) -> Setting {
    match field {
        PromptField::Base => Setting::BasePrompt,
        PromptField::Summary => Setting::SummaryPrompt,
        PromptField::Skills => Setting::SkillsPrompt,
    }
}

fn prompt_label(field: PromptField) -> &'static str {
    match field {
        PromptField::Base => "Base prompt",
        PromptField::Summary => "Compaction prompt",
        PromptField::Skills => "Skills instructions",
    }
}

const HINT: &str = "↑↓ move · Enter select · ←→/Space change · r reset · Esc close";
const SKILLS_HINT: &str =
    "skills replaces the marker and call shape; the skill tool and list stay · r reset";
const PROMPT_HINT: &str = "↑↓ move · Enter edit · r reset · Esc close";

fn hint_for(setting: Setting) -> &'static str {
    if setting == Setting::Compaction {
        "Enter edit · r reset"
    } else if setting == Setting::SkillsPrompt {
        SKILLS_HINT
    } else if setting.prompt_field().is_some() {
        PROMPT_HINT
    } else {
        HINT
    }
}

/// The compaction row's hint: the edit and reset keys exist only while the
/// read they act on is in force (#2235 PR 1b).
fn compaction_hint(available: bool) -> &'static str {
    if available {
        "Enter edit · r reset"
    } else {
        "↑↓ move · Esc close"
    }
}

fn prompt_origin(prompt: Option<bool>) -> String {
    match prompt {
        Some(true) => format!("{} ›", t("custom")),
        Some(false) => format!("{} ›", t("built-in")),
        None => t("Not available").to_owned(),
    }
}

pub struct SettingsPanel {
    list: ListPanel,
    prompts: [Option<bool>; 3],
    /// The compaction row's read state, kept for the `r` reset guard: a key
    /// that exists deletes, a fallback does not (#2235 PR 1b).
    compaction: Option<CompactionRow>,
    /// The row's inline editor while Enter has it open.
    compaction_edit: Option<LineInput>,
    /// The validation error the last Enter answered with, drawn under the
    /// list until the draft changes or the editor closes (#2235 PR 1b):
    /// an invalid value never reaches the save.
    compaction_error: Option<String>,
}

impl SettingsPanel {
    pub fn new(values: &Values, select: Setting) -> Self {
        let on_off = |on: bool| if on { t("on") } else { t("off") };
        let link = |value: &str| format!("{value} ›");
        let row = |setting: Setting, label: &'static str, value: String| {
            Item::new(setting.id(), t(label), value)
        };
        let mut items = vec![
            Item::heading(t("Interface")),
            row(Setting::Theme, "Theme", link(&values.theme)),
            row(Setting::Language, "Language", link(&values.language)),
            row(
                Setting::StartupForm,
                "Startup UI form",
                if values.fullscreen_default {
                    t("fullscreen")
                } else {
                    t("scrollback")
                }
                .to_owned(),
            ),
            row(
                Setting::DefaultSendMode,
                "Default send mode",
                values.default_send_mode.as_str().to_owned(),
            ),
            row(
                Setting::ToolDetails,
                "Tool details",
                t(values.tool_detail.label()).to_owned(),
            ),
            row(
                Setting::ThinkingDetails,
                "Thinking details",
                if values.thinking_expanded {
                    t("expanded")
                } else {
                    t("collapsed")
                }
                .to_owned(),
            ),
            row(Setting::Mouse, "Mouse", on_off(values.mouse).to_owned()),
            row(
                Setting::Notify,
                "Notify when agent needs you",
                on_off(values.notify).to_owned(),
            ),
            row(
                Setting::AcpSessions,
                "Show ACP sessions",
                on_off(values.acp_sessions).to_owned(),
            ),
        ];
        if values.prompt_suggestion_supported {
            items.push(row(
                Setting::PromptSuggestion,
                "Prompt suggestion",
                match values.prompt_suggestion {
                    Some(on) => on_off(on).to_owned(),
                    None => t("Not available").to_owned(),
                },
            ));
        }
        {
            let detail = values
                .compaction
                .map_or_else(|| t("Not available").to_owned(), |row| row.detail());
            items.push(row(Setting::Compaction, "Compaction window", detail));
        }
        items.push(Item::heading(t("Prompts")));
        for (index, field) in PromptField::ALL.into_iter().enumerate() {
            items.push(row(
                prompt_row(field),
                prompt_label(field),
                prompt_origin(values.prompts[index]),
            ));
        }
        items.extend([
            Item::heading(t("Permissions")),
            row(Setting::Permission, "Permission", link(&values.permission)),
            row(Setting::Isolation, "Process isolation", link("")),
        ]);
        items.push(Item::heading(t("Tools")));
        items.push(row(Setting::ToolMode, "Tool mode", link(&values.tool_mode)));
        if crate::sharing::installed() {
            items.push(Item::heading(t("This computer")));
            items.push(row(Setting::RemoteAccess, "Remote access", link("")));
        }
        let mut list = ListPanel::new("Settings", HINT, "", "", "", false).without_filter();
        list.set_items(Ok(items), Some(select.id()));
        let hint = if select == Setting::Compaction {
            compaction_hint(values.compaction.is_some())
        } else {
            hint_for(select)
        };
        list.set_hint(t(hint).to_owned());
        Self {
            list,
            prompts: values.prompts,
            compaction: values.compaction,
            compaction_edit: None,
            compaction_error: None,
        }
    }

    /// A paste goes into the inline editor while it is open, else the
    /// filter.
    pub fn paste(&mut self, text: &str) {
        if self.compaction_edit.is_some() {
            let input = self.compaction_edit.as_mut().expect("checked");
            input.paste(text);
            self.sync_edit();
        } else {
            self.list.paste(text);
        }
    }

    /// The editor's draft into the row's detail and caret, and clears the
    /// validation error: it answers one submission, not the next draft.
    fn sync_edit(&mut self) {
        let input = self.compaction_edit.as_ref().expect("the editor is open");
        self.list.set_row_edit(
            Setting::Compaction.id(),
            Some(crate::ui::rows::RowEdit::new(input.text(), input.cursor())),
        );
        self.compaction_error = None;
    }

    /// Closes the editor: the row returns to its read detail, the caret and
    /// the error go with the draft.
    fn close_edit(&mut self) {
        self.compaction_edit = None;
        self.compaction_error = None;
        self.list.set_row_edit(Setting::Compaction.id(), None);
        let detail = self
            .compaction
            .map_or_else(|| t("Not available").to_owned(), |row| row.detail());
        self.list.set_detail(Setting::Compaction.id(), detail);
        self.set_hint();
    }

    /// Drops the draft when the model it was bound to changes: saving it
    /// would write one model's entry into another's key (#2235 PR 1b), so
    /// the editor closes and the row reads fresh.
    pub fn cancel_compaction_edit(&mut self) {
        if self.compaction_edit.is_some() {
            self.close_edit();
        }
    }

    /// Shows the compaction row's read state; while its editor is open the
    /// row keeps the draft.
    pub fn set_compaction(&mut self, state: CompactionRow) {
        self.compaction = Some(state);
        if self.compaction_edit.is_none() {
            let detail = self
                .compaction
                .map_or_else(|| t("Not available").to_owned(), |row| row.detail());
            self.list.set_detail(Setting::Compaction.id(), detail);
            if self.selected() == Setting::Compaction {
                self.set_hint();
            }
        }
    }

    /// Shows that the compaction source could not be read.
    pub fn set_compaction_unavailable(&mut self) {
        self.compaction = None;
        if self.compaction_edit.is_some() {
            // The row's entry can no longer be written, so the draft has no
            // key left to land in (#2235 PR 1b).
            self.close_edit();
        }
        self.list
            .set_detail(Setting::Compaction.id(), t("Not available"));
        if self.selected() == Setting::Compaction {
            self.set_hint();
        }
    }

    /// Shows a value that was read after the panel opened.
    pub fn set_prompt_suggestion(&mut self, enabled: bool) {
        let value = if enabled { t("on") } else { t("off") };
        self.list.set_detail(Setting::PromptSuggestion.id(), value);
    }

    /// Shows that the source could not be read, rather than a value.
    pub fn set_prompt_suggestion_unavailable(&mut self) {
        self.list
            .set_detail(Setting::PromptSuggestion.id(), t("Not available"));
    }

    /// Shows each prompt text's origin once the source has been read.
    pub fn set_prompts(&mut self, setting: &PromptSetting) {
        for (index, field) in PromptField::ALL.into_iter().enumerate() {
            self.prompts[index] = Some(setting.text(field).is_some());
            self.list
                .set_detail(prompt_row(field).id(), prompt_origin(self.prompts[index]));
        }
    }

    /// Shows the mode a read or write reported.
    pub fn set_tool_mode(&mut self, value: &str) {
        self.list
            .set_detail(Setting::ToolMode.id(), format!("{value} ›"));
    }

    /// Shows that the prompts source could not be read.
    pub fn set_prompts_unavailable(&mut self) {
        self.prompts = [None; 3];
        for field in PromptField::ALL {
            self.list
                .set_detail(prompt_row(field).id(), t("Not available"));
        }
    }

    pub fn selected(&self) -> Setting {
        self.list
            .selected_id()
            .and_then(|id| Setting::of(&id))
            .unwrap()
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> Effect {
        if self.compaction_edit.is_some() {
            match key.code {
                KeyCode::Enter => {
                    let text = self
                        .compaction_edit
                        .as_ref()
                        .expect("checked")
                        .text()
                        .to_owned();
                    let trimmed = text.trim();
                    // The draft validates before it leaves the editor: an
                    // invalid value never reaches the save, and the draft
                    // stays where the mistake is (#2235 PR 1b). An empty
                    // submission is the documented removal of the exact
                    // key, not a value.
                    if !trimmed.is_empty()
                        && let Err(error) =
                            dim_agent_types::compaction_settings::CompactionWindowSpec::parse(
                                trimmed,
                            )
                    {
                        self.compaction_error = Some(error.to_string());
                        return Effect::None;
                    }
                    self.close_edit();
                    return Effect::SaveCompaction(text);
                }
                KeyCode::Esc => {
                    // Inline editing's Esc leaves the editor for the panel
                    // list; the panel stays open (#2235 PR 1b B1).
                    self.close_edit();
                    return Effect::None;
                }
                _ => {
                    let input = self.compaction_edit.as_mut().expect("checked");
                    input.handle_key(key);
                    self.sync_edit();
                    return Effect::None;
                }
            }
        }
        let setting = self.selected();
        if setting == Setting::Compaction && self.compaction.is_some() {
            if key.mods.0 == 0 && key.code == KeyCode::Char('r') {
                // Deleting guards at the App layer (design §5.1.1): the
                // panel emits the intent and the App refuses it when the
                // exact key is absent.
                return Effect::ResetCompaction;
            }
            if key.mods.0 == 0 && key.code == KeyCode::Enter {
                let exact = self.compaction.and_then(|row| row.entry);
                let input = LineInput::new(&exact.map_or(String::new(), |spec| spec.display()));
                self.compaction_edit = Some(input);
                self.compaction_error = None;
                self.sync_edit();
                // The detail holds the draft alone: editing writes the
                // saved preference, never the window in force the row
                // shows otherwise (#2235 PR 1b).
                self.list
                    .set_detail(Setting::Compaction.id(), String::new());
                self.list
                    .set_hint(t("Enter save the saved preference · Esc cancel").to_owned());
                return Effect::None;
            }
        }
        if let Some(field) = setting.prompt_field() {
            let custom = PromptField::ALL
                .iter()
                .position(|candidate| *candidate == field)
                .and_then(|index| self.prompts[index])
                == Some(true);
            if key.mods.0 == 0 && key.code == KeyCode::Char('r') && custom {
                return Effect::ResetPrompt(field);
            }
        }
        if setting.switch()
            && key.mods.0 == 0
            && matches!(
                key.code,
                KeyCode::Left | KeyCode::Right | KeyCode::Char(' ')
            )
        {
            return Effect::Setting(setting);
        }
        let event = self.list.handle_key(key);
        self.set_hint();
        match event {
            Event::Close => Effect::Close,
            Event::Pick { id, .. } => match Setting::of(&id) {
                Some(setting) => match setting.prompt_field() {
                    Some(field) => Effect::EditPrompt(field),
                    None => Effect::Setting(setting),
                },
                None => Effect::None,
            },
            Event::None | Event::Refresh => Effect::None,
        }
    }

    fn set_hint(&mut self) {
        let selected = self.selected();
        let hint = if selected == Setting::Compaction {
            compaction_hint(self.compaction.is_some())
        } else {
            hint_for(selected)
        };
        self.list.set_hint(t(hint).to_owned());
    }

    /// Where the terminal cursor goes in the rendered rows of `width`
    /// columns: the inline editor's caret, or nothing when no edit is open.
    pub fn cursor(&self, width: usize) -> Option<(usize, usize)> {
        self.compaction_edit.as_ref()?;

        self.list.cursor(width)
    }

    pub fn render(&self, width: usize, rows: usize, p: &Palette) -> Vec<String> {
        let footer = self
            .compaction_error
            .as_ref()
            .map(|error| {
                let inner = width.saturating_sub(4).max(1);
                vec![crate::ui::theme::ansi::fg(
                    &crate::ui::text::truncate_cells(
                        &tf("Compaction window: {error}", &[("error", error)]),
                        inner,
                    ),
                    &p.danger,
                )]
            })
            .unwrap_or_default();
        self.list.render_with_footer(width, rows, p, &footer)
    }
}
