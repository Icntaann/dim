use super::{
    i18n::t,
    list_panel::{Event, Item, ListPanel},
    prompts::Effect,
    render::panel::{confirm_panel, wrap},
    terminal::{KeyCode, KeyEvent},
    theme::Palette,
};
use crate::{
    devices::{display_ip, link_label},
    sharing::Status,
};
use std::{
    path::PathBuf,
    sync::mpsc::{Receiver, channel},
};

enum Page {
    Settings,
    Name(String),
    Reset,
    Code(PairingCode),
    Expired,
    Addresses(String),
    Tailnet,
    Edit(&'static str, String),
}
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct PairingCode {
    code: String,
    expires_at: jiff::Timestamp,
}
enum Reply {
    Status(Status),
    Code(PairingCode),
}

pub struct RemoteAccess {
    home: PathBuf,
    list: ListPanel,
    status: Option<Status>,
    error: Option<String>,
    page: Page,
    refresh_after: std::time::Instant,
    loading: Option<(Receiver<Result<Reply, String>>, bool)>,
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
            let result = if args[0] == "pair-code" {
                crate::sharing::setting(&home, &args).map(Reply::Code)
            } else {
                crate::sharing::setting(&home, &args).map(Reply::Status)
            }
            .map_err(|error| error.to_string());
            let _ = tx.send(result);
        });
        self.loading = Some((rx, writing));
        self.settings();
    }
    pub fn tick(&mut self) -> bool {
        if matches!(&self.page, Page::Code(code) if jiff::Timestamp::now() >= code.expires_at) {
            self.page = Page::Expired;
            return true;
        }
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
            Ok(Reply::Code(result)) => {
                self.error = None;
                self.page = Page::Code(result);
            }
            Ok(Reply::Status(status)) => {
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
                    format!("link:{}", link.id),
                    link_label(&link.id),
                    crate::sanitize::safe_line(state),
                ));
            }
            if s.enabled {
                items.push(Item::new("code", t("New pairing code"), "›"));
            }
            items.push(Item::new("reset", t("Revoke all pairings"), "›"));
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
            .and_then(|s| s.types.iter().find(|l| l.id == "tailscale"))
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
        if link.routes.iter().any(|r| display_ip(r).is_some()) {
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
                        .and_then(|s| s.types.iter().find(|l| l.id == "tailscale"))
                    {
                        self.page = match id.as_str() {
                            "backend" => Page::Edit(
                                "backend",
                                link.config.node.clone().unwrap_or_else(|| "system".into()),
                            ),
                            "allow" => {
                                Page::Edit("allow", link.config.allow.clone().unwrap_or_default())
                            }
                            _ => Page::Addresses("tailscale".into()),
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
            Page::Code(_) | Page::Expired => {
                if matches!(key.code, KeyCode::Esc | KeyCode::Enter) {
                    self.settings()
                }
            }
            Page::Addresses(kind) => {
                if matches!(key.code, KeyCode::Esc | KeyCode::Enter) {
                    if *kind == "tailscale" {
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
                        "code" => self.request(vec!["pair-code".into()]),
                        "link:tailscale" => self.tailnet(),
                        method if method.starts_with("link:") => {
                            self.page = Page::Addresses(method["link:".len()..].into())
                        }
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
                t("Revoke all pairings"),
                wrap(
                    t("Disconnect all shared terminals and require pairing again?"),
                    wrap_width,
                ),
                t("y confirm · Esc cancel"),
            ),
            Page::Code(code) => (
                t("Pairing code"),
                [
                    wrap(&code.code, wrap_width),
                    wrap(t("Valid for five minutes and one computer."), wrap_width),
                ]
                .concat(),
                t("Esc back"),
            ),
            Page::Expired => (
                t("Pairing code"),
                wrap(t("Pairing code expired."), wrap_width),
                t("Esc back"),
            ),
            Page::Addresses(kind) => {
                let mut body = Vec::new();
                if let Some(link) = self
                    .status
                    .as_ref()
                    .and_then(|s| s.types.iter().find(|l| l.id == *kind))
                {
                    for ip in link.routes.iter().filter_map(|addr| display_ip(addr)) {
                        body.extend(wrap(ip, wrap_width));
                    }
                }
                (link_label(kind), body, t("Esc back"))
            }
        };
        confirm_panel(title, &body, &[], 0, hint, width, p)
    }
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
            types: vec![crate::sharing::LinkStatus {
                id: "lan".into(),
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
        assert!(tx.send(Ok(Reply::Status(disabled))).is_ok());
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
        assert!(!screen.contains("New pairing code"), "{screen}");
    }

    #[test]
    fn a_status_reply_keeps_the_open_tailscale_menu_and_its_keyboard_actions() {
        let mut initial = status();
        initial.types[0].id = "tailscale".into();
        let mut panel = RemoteAccess::fixture(initial);
        let (tx, rx) = channel();
        panel.loading = Some((rx, false));
        panel.tailnet();
        let mut latest = status();
        latest.types[0].id = "tailscale".into();
        assert!(tx.send(Ok(Reply::Status(latest))).is_ok());
        assert!(panel.tick());
        assert!(drawn(&panel, 80).contains("Allowed node or tag"));
        panel.handle_key(KeyEvent::new(
            KeyCode::Enter,
            crate::ui::terminal::Modifiers::NONE,
        ));
        assert!(drawn(&panel, 80).contains("Backend (system or node hostname)"));
    }

    #[test]
    fn the_code_page_shows_the_code_and_its_limits() {
        let mut panel = RemoteAccess::fixture(status());
        panel.page = Page::Code(PairingCode {
            code: "9K7M-4F82-YRTH".into(),
            expires_at: jiff::Timestamp::MAX,
        });
        let screen = drawn(&panel, 80);
        assert!(screen.contains("9K7M-4F82-YRTH"), "{screen}");
        assert!(screen.contains("five minutes"), "{screen}");
        if let Page::Code(code) = &mut panel.page {
            code.expires_at = jiff::Timestamp::MIN;
        }
        assert!(panel.tick());
        let screen = drawn(&panel, 80);
        assert!(screen.contains("Pairing code expired."), "{screen}");
        assert!(!screen.contains("9K7M-4F82-YRTH"));
    }

    #[test]
    fn the_addresses_page_lists_every_address_on_its_own_row() {
        let mut panel = RemoteAccess::fixture(status());
        panel.page = Page::Addresses("lan".into());
        let drawn = drawn(&panel, 80);
        assert!(!drawn.contains(":7443"), "{drawn}");
        assert!(drawn.contains("192.168.1.42"), "{drawn}");
        assert!(drawn.contains("192.168.2.42"), "{drawn}");
    }

    #[test]
    fn a_narrow_panel_keeps_the_ipv6_address_readable() {
        let endpoint = "[fd7a:115c:a1e0:ab12:4843:cd96:6260:1]:7443";
        let mut status = status();
        status.types[0].routes = vec![endpoint.into()];
        let mut panel = RemoteAccess::fixture(status);
        panel.page = Page::Addresses("lan".into());
        let drawn = drawn(&panel, 40);
        let recoverable: String = drawn
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | ':' | '[' | ']'))
            .collect();
        assert!(!drawn.contains("7443"), "{drawn}");
        assert!(
            recoverable.contains("fd7a:115c:a1e0:ab12:4843:cd96:6260:1"),
            "{drawn}"
        );
    }
}
