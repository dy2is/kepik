//! Local presentation choices and explicit, daemon-owned provider selection.
use crate::capability::GlyphTier;
use crate::picker::{island_frame, island_styles, IslandRung};
use crate::prefs::{Prefs, ThemeMode, Verbosity};
use crate::surface::{CellStyle, Rect, Surface};
use crate::Theme;
use crossterm::event::{Event, KeyCode, KeyEventKind, MouseButton, MouseEventKind};
use serde_json::{json, Value};

const TABS: [&str; 3] = ["Appearance", "Agent", "Accounts"];
const STEPS: [u32; 7] = [20, 50, 80, 120, 200, 300, 500];
const CONNECTIONS: [(&str, &str, &str); 7] = [
    (
        "chatgpt",
        "Sign in with ChatGPT",
        "Use an eligible ChatGPT plan. Browser consent required.",
    ),
    (
        "openrouter",
        "Sign in with OpenRouter",
        "Use OpenRouter credits. Choose expiry in your browser.",
    ),
    (
        "openai",
        "OpenAI API",
        "Uses OPENAI_API_KEY and separate API billing.",
    ),
    (
        "google",
        "Google Gemini API",
        "Uses GEMINI_API_KEY or GOOGLE_API_KEY. Text chat only.",
    ),
    (
        "anthropic",
        "Anthropic API",
        "Uses ANTHROPIC_API_KEY. Claude subscriptions do not apply.",
    ),
    (
        "compatible",
        "Compatible API",
        "Uses the configured chat endpoint and its own key.",
    ),
    (
        "usage",
        "Manage usage",
        "Open ChatGPT usage settings in your browser.",
    ),
];

#[derive(Clone, Default)]
struct Entry {
    value: String,
    model: bool,
}
impl std::fmt::Debug for Entry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[private input]")
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Settings {
    tab: usize,
    index: usize,
    pub prefs: Prefs,
    pub active: String,
    steps: u32,
    models: Vec<(String, String)>,
    provider: String,
    pub message: String,
    pub waiting: bool,
    linked: bool,
    router: bool,
    account: String,
    registration: bool,
    router_saved: bool,
    entry: Option<Entry>,
    providers: Vec<Value>,
    keys: Vec<String>,
    saved: Vec<String>,
    query: String,
}

pub(crate) enum Action {
    None,
    Close,
    Save(Prefs),
    Request(Value),
}

struct Row {
    target: String,
    label: String,
    hint: String,
    value: String,
    toggle: Option<bool>,
}
impl Row {
    fn new(label: &str, hint: &str, value: &str) -> Self {
        Self {
            target: String::new(),
            label: label.into(),
            hint: hint.into(),
            value: value.into(),
            toggle: None,
        }
    }
    fn switch(label: &str, hint: &str, on: bool) -> Self {
        Self {
            toggle: Some(on),
            ..Self::new(label, hint, if on { "On" } else { "Off" })
        }
    }
}
struct Layout {
    panel: Rect,
    list: Rect,
    stride: usize,
    first: usize,
    count: usize,
}
impl Settings {
    pub fn new(prefs: Prefs, active: String, steps: u32, accounts: bool) -> Self {
        Self {
            tab: if accounts { 2 } else { 0 },
            index: 0,
            prefs,
            active,
            steps,
            models: vec![],
            provider: String::new(),
            message: String::new(),
            waiting: false,
            linked: false,
            router: false,
            account: String::new(),
            registration: false,
            router_saved: false,
            entry: None,
            providers: vec![],
            keys: vec![],
            saved: vec![],
            query: String::new(),
        }
    }
    pub fn from_view(prefs: &Prefs, view: &crate::state::ViewState, accounts: bool) -> Self {
        let mut current = prefs.clone();
        current.thinking_shown = view.show_thinking;
        current.details_shown = view.show_activity_details;
        Self::new(
            current,
            view.connection_name.clone(),
            view.turn_steps,
            accounts,
        )
    }
    pub fn send(
        &mut self,
        client: &mut crate::daemon_client::DaemonClient,
        mut request: Value,
        cwd: &str,
    ) -> Option<Value> {
        let Ok(control) = std::env::var("KEPIK_UI_CONTROL") else {
            self.message = "Start with kepik to manage accounts and limits.".into();
            return None;
        };
        self.message = if ((request["provider"] == "chatgpt" && !self.linked)
            || (request["provider"] == "openrouter" && !self.router))
            && request["op"] == "connect"
        {
            "Finish sign-in in your browser. Waiting for consent...".into()
        } else {
            "Working...".into()
        };
        request["control"] = json!(control);
        request["cwd"] = json!(cwd);
        match client.send_request("settings", request) {
            Ok(id) => {
                self.waiting = true;
                Some(id)
            }
            Err(_) => {
                self.message = "Connection unavailable. Try again.".into();
                None
            }
        }
    }
    fn rows(&self) -> Vec<Row> {
        let mut rows = self.all_rows();
        if self.tab == 2 && !self.query.is_empty() {
            let q = self.query.to_lowercase();
            rows.retain(|r| {
                r.label.to_lowercase().contains(&q) || r.target.to_lowercase().contains(&q)
            });
            if rows.is_empty() {
                rows.push(Row::new("No matches", "Backspace to edit the search.", ""));
            }
        }
        rows
    }
    fn all_rows(&self) -> Vec<Row> {
        let p = &self.prefs;
        match self.tab {
            0 => vec![
                Row::new(
                    "Color scheme",
                    "Choose a system, dark or light palette.",
                    match p.theme_mode {
                        ThemeMode::Auto => "Auto",
                        ThemeMode::Dark => "Dark",
                        ThemeMode::Light => "Light",
                    },
                ),
                Row::switch(
                    "Reduce motion",
                    "Keep transitions still and minimize animation.",
                    p.reduced_motion,
                ),
                Row::switch(
                    "Terminal bell",
                    "Notify me when a turn ends or needs approval.",
                    p.bell,
                ),
                Row::switch(
                    "Show thinking",
                    "Expand available reasoning summaries.",
                    p.thinking_shown,
                ),
                Row::switch(
                    "Tool details",
                    "Expand successful actions in normal detail mode.",
                    p.details_shown,
                ),
                Row::new(
                    "Verbosity",
                    "Quiet hides routine output. Chatty expands it.",
                    p.verbosity.label(),
                ),
            ],
            1 => vec![
                Row::new(
                    "Steps per turn",
                    "One step can call many tools. Applies until daemon exit.",
                    &self.steps.to_string(),
                ),
                Row::new(
                    "Current route",
                    "Changing provider starts a new conversation.",
                    &self.active,
                ),
                Row::new(
                    "Tool results",
                    "Keep failures visible even when successes are folded.",
                    "Always",
                ),
            ],
            _ if !self.models.is_empty() => self
                .models
                .iter()
                .map(|(id, name)| Row {
                    target: id.clone(),
                    ..Row::new(name, id, "Start")
                })
                .collect(),
            _ => {
                let mut rows: Vec<_> = CONNECTIONS
                    .iter()
                    .map(|(id, label, hint)| {
                        if *id == "openrouter" && self.router {
                            Row::new(
                                "OpenRouter",
                                "Uses your authorized OpenRouter credits.",
                                "Models",
                            )
                        } else if *id == "chatgpt" && self.linked {
                            Row::new("ChatGPT plan", &self.account, "Models")
                        } else {
                            Row::new(
                                label,
                                hint,
                                if matches!(*id, "chatgpt" | "usage" | "openrouter") {
                                    "Open"
                                } else {
                                    "Models"
                                },
                            )
                        }
                    })
                    .collect();
                for (row, (id, _, _)) in rows.iter_mut().zip(CONNECTIONS) {
                    row.target = id.into();
                    if matches!(id, "google" | "openai" | "anthropic")
                        && !self.keys.contains(&row.target)
                    {
                        row.value = "Add key".into();
                    }
                }
                if self.linked || self.registration {
                    rows.push(Row::new(
                        "Sign out of ChatGPT",
                        "Disconnect this daemon and revoke the session.",
                        "Sign out",
                    ));
                }
                if self.linked || self.registration {
                    rows.last_mut().unwrap().target = "logout".into();
                }
                if self.router || self.router_saved {
                    rows.push(Row::new(
                        "Disconnect OpenRouter",
                        "Forget the local key. Revoke access on OpenRouter.",
                        "Forget",
                    ));
                }
                if self.router || self.router_saved {
                    rows.last_mut().unwrap().target = "forget_router".into();
                }
                for p in &self.providers {
                    let Some(id) = p["id"].as_str() else { continue };
                    let hint = if let Some(billing) = p["billing"].as_str() {
                        format!("{billing}   {}", p["env"].as_str().unwrap_or(""))
                    } else {
                        format!(
                            "{}   {}",
                            p["env"].as_str().unwrap_or(""),
                            p["origin"].as_str().unwrap_or("")
                        )
                    };
                    let mut row = Row::new(p["label"].as_str().unwrap_or(id), &hint, "Add key");
                    row.target = id.into();
                    if self.keys.contains(&row.target) {
                        row.value = "Models".into();
                    }
                    rows.push(row);
                }
                if self.saved.iter().any(|id| id == "zai") {
                    let mut retired = Row::new(
                        "Z.ai Coding Plan",
                        "Unavailable in Kepik. Remove the saved key.",
                        "Forget",
                    );
                    retired.target = "zai".into();
                    rows.push(retired);
                }
                for row in &mut rows {
                    if row.target != "zai" && self.saved.contains(&row.target) {
                        row.value = "Saved".into();
                    }
                }
                rows
            }
        }
    }
    fn layout(&self, w: usize, h: usize) -> Layout {
        let width = w.saturating_sub(if w >= 60 { 6 } else { 0 }).min(84);
        let height = h.saturating_sub(if h >= 20 { 2 } else { 0 }).min(32);
        let panel = Rect::new((w - width) / 2, (h - height) / 2, width, height);
        let stride = if width >= 56 && height >= 21 { 2 } else { 1 };
        let count = (height.saturating_sub(9) / stride).max(1);
        let list = Rect::new(
            panel.x + 2,
            panel.y + 5,
            width.saturating_sub(4),
            count * stride,
        );
        Layout {
            panel,
            list,
            stride,
            first: (self.index + 1).saturating_sub(count),
            count,
        }
    }
    fn change_tab(&mut self, tab: usize) {
        self.tab = tab;
        self.index = 0;
        self.models.clear();
        self.query.clear();
        self.entry = None;
        self.message.clear();
    }
    pub fn update(&mut self, result: &Value) -> Option<String> {
        self.waiting = false;
        self.providers = result["presets"].as_array().cloned().unwrap_or_default();
        self.registration = result["registration"].as_bool().unwrap_or(false);
        self.router_saved = result["router_saved"].as_bool().unwrap_or(false);
        self.keys = serde_json::from_value(result["keys"].clone()).unwrap_or_default();
        self.saved = serde_json::from_value(result["saved"].clone()).unwrap_or_default();
        self.router = result["router"].as_bool().unwrap_or(false);
        self.linked = result["connected"].as_bool().unwrap_or(false);
        self.account = result["account"].as_str().unwrap_or_default().into();
        if let Some(steps) = result["steps"].as_u64() {
            self.steps = steps as u32;
        }
        self.message = result["notice"].as_str().unwrap_or_default().into();
        if let Some(models) = result["models"].as_array() {
            self.query.clear();
            self.models = models
                .iter()
                .filter_map(|m| {
                    let id = m["id"].as_str()?;
                    Some((id.into(), m["label"].as_str().unwrap_or(id).to_owned()))
                })
                .collect();
            self.index = 0;
        }
        self.index = self.index.min(self.rows().len().saturating_sub(1));
        result["session_id"].as_str().map(str::to_owned)
    }
    pub fn event(&mut self, event: &Event, w: u16, h: u16) -> Action {
        let l = self.layout(w.into(), h.into());
        if self.entry.is_some() {
            return self.edit_entry(event, l.list);
        }
        let rows = self.rows();
        let n = rows.len();

        let key = match event {
            Event::Key(k) if k.kind != KeyEventKind::Release => k.code,
            Event::Mouse(m) => match m.kind {
                MouseEventKind::ScrollDown => KeyCode::Down,
                MouseEventKind::ScrollUp => KeyCode::Up,
                MouseEventKind::Down(MouseButton::Left) if w >= 20 && h >= 10 => {
                    let (x, y) = (m.column as usize, m.row as usize);
                    if y == l.panel.y + 1
                        && x >= l.panel.right().saturating_sub(6)
                        && x < l.panel.right()
                    {
                        KeyCode::Esc
                    } else if x < l.list.x || x >= l.list.right() {
                        return Action::None;
                    } else if y == l.panel.y + 3 && !self.waiting {
                        self.change_tab(((x - l.list.x) * 3 / l.list.w).min(2));
                        return Action::None;
                    } else if y >= l.list.y && y < l.list.bottom() && !self.waiting {
                        let i = l.first + (y - l.list.y) / l.stride;
                        if i >= n {
                            return Action::None;
                        }
                        self.index = i;
                        KeyCode::Enter
                    } else {
                        return Action::None;
                    }
                }
                _ => return Action::None,
            },
            _ => return Action::None,
        };
        match key {
            KeyCode::Esc | KeyCode::F(2) => {
                if !self.query.is_empty() {
                    self.query.clear();
                    self.index = 0;
                    return Action::None;
                }
                if !self.models.is_empty() && !self.waiting {
                    self.change_tab(2);
                    return Action::None;
                }
                return Action::Close;
            }
            _ if self.waiting || w < 20 || h < 10 => return Action::None,
            KeyCode::Char(c)
                if self.tab == 2 && c != ' ' && !c.is_control() && self.query.len() < 80 =>
            {
                self.query.push(c);
                self.index = 0;
                self.message.clear();
            }
            KeyCode::Backspace if self.tab == 2 => {
                self.query.pop();
                self.index = 0;
                self.message.clear();
            }
            KeyCode::F(3) | KeyCode::F(4) | KeyCode::Delete
                if self.tab == 2 && self.models.is_empty() =>
            {
                let row = &rows[self.index];
                self.provider = row.target.clone();
                if key == KeyCode::Delete && self.saved.contains(&self.provider) {
                    return Action::Request(json!({"op":"forget_key","provider":self.provider}));
                }
                if key == KeyCode::F(3)
                    && matches!(row.value.as_str(), "Models" | "Saved" | "Add key")
                    && !matches!(
                        self.provider.as_str(),
                        "compatible" | "chatgpt" | "openrouter"
                    )
                {
                    self.entry = Some(Entry::default());
                }
                if key == KeyCode::F(4)
                    && (self.providers.iter().any(|p| p["id"] == self.provider)
                        || self.provider == "compatible")
                {
                    self.entry = Some(Entry {
                        model: true,
                        ..Default::default()
                    });
                }
            }
            KeyCode::Tab => self.change_tab((self.tab + 1) % 3),
            KeyCode::BackTab => self.change_tab((self.tab + 2) % 3),
            KeyCode::Down => self.index = (self.index + 1).min(n - 1),
            KeyCode::Up => self.index = self.index.saturating_sub(1),
            KeyCode::PageDown => self.index = (self.index + l.count).min(n - 1),
            KeyCode::PageUp => self.index = self.index.saturating_sub(l.count),
            KeyCode::Home => self.index = 0,
            KeyCode::End => self.index = n - 1,
            KeyCode::Left | KeyCode::Right if self.tab == 2 => {
                self.change_tab(if key == KeyCode::Left { 1 } else { 0 })
            }
            KeyCode::Left | KeyCode::Right | KeyCode::Enter | KeyCode::Char(' ') => {
                let backward = key == KeyCode::Left;
                return self.activate(backward);
            }
            _ => {}
        }
        Action::None
    }
    pub fn show_shortcut(width: u16, pending: bool) -> bool {
        width >= 96 || (width >= 80 && !pending)
    }
    pub fn status_click(event: &Event, view: &crate::state::ViewState) -> bool {
        let (w, h, active) = (
            view.terminal_width,
            view.terminal_height,
            view.connection_name.as_str(),
        );
        let Event::Mouse(m) = event else { return false };
        if m.kind != MouseEventKind::Down(MouseButton::Left) || m.row.saturating_add(1) != h {
            return false;
        }
        if active == "Using ChatGPT plan" && w >= 46 {
            return m.column >= w - 18;
        }
        if !Self::show_shortcut(w, view.pending_new_content > 0) {
            return false;
        }
        let start =
            w - (crate::keys::key_hint(w as usize, crate::keys::enhanced()).len() as u16 + 14);
        (start..start + 11).contains(&m.column)
    }
    fn edit_entry(&mut self, event: &Event, list: Rect) -> Action {
        let entry = self.entry.as_mut().unwrap();
        let key = match event {
            Event::Key(k) if k.kind != KeyEventKind::Release => k.code,
            Event::Paste(text) => {
                let v = text.trim();
                if v.bytes().all(|c| c.is_ascii_graphic()) && entry.value.len() + v.len() <= 4096 {
                    entry.value.push_str(v);
                }
                return Action::None;
            }
            Event::Mouse(m)
                if m.kind == MouseEventKind::Down(MouseButton::Left)
                    && m.row as usize == list.y + 2
                    && (list.x..list.right()).contains(&(m.column as usize)) =>
            {
                if (m.column as usize) < list.x + list.w / 2 {
                    KeyCode::Esc
                } else {
                    KeyCode::Enter
                }
            }
            _ => return Action::None,
        };
        match key {
            KeyCode::Esc => self.entry = None,
            KeyCode::Backspace => {
                entry.value.pop();
            }
            KeyCode::Char(c) if c.is_ascii_graphic() && entry.value.len() < 4096 => {
                entry.value.push(c)
            }
            KeyCode::Enter if !entry.value.is_empty() => {
                let e = self.entry.take().unwrap();
                return Action::Request(if e.model {
                    json!({"op":"connect","provider":self.provider,"model":e.value})
                } else {
                    json!({"op":"save_key","provider":self.provider,"key":e.value})
                });
            }
            _ => {}
        }
        Action::None
    }

    fn activate(&mut self, back: bool) -> Action {
        let i = self.index;
        if self.tab == 0 {
            let mut p = self.prefs.clone();
            match i {
                0 => {
                    p.theme_mode = match (p.theme_mode, back) {
                        (ThemeMode::Auto, false) | (ThemeMode::Light, true) => ThemeMode::Dark,
                        (ThemeMode::Dark, false) | (ThemeMode::Auto, true) => ThemeMode::Light,
                        _ => ThemeMode::Auto,
                    }
                }
                1 => p.reduced_motion = !p.reduced_motion,
                2 => p.bell = !p.bell,
                3 => p.thinking_shown = !p.thinking_shown,
                4 => p.details_shown = !p.details_shown,
                _ => {
                    p.verbosity = match (p.verbosity, back) {
                        (Verbosity::Normal, false) | (Verbosity::Quiet, true) => Verbosity::Chatty,
                        (Verbosity::Chatty, false) | (Verbosity::Normal, true) => Verbosity::Quiet,
                        _ => Verbosity::Normal,
                    }
                }
            }
            return Action::Save(p);
        }
        if self.tab == 1 {
            if i == 1 {
                self.change_tab(2);
                return Action::None;
            }
            if i != 0 {
                return Action::None;
            }
            let steps = if back {
                STEPS
                    .iter()
                    .rev()
                    .find(|&&n| n < self.steps)
                    .unwrap_or(&500)
            } else {
                STEPS.iter().find(|&&n| n > self.steps).unwrap_or(&20)
            };
            return Action::Request(json!({"op":"steps","steps":steps}));
        }
        let rows = self.rows();
        let row = &rows[i];
        if row.target.is_empty() {
            return Action::None;
        }
        if !self.models.is_empty() {
            return Action::Request(
                json!({"op":"start","provider":self.provider,"model":row.target}),
            );
        }
        self.provider = row.target.clone();
        if self.provider == "zai" {
            return Action::Request(json!({"op":"forget_key","provider":"zai"}));
        }
        if row.value == "Add key" {
            self.entry = Some(Entry::default());
            return Action::None;
        }
        Action::Request(json!({"op":"connect","provider":self.provider}))
    }
}

pub(crate) fn paint(s: &mut Surface<'_>, state: &Settings, t: &Theme) {
    let l = state.layout(s.width(), s.height());
    let p = l.panel;
    let c = island_styles(t, IslandRung::Panel);
    s.fill(p, c.base);
    if p.w < 20 || p.h < 10 {
        s.text(p.x, p.y, p.w, "Esc  Settings", c.base);
        return;
    }
    island_frame(s, p, c.border, true);
    let rich = s.glyph() != GlyphTier::Ascii;
    let primary = CellStyle {
        fg: t.on_primary,
        bg: t.primary,
        bold: true,
        ..c.base
    };
    let label = CellStyle {
        fg: t.bright,
        bold: true,
        ..c.base
    };
    let well = CellStyle {
        bg: t.surface_container,
        ..c.base
    };
    let x = l.list.x;
    let width = l.list.w;
    let y = p.y;
    let title = if !state.models.is_empty() {
        "Choose a model"
    } else {
        "Settings"
    };
    s.text(x, y + 1, width - 4, title, label);
    s.text(
        p.right() - 6,
        y + 1,
        4,
        if rich { " × " } else { " x " },
        c.selected,
    );
    if width > 40 {
        s.text(x + 18, y + 1, width - 24, &state.active, c.muted);
    }
    for (i, name) in TABS.iter().enumerate() {
        let start = x + (width * i).div_ceil(3);
        let span = (width * (i + 1)).div_ceil(3) - (start - x);
        let style = if state.tab == i { primary } else { well };
        let text = if width < 33 {
            ["View", "Agent", "Login"][i]
        } else {
            name
        };
        s.fill(Rect::new(start, y + 3, span, 1), style);
        s.text(
            start + (span.saturating_sub(text.len())) / 2,
            y + 3,
            span,
            text,
            style,
        );
    }
    if let Some(entry) = &state.entry {
        let plan = state
            .providers
            .iter()
            .find(|p| p["id"] == state.provider && p["plan"] == true);
        let title = if entry.model {
            "Model ID"
        } else if plan.is_some() {
            "Subscription key"
        } else {
            "API key"
        };
        let row = l.list.y;
        s.text(
            x,
            row,
            width,
            &format!("{title}  /  {}", state.provider),
            label,
        );
        s.fill(Rect::new(x, row + 1, width, 1), well);
        let masked = if entry.model {
            entry.value.clone()
        } else {
            "*".repeat(entry.value.len().min(width - 2))
        };
        s.text(x + 1, row + 1, width - 2, &masked, well);
        s.text(x, row + 2, width / 2, " Cancel ", c.selected);
        s.text(
            x + width / 2,
            row + 2,
            width / 2,
            if entry.model { " Select " } else { " Save " },
            primary,
        );
        if p.h >= 14 {
            let hint = plan.map(|p| {
                format!(
                    "{}   {}",
                    p["key_hint"].as_str().unwrap_or(""),
                    p["billing"].as_str().unwrap_or("")
                )
            });
            s.text(
                x,
                row + 4,
                width,
                if entry.model {
                    "Enter a model ID from your provider."
                } else {
                    hint.as_deref()
                        .unwrap_or("Stored with Windows user protection when available.")
                },
                c.muted,
            );
            s.text(
                x,
                row + 5,
                width,
                "Paste or type    Enter  Confirm    Esc  Cancel",
                c.muted,
            );
        }
        return;
    }
    if state.tab == 2 {
        let search = if state.query.is_empty() {
            "Type to filter".into()
        } else {
            format!("Search  {}", state.query)
        };
        s.text(x, y + 4, width, &search, c.muted);
    }
    let rows = state.rows();
    for (index, row) in rows.iter().enumerate().skip(l.first).take(l.count) {
        let ry = l.list.y + (index - l.first) * l.stride;
        let selected = state.index == index;
        let style = if selected { c.selected } else { c.base };
        s.fill(Rect::new(x, ry, width, l.stride), style);
        if selected {
            s.text(x, ry, 1, if rich { "▌" } else { ">" }, style);
        }
        let value = match row.toggle {
            Some(on) if rich => if on { " On  ━● " } else { " Off ○─ " }.to_owned(),
            Some(on) => if on { " On [x] " } else { " Off[ ] " }.to_owned(),
            None => format!(" {} ", row.value),
        };
        let vw = value.chars().count().min(width / 2);
        s.text(x + 2, ry, width.saturating_sub(vw + 3), &row.label, style);
        let chip = match row.toggle {
            Some(true) => primary,
            Some(false) => CellStyle {
                fg: t.on_surface_variant,
                ..well
            },
            _ => CellStyle {
                bg: t.primary_container,
                fg: t.on_primary_container,
                bold: true,
                ..well
            },
        };
        s.text(x + width - vw, ry, vw, &value, chip);
        if l.stride == 2 {
            s.text(
                x + 2,
                ry + 1,
                width - 3,
                &row.hint,
                if selected {
                    CellStyle {
                        bold: false,
                        ..style
                    }
                } else {
                    c.muted
                },
            );
        }
    }
    let foot = p.bottom() - 4;
    let hint = if !state.message.is_empty() {
        state.message.as_str()
    } else if l.stride == 1 {
        &rows[state.index].hint
    } else if !state.models.is_empty() {
        "Start a fresh session with this model. Esc returns to accounts."
    } else if state.tab == 2 {
        "Choose a provider. Model selection starts a fresh session."
    } else {
        "Changes apply immediately."
    };
    s.text(
        x,
        foot,
        width,
        hint,
        if state.message.is_empty() {
            c.muted
        } else {
            label
        },
    );
    let guide = if state.tab == 2 && state.models.is_empty() && width >= 62 {
        "Tab  Next   F3  Key   F4  Model   Del  Forget   Esc  Back"
    } else if width >= 50 {
        "Tab  Sections     Enter  Select     Esc  Back"
    } else {
        "Tab  Enter  Esc"
    };
    s.text(x, foot + 2, width, guide, c.muted);
    let count = format!("{}/{}", state.index + 1, rows.len());
    if width > guide.len() + count.len() {
        s.text(
            x + width - count.len(),
            foot + 2,
            count.len(),
            &count,
            label,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::surface::CellState;
    use crossterm::event::{KeyModifiers, MouseEvent};
    fn screen(state: &Settings, w: usize, h: usize, glyph: GlyphTier) -> String {
        let mut cells = vec![vec![CellState::default(); w]; h];
        let mut surface = Surface::new(&mut cells, w, glyph);
        paint(
            &mut surface,
            state,
            &Theme::select_mode(crate::theme::ThemeMode::Dark).unwrap(),
        );
        crate::help_surface::surface_text(&cells, Rect::new(0, 0, w, h)).join("\n")
    }
    fn key(s: &mut Settings, code: KeyCode) -> Action {
        s.event(&Event::Key(code.into()), 80, 24)
    }
    fn click(s: &mut Settings, column: u16, row: u16) -> Action {
        s.event(
            &Event::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                row,
                column,
                modifiers: KeyModifiers::NONE,
            }),
            80,
            24,
        )
    }
    #[test]
    fn settings_click_toggles_and_navigates() {
        let mut s = Settings::new(Prefs::default(), "Default".into(), 120, false);
        let before = s.prefs.bell;
        let Action::Save(p) = click(&mut s, 70, 10) else {
            panic!("click should toggle bell")
        };
        assert_ne!(before, p.bell);
        s.prefs = p;
        assert!(screen(&s, 80, 24, GlyphTier::UnicodeSafe).contains("Off ○"));
        assert!(screen(&s, 80, 24, GlyphTier::Ascii).is_ascii());
        click(&mut s, 40, 4);
        let Action::Request(v) = key(&mut s, KeyCode::Right) else {
            panic!("expected steps")
        };
        assert_eq!(v["steps"], 200);
        click(&mut s, 70, 4);
        assert!(screen(&s, 80, 24, GlyphTier::UnicodeSafe).contains("Sign in with ChatGPT"));
        for (w, h) in [(12, 5), (21, 10), (32, 12), (140, 50)] {
            screen(&s, w, h, GlyphTier::Ascii);
        }
    }
    #[test]
    fn subscription_entry_labels_keys_and_retired_access_only_offers_removal() {
        let mut s = Settings::new(Prefs::default(), "Default".into(), 120, true);
        s.update(&json!({"saved":["zai"], "presets":[{"id":"minimax-plan","label":"MiniMax M Plan","plan":true,"key_hint":"sk-cp-","billing":"Plan credits."}]}));
        for c in "minimax".chars() {
            key(&mut s, KeyCode::Char(c));
        }
        key(&mut s, KeyCode::Enter);
        let drawn = screen(&s, 80, 24, GlyphTier::UnicodeSafe);
        assert!(drawn.contains("Subscription key") && drawn.contains("sk-cp-"));
        key(&mut s, KeyCode::Esc);
        key(&mut s, KeyCode::Esc);
        for c in "zai".chars() {
            key(&mut s, KeyCode::Char(c));
        }
        let Action::Request(v) = key(&mut s, KeyCode::Enter) else {
            panic!("expected removal")
        };
        assert_eq!(v, json!({"op":"forget_key","provider":"zai"}));
    }

    #[test]
    fn settings_masks_private_input_and_filters_models() {
        let mut s = Settings::new(Prefs::default(), "Default".into(), 120, true);
        s.update(&json!({"presets":[{"id":"test","label":"Example"}]}));
        for c in "example".chars() {
            key(&mut s, KeyCode::Char(c));
        }
        key(&mut s, KeyCode::Enter);
        s.event(&Event::Paste("synthetic-value".into()), 80, 24);
        assert!(!format!("{s:?}").contains("synthetic-value"));
        let drawn = screen(&s, 80, 24, GlyphTier::UnicodeSafe);
        assert!(drawn.contains("****") && !drawn.contains("synthetic-value"));
        let Action::Request(v) = key(&mut s, KeyCode::Enter) else {
            panic!("expected key")
        };
        assert_eq!(v["provider"], "test");
        assert_eq!(v["op"], "save_key");
        s.update(&json!({"models":[{"id":"alpha"},{"id":"beta"}]}));
        key(&mut s, KeyCode::Char('b'));
        let Action::Request(v) = key(&mut s, KeyCode::Enter) else {
            panic!("expected model")
        };
        assert_eq!(v["model"], "beta");
        key(&mut s, KeyCode::Char('z'));
        assert!(matches!(key(&mut s, KeyCode::Enter), Action::None));
    }
}
