//! Session switcher: one M3E island used at startup and by `/sessions`.
//!
//! The daemon owns sessions. This module holds a bounded copy of the
//! `sessions` listing plus local filter/cursor state, paints it through the
//! shared `Surface` primitives, and turns keys into a [`SwitcherKey`].
//! Switching is always explicit: `detach` from the current session, then
//! `attach` the target (or `new` followed by `attach`). Nothing is attached
//! without a key press, including on small terminals.

use crate::capability::{CapabilityProfile, GlyphTier};
use crate::daemon_client::DaemonClient;
use crate::history::load_python_history;
use crate::picker::island_frame;
use crate::reducer::ProjectionReducer;
use crate::sessions::{
    initial_session_selection, ordered_session_ids, ordered_session_metadata,
    picker_position_for_selection, picker_selection_after_navigation, picker_window,
    sanitize_session_label_fragment, session_display_label, session_filter_indices,
    PickerNavigation, MAX_SESSION_FILTER_CHARS,
};
use crate::state::ViewState;
use crate::surface::{centered_island, structural_glyph, CellStyle, Rect, Surface};
use crate::theme::Theme;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use serde_json::{json, Value};
use std::io;
use std::time::Duration;

const SWITCHER_MAX_WIDTH: usize = 84;
const SWITCHER_COMPACT_COLS: usize = 60;
/// Below this list width the model/age column is dropped before the title.
const DETAIL_MIN_WIDTH: usize = 52;
const MAX_MODEL_CHARS: usize = 24;
/// Upper bound on entries copied from one listing.
const MAX_SESSIONS: usize = 500;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SessionEntry {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) model: Option<String>,
    pub(crate) running: bool,
    pub(crate) read_only: bool,
    /// Seconds since the epoch of the last event, when the daemon reports it.
    pub(crate) last_ts: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum SwitcherState {
    Loading,
    Ready,
    Failed(String),
    /// A switch or creation is in flight; keys are ignored until it ends.
    Busy(&'static str),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SessionSwitcher {
    entries: Vec<SessionEntry>,
    query: String,
    visible: Vec<usize>,
    position: usize,
    pub(crate) filtering: bool,
    selected_id: Option<String>,
    /// The attached session, if any. Startup has none.
    pub(crate) current: Option<String>,
    pub(crate) state: SwitcherState,
    /// Startup has nothing to return to: Esc quits instead of closing.
    pub(crate) startup: bool,
}

fn parse_entries(listing: &Value) -> Result<Vec<SessionEntry>, &'static str> {
    let ids = ordered_session_ids(listing)?;
    let metadata = ordered_session_metadata(listing)?;
    // Selection is by id, so a repeated id can never name two rows. The
    // daemon's first occurrence has the higher rank and wins.
    let mut seen = std::collections::HashSet::new();
    Ok(ids
        .into_iter()
        .zip(metadata)
        .filter(|(id, _)| seen.insert(id.clone()))
        .take(MAX_SESSIONS)
        .map(|(id, metadata)| {
            let field = |name: &str| metadata.and_then(|value| value.get(name));
            let flag = |name: &str| field(name).and_then(Value::as_bool).unwrap_or(false);
            let model = field("model")
                .and_then(Value::as_str)
                .map(sanitize_session_label_fragment)
                .filter(|model| !model.is_empty())
                .map(|model| {
                    if model.chars().count() > MAX_MODEL_CHARS {
                        model
                            .chars()
                            .take(MAX_MODEL_CHARS - 1)
                            .chain(std::iter::once('…'))
                            .collect()
                    } else {
                        model
                    }
                });
            SessionEntry {
                label: session_display_label(&id, metadata),
                model,
                running: flag("running") || flag("active"),
                read_only: flag("view_only")
                    || field("owner").is_some_and(|owner| !owner.is_null()),
                last_ts: field("last_ts").and_then(Value::as_f64),
                id,
            }
        })
        .collect())
}

impl SessionSwitcher {
    /// A switcher waiting for the daemon's listing.
    pub(crate) fn loading(current: Option<&str>) -> Self {
        Self {
            entries: Vec::new(),
            query: String::new(),
            visible: Vec::new(),
            position: 0,
            filtering: false,
            selected_id: current.map(str::to_owned),
            current: current.map(str::to_owned),
            state: SwitcherState::Loading,
            startup: false,
        }
    }

    pub(crate) fn for_startup(listing: &Value) -> Result<Self, &'static str> {
        let mut switcher = Self::loading(None);
        switcher.startup = true;
        switcher.set_listing(listing)?;
        Ok(switcher)
    }

    /// Replace the listing. The previous selection survives when it is still
    /// listed; otherwise the attached session, then the daemon's first entry.
    pub(crate) fn set_listing(&mut self, listing: &Value) -> Result<(), &'static str> {
        self.entries = parse_entries(listing)?;
        let ids: Vec<String> = self.entries.iter().map(|entry| entry.id.clone()).collect();
        let keep = self
            .selected_id
            .as_ref()
            .filter(|selected| ids.contains(selected))
            .cloned();
        self.selected_id = keep.or_else(|| initial_session_selection(&ids, None));
        self.refilter(&ids);
        self.state = SwitcherState::Ready;
        Ok(())
    }

    pub(crate) fn fail(&mut self, reason: impl Into<String>) {
        self.state = SwitcherState::Failed(reason.into());
    }

    pub(crate) fn entries(&self) -> &[SessionEntry] {
        &self.entries
    }

    fn ids(&self) -> Vec<String> {
        self.entries.iter().map(|entry| entry.id.clone()).collect()
    }

    fn labels(&self) -> Vec<String> {
        self.entries
            .iter()
            .map(|entry| match &entry.model {
                Some(model) => format!("{} {model}", entry.label),
                None => entry.label.clone(),
            })
            .collect()
    }

    /// Only a new listing or an edit changes these indices. Keep the
    /// original selection when a filter temporarily hides it. Painting and
    /// hover hit-testing use the same clamped position without cloning the
    /// listing or repairing the selected identity.
    fn refilter(&mut self, ids: &[String]) {
        self.visible = if self.query.is_empty() {
            (0..ids.len()).collect()
        } else {
            session_filter_indices(ids, &self.labels(), &self.query)
        };
        let mut selection = self.selected_id.clone();
        self.position = picker_position_for_selection(ids, &self.visible, &mut selection);
    }

    pub(crate) fn visible(&self) -> &[usize] {
        &self.visible
    }

    pub(crate) fn selected_position_clamped(&self) -> usize {
        self.position
    }

    pub(crate) fn selected_entry(&self) -> Option<&SessionEntry> {
        self.visible
            .get(self.position)
            .map(|index| &self.entries[*index])
    }

    pub(crate) fn scroll(&mut self, motion: crate::scroll::Scroll) {
        let (navigation, page) = motion.navigation(8);
        if matches!(self.state, SwitcherState::Busy(_))
            || (self.filtering
                && matches!(navigation, PickerNavigation::Home | PickerNavigation::End))
        {
            return;
        }
        let position = self.selected_position_clamped();
        let visible = self.visible();
        if visible.is_empty() {
            return;
        }
        let next = match navigation {
            PickerNavigation::Up if position == 0 => visible.len() - 1,
            PickerNavigation::Down if position + 1 >= visible.len() => 0,
            _ => picker_selection_after_navigation(position, visible.len(), page, navigation),
        };
        if let Some(index) = visible.get(next) {
            self.selected_id = Some(self.entries[*index].id.clone());
            self.position = next;
        }
    }
}

/// What a key did. `Attach`/`New` are explicit user choices; `app` applies
/// the pending-gate and delivery guards before any RPC.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SwitcherKey {
    Ignored,
    Changed,
    Attach(String),
    New,
    /// Close (attached) or quit (startup).
    Close,
    Notice(&'static str),
}

pub(crate) fn handle_key(switcher: &mut SessionSwitcher, key: KeyEvent) -> SwitcherKey {
    if key.kind == KeyEventKind::Release || matches!(switcher.state, SwitcherState::Busy(_)) {
        return SwitcherKey::Ignored;
    }
    let plain = !key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
    if let Some(motion) = crate::scroll::Scroll::key(key.code) {
        switcher.scroll(motion);
        return SwitcherKey::Changed;
    }
    match key.code {
        KeyCode::Enter => match switcher.selected_entry() {
            Some(entry) if Some(&entry.id) == switcher.current.as_ref() => {
                SwitcherKey::Notice("already attached to this session")
            }
            Some(entry) => SwitcherKey::Attach(entry.id.clone()),
            None if switcher.state == SwitcherState::Loading => {
                SwitcherKey::Notice("session list is still loading")
            }
            None => SwitcherKey::Notice("no session selected; n creates a new one"),
        },
        KeyCode::Esc if switcher.filtering => {
            if switcher.query.is_empty() {
                switcher.filtering = false;
            } else {
                switcher.query.clear();
                switcher.refilter(&switcher.ids());
            }
            SwitcherKey::Changed
        }
        KeyCode::Esc => SwitcherKey::Close,
        KeyCode::Backspace if switcher.filtering => {
            switcher.query.pop();
            switcher.refilter(&switcher.ids());
            SwitcherKey::Changed
        }
        KeyCode::Char(c)
            if switcher.filtering && (plain || key.modifiers == KeyModifiers::SHIFT) =>
        {
            if c.is_control() || switcher.query.chars().count() >= MAX_SESSION_FILTER_CHARS {
                return SwitcherKey::Ignored;
            }
            switcher.query.push(c);
            switcher.refilter(&switcher.ids());
            SwitcherKey::Changed
        }
        KeyCode::Char('/') if plain => {
            switcher.filtering = true;
            SwitcherKey::Changed
        }
        KeyCode::Char('n') if plain => SwitcherKey::New,
        _ => SwitcherKey::Ignored,
    }
}

/// `/sessions`, `/resume`, and `/new` are exact tokens; arguments stay ordinary prompts.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SessionCommand {
    NotCommand,
    Sessions,
    New,
}

pub(crate) fn session_command(input: &str) -> SessionCommand {
    match input {
        "/sessions" | "/resume" => SessionCommand::Sessions,
        "/new" => SessionCommand::New,
        _ => SessionCommand::NotCommand,
    }
}

/// Correlate a `sessions` response with the open switcher. Returns a notice
/// when the response belonged to this request and needs one.
pub(crate) fn acknowledge_sessions_response(
    pending: &mut Option<Value>,
    switcher: &mut Option<SessionSwitcher>,
    response: &kepik_types::RpcResponse,
) -> Option<Option<String>> {
    let request_id = pending.as_ref()?;
    if response.req_id.as_ref() != Some(request_id) && response.id.as_ref() != Some(request_id) {
        return None;
    }
    *pending = None;
    // A response for a dismissed switcher must not reopen it.
    let switcher = switcher.as_mut()?;
    if let Some(error) = &response.error {
        let reason = format!("session list unavailable: {}", error.message);
        switcher.fail(reason.clone());
        return Some(Some(reason));
    }
    match response
        .result
        .as_ref()
        .map(|result| switcher.set_listing(result))
    {
        Some(Ok(())) => Some(None),
        Some(Err(reason)) => {
            switcher.fail(reason);
            Some(Some(format!("session list unavailable: {reason}")))
        }
        None => {
            switcher.fail("daemon returned no session listing");
            Some(Some("session list unavailable: no listing".into()))
        }
    }
}

// ── Attach (startup and switch share one path) ───────────────────────────────

/// Everything the event loop derives from one successful attach.
pub(crate) struct Attached {
    pub(crate) reducer: ProjectionReducer,
    pub(crate) view_state: ViewState,
    pub(crate) view_only: bool,
    pub(crate) python_protocol: bool,
    pub(crate) last_journal_n: u64,
}

pub(crate) async fn attach_session(
    client: &mut DaemonClient,
    session_id: &str,
    theme: &Theme,
    cols: u16,
    rows: u16,
) -> io::Result<Attached> {
    let attached = client
        .request(
            "attach",
            json!({"session_id": session_id, "session": session_id}),
        )
        .await?;
    if let Some(error) = attached.error {
        return Err(io::Error::other(format!(
            "daemon attach failed: {}",
            error.message
        )));
    }
    let result = attached.result.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "daemon attach returned no snapshot",
        )
    })?;
    let mut view_state = ViewState::new(cols, rows);
    let mut reducer = ProjectionReducer::default();
    let view_only = crate::app::parse_attach_view_only(&result)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let python_protocol = result.get("replay").is_none() && result.get("live_tail").is_none();
    let connection_name = result["connection_name"]
        .as_str()
        .unwrap_or("Default")
        .to_owned();
    let turn_steps = result["turn_steps"].as_u64().unwrap_or(120) as u32;
    let last_journal_n = if !python_protocol {
        reducer
            .apply_owned_attach_result(result, &mut view_state, theme)?
            .unwrap_or_default()
    } else {
        // The production Python daemon returns current actor state on attach,
        // while its durable transcript is exposed separately through history.
        let cursor = load_python_history(client, session_id, &mut reducer, &mut view_state, theme)
            .await?
            .unwrap_or_default();
        // Restore only current actor fields. Do not reinterpret history as an
        // attach snapshot or fabricate missing gate/queue state.
        reducer.apply_owned_attach_result(result, &mut view_state, theme)?;
        cursor
    };
    view_state.connection_name = connection_name;
    view_state.turn_steps = turn_steps;
    Ok(Attached {
        reducer,
        view_state,
        view_only,
        python_protocol,
        last_journal_n,
    })
}

/// Create a session in `cwd` and return its id.
pub(crate) async fn create_session(client: &mut DaemonClient, cwd: &str) -> io::Result<String> {
    let created = client.request("new", json!({"cwd": cwd})).await?;
    if let Some(error) = created.error {
        return Err(io::Error::other(format!(
            "daemon new session failed: {}",
            error.message
        )));
    }
    created
        .result
        .as_ref()
        .and_then(crate::sessions::parse_new_session_id)
        .ok_or_else(|| io::Error::other("daemon did not create a session"))
}

/// Best-effort detach before attaching elsewhere. Never retried: the daemon
/// may already have received it when the deadline wins.
pub(crate) async fn detach_session(client: &mut DaemonClient, session_id: &str) {
    let _ = tokio::time::timeout(
        Duration::from_millis(500),
        client.request(
            "detach",
            json!({"session_id": session_id, "session": session_id}),
        ),
    )
    .await;
}

/// Where an attached client goes next.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SwitchTarget {
    Existing(String),
    New,
}

/// Leave `current` and attach `target` through the daemon's own RPCs:
/// `detach`, then `attach` (or `new` followed by `attach`). The caller keeps
/// its previous state on error and reconnects to `current`.
pub(crate) async fn switch_to(
    client: &mut DaemonClient,
    current: &str,
    target: SwitchTarget,
    cwd: &str,
    theme: &Theme,
    cols: u16,
    rows: u16,
) -> io::Result<(String, Attached)> {
    detach_session(client, current).await;
    let session_id = match target {
        SwitchTarget::Existing(id) => id,
        SwitchTarget::New => create_session(client, cwd).await?,
    };
    let attached = attach_session(client, &session_id, theme, cols, rows).await?;
    Ok((session_id, attached))
}

/// Startup choice. `None` means the user quit without choosing.
pub(crate) enum StartupChoice {
    Selected(String),
    New,
}

/// Run the switcher before any session is attached. It paints through the
/// normal renderer so startup and `/sessions` look identical.
pub(crate) async fn choose_at_startup(
    stdout: &mut io::Stdout,
    listing: &Value,
    theme: &Theme,
    capability: &CapabilityProfile,
) -> io::Result<Option<StartupChoice>> {
    use crossterm::event::{self, Event};
    let switcher = SessionSwitcher::for_startup(listing)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if switcher.entries().is_empty() {
        return Ok(Some(StartupChoice::New));
    }
    let (cols, rows) = crossterm::terminal::size()?;
    let mut view_state = ViewState::new(cols, rows);
    view_state.session_switcher = Some(switcher);
    let mut renderer = crate::TerminalRenderer::new(cols, rows);
    let draft = crate::ComposerDraft::new();
    let mut notice: Option<&'static str> = None;
    let mut dirty = true;
    loop {
        let (cols, rows) = crossterm::terminal::size()?;
        if cols != view_state.terminal_width || rows != view_state.terminal_height {
            view_state.resize(cols, rows, theme);
            renderer.resize(cols, rows);
            dirty = true;
        }
        if dirty {
            renderer.render(
                stdout,
                crate::render::Frame {
                    view_state: &view_state,
                    theme,
                    capability,
                    input_buffer: &draft,
                    connection_label: "connected",
                    notice,
                    cols,
                    rows,
                    cursor_visible: false,
                },
            )?;
            dirty = false;
        }
        if !event::poll(Duration::from_millis(100))? {
            continue;
        }
        let key = match event::read()? {
            Event::Mouse(mouse) => {
                if let Some(motion) = crate::scroll::Scroll::wheel(mouse.kind) {
                    dirty = crate::scroll::dispatch(&mut view_state, motion, false);
                    notice = None;
                }
                continue;
            }
            Event::Key(key) => key,
            _ => {
                dirty = true;
                continue;
            }
        };
        let key = crate::keys::normalize(key, crate::keys::enhanced());
        if key.modifiers == KeyModifiers::CONTROL && matches!(key.code, KeyCode::Char('c' | 'd')) {
            return Ok(None);
        }
        // A tiny terminal shows only the resize notice; never attach a
        // session the user cannot see. Esc and Ctrl-C still quit.
        let tiny = rows < 8 || cols < 20;
        let switcher = view_state
            .session_switcher
            .as_mut()
            .expect("startup switcher stays open");
        if tiny && key.code != KeyCode::Esc {
            continue;
        }
        match handle_key(switcher, key) {
            SwitcherKey::Attach(id) => return Ok(Some(StartupChoice::Selected(id))),
            SwitcherKey::New => return Ok(Some(StartupChoice::New)),
            SwitcherKey::Close => return Ok(None),
            SwitcherKey::Notice(text) => notice = Some(text),
            SwitcherKey::Changed => notice = None,
            SwitcherKey::Ignored => continue,
        }
        dirty = true;
    }
}

// ── Painting ─────────────────────────────────────────────────────────────────

/// Relative age for a daemon timestamp; `None` when the daemon gave none.
pub(crate) fn age_label(seconds: f64) -> String {
    let seconds = seconds.max(0.0) as u64;
    match seconds {
        0..=59 => "now".into(),
        60..=3599 => format!("{}m ago", seconds / 60),
        3600..=86_399 => format!("{}h ago", seconds / 3600),
        _ => format!("{}d ago", seconds / 86_400),
    }
}

fn entry_age(entry: &SessionEntry) -> Option<String> {
    let last = entry.last_ts?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs_f64();
    Some(age_label(now - last))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SwitcherGeometry {
    pub(crate) panel: Rect,
    pub(crate) list_rows: usize,
}

pub(crate) fn switcher_geometry(
    cols: usize,
    rows: usize,
    entries: usize,
) -> Option<SwitcherGeometry> {
    let width = if cols < SWITCHER_COMPACT_COLS {
        cols.saturating_sub(2)
    } else {
        SWITCHER_MAX_WIDTH.min(cols.saturating_sub(4))
    };
    // Border + title + filter + seam + hint + border.
    let chrome = 6;
    // Keep the notice, composer, and status outside the island.
    let desired = (entries.max(1) + chrome).min(crate::state::field_height(rows));
    let desired = desired.max(chrome + 1);
    let mut panel = centered_island(cols, rows, width, desired, 2)?;
    panel.y = crate::state::field_panel_top(rows, panel.h, panel.y)?;
    let interior = panel.inset(1, 1);
    if interior.h < 5 {
        return None;
    }
    Some(SwitcherGeometry {
        panel,
        list_rows: interior.h - 4,
    })
}

pub(crate) fn paint_switcher(
    surface: &mut Surface<'_>,
    switcher: &SessionSwitcher,
    theme: &Theme,
    motion: &crate::color_anim::RowMotion,
) {
    let visible = switcher.visible();
    let Some(geometry) = switcher_geometry(surface.width(), surface.height(), visible.len()) else {
        paint_switcher_fallback(surface, switcher, theme);
        return;
    };
    let glyph = surface.glyph();
    let bg = theme.surface_container_highest;
    let style = |fg| CellStyle {
        fg,
        bg,
        ..CellStyle::default()
    };
    let base = style(theme.on_surface);
    let muted = style(theme.on_surface_variant);
    let title = CellStyle {
        bold: true,
        ..style(theme.primary)
    };
    let border = style(theme.outline);
    let accent = style(theme.accent);
    let error = style(theme.error);
    // M3 Expressive rank 5: the selected session swaps outright to the
    // secondary container pair — the unified island selection voice. The
    // selection pair stays reserved for text selection.
    let selected = CellStyle {
        fg: theme.on_secondary_container,
        bg: theme.secondary_container,
        bold: true,
        ..CellStyle::default()
    };

    let panel = geometry.panel;
    surface.fill(panel, base);
    // L3 modal (spec §4/§6.11): the switcher takes irreversible actions, so
    // it takes the rounded corner like the gates do (`+-+-` in ASCII).
    island_frame(surface, panel, border, true);
    let interior = panel.inset(1, 1);

    surface.text(interior.x, interior.y, interior.w, "SESSIONS", title);
    let right = match &switcher.state {
        SwitcherState::Loading => "loading".to_owned(),
        SwitcherState::Busy(word) => (*word).to_owned(),
        SwitcherState::Failed(_) => "unavailable".to_owned(),
        SwitcherState::Ready => format!("{}/{}", visible.len(), switcher.entries().len()),
    };
    let right_width = right.chars().count();
    if right_width + 10 <= interior.w {
        let tone = if matches!(switcher.state, SwitcherState::Failed(_)) {
            error
        } else {
            muted
        };
        surface.text(
            interior.right() - right_width,
            interior.y,
            right_width,
            &right,
            tone,
        );
    }

    surface.text(interior.x, interior.y + 1, 6, "FILTER", muted);
    let filter_x = interior.x + 8;
    let filter_w = interior.w.saturating_sub(8);
    if switcher.filtering {
        let caret = structural_glyph(glyph, '▏', '_');
        surface.text(
            filter_x,
            interior.y + 1,
            filter_w,
            &format!("{}{caret}", switcher.query),
            base,
        );
    } else if switcher.query.is_empty() {
        surface.text(filter_x, interior.y + 1, filter_w, "/ to filter", muted);
    } else {
        surface.text(filter_x, interior.y + 1, filter_w, &switcher.query, base);
    }
    surface.seam(interior, interior.y + 2, border);

    let list = Rect::new(interior.x, interior.y + 3, interior.w, geometry.list_rows);
    // The empty-list claim is a statement about the daemon's listing and is
    // only made when the listing is Ready (§6.10): while a request is in
    // flight the list is not known to be empty, and an in-flight line paints
    // instead, centered like every other island state message.
    if switcher.state == SwitcherState::Ready && switcher.entries().is_empty() {
        let claim = "No sessions here yet";
        let tail = "creates one";
        let chip_text = " n ";
        let keycap = CellStyle {
            fg: theme.chip_ink,
            bg: theme.chip,
            bold: true,
            ..CellStyle::default()
        };
        let total = claim.chars().count() + chip_text.chars().count() + tail.chars().count();
        let mut x = list.x + list.w.saturating_sub(total) / 2;
        x += surface.text(x, list.y, list.right().saturating_sub(x), claim, muted);
        x += surface.text(x, list.y, list.right().saturating_sub(x), chip_text, keycap);
        surface.text(x, list.y, list.right().saturating_sub(x), tail, muted);
    } else {
        let message = match &switcher.state {
            SwitcherState::Loading => Some(("Loading sessions...", muted)),
            SwitcherState::Busy(_) if switcher.entries().is_empty() => {
                Some(("Waiting for the daemon...", muted))
            }
            SwitcherState::Failed(reason) if visible.is_empty() => {
                surface.text(list.x, list.y, list.w, reason, error);
                None
            }
            _ if visible.is_empty() => Some(("No sessions match this filter", error)),
            _ => None,
        };
        if let Some((text, tone)) = message {
            let x = list.x + list.w.saturating_sub(text.chars().count()) / 2;
            surface.text(x, list.y, list.w, text, tone);
        } else if !visible.is_empty() {
            let position = switcher.selected_position_clamped();
            let window = picker_window(position, visible.len(), geometry.list_rows);
            for (offset, visible_index) in window.clone().enumerate() {
                let entry = &switcher.entries()[visible[visible_index]];
                let is_selected = visible_index == position;
                // Rank 5/6: a presentation-only RowMotion override carries
                // the animated selection crossfade / hover wash.
                let animated = motion.row(crate::color_anim::SurfaceId::Switcher, visible_index);
                let piece_style = |normal: CellStyle| match animated {
                    Some(m) => CellStyle {
                        bg: m.bg,
                        fg: m.fg.unwrap_or(normal.fg),
                        bold: m.bold || normal.bold,
                        ..normal
                    },
                    None if is_selected => selected,
                    None => normal,
                };
                let row_style = piece_style(base);
                let y = list.y + offset;
                surface.fill(Rect::new(list.x, y, list.w, 1), row_style);
                paint_entry(
                    surface,
                    entry,
                    switcher.current.as_deref() == Some(entry.id.as_str()),
                    is_selected,
                    Rect::new(list.x, y, list.w, 1),
                    row_style,
                    piece_style(muted),
                    piece_style(accent),
                    glyph,
                );
            }
        }
    }

    let hint_y = interior.bottom() - 1;
    let close = if switcher.startup { "quit" } else { "close" };
    let busy_empty =
        matches!(switcher.state, SwitcherState::Busy(_)) && switcher.entries().is_empty();
    let hint = if busy_empty {
        // The in-flight fact is already painted in the list; the keys are
        // disabled while Busy, so repeating either here would be noise.
        String::new()
    } else if matches!(switcher.state, SwitcherState::Busy(_)) {
        "Waiting for the daemon...".to_owned()
    } else if switcher.filtering {
        "type to filter · Enter attach · Esc clear".to_owned()
    } else if interior.w < DETAIL_MIN_WIDTH {
        format!("Enter attach · n new · Esc {close}")
    } else {
        format!("Enter attach · n new · / filter · Esc {close}")
    };
    surface.text(interior.x, hint_y, interior.w, &hint, muted);
}

#[allow(clippy::too_many_arguments)]
fn paint_entry(
    surface: &mut Surface<'_>,
    entry: &SessionEntry,
    current: bool,
    is_selected: bool,
    row: Rect,
    row_style: CellStyle,
    muted: CellStyle,
    accent: CellStyle,
    glyph: GlyphTier,
) {
    let rail = if is_selected {
        structural_glyph(glyph, '▸', '>')
    } else {
        ' '
    };
    surface.text(row.x, row.y, 1, &rail.to_string(), row_style);
    // State is a marker plus a word, never a tint alone.
    let mut words = Vec::new();
    if entry.running {
        words.push(format!("{} running", structural_glyph(glyph, '◌', 'o')));
    }
    if current {
        words.push(format!("{} attached", structural_glyph(glyph, '●', '*')));
    }
    let state = words.join(" ");
    let mut detail = Vec::new();
    if entry.read_only {
        detail.push("read-only".to_owned());
    }
    if let Some(model) = &entry.model {
        detail.push(model.clone());
    }
    if let Some(age) = entry_age(entry) {
        detail.push(age);
    }
    let detail = detail.join(" · ");
    let available = row.w.saturating_sub(2);
    let state_width = if state.is_empty() || state.chars().count() > available {
        0
    } else {
        state.chars().count() + 1
    };
    let requested_detail_width = if row.w >= DETAIL_MIN_WIDTH {
        detail.chars().count()
    } else {
        0
    };
    // The state is operationally more important than model/age metadata. Keep
    // it and drop the detail column when both cannot fit beside the title.
    let detail_gap = usize::from(requested_detail_width > 0) * 2;
    let detail_width = if state_width
        .saturating_add(requested_detail_width)
        .saturating_add(detail_gap)
        <= available
    {
        requested_detail_width
    } else {
        0
    };
    let label_x = row.x + 2;
    let label_width = row
        .w
        .saturating_sub(2 + state_width + detail_width + usize::from(detail_width > 0) * 2);
    surface.text(label_x, row.y, label_width, &entry.label, row_style);
    if detail_width > 0 {
        surface.text(
            row.right() - state_width - detail_width,
            row.y,
            detail_width,
            &detail,
            muted,
        );
    }
    if state_width > 0 {
        surface.text(
            row.right() - state_width + 1,
            row.y,
            state_width - 1,
            &state,
            accent,
        );
    }
}

/// Without room for an island the selection stays explicit in one band; the
/// user still chooses with Enter or n, nothing is attached automatically.
fn paint_switcher_fallback(surface: &mut Surface<'_>, switcher: &SessionSwitcher, theme: &Theme) {
    let Some(row) = crate::state::fallback_row(surface.height()) else {
        return;
    };
    let style = CellStyle {
        fg: theme.on_surface,
        bg: theme.surface_container_highest,
        ..CellStyle::default()
    };
    surface.fill(Rect::new(0, row, surface.width(), 1), style);
    let visible = switcher.visible().len();
    let position = switcher.selected_position_clamped();
    let label = switcher
        .selected_entry()
        .map_or("no session", |entry| entry.label.as_str());
    let text = format!(
        " SESSIONS {}/{visible} Enter attach · n new · {label}",
        (position + 1).min(visible)
    );
    surface.text(0, row, surface.width(), &text, style);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::surface::CellState;

    fn theme() -> Theme {
        Theme::select_mode(crate::theme::ThemeMode::Dark).unwrap()
    }

    fn listing() -> Value {
        json!({"sessions": [
            {"session_id": "s-old", "title": "Old notes", "model": "model-a",
             "running": false, "last_event_n": 2},
            {"session_id": "s-live", "title": "Live refactor", "model": "model-b",
             "running": true, "last_event_n": 9},
            {"session_id": "s-owned", "title": "Owned elsewhere", "model": "model-c",
             "running": false, "last_event_n": 5, "owner": "other-client"}
        ]})
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn paint(cols: usize, rows: usize, switcher: &SessionSwitcher, glyph: GlyphTier) -> String {
        let mut buffer = vec![vec![CellState::default(); cols]; rows];
        {
            let mut surface = Surface::new(&mut buffer, cols, glyph);
            paint_switcher(
                &mut surface,
                switcher,
                &theme(),
                &crate::color_anim::RowMotion::default(),
            );
        }
        crate::picker::surface_text(&buffer, Rect::new(0, 0, cols, rows)).join("\n")
    }

    #[test]
    fn island_lists_title_model_state_and_marks_the_attached_session() {
        let mut switcher = SessionSwitcher::loading(Some("s-old"));
        switcher.set_listing(&listing()).unwrap();
        let painted = paint(100, 30, &switcher, GlyphTier::UnicodeSafe);
        for expected in [
            "SESSIONS",
            "3/3",
            "/ to filter",
            "Live refactor",
            "◌ running",
            "● attached",
            "read-only · model-c",
            "Enter attach · n new · / filter · Esc close",
        ] {
            assert!(
                painted.contains(expected),
                "missing {expected:?}:\n{painted}"
            );
        }
        // The attached session starts selected.
        assert!(painted.contains("▸ Old notes"), "{painted}");
    }

    #[test]
    fn startup_selects_the_daemon_first_entry_and_esc_quits() {
        let mut switcher = SessionSwitcher::for_startup(&listing()).unwrap();
        // Running sessions sort first in the daemon order helper.
        assert_eq!(
            handle_key(&mut switcher, key(KeyCode::Enter)),
            SwitcherKey::Attach("s-live".into())
        );
        let painted = paint(100, 30, &switcher, GlyphTier::UnicodeSafe);
        assert!(painted.contains("Esc quit"), "{painted}");
        assert_eq!(
            handle_key(&mut switcher, key(KeyCode::Esc)),
            SwitcherKey::Close
        );
    }

    #[test]
    fn refilter_and_repaint_keep_the_original_selected_identity() {
        let mut switcher = SessionSwitcher::loading(Some("s-old"));
        switcher.set_listing(&listing()).unwrap();
        let before = paint(100, 30, &switcher, GlyphTier::UnicodeSafe);
        let selected = switcher.selected_position_clamped();
        for c in "/model-b".chars() {
            handle_key(&mut switcher, key(KeyCode::Char(c)));
        }
        assert_eq!(switcher.visible().len(), 1);
        assert_eq!(switcher.selected_entry().unwrap().id, "s-live");
        assert!(paint(100, 30, &switcher, GlyphTier::UnicodeSafe).contains("Live refactor"));
        assert_eq!(switcher.selected_id.as_deref(), Some("s-old"));
        handle_key(&mut switcher, key(KeyCode::Backspace));
        assert_eq!(switcher.visible().len(), 3);
        assert_eq!(switcher.selected_position_clamped(), selected);
        handle_key(&mut switcher, key(KeyCode::Esc));
        handle_key(&mut switcher, key(KeyCode::Esc));
        assert_eq!(paint(100, 30, &switcher, GlyphTier::UnicodeSafe), before);
    }

    #[test]
    fn n_creates_and_slash_filters_without_stealing_the_letter_n() {
        let mut switcher = SessionSwitcher::for_startup(&listing()).unwrap();
        assert_eq!(
            handle_key(&mut switcher, key(KeyCode::Char('n'))),
            SwitcherKey::New
        );
        assert_eq!(
            handle_key(&mut switcher, key(KeyCode::Char('/'))),
            SwitcherKey::Changed
        );
        for c in "notes".chars() {
            assert_eq!(
                handle_key(&mut switcher, key(KeyCode::Char(c))),
                SwitcherKey::Changed
            );
        }
        assert_eq!(switcher.visible().len(), 1);
        let painted = paint(100, 30, &switcher, GlyphTier::Ascii);
        assert!(painted.contains("notes_"), "{painted}");
        assert!(painted.contains("1/3"), "{painted}");
        assert_eq!(
            handle_key(&mut switcher, key(KeyCode::Enter)),
            SwitcherKey::Attach("s-old".into())
        );
        handle_key(&mut switcher, key(KeyCode::Esc));
        assert!(switcher.query.is_empty() && switcher.filtering);
        handle_key(&mut switcher, key(KeyCode::Esc));
        assert!(!switcher.filtering);
    }

    #[test]
    fn enter_on_the_attached_session_does_not_reattach() {
        let mut switcher = SessionSwitcher::loading(Some("s-old"));
        switcher.set_listing(&listing()).unwrap();
        assert!(matches!(
            handle_key(&mut switcher, key(KeyCode::Enter)),
            SwitcherKey::Notice(_)
        ));
        // Daemon order: running first, then recency (s-owned n=5, s-old n=2).
        handle_key(&mut switcher, key(KeyCode::Up));
        assert_eq!(
            handle_key(&mut switcher, key(KeyCode::Enter)),
            SwitcherKey::Attach("s-owned".into())
        );
    }

    #[test]
    fn loading_failed_and_busy_states_are_words() {
        let mut switcher = SessionSwitcher::loading(Some("s-old"));
        let painted = paint(100, 30, &switcher, GlyphTier::UnicodeSafe);
        assert!(painted.contains("Loading sessions...") && painted.contains("loading"));
        assert!(matches!(
            handle_key(&mut switcher, key(KeyCode::Enter)),
            SwitcherKey::Notice(_)
        ));
        switcher.fail("session list unavailable: refused");
        let painted = paint(100, 30, &switcher, GlyphTier::UnicodeSafe);
        assert!(
            painted.contains("unavailable") && painted.contains("refused"),
            "{painted}"
        );
        switcher.set_listing(&listing()).unwrap();
        switcher.state = SwitcherState::Busy("attaching");
        assert_eq!(
            handle_key(&mut switcher, key(KeyCode::Down)),
            SwitcherKey::Ignored
        );
        let painted = paint(100, 30, &switcher, GlyphTier::UnicodeSafe);
        assert!(painted.contains("attaching") && painted.contains("Waiting for the daemon"));
    }

    #[test]
    fn narrow_and_ascii_drop_details_and_unicode() {
        let mut switcher = SessionSwitcher::loading(Some("s-old"));
        switcher.set_listing(&listing()).unwrap();
        let painted = paint(44, 20, &switcher, GlyphTier::Ascii);
        assert!(painted.contains("> Old notes"), "{painted}");
        assert!(painted.contains("* attached"), "{painted}");
        assert!(!painted.contains("model-a"), "{painted}");
        for glyph in ['┌', '─', '▸', '●', '◌'] {
            assert!(!painted.contains(glyph), "{glyph} in ascii:\n{painted}");
        }
        assert!(!painted.contains('\u{fffd}'));
    }

    #[test]
    fn small_terminal_keeps_an_explicit_choice_band() {
        let switcher = SessionSwitcher::for_startup(&listing()).unwrap();
        let painted = paint(22, 9, &switcher, GlyphTier::Ascii);
        assert!(painted.contains("SESSIONS 1/3 Enter"), "{painted}");
    }

    #[test]
    fn session_commands_are_exact() {
        assert_eq!(session_command("/sessions"), SessionCommand::Sessions);
        assert_eq!(session_command("/resume"), SessionCommand::Sessions);
        assert_eq!(session_command("/new"), SessionCommand::New);
        for prompt in ["/new now", "/sessions x", "/resume x", " /new", "/newer"] {
            assert_eq!(session_command(prompt), SessionCommand::NotCommand);
        }
    }

    #[test]
    fn sessions_response_is_correlated_and_never_reopens_a_closed_switcher() {
        let response = |id: Value, result: Value| -> kepik_types::RpcResponse {
            serde_json::from_value(json!({"req_id": id, "result": result})).unwrap()
        };
        let mut pending = Some(json!(5));
        let mut switcher = Some(SessionSwitcher::loading(Some("s-old")));
        assert_eq!(
            acknowledge_sessions_response(
                &mut pending,
                &mut switcher,
                &response(json!(4), listing())
            ),
            None
        );
        assert_eq!(
            acknowledge_sessions_response(
                &mut pending,
                &mut switcher,
                &response(json!(5), listing())
            ),
            Some(None)
        );
        assert_eq!(switcher.as_ref().unwrap().entries().len(), 3);
        let mut pending = Some(json!(6));
        let mut closed = None;
        assert_eq!(
            acknowledge_sessions_response(
                &mut pending,
                &mut closed,
                &response(json!(6), listing())
            ),
            None
        );
        assert!(closed.is_none() && pending.is_none());
    }

    #[test]
    fn ages_are_relative_and_bounded() {
        assert_eq!(age_label(-5.0), "now");
        assert_eq!(age_label(30.0), "now");
        assert_eq!(age_label(125.0), "2m ago");
        assert_eq!(age_label(7200.0), "2h ago");
        assert_eq!(age_label(3.0 * 86_400.0), "3d ago");
    }

    #[test]
    fn the_switcher_is_an_l3_modal_with_rounded_corners() {
        let mut switcher = SessionSwitcher::loading(Some("s-old"));
        switcher.set_listing(&listing()).unwrap();
        let painted = paint(100, 30, &switcher, GlyphTier::UnicodeSafe);
        assert!(
            painted.contains('╭') && painted.contains('╮') && painted.contains('╰'),
            "square corners on an L3 modal:\n{painted}"
        );
        assert!(!painted.contains('┌'), "{painted}");
        // ASCII tier keeps the structural twins.
        let ascii = paint(100, 30, &switcher, GlyphTier::Ascii);
        assert!(ascii.contains('+'), "{ascii}");
    }

    #[test]
    fn duplicate_labels_stay_distinct_rows_selected_by_id() {
        let listing = json!({"sessions": [
            {"session_id": "s-a1", "title": "Release notes", "last_event_n": 5},
            {"session_id": "s-a2", "title": "Release notes", "last_event_n": 4},
            {"session_id": "s-b1", "title": "Other work", "last_event_n": 3}
        ]});
        let mut switcher = SessionSwitcher::for_startup(&listing).unwrap();
        let painted = paint(100, 30, &switcher, GlyphTier::UnicodeSafe);
        assert_eq!(painted.matches("Release notes").count(), 2, "{painted}");
        assert!(painted.contains("3/3"), "{painted}");
        handle_key(&mut switcher, key(KeyCode::Char('/')));
        for c in "release".chars() {
            handle_key(&mut switcher, key(KeyCode::Char(c)));
        }
        assert_eq!(switcher.visible().len(), 2);
        // The first match is selected; Down reaches the second row with the
        // same label, and Enter returns that row's own id.
        handle_key(&mut switcher, key(KeyCode::Down));
        assert_eq!(
            handle_key(&mut switcher, key(KeyCode::Enter)),
            SwitcherKey::Attach("s-a2".into())
        );
        handle_key(&mut switcher, key(KeyCode::Up));
        assert_eq!(
            handle_key(&mut switcher, key(KeyCode::Enter)),
            SwitcherKey::Attach("s-a1".into())
        );
    }

    #[test]
    fn duplicate_session_ids_are_listed_once_in_daemon_order() {
        let listing = json!({"sessions": [
            {"session_id": "dup", "title": "First", "last_event_n": 9},
            {"session_id": "dup", "title": "Second", "last_event_n": 1},
            {"session_id": "unique", "last_event_n": 5}
        ]});
        let switcher = SessionSwitcher::for_startup(&listing).unwrap();
        // Two rows would share one id, so selection could never distinguish
        // them: the first occurrence (the daemon's highest rank) wins.
        assert_eq!(switcher.entries().len(), 2);
        assert_eq!(switcher.entries()[0].id, "dup");
        assert_eq!(switcher.entries()[0].label, "First");
        assert_eq!(switcher.entries()[1].id, "unique");
    }

    #[test]
    fn up_and_down_wrap_like_the_picker_and_palette() {
        let mut switcher = SessionSwitcher::for_startup(&listing()).unwrap();
        assert_eq!(switcher.selected_position_clamped(), 0);
        assert_eq!(
            handle_key(&mut switcher, key(KeyCode::Up)),
            SwitcherKey::Changed
        );
        assert_eq!(switcher.selected_position_clamped(), 2);
        // Down from the last row wraps back to the first.
        handle_key(&mut switcher, key(KeyCode::Down));
        assert_eq!(switcher.selected_position_clamped(), 0);
    }

    #[test]
    fn a_wide_state_and_detail_row_never_underflows_the_entry_rect() {
        let listing = json!({"sessions": [
            {"session_id": "s-wide", "title": "Busy session",
             "model": "m".repeat(24), "running": true,
             "owner": "other-client", "last_ts": 0.0}
        ]});
        let mut switcher = SessionSwitcher::loading(Some("s-wide"));
        switcher.set_listing(&listing).unwrap();
        // 60 columns is the first width that keeps the detail column; the
        // state and detail together can exceed the row. The paint must drop
        // the detail instead of subtracting past zero.
        let painted = paint(60, 20, &switcher, GlyphTier::UnicodeSafe);
        assert!(painted.contains("Busy session"), "{painted}");
        assert!(painted.contains("running"), "{painted}");
    }

    #[test]
    fn long_titles_clip_inside_a_40_column_row() {
        let title = "Release planning ".repeat(20);
        let listing = json!({"sessions": [
            {"session_id": "s-long", "title": title.clone(),
             "model": "a-very-long-model-name-here", "last_ts": 1.0}
        ]});
        let mut switcher = SessionSwitcher::loading(Some("s-long"));
        switcher.set_listing(&listing).unwrap();
        let painted = paint(40, 20, &switcher, GlyphTier::Ascii);
        assert!(painted.contains("SESSIONS"), "{painted}");
        for line in painted.lines() {
            assert_eq!(
                line.chars().count(),
                40,
                "row leaked past the terminal:\n{painted}"
            );
        }
        // 40 columns cannot show the model/age column, but the title remains.
        assert!(painted.contains("Release planning"), "{painted}");
    }

    #[test]
    fn filter_with_no_matches_is_explicit_and_enter_is_safe() {
        let mut switcher = SessionSwitcher::for_startup(&listing()).unwrap();
        handle_key(&mut switcher, key(KeyCode::Char('/')));
        for c in "zzz".chars() {
            handle_key(&mut switcher, key(KeyCode::Char(c)));
        }
        assert!(switcher.visible().is_empty());
        assert!(matches!(
            handle_key(&mut switcher, key(KeyCode::Enter)),
            SwitcherKey::Notice(_)
        ));
        let painted = paint(40, 20, &switcher, GlyphTier::Ascii);
        assert!(
            painted.contains("No sessions match this filter"),
            "{painted}"
        );
    }

    #[test]
    fn busy_never_claims_the_session_list_is_empty() {
        let mut switcher = SessionSwitcher::loading(Some("s-old"));
        switcher.state = SwitcherState::Busy("creating");
        let painted = paint(100, 30, &switcher, GlyphTier::UnicodeSafe);
        assert!(
            !painted.contains("No sessions here yet"),
            "in-flight state claimed an empty list:\n{painted}"
        );
        assert!(painted.contains("Waiting for the daemon"), "{painted}");
        assert!(painted.contains("creating"), "{painted}");
    }

    #[test]
    fn ready_empty_list_is_the_only_empty_state_and_chips_the_create_key() {
        let mut switcher = SessionSwitcher::loading(None);
        switcher.set_listing(&json!({"sessions": []})).unwrap();
        assert_eq!(switcher.state, SwitcherState::Ready);
        let theme = theme();
        let (cols, rows) = (100, 30);
        let mut buffer = vec![vec![CellState::default(); cols]; rows];
        {
            let mut surface = Surface::new(&mut buffer, cols, GlyphTier::UnicodeSafe);
            paint_switcher(
                &mut surface,
                &switcher,
                &theme,
                &crate::color_anim::RowMotion::default(),
            );
        }
        let text = crate::picker::surface_text(&buffer, Rect::new(0, 0, cols, rows)).join("\n");
        assert!(text.contains("No sessions here yet"), "{text}");
        // The create key rides the shared keycap chip pair (§6.9), matching
        // the help island's key vocabulary in the same frame family.
        assert!(
            buffer
                .iter()
                .flat_map(|row| row.iter())
                .any(|cell| cell.style.bg == theme.chip && cell.style.fg == theme.chip_ink),
            "'n' is not a keycap chip:\n{text}"
        );
    }
}
