use super::{
    i18n::{t, tf},
    line_input::LineInput,
    list_panel::{Event, Item, ListPanel},
    prompts::Effect,
    render::panel::bordered,
    terminal::{KeyCode, KeyEvent, Modifiers},
    theme::Palette,
};
use crate::devices::{
    Device, Devices, Directories, Overview, OverviewSession, Picker, Prepared, Target, display_ip,
    link_label,
};
use std::{future::Future, sync::Arc};
use tokio::sync::oneshot;

enum Page {
    Computers(Vec<Device>),
    Forget { identity: String, name: String },
    Addresses,
    Add,
    Sessions(Vec<OverviewSession>),
    Directories,
}
enum Field {
    Address(String),
    Code(String),
    Path,
}
enum Reply {
    Known(Picker),
    Found(Picker),
    Forgotten,
    Overview(Arc<Target>, Overview),
    Dirs(Directories),
    Opened(Box<Prepared>),
}
struct Pending {
    answer: oneshot::Receiver<crate::Result<Reply>>,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Pending {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub(super) struct DevicePanel {
    devices: Devices,
    current: Arc<Target>,
    target: Option<Arc<Target>>,
    list: ListPanel,
    page: Page,
    field: Option<(Field, LineInput)>,
    methods: Vec<String>,
    disconnected: bool,
    remember: bool,
    resume_current: bool,
    pending: Option<Pending>,
    pairing: Option<String>,
    selected_identity: Option<String>,
    directory: Option<Directories>,
    prepared: Option<Prepared>,
    local_return: Option<(String, Option<String>)>,
    reconnect: Option<(String, Option<String>)>,
    error: String,
}

impl DevicePanel {
    pub fn new(
        devices: Devices,
        current: Arc<Target>,
        local_return: Option<(String, Option<String>)>,
        reconnect: Option<(String, Option<String>)>,
        disconnected: bool,
    ) -> Self {
        let mut p = Self {
            devices,
            current,
            target: None,
            list: ListPanel::new(
                "Computers",
                t("Enter select · Esc back"),
                "Finding computers…",
                "No computers",
                "No matches",
                false,
            )
            .with_inline_rows()
            .without_filter(),
            page: Page::Computers(Vec::new()),
            field: None,
            methods: Vec::new(),
            disconnected,
            remember: true,
            resume_current: false,
            pending: None,
            pairing: None,
            selected_identity: None,
            directory: None,
            prepared: None,
            local_return,
            reconnect,
            error: String::new(),
        };
        p.computers();
        p
    }
    fn request(&mut self, future: impl Future<Output = crate::Result<Reply>> + Send + 'static) {
        self.error.clear();
        let (tx, answer) = oneshot::channel();
        let task = self.devices.runtime.spawn(async move {
            let _ = tx.send(future.await);
        });
        self.pending = Some(Pending { answer, task });
    }
    fn computers(&mut self) {
        self.pending = None;
        self.resume_current = false;
        self.selected_identity = None;
        self.target = None;
        self.pairing = None;
        self.field = None;
        self.list.set_title(t("Computers"));
        self.list.set_notes(Vec::new());
        self.list.set_hint(t("Enter select · Esc back").into());
        self.found(Picker {
            devices: vec![],
            methods: self.methods.clone(),
        });
        let devices = self.devices.clone();
        self.request(async move { Ok(Reply::Known(devices.list(false).await?)) });
    }
    fn found(&mut self, picker: Picker) {
        let found = picker.devices;
        self.methods = picker.methods;
        let mut items = Vec::new();
        if self.disconnected && self.current.address.is_some() {
            items.push(Item::new(
                "reconnect",
                tf("Reconnect {name}", &[("name", &self.current.name)]),
                t("Resume this view"),
            ));
        }
        items.push(Item::new(
            "local",
            t("This computer"),
            if self.current.id == "local" {
                t("Current")
            } else {
                ""
            },
        ));
        for device in &found {
            if let Some(first) = device.routes.first() {
                let addr = first.address();
                let mut detail = Vec::new();
                for route in &device.routes {
                    let label = link_label(&route.kind);
                    if !detail.contains(&label) {
                        detail.push(label);
                    }
                }
                let kinds = detail.join(" / ");
                let mut detail = vec![kinds.as_str()];
                if let Some(ip) = device.routes.iter().find_map(|r| display_ip(&r.endpoint)) {
                    detail.push(ip);
                }
                if device.local_pairing {
                    detail.push(t("Remembered"));
                } else if !device.verified {
                    detail.push(t("Pairing required"));
                }
                items.push(Item::new(
                    format!("device:{}", device.identity.as_ref().unwrap_or(&addr)),
                    crate::sanitize::safe_line(&device.label),
                    crate::sanitize::safe_line(&detail.join("  ")),
                ));
            }
        }
        if !self.methods.is_empty() {
            items.push(Item::new(
                "address",
                t("Add by address…"),
                self.methods
                    .iter()
                    .map(|kind| link_label(kind))
                    .collect::<Vec<_>>()
                    .join(" / "),
            ));
        }
        let selected = self.list.selected_id();
        self.list.set_items(Ok(items), selected.as_deref());
        self.page = Page::Computers(found);
    }
    pub fn disconnected(&mut self) {
        self.disconnected = true;
        if let Page::Computers(devices) = &mut self.page {
            let devices = std::mem::take(devices);
            self.found(Picker {
                devices,
                methods: self.methods.clone(),
            });
        } else if self
            .target
            .as_ref()
            .is_some_and(|t| t.id == self.current.id)
            && matches!(self.page, Page::Sessions(_) | Page::Directories)
        {
            self.computers();
        }
    }
    fn selected_pairing(&self) -> Option<(&str, &str)> {
        let Page::Computers(devices) = &self.page else {
            return None;
        };
        let selected = self.list.selected_id()?;
        let pin = selected.strip_prefix("device:")?;
        devices.iter().filter(|d| d.local_pairing).find_map(|d| {
            let identity = d.identity.as_deref()?;
            (identity == pin).then_some((identity, d.label.as_str()))
        })
    }

    fn select_device(&mut self, key: &str) {
        let Page::Computers(devices) = &self.page else {
            return;
        };
        let Some((device, address)) = devices.iter().find_map(|device| {
            let first = device.routes.first()?;
            let address = first.address();
            (device.identity.as_ref().unwrap_or(&address) == key).then_some((device, address))
        }) else {
            return;
        };
        self.selected_identity = device.identity.clone();
        if device.routes.len() == 1 {
            self.connect(Some(address), String::new());
            return;
        }
        self.pending = None;
        self.list.set_title(format!(
            "{} · {}",
            crate::sanitize::safe_line(&device.label),
            t("Addresses")
        ));
        let items = device
            .routes
            .iter()
            .map(|r| {
                let addr = r.address();
                Item::new(
                    format!("remote:{addr}"),
                    link_label(&r.kind),
                    display_ip(&r.endpoint).unwrap_or(""),
                )
            })
            .collect();
        self.list
            .set_items(Ok(items), Some(&format!("remote:{address}")));
        self.page = Page::Addresses;
    }
    fn connect(&mut self, address: Option<String>, code: String) {
        let runtime = self.devices.clone();
        let remember = self.remember;
        let identity = self.selected_identity.clone();
        self.pairing = address.clone();
        self.list.set_hint(t("Connecting…").into());
        let local_return = self.local_return.clone();
        let resume = self.resume_current;
        let disconnected = self.disconnected;
        let view = self.reconnect.clone();
        let current = self.current.clone();
        self.request(async move {
            let target = if !resume
                && !disconnected
                && identity.as_ref() == Some(&current.id)
                && address == current.address
            {
                current.clone()
            } else {
                runtime
                    .connect(address.clone(), code, remember, identity)
                    .await?
            };
            if target.id == current.id
                && (resume || disconnected || target.address != current.address)
                && let Some((cwd, id)) = view
            {
                return Ok(Reply::Opened(Box::new(target.open(cwd, id).await?)));
            }
            if address.is_none()
                && let Some((cwd, id)) = local_return
            {
                return Ok(Reply::Opened(Box::new(target.open(cwd, id).await?)));
            }
            let rows = target.overview().await?;
            Ok(Reply::Overview(target, rows))
        });
    }
    pub fn refuse(&mut self, message: String) {
        self.pending = None;
        self.error = message.clone();
        self.list.set_hint(message);
    }
    pub fn current_sessions(&mut self) {
        let target = self.current.clone();
        self.pairing = None;
        self.list.set_hint(t("Connecting…").into());
        self.request(async move {
            let rows = target.overview().await?;
            Ok(Reply::Overview(target, rows))
        });
    }
    fn directories(&mut self, path: Option<String>) {
        let Some(target) = self.target.clone() else {
            return;
        };
        self.list.set_hint(t("Connecting…").into());
        self.request(async move { Ok(Reply::Dirs(target.directories(path).await?)) });
    }
    fn open(&mut self, cwd: String, session: Option<String>) {
        let Some(target) = self.target.clone() else {
            return;
        };
        self.list.set_hint(t("Connecting…").into());
        self.request(async move {
            let cwd = if session.is_none() {
                target
                    .directories(Some(cwd))
                    .await?
                    .path
                    .ok_or(t("Choose a directory"))?
            } else {
                cwd
            };
            Ok(Reply::Opened(Box::new(target.open(cwd, session).await?)))
        });
    }
    pub fn focus(&mut self, view: Prepared, line: String) {
        self.request(async move { Ok(Reply::Opened(Box::new(view.focus(line).await?))) });
    }

    pub fn poll(&mut self) -> bool {
        let Some(pending) = &mut self.pending else {
            return false;
        };
        let reply = match pending.answer.try_recv() {
            Ok(r) => r,
            Err(oneshot::error::TryRecvError::Empty) => return false,
            Err(_) => Err("Connection request ended".into()),
        };
        self.pending = None;
        self.list.set_hint(t("Enter select · Esc back").into());
        match reply {
            Ok(Reply::Known(rows)) => {
                self.found(rows);
                let devices = self.devices.clone();
                self.request(async move { Ok(Reply::Found(devices.list(true).await?)) });
            }
            Ok(Reply::Found(rows)) => self.found(rows),
            Ok(Reply::Forgotten) => self.computers(),
            Ok(Reply::Overview(target, overview)) => {
                self.pairing = None;
                self.list.set_title(format!(
                    "{} · {}",
                    if target.address.is_some() {
                        &target.name
                    } else {
                        t("This computer")
                    },
                    t("Sessions")
                ));
                let Overview {
                    sessions,
                    recent_error,
                } = overview;
                let now = crate::ui::sessions_panel::now_ms();
                let mut items = Vec::with_capacity(sessions.len() + 1);
                for session in &sessions {
                    let label = crate::ui::sessions_panel::session_label(
                        session.title.as_deref(),
                        session.preview.as_deref(),
                        &session.session_id,
                    );
                    let detail = match session.updated_at {
                        Some(updated_at) => format!(
                            "{}  {}",
                            crate::sanitize::safe_line(&session.cwd),
                            crate::ui::sessions_panel::relative_time(updated_at, now)
                        ),
                        None => crate::sanitize::safe_line(&session.cwd),
                    };
                    let mut item = Item::new(
                        format!("session:{}", session.session_id),
                        crate::sanitize::safe_line(&label),
                        detail,
                    );
                    item.active = session.active;
                    items.push(item);
                }
                items.push(Item::new("new", t("New session…"), t("Choose a directory")));
                let mut notes = Vec::new();
                if let Some(error) = &recent_error {
                    notes.push(tf(
                        "Recent sessions unavailable: {error}",
                        &[("error", &crate::sanitize::safe_line(error))],
                    ));
                } else if sessions.is_empty() {
                    notes.push(t("No saved sessions yet.").to_owned());
                }
                self.list.set_notes(notes);
                let first = items.first().map(|item| item.id.clone());
                self.list.set_items(Ok(items), first.as_deref());
                self.page = Page::Sessions(sessions);
                self.target = Some(target);
            }
            Ok(Reply::Dirs(dir)) => {
                self.list.set_notes(Vec::new());
                self.list.set_title(crate::sanitize::safe_line(
                    dir.path.as_deref().unwrap_or(t("Drives")),
                ));
                let mut items = Vec::new();
                if let Some(p) = &dir.parent {
                    items.push(Item::new(format!("dir:{p}"), "../", t("Parent")));
                }
                for child in &dir.directories {
                    items.push(Item::new(
                        format!("dir:{}", child.path),
                        crate::sanitize::safe_line(&child.name),
                        "",
                    ));
                }
                if dir.path.is_some() {
                    items.push(Item::new("use", t("Start a session here"), ""))
                }
                items.push(Item::new("path", t("Enter a path…"), ""));
                self.list.set_items(Ok(items), None);
                self.page = Page::Directories;
                self.directory = Some(dir);
            }
            Ok(Reply::Opened(view)) => self.prepared = Some(*view),
            Err(err) => {
                let msg = crate::sanitize::safe_line(t(&err.to_string()));
                if let Some(address) = self.pairing.take()
                    && err.is::<crate::devices::Pairing>()
                {
                    self.field = Some((Field::Code(address), LineInput::new("")));
                }
                self.error = msg;
                self.list.set_hint(self.error.clone());
            }
        }
        true
    }
    pub fn take_open(&mut self) -> Option<Prepared> {
        self.prepared.take()
    }
    pub fn key(&mut self, key: KeyEvent) -> Effect {
        if let Some((field, input)) = &mut self.field {
            match key.code {
                KeyCode::Esc => {
                    self.field = None;
                    self.error.clear();
                    self.pairing = None;
                    if matches!(self.page, Page::Computers(_)) {
                        self.computers();
                    }
                }
                KeyCode::Tab if matches!(field, Field::Code(_)) => self.remember = !self.remember,
                KeyCode::Enter => {
                    let (field, input) = self.field.take().unwrap();
                    let text = input.text().trim().to_owned();
                    if !text.is_empty() {
                        match field {
                            Field::Address(kind) => {
                                self.connect(Some(format!("{kind}://{text}")), String::new())
                            }
                            Field::Code(a) => self.connect(Some(a), text),
                            Field::Path => self.directories(Some(text)),
                        }
                    }
                }
                _ => {
                    input.handle_key(key);
                }
            }
            return Effect::None;
        }
        if let Page::Forget { identity, .. } = &self.page {
            if self.pending.is_some() {
                return Effect::None;
            }
            match key.code {
                KeyCode::Char('y') => {
                    let identity = identity.clone();
                    let devices = self.devices.clone();
                    self.request(async move {
                        devices.forget(&identity).await?;
                        Ok(Reply::Forgotten)
                    });
                }
                KeyCode::Char('n') | KeyCode::Enter | KeyCode::Esc => self.computers(),
                _ => {}
            }
            return Effect::None;
        }
        if key.code == KeyCode::Char('x')
            && key.mods.contains(Modifiers::CTRL)
            && let Some((pin, name)) = self.selected_pairing()
        {
            self.page = Page::Forget {
                identity: pin.to_owned(),
                name: crate::sanitize::safe_line(name),
            };
            self.pending = None;
            self.error.clear();
            return Effect::None;
        }
        if key.code == KeyCode::Esc {
            self.pending = None;
            match self.page {
                Page::Computers(_) => return Effect::Close,
                Page::Forget { .. } | Page::Add | Page::Addresses | Page::Sessions(_) => {
                    self.computers()
                }
                Page::Directories => {
                    let target = self.target.as_ref().unwrap().clone();
                    self.request(async move {
                        let rows = target.overview().await?;
                        Ok(Reply::Overview(target, rows))
                    });
                }
            }
            return Effect::None;
        }
        if let Event::Pick { id, .. } = self.list.handle_key(key) {
            self.resume_current = id == "reconnect";
            match id.as_str() {
                "local" => self.connect(None, String::new()),
                "reconnect" => {
                    self.selected_identity = Some(self.current.id.clone());
                    self.connect(self.current.address.clone(), String::new());
                }
                "address" => {
                    self.selected_identity = None;
                    self.pending = None;
                    let kinds = self
                        .methods
                        .iter()
                        .map(|kind| Item::new(format!("method:{kind}"), link_label(kind), ""))
                        .collect();
                    self.list.set_title(t("Connection method"));
                    let first = self.methods.first().map(|kind| format!("method:{kind}"));
                    self.list.set_items(Ok(kinds), first.as_deref());
                    self.page = Page::Add;
                }
                _ if id.starts_with("method:") => {
                    self.field = Some((
                        Field::Address(id["method:".len()..].into()),
                        LineInput::new(""),
                    ));
                }
                "new" => self.directories(None),
                "path" => self.field = Some((Field::Path, LineInput::new(""))),
                "use" => {
                    if let Some(path) = self.directory.as_ref().and_then(|d| d.path.clone()) {
                        self.open(path, None);
                    }
                }
                _ => {
                    if let Some(a) = id.strip_prefix("device:") {
                        self.select_device(a);
                    } else if let Some(a) = id.strip_prefix("remote:") {
                        self.connect(Some(a.into()), String::new());
                    } else if let Some(id) = id.strip_prefix("session:")
                        && let Page::Sessions(sessions) = &self.page
                        && let Some(session) = sessions.iter().find(|s| s.session_id == id)
                    {
                        self.open(session.cwd.clone(), Some(id.into()));
                    } else if let Some(p) = id.strip_prefix("dir:") {
                        self.directories((!p.is_empty()).then(|| p.to_owned()));
                    }
                }
            }
        }
        Effect::None
    }
    pub fn paste(&mut self, text: &str) {
        if let Some((_, input)) = &mut self.field {
            input.paste(text)
        } else {
            self.list.paste(text)
        }
    }
    pub fn render(&self, width: usize, rows: usize, p: &Palette) -> Vec<String> {
        let Some((field, input)) = &self.field else {
            if let Page::Forget { name, .. } = &self.page {
                return bordered(
                    &[
                        tf("Forget the saved pairing for {name}?", &[("name", name)]),
                        self.error.clone(),
                    ],
                    width,
                    None,
                    &p.border,
                    Some(t("Computers")),
                    Some(t("y confirm · Enter/Esc cancel")),
                );
            }
            if self.selected_pairing().is_some() {
                return self.list.render_with_footer(
                    width,
                    rows,
                    p,
                    &[t("Ctrl+X forget pairing").into()],
                );
            }
            if matches!(self.page, Page::Addresses)
                && let Some(item) = self.list.selected_item()
            {
                let safe = &item.detail;
                let inner = width.saturating_sub(4).max(1);
                if crate::ui::render::panel::visible_width(safe) + 4 > inner {
                    return self.list.render_with_footer(
                        width,
                        rows,
                        p,
                        &crate::ui::text::wrap_cells(safe, inner),
                    );
                }
            }
            return self.list.render(width, rows, p);
        };
        let (title, shown) = match field {
            Field::Address(kind) if kind == "tailscale" => {
                ("Tailscale · MagicDNS / IPv4", input.text().into())
            }
            Field::Address(_) => (t("Computer address"), input.text().into()),
            Field::Path => (t("Directory path"), input.text().into()),
            Field::Code(_) => (t("Pairing code"), "*".repeat(input.text().chars().count())),
        };
        let mut lines = vec![crate::sanitize::safe_line(&shown)];
        if matches!(field, Field::Code(_)) {
            lines.push(format!(
                "[{}] {}   {}",
                if self.remember { "x" } else { " " },
                t("Remember on this computer"),
                t("Tab toggle")
            ));
        }
        if !self.error.is_empty() {
            lines.push(self.error.clone());
        }
        bordered(
            &lines,
            width,
            None,
            &p.border,
            Some(title),
            Some(t("Enter confirm · Esc back")),
        )
    }
}
