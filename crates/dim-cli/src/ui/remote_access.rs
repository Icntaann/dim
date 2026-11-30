use super::{
    i18n::t,
    list_panel::{Event, Item, ListPanel},
    prompts::Effect,
    render::panel::{confirm_panel, wrap},
    terminal::{KeyCode, KeyEvent},
    theme::Palette,
};
use crate::sharing::Status;
use std::{
    path::PathBuf,
    sync::mpsc::{Receiver, channel},
};

enum Page {
    Settings,
    Name(String),
    Reset,
    Token,
    Addresses,
}
pub struct RemoteAccess {
    home: PathBuf,
    list: ListPanel,
    status: Option<Status>,
    error: Option<String>,
    page: Page,
    loading: Option<Receiver<Result<Status, String>>>,
}
impl RemoteAccess {
    pub fn new(home: PathBuf) -> Self {
        let mut panel = Self {
            home,
            list: Self::list(),
            status: None,
            error: None,
            page: Page::Settings,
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
        let home = self.home.clone();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let result = crate::sharing::setting(&home, &args).map_err(|error| error.to_string());
            let _ = tx.send(result);
        });
        self.loading = Some(rx);
        self.page = Page::Settings;
    }
    pub fn tick(&mut self) -> bool {
        let Some(rx) = &self.loading else {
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
        self.refresh();
        true
    }
    /// The rows the settings page shows for the current status.
    fn refresh(&mut self) {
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
            if !s.addresses.is_empty() {
                items.push(Item::new(
                    "addresses",
                    t("Addresses"),
                    s.addresses.len().to_string(),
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
    pub fn paste(&mut self, text: &str) {
        if let Page::Name(name) = &mut self.page {
            name.extend(text.chars().filter(|c| !c.is_control()));
        }
    }
    pub fn handle_key(&mut self, key: KeyEvent) -> Effect {
        match &mut self.page {
            Page::Name(name) => match key.code {
                KeyCode::Esc => self.page = Page::Settings,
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
                KeyCode::Char('n') | KeyCode::Esc | KeyCode::Enter => self.page = Page::Settings,
                _ => {}
            },
            Page::Token => {
                if matches!(key.code, KeyCode::Esc | KeyCode::Enter) {
                    self.page = Page::Settings
                }
            }
            Page::Addresses => {
                if matches!(key.code, KeyCode::Esc | KeyCode::Enter) {
                    self.page = Page::Settings
                }
            }
            Page::Settings => match self.list.handle_key(key) {
                Event::Close => return Effect::Close,
                Event::Pick { id, .. } if self.loading.is_none() => match id.as_str() {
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
                    "addresses" => self.page = Page::Addresses,
                    "reload" => self.request(vec!["status".into()]),
                    _ => {}
                },
                _ => {}
            },
        }
        Effect::None
    }
    pub fn render(&self, width: usize, rows: usize, p: &Palette) -> Vec<String> {
        let wrap_width = width.saturating_sub(4).max(1);
        let (title, body, hint) = match &self.page {
            Page::Settings if self.loading.is_some() => return Self::list().render(width, rows, p),
            Page::Settings => return self.list.render(width, rows, p),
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
            Page::Addresses => (
                t("Addresses"),
                self.status
                    .as_ref()
                    .map(|s| {
                        s.addresses
                            .iter()
                            .flat_map(|address| wrap(address, wrap_width))
                            .collect()
                    })
                    .unwrap_or_default(),
                t("Esc back"),
            ),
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
            loading: None,
        };
        panel.refresh();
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
            addresses: vec!["192.168.1.42:7443".into(), "100.64.0.7:7443".into()],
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
        assert!(!drawn.contains("100.64.0.7:7443"), "{drawn}");
        assert!(drawn.contains("Addresses"), "{drawn}");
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
        panel.page = Page::Addresses;
        let drawn = drawn(&panel, 80);
        assert!(drawn.contains("192.168.1.42:7443"), "{drawn}");
        assert!(drawn.contains("100.64.0.7:7443"), "{drawn}");
    }

    /// A bracketed IPv6 endpoint is wider than a narrow panel, so the page
    /// wraps it instead of clipping the port away.
    #[test]
    fn a_narrow_panel_keeps_the_whole_endpoint_readable() {
        let endpoint = "[fd7a:115c:a1e0:ab12:4843:cd96:6260:1]:7443";
        let mut panel = RemoteAccess::fixture(Status {
            addresses: vec![endpoint.into()],
            ..status()
        });
        panel.page = Page::Addresses;
        let drawn = drawn(&panel, 40);
        let recoverable: String = drawn
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | ':' | '[' | ']'))
            .collect();
        assert!(recoverable.contains(endpoint), "{drawn}");
    }
}
