use super::{
    i18n::t,
    list_panel::{Event, Item, ListPanel},
    prompts::Effect,
    render::panel::{confirm_panel, wrap},
    terminal::{KeyCode, KeyEvent},
    theme::Palette,
};
use crate::{devices::LinkKind, sharing::Status};
use std::{
    path::PathBuf,
    sync::mpsc::{Receiver, channel},
};

enum Page {
    Settings,
    Name(String),
    Reset,
    Token,
    Addresses(LinkKind),
    Tailnet,
    Edit(&'static str, String),
}
pub struct RemoteAccess {
    home: PathBuf,
    list: ListPanel,
    status: Option<Status>,
    error: Option<String>,
    page: Page,
    refresh_after: std::time::Instant,
    loading: Option<(Receiver<Result<Status, String>>, bool)>,
}
impl RemoteAccess {
    pub fn new(home: PathBuf) -> Self {
        let mut panel = Self {
            home,
            list: Self::list(),
            status: None,
            error: None,
            page: Page::Settings,
            refresh_after: std::time::Instant::now(),
            loading: None,
        };
        panel.request(vec!["status".into()]);
        panel
    }
    fn list() -> ListPanel {
        ListPanel::new(
            "Remote access",
            t("↑↓ move · Enter select · Esc close"),
            "Loading…",
            "",
            "",
            false,
        )
        .without_filter()
    }
    fn request(&mut self, args: Vec<String>) {
        let writing = args[0] != "status";
        let home = self.home.clone();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let result = crate::sharing::setting(&home, &args).map_err(|error| error.to_string());
            let _ = tx.send(result);
        });
        self.loading = Some((rx, writing));
        self.settings();
    }
    pub fn tick(&mut self) -> bool {
        let Some((rx, _)) = &self.loading else {
            if matches!(self.page, Page::Settings)
                && self.status.as_ref().is_some_and(|s| s.enabled)
                && std::time::Instant::now() >= self.refresh_after
            {
                self.request(vec!["status".into()]);
            }
            return false;
        };
        let Ok(result) = rx.try_recv() else {
            return false;
        };
        self.loading = None;
        match result {
            Ok(status) => {
                self.error = status.error.clone();
                self.status = Some(status)
            }
            Err(err) => self.error = Some(err),
        }
        self.refresh_after = std::time::Instant::now() + std::time::Duration::from_secs(3);
        if matches!(self.page, Page::Settings) {
            self.settings();
        }
        true
    }
    fn settings(&mut self) {
        self.page = Page::Settings;
        let selected = self.list.selected_id();
        let mut items = Vec::new();
        let mut notes = Vec::new();
        if let Some(s) = &self.status {
            items.push(Item::new(
                "toggle",
                t("Allow connections to this computer"),
                if s.enabled { t("on") } else { t("off") },
            ));
            items.push(Item::new("name", t("Computer name"), &s.name));
            for link in &s.types {
                let state = match link.error.as_deref().unwrap_or(&link.state) {
                    "ready" => t("Ready"),
                    "starting" => t("Starting…"),
                    "tailscaled-unavailable" => t("Tailscale is not running"),
                    "tailnet-not-ready" => t("Sign in to Tailscale"),
                    "node-key-expired" => t("Tailscale node key expired"),
                    "choose an allowed tailnet node or tag" => t("Choose an allowed node or tag"),
                    other => other,
                };
                items.push(Item::new(
                    link.id.label(),
                    link.id.label(),
                    crate::sanitize::safe_line(state),
                ));
            }
            if s.token.is_some() {
                items.push(Item::new("token", t("Sharing token"), "›"));
            }
            items.push(Item::new("reset", t("Reset sharing token"), "›"));
        }
        if let Some(message) = &self.error {
            notes.push(message.clone());
            items.push(Item::new("reload", t("Reload"), ""));
        }
        self.list = Self::list().with_notes(notes);
        self.list.set_items(Ok(items), selected.as_deref());
    }
    fn tailnet(&mut self) {
        let Some(link) = self
            .status
            .as_ref()
            .and_then(|s| s.types.iter().find(|l| l.id == LinkKind::Tailscale))
        else {
            self.settings();
            return;
        };
        self.list = Self::list();
        self.list.set_title("Tailscale");
        let mut items = vec![
            Item::new(
                "backend",
                t("Backend"),
                link.config.node.as_deref().unwrap_or("system"),
            ),
            Item::new(
                "allow",
                t("Allowed node or tag"),
                link.config.allow.as_deref().unwrap_or("—"),
            ),
        ];
        if !link.routes.is_empty() {
            items.push(Item::new(
                "addresses",
                t("Addresses"),
                link.routes.len().to_string(),
            ))
        }
        self.list.set_items(Ok(items), None);
        self.page = Page::Tailnet;
    }
    pub fn paste(&mut self, text: &str) {
        if let Page::Name(name) | Page::Edit(_, name) = &mut self.page {
            name.extend(text.chars().filter(|c| !c.is_control()));
        }
    }
    pub fn handle_key(&mut self, key: KeyEvent) -> Effect {
        match &mut self.page {
            Page::Edit(setting, value) => match key.code {
                KeyCode::Esc => self.tailnet(),
                KeyCode::Enter => {
                    let args = vec![
                        "tailscale".into(),
                        (*setting).into(),
                        value.trim().to_owned(),
                    ];
                    self.request(args);
                }
                KeyCode::Backspace => {
                    value.pop();
                }
                KeyCode::Char(c) if !c.is_control() => value.push(c),
                _ => {}
            },
            Page::Tailnet => match self.list.handle_key(key) {
                Event::Close => self.settings(),
                Event::Pick { id, .. } => {
                    if let Some(link) = self
                        .status
                        .as_ref()
                        .and_then(|s| s.types.iter().find(|l| l.id == LinkKind::Tailscale))
                    {
                        self.page = match id.as_str() {
                            "backend" => Page::Edit(
                                "backend",
                                link.config.node.clone().unwrap_or_else(|| "system".into()),
                            ),
                            "allow" => {
                                Page::Edit("allow", link.config.allow.clone().unwrap_or_default())
                            }
                            _ => Page::Addresses(LinkKind::Tailscale),
                        }
                    }
                }
                _ => {}
            },
            Page::Name(name) => match key.code {
                KeyCode::Esc => self.settings(),
                KeyCode::Enter => {
                    let name = name.clone();
                    self.request(vec!["rename".into(), name])
                }
                KeyCode::Backspace => {
                    name.pop();
                }
                KeyCode::Char(c) if !c.is_control() => name.push(c),
                _ => {}
            },
            Page::Reset => match key.code {
                KeyCode::Char('y') => self.request(vec!["reset".into()]),
                KeyCode::Char('n') | KeyCode::Esc | KeyCode::Enter => self.settings(),
                _ => {}
            },
            Page::Token => {
                if matches!(key.code, KeyCode::Esc | KeyCode::Enter) {
                    self.settings()
                }
            }
            Page::Addresses(kind) => {
                if matches!(key.code, KeyCode::Esc | KeyCode::Enter) {
                    if *kind == LinkKind::Tailscale {
                        self.tailnet()
                    } else {
                        self.settings()
                    }
                }
            }
            Page::Settings => match self.list.handle_key(key) {
                Event::Close => return Effect::Close,
                Event::Pick { id, .. }
                    if !self.loading.as_ref().is_some_and(|(_, writing)| *writing) =>
                {
                    match id.as_str() {
                        "toggle" => {
                            let on = self.status.as_ref().is_some_and(|s| s.enabled);
                            self.request(vec![if on { "disable" } else { "enable" }.into()])
                        }
                        "name" => {
                            if let Some(s) = &self.status {
                                self.page = Page::Name(s.name.clone())
                            }
                        }
                        "reset" => self.page = Page::Reset,
                        "token" => self.page = Page::Token,
                        "LAN" => self.page = Page::Addresses(LinkKind::Lan),
                        "Tailscale" => self.tailnet(),
                        "reload" => self.request(vec!["status".into()]),
                        _ => {}
                    }
                }
                _ => {}
            },
        }
        Effect::None
    }
    pub fn render(&self, width: usize, rows: usize, p: &Palette) -> Vec<String> {
        let wrap_width = width.saturating_sub(4).max(1);
        let (title, body, hint) = match &self.page {
            Page::Settings
                if self
                    .loading
                    .as_ref()
                    .is_some_and(|(_, writing)| *writing || self.status.is_none()) =>
            {
                return Self::list().render(width, rows, p);
            }
            Page::Settings | Page::Tailnet => return self.list.render(width, rows, p),
            Page::Edit(setting, value) => (
                if *setting == "allow" {
                    t("Allowed node or tag")
                } else {
                    t("Backend (system or node hostname)")
                },
                wrap(value, wrap_width),
                t("Enter save · Esc cancel"),
            ),
            Page::Name(name) => (
                t("Computer name"),
                wrap(name, wrap_width),
                t("Enter save · Esc cancel"),
            ),
            Page::Reset => (
                t("Reset sharing token"),
                wrap(
                    t("Disconnect all shared terminals and issue a new token?"),
                    wrap_width,
                ),
                t("y confirm · Esc cancel"),
            ),
            Page::Token => (
                t("Sharing token"),
                wrap(
                    &grouped(
                        self.status
                            .as_ref()
                            .and_then(|s| s.token.as_deref())
                            .unwrap_or(""),
                    ),
                    wrap_width,
                ),
                t("Esc back"),
            ),
            Page::Addresses(kind) => {
                let mut body = Vec::new();
                if let Some(link) = self
                    .status
                    .as_ref()
                    .and_then(|s| s.types.iter().find(|l| l.id == *kind))
                {
                    for addr in &link.routes {
                        body.extend(wrap(&crate::sanitize::safe_line(addr), wrap_width));
                    }
                    if let (Some(entry), Some(terminal)) =
                        (link.config.port, link.config.terminal_port)
                    {
                        body.push(format!(
                            "{} / {}: {entry} / {terminal}",
                            t("Pairing"),
                            t("Terminal")
                        ));
                    }
                }
                (kind.label(), body, t("Esc back"))
            }
        };
        confirm_panel(title, &body, &[], 0, hint, width, p)
    }
}

/// The token in blocks of four, so it can be read out and typed back.
fn grouped(token: &str) -> String {
    token
        .split('-')
        .flat_map(|part| part.as_bytes().chunks(4))
        .map(|chunk| String::from_utf8_lossy(chunk).into_owned())
        .collect::<Vec<_>>()
        .join("-")
}

#[cfg(test)]
impl RemoteAccess {
    /// A panel showing `status` without asking the sharing helper.
    fn fixture(status: Status) -> Self {
        let mut panel = Self {
            home: PathBuf::new(),
            list: Self::list(),
            status: Some(status),
            error: None,
            page: Page::Settings,
            refresh_after: std::time::Instant::now(),
            loading: None,
        };
        panel.settings();
        panel
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::render::panel::strip_escapes;
    use crate::ui::theme::palette::terminal_palette;
    use crate::ui::theme::{Appearance, ColorMode};

    fn status() -> Status {
        Status {
            name: "office-pc".into(),
            enabled: true,
            token: Some("DIM1-ABCDEFGH-12345678".into()),
            types: vec![crate::sharing::LinkStatus {
                id: LinkKind::Lan,
                state: "ready".into(),
                routes: vec!["192.168.1.42:7443".into(), "192.168.2.42:7443".into()],
                config: Default::default(),
                error: None,
            }],
            error: None,
        }
    }

    fn drawn(panel: &RemoteAccess, width: usize) -> String {
        let palette = terminal_palette(ColorMode::TrueColor, Appearance::Dark);
        panel
            .render(width, 24, &palette)
            .iter()
            .map(|row| strip_escapes(row))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// #2356: the hint under the list is not a place for the secret or the
    /// address list.
    #[test]
    fn the_settings_page_keeps_the_token_and_addresses_out_of_the_hint() {
        let drawn = drawn(&RemoteAccess::fixture(status()), 80);
        assert!(!drawn.contains("DIM1-"), "{drawn}");
        assert!(!drawn.contains("192.168.1.42:7443"), "{drawn}");
        assert!(!drawn.contains("192.168.2.42:7443"), "{drawn}");
        assert!(drawn.contains("LAN"), "{drawn}");
    }

    #[test]
    fn returning_from_the_name_editor_shows_the_latest_toggle_state() {
        let mut panel = RemoteAccess::fixture(status());
        let key = |code| KeyEvent::new(code, crate::ui::terminal::Modifiers::NONE);
        panel.handle_key(key(KeyCode::Down));
        panel.handle_key(key(KeyCode::Enter));
        let (tx, rx) = channel();
        panel.loading = Some((rx, false));
        let mut disabled = status();
        disabled.enabled = false;
        disabled.types.clear();
        disabled.token = None;
        tx.send(Ok(disabled)).unwrap();
        assert!(panel.tick());
        assert!(drawn(&panel, 80).contains("Enter save"));
        panel.handle_key(key(KeyCode::Esc));
        let screen = drawn(&panel, 80);
        assert!(
            screen
                .lines()
                .any(|line| line.contains("Allow connections to this computer")
                    && line.contains("off")),
            "{screen}"
        );
        assert!(!screen.contains("Sharing token"), "{screen}");
    }

    #[test]
    fn a_status_reply_keeps_the_open_tailscale_menu_and_its_keyboard_actions() {
        let mut initial = status();
        initial.types[0].id = LinkKind::Tailscale;
        let mut panel = RemoteAccess::fixture(initial);
        let (tx, rx) = channel();
        panel.loading = Some((rx, false));
        panel.tailnet();
        let mut latest = status();
        latest.types[0].id = LinkKind::Tailscale;
        tx.send(Ok(latest)).unwrap();
        assert!(panel.tick());
        assert!(drawn(&panel, 80).contains("Allowed node or tag"));
        panel.handle_key(KeyEvent::new(
            KeyCode::Enter,
            crate::ui::terminal::Modifiers::NONE,
        ));
        assert!(drawn(&panel, 80).contains("Backend (system or node hostname)"));
    }

    #[test]
    fn the_token_page_shows_the_token_in_blocks_of_four() {
        let mut panel = RemoteAccess::fixture(status());
        panel.page = Page::Token;
        let drawn = drawn(&panel, 80);
        assert!(drawn.contains("DIM1-ABCD-EFGH-1234-5678"), "{drawn}");
    }

    #[test]
    fn the_addresses_page_lists_every_address_on_its_own_row() {
        let mut panel = RemoteAccess::fixture(status());
        panel.page = Page::Addresses(LinkKind::Lan);
        let drawn = drawn(&panel, 80);
        assert!(drawn.contains("192.168.1.42:7443"), "{drawn}");
        assert!(drawn.contains("192.168.2.42:7443"), "{drawn}");
    }

    /// A bracketed IPv6 endpoint is wider than a narrow panel, so the page
    /// wraps it instead of clipping the port away.
    #[test]
    fn a_narrow_panel_keeps_the_whole_endpoint_readable() {
        let endpoint = "[fd7a:115c:a1e0:ab12:4843:cd96:6260:1]:7443";
        let mut status = status();
        status.types[0].routes = vec![endpoint.into()];
        let mut panel = RemoteAccess::fixture(status);
        panel.page = Page::Addresses(LinkKind::Lan);
        let drawn = drawn(&panel, 40);
        let recoverable: String = drawn
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | ':' | '[' | ']'))
            .collect();
        assert!(recoverable.contains(endpoint), "{drawn}");
    }
}
