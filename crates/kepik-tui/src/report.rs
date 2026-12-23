//! One-action GitHub issue draft for the attached session.
//!
//! The action is local: it sends the daemon's `report` RPC with the attached
//! session id and presents whatever the daemon returns. The TUI never builds
//! the report, never reads a journal, and never posts anything anywhere — a
//! success exposes the daemon-built prefilled issue URL and hands it to the
//! platform opener (`cmd /C start`, `open`, `xdg-open`, or `sensible-browser`
//! under WSL), the same commands OpenCode's `open` dependency uses. The URL
//! stays painted in a dismissible panel whether or not the browser opened, so
//! a failed launch never hides the link.
//!
//! Wire contract (frozen):
//!   method: "report", params: { "session_id": "<id>" }
//!   result: { "markdown": <string>, "issue_url": <string> }
//!   failure: an ordinary error frame with no URL anywhere.

use crate::picker::{island_frame, island_styles, IslandRung};
use crate::surface::{centered_island, layout_text, CellState, CellStyle, Rect, Surface};
use crate::theme::Theme;
use kepik_types::RpcResponse;
use serde_json::{json, Value};
use std::io;

/// The one chord that starts a report. Kept here so the help registry and the
/// key router cannot drift apart.
pub(crate) const REPORT_KEY_LABEL: &str = "Ctrl-O";
/// The frozen daemon method name.
pub(crate) const REPORT_METHOD: &str = "report";
/// Longest daemon-built URL this client will present.
const REPORT_URL_MAX: usize = 4096;
/// Longest markdown body retained for the draft character count.
const REPORT_MARKDOWN_MAX: usize = 16 * 1024;
/// Longest daemon error retained for display.
const REPORT_ERROR_MAX: usize = 512;
/// Preferred island width; narrow terminals take the available columns.
const REPORT_PANEL_MAX_WIDTH: usize = 76;
/// Fixed rows above the scrolling content: title, status, seam.
const REPORT_HEADER_ROWS: usize = 3;
/// Fixed row below the scrolling content: the dismiss/scroll hint.
const REPORT_FOOTER_ROWS: usize = 1;

/// Local presentation of one report request/result. `issue_url` and `error`
/// are mutually exclusive by construction: a failed request never carries a
/// URL, and a successful one never carries an error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReportPanel {
    /// The daemon-built prefilled issue URL, once a success response arrives.
    pub(crate) issue_url: Option<String>,
    /// The daemon's markdown draft, retained only to state its size. The TUI
    /// never transmits it.
    pub(crate) markdown: Option<String>,
    /// The daemon error, or a local refusal when no usable URL came back.
    pub(crate) error: Option<String>,
    /// True from dispatch until the correlated response settles.
    pub(crate) pending: bool,
    /// Whether the platform opener accepted the URL. The URL is painted either
    /// way; this only decides what the footer promises.
    pub(crate) browser_opened: bool,
    /// First content row shown. Presentation-only: a daemon-built prefilled
    /// URL can be several thousand characters, so the panel scrolls instead of
    /// hiding the tail.
    pub(crate) scroll: usize,
}

impl ReportPanel {
    /// The in-flight panel: no URL and no error are claimed yet.
    pub(crate) fn pending() -> Self {
        Self {
            issue_url: None,
            markdown: None,
            error: None,
            pending: true,
            browser_opened: false,
            scroll: 0,
        }
    }

    /// A settled failure. It can never expose a URL.
    pub(crate) fn failed(message: impl Into<String>) -> Self {
        Self {
            issue_url: None,
            markdown: None,
            error: Some(bounded(message.into(), REPORT_ERROR_MAX)),
            pending: false,
            browser_opened: false,
            scroll: 0,
        }
    }

    fn ready(issue_url: String, markdown: String) -> Self {
        Self {
            issue_url: Some(issue_url),
            markdown: Some(bounded(markdown, REPORT_MARKDOWN_MAX)),
            error: None,
            pending: false,
            browser_opened: false,
            scroll: 0,
        }
    }
}

/// What one trigger did. The app maps this onto the panel and never sends a
/// second request while one is correlated.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ReportDispatch {
    Sent,
    AlreadyPending,
    Failed(String),
}

/// What one response meant for the pending report.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ReportAck {
    /// Not the correlated response; pending stays untouched.
    Unrelated,
    /// The request settled. The panel is the complete outcome.
    Settled(ReportPanel),
}

/// Send the `report` RPC for the attached session.
///
/// The pending correlation is claimed BEFORE the send is attempted only on
/// success; a failed send leaves no correlation behind so the operator can
/// retry. A second trigger while a request is correlated emits nothing.
pub(crate) fn dispatch_report_request<F>(
    pending: &mut Option<Value>,
    session_id: &str,
    send: F,
) -> ReportDispatch
where
    F: FnOnce(&str, Value) -> io::Result<Value>,
{
    if pending.is_some() {
        return ReportDispatch::AlreadyPending;
    }
    match send(REPORT_METHOD, json!({ "session_id": session_id })) {
        Ok(request_id) => {
            *pending = Some(request_id);
            ReportDispatch::Sent
        }
        Err(error) => ReportDispatch::Failed(format!("report not started: {error}")),
    }
}

/// Why a report action is refused before any request is sent.
///
/// The Ctrl-O chord and the `/report` slash command share this decision, so
/// both refuse identically and neither can send while another surface owns the
/// keys. `None` means the action may proceed.
pub(crate) fn report_blocked_notice(
    modal_open: bool,
    pending_gate: bool,
    find_active: bool,
) -> Option<&'static str> {
    if pending_gate {
        Some("cannot draft a report while a gate is pending; resolve it first")
    } else if modal_open || find_active {
        Some("cannot draft a report while another surface is open; close it first")
    } else {
        None
    }
}

/// The one report action: Ctrl-O and `/report` both run this, so the pending
/// correlation guard, the panel and the correlated opener cannot drift apart.
///
/// Returns the refusal notice when [`report_blocked_notice`] blocked the
/// action; a dispatched or already-correlated request returns `None`. A second
/// trigger while a request is correlated paints the pending panel again and
/// sends nothing.
pub(crate) fn dispatch_report_action<F>(
    panel: &mut Option<ReportPanel>,
    pending: &mut Option<Value>,
    session_id: &str,
    blocked: Option<&'static str>,
    send: F,
) -> Option<&'static str>
where
    F: FnOnce(&str, Value) -> io::Result<Value>,
{
    if let Some(notice) = blocked {
        return Some(notice);
    }
    match dispatch_report_request(pending, session_id, send) {
        ReportDispatch::Sent | ReportDispatch::AlreadyPending => {
            *panel = Some(ReportPanel::pending());
        }
        ReportDispatch::Failed(error) => {
            *panel = Some(ReportPanel::failed(error));
        }
    }
    None
}

/// Correlate one daemon response against the pending report request.
///
/// A settled success is handed to `open` exactly once. The URL is kept either
/// way: a platform opener that refuses or fails must not hide the link the
/// operator needs.
pub(crate) fn acknowledge_report_response(
    pending: &mut Option<Value>,
    response: &RpcResponse,
    open: &dyn Fn(&str) -> io::Result<()>,
) -> ReportAck {
    let Some(request_id) = pending.as_ref() else {
        return ReportAck::Unrelated;
    };
    if response.req_id.as_ref() != Some(request_id) && response.id.as_ref() != Some(request_id) {
        return ReportAck::Unrelated;
    }
    *pending = None;
    if let Some(error) = response.error.as_ref() {
        return ReportAck::Settled(ReportPanel::failed(format!(
            "report failed: {}",
            bounded(error.message.clone(), REPORT_ERROR_MAX)
        )));
    }
    let Some(result) = response.result.as_ref() else {
        return ReportAck::Settled(ReportPanel::failed(
            "report unavailable: daemon returned no result",
        ));
    };
    match panel_from_result(result) {
        Ok(mut panel) => {
            panel.browser_opened = panel
                .issue_url
                .as_deref()
                .map(|url| open(url).is_ok())
                .unwrap_or(false);
            ReportAck::Settled(panel)
        }
        Err(reason) => ReportAck::Settled(ReportPanel::failed(reason)),
    }
}

/// A success is only claimed when the daemon returned a presentable URL. The
/// markdown body is optional for display purposes; the URL is not.
fn panel_from_result(result: &Value) -> Result<ReportPanel, String> {
    let issue_url = result
        .get("issue_url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|url| usable_issue_url(url))
        .ok_or_else(|| "report unavailable: daemon returned no usable issue URL".to_owned())?;
    let markdown = result
        .get("markdown")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    Ok(ReportPanel::ready(issue_url.to_owned(), markdown))
}

/// Only an absolute http(s) URL with no whitespace or control bytes may be
/// presented as the issue URL. The TUI opens nothing, but it also never
/// mislabels arbitrary daemon text as a link.
fn usable_issue_url(url: &str) -> bool {
    !url.is_empty()
        && url.len() <= REPORT_URL_MAX
        && (url.starts_with("https://") || url.starts_with("http://"))
        && !url
            .chars()
            .any(|character| character.is_control() || character.is_whitespace())
}

/// The system command that opens a URL, as `(program, arguments)`.
///
/// This is the same set the `open` package (what OpenCode uses) selects:
/// `start` on Windows, `open` on macOS, `xdg-open` on Linux, and
/// `sensible-browser` under WSL where `xdg-open` usually does not exist. Pure,
/// so every platform's choice is testable without launching anything.
fn opener_spec(url: &str, os: &str, wsl: bool) -> Option<(String, Vec<String>)> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return None;
    }
    if url
        .chars()
        .any(|character| character.is_control() || character == '"')
    {
        return None;
    }
    let spec = match os {
        "windows" => (
            std::env::var("ComSpec").unwrap_or_else(|_| "cmd.exe".to_owned()),
            vec![
                "/C".to_owned(),
                "start".to_owned(),
                String::new(),
                url.to_owned(),
            ],
        ),
        "macos" => ("open".to_owned(), vec![url.to_owned()]),
        _ if wsl => ("sensible-browser".to_owned(), vec![url.to_owned()]),
        _ => ("xdg-open".to_owned(), vec![url.to_owned()]),
    };
    Some(spec)
}

/// True when this Linux process runs under WSL, where `xdg-open` is usually
/// absent. `/proc/version` is the same signal the `open` package uses.
fn wsl_environment() -> bool {
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string("/proc/version")
            .map(|version| version.to_ascii_lowercase().contains("microsoft"))
            .unwrap_or(false)
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// Open `url` in the user's browser, with no dependency: this spawns the
/// platform's own opener and reaps it on a helper thread, so the UI loop never
/// blocks and no zombie is left behind.
pub(crate) fn open_issue_url(url: &str) -> io::Result<()> {
    let (program, _arguments) = opener_spec(url, std::env::consts::OS, wsl_environment())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "only http(s) URLs without quotes can be opened",
            )
        })?;
    let mut command = std::process::Command::new(&program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // `cmd /C start "" "<url>"`: the empty title argument is required, and
        // `raw_arg` stops cmd from re-parsing `&` in the query as a separator.
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        command.raw_arg("/C");
        command.raw_arg("start");
        command.raw_arg("\"\"");
        command.raw_arg(format!("\"{url}\""));
    }
    #[cfg(not(windows))]
    {
        command.args(&_arguments);
    }
    let mut child = command.spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

fn bounded(mut text: String, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text;
    }
    text = text.chars().take(max_chars.saturating_sub(1)).collect();
    text.push('…');
    text
}

/// Paint the dismissible report panel. It is informational: it never captures
/// Enter and never mutates daemon state. The title, status and hint stay fixed;
/// the daemon's URL or error scrolls between them. On a terminal too small for
/// an island the same facts degrade to one row above the composer.
pub(crate) fn paint_report_panel(surface: &mut Surface<'_>, panel: &ReportPanel, theme: &Theme) {
    let cols = surface.width();
    let rows = surface.height();
    let Some(layout) = report_layout(panel, cols, rows, theme) else {
        paint_report_fallback(surface, panel, theme);
        return;
    };
    let styles = island_styles(theme, IslandRung::Element);
    let rect = layout.rect;
    surface.fill(rect, styles.base);
    island_frame(surface, rect, styles.border, true);
    let interior = rect.inset(1, 1);
    surface.text(
        interior.x,
        interior.y,
        interior.w,
        "GITHUB ISSUE DRAFT",
        styles.title,
    );
    surface.text(
        interior.x,
        interior.y + 1,
        interior.w,
        panel_subtitle(panel),
        styles.muted,
    );
    surface.seam(interior, interior.y + 2, styles.border);

    // Paint the visible slice of the wrapped URL or error. The scroll offset is
    // clamped here so a stale value can never paint past the content.
    let scroll = panel
        .scroll
        .min(layout.content.len().saturating_sub(layout.visible_rows));
    for (offset, line) in layout
        .content
        .iter()
        .skip(scroll)
        .take(layout.visible_rows)
        .enumerate()
    {
        let y = interior.y + REPORT_HEADER_ROWS + offset;
        let Some(row) = surface.row_mut(y) else {
            break;
        };
        let available = interior
            .w
            .min(row.len().saturating_sub(interior.x))
            .min(line.len());
        if available > 0 {
            row[interior.x..interior.x + available].clone_from_slice(&line[..available]);
        }
    }
    let overflow = layout.content.len() > layout.visible_rows;
    surface.text(
        interior.x,
        interior.bottom().saturating_sub(1),
        interior.w,
        panel_footer(panel, overflow),
        styles.muted,
    );
}

/// Largest useful scroll offset for the current frame. The app clamps key
/// movement with this so the panel never scrolls into empty rows.
pub(crate) fn max_scroll(panel: &ReportPanel, cols: usize, rows: usize, theme: &Theme) -> usize {
    report_layout(panel, cols, rows, theme).map_or(0, |layout| {
        layout.content.len().saturating_sub(layout.visible_rows)
    })
}

/// How many content rows one PageUp/PageDown moves.
pub(crate) fn page_rows(panel: &ReportPanel, cols: usize, rows: usize, theme: &Theme) -> usize {
    report_layout(panel, cols, rows, theme).map_or(1, |layout| layout.visible_rows.max(1))
}

struct ReportLayout {
    rect: Rect,
    content: Vec<Vec<CellState>>,
    visible_rows: usize,
}

fn report_layout(
    panel: &ReportPanel,
    cols: usize,
    rows: usize,
    theme: &Theme,
) -> Option<ReportLayout> {
    let width = REPORT_PANEL_MAX_WIDTH.min(cols.saturating_sub(4));
    if width < 16 {
        return None;
    }
    let content = panel_content(panel, width.saturating_sub(2), theme);
    let desired = content
        .len()
        .saturating_add(REPORT_HEADER_ROWS + REPORT_FOOTER_ROWS + 2)
        .min(crate::state::field_height(rows));
    if desired < REPORT_HEADER_ROWS + REPORT_FOOTER_ROWS + 3 {
        return None;
    }
    let mut rect = centered_island(cols, rows, width, desired, 0)?;
    rect.y = crate::state::field_panel_top(rows, rect.h, rect.y)?;
    let interior_height = rect.h.saturating_sub(2);
    if interior_height < REPORT_HEADER_ROWS + REPORT_FOOTER_ROWS + 1 {
        return None;
    }
    let visible_rows = interior_height - REPORT_HEADER_ROWS - REPORT_FOOTER_ROWS;
    Some(ReportLayout {
        rect,
        content,
        visible_rows,
    })
}

fn paint_report_fallback(surface: &mut Surface<'_>, panel: &ReportPanel, theme: &Theme) {
    let rows = surface.height();
    let cols = surface.width();
    let Some(y) = crate::state::fallback_row(rows) else {
        return;
    };
    let style = CellStyle {
        fg: if panel.error.is_some() {
            theme.error
        } else {
            theme.on_surface
        },
        bg: theme.surface_container_highest,
        ..CellStyle::default()
    };
    surface.fill(Rect::new(0, y, cols, 1), style);
    let text = panel_text(panel);
    surface.text(1, y, cols.saturating_sub(2), &text, style);
}

/// One honest sentence for the tiny-screen fallback.
fn panel_text(panel: &ReportPanel) -> String {
    if let Some(error) = panel.error.as_deref() {
        return bounded(error.to_owned(), REPORT_ERROR_MAX);
    }
    if let Some(url) = panel.issue_url.as_deref() {
        return url.to_owned();
    }
    "report: requesting a prefilled issue page…".to_owned()
}

fn panel_subtitle(panel: &ReportPanel) -> &'static str {
    if panel.pending {
        "requesting a prefilled page from the daemon…"
    } else if panel.error.is_some() {
        "no URL: this report did not produce a prefilled page"
    } else {
        "prefilled page ready"
    }
}

fn panel_footer(panel: &ReportPanel, overflow: bool) -> &'static str {
    if panel.pending {
        "Esc hides · waiting for the daemon"
    } else if panel.issue_url.is_some() && overflow {
        if panel.browser_opened {
            "Esc dismiss · Up/Down PgUp/PgDn scroll · browser launch requested"
        } else {
            "Esc dismiss · Up/Down PgUp/PgDn scroll · open the URL manually"
        }
    } else if panel.issue_url.is_some() {
        if panel.browser_opened {
            "Esc dismiss · browser launch requested"
        } else {
            "Esc dismiss · open the URL manually"
        }
    } else {
        "Esc dismiss"
    }
}

/// The scrolling rows only: the daemon's URL (plus the retained body size) or
/// its error. Title, status and footer are painted separately and stay fixed.
fn panel_content(panel: &ReportPanel, width: usize, theme: &Theme) -> Vec<Vec<CellState>> {
    let styles = island_styles(theme, IslandRung::Element);
    let link = CellStyle {
        fg: theme.primary,
        bg: styles.fill,
        underline: true,
        ..CellStyle::default()
    };
    let error = CellStyle {
        fg: theme.error,
        bg: styles.fill,
        ..CellStyle::default()
    };
    let width = width.max(1);
    let mut lines = Vec::new();
    if let Some(message) = panel.error.as_deref() {
        push_wrapped(&mut lines, message, width, error);
    } else if let Some(url) = panel.issue_url.as_deref() {
        push_wrapped(&mut lines, url, width, link);
        if let Some(markdown) = panel.markdown.as_deref() {
            let body = format!(
                "draft body: {} characters; this client never sends it",
                markdown.chars().count()
            );
            push_wrapped(&mut lines, &body, width, styles.muted);
        }
    }
    lines
}

fn push_wrapped(lines: &mut Vec<Vec<CellState>>, text: &str, width: usize, style: CellStyle) {
    for row in layout_text([(text, style)], width, true, None).rows {
        lines.push(row);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability::GlyphTier;
    use crate::input::{route_key, InputAction};
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use kepik_types::RpcError;

    fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    fn response(request_id: Value, result: Option<Value>, error: Option<RpcError>) -> RpcResponse {
        RpcResponse {
            req_id: Some(request_id),
            id: None,
            result,
            error,
            extra: Default::default(),
        }
    }

    fn painted_text(panel: &ReportPanel) -> String {
        let theme = Theme::load();
        let mut cells = vec![vec![CellState::default(); 80]; 24];
        {
            let mut surface = Surface::new(&mut cells, 80, GlyphTier::UnicodeSafe);
            paint_report_panel(&mut surface, panel, &theme);
        }
        cells
            .iter()
            .flat_map(|row| row.iter())
            .filter_map(|cell| match &cell.content {
                crate::surface::CellContent::Grapheme(text) => Some(text.as_str()),
                crate::surface::CellContent::Continuation => None,
            })
            .collect()
    }

    #[test]
    fn the_report_chord_is_ctrl_o_and_does_not_collide_with_composer_text() {
        assert_eq!(REPORT_KEY_LABEL, "Ctrl-O");
        let report = key(KeyCode::Char('o'), KeyModifiers::CONTROL);
        assert_eq!(route_key(report, false, false), InputAction::Report);
        // Plain `o` is still a composer character; Alt-o is not a binding.
        let plain = key(KeyCode::Char('o'), KeyModifiers::NONE);
        assert_eq!(route_key(plain, false, false), InputAction::Key(plain));
        assert_eq!(
            route_key(key(KeyCode::Char('o'), KeyModifiers::ALT), false, false),
            InputAction::Ignore
        );
    }

    #[test]
    fn the_help_surface_lists_the_report_chord() {
        let bindings = crate::help_surface::key_bindings_for(false);
        let entry = bindings
            .iter()
            .find(|binding| binding.keys == REPORT_KEY_LABEL)
            .expect("the report chord must be discoverable in help");
        assert!(
            entry.action.contains("GitHub issue"),
            "help must name the action: {}",
            entry.action
        );
    }

    #[test]
    fn triggering_the_action_emits_exactly_one_report_for_the_attached_session() {
        let mut pending = None;
        let mut calls: Vec<(String, Value)> = Vec::new();
        let outcome = dispatch_report_request(&mut pending, "session-7", |method, params| {
            calls.push((method.to_owned(), params));
            Ok(json!(11))
        });
        assert_eq!(outcome, ReportDispatch::Sent);
        assert_eq!(calls.len(), 1, "one trigger must emit one request");
        assert_eq!(calls[0].0, "report");
        assert_eq!(calls[0].1, json!({"session_id": "session-7"}));
        assert_eq!(pending, Some(json!(11)));
    }

    #[test]
    fn a_second_trigger_while_pending_emits_nothing() {
        let mut pending = None;
        let mut calls = 0;
        assert_eq!(
            dispatch_report_request(&mut pending, "session-7", |_, _| {
                calls += 1;
                Ok(json!(11))
            }),
            ReportDispatch::Sent
        );
        assert_eq!(
            dispatch_report_request(&mut pending, "session-7", |_, _| {
                calls += 1;
                Ok(json!(12))
            }),
            ReportDispatch::AlreadyPending
        );
        assert_eq!(calls, 1, "the pending request must not be duplicated");
        assert_eq!(pending, Some(json!(11)), "the first correlation is kept");
    }

    #[test]
    fn a_failed_send_leaves_no_correlation_and_no_url() {
        let mut pending = None;
        let outcome = dispatch_report_request(&mut pending, "session-7", |_, _| {
            Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "daemon is disconnected",
            ))
        });
        let ReportDispatch::Failed(message) = outcome else {
            panic!("a disconnected send must not claim success");
        };
        assert!(message.contains("report not started"), "{message}");
        assert!(message.contains("daemon is disconnected"), "{message}");
        assert!(pending.is_none(), "a failed send must not stay pending");
    }

    #[test]
    fn a_success_response_exposes_the_daemon_url() {
        let mut pending = Some(json!(11));
        let url = "https://github.com/example/kepik/issues/new?title=Crash&body=steps";
        let response = response(
            json!(11),
            Some(json!({"markdown": "# Crash\n\nsteps", "issue_url": url})),
            None,
        );
        let ReportAck::Settled(panel) =
            acknowledge_report_response(&mut pending, &response, &|_| Ok(()))
        else {
            panic!("a correlated success must settle");
        };
        assert!(pending.is_none(), "the correlation must settle once");
        assert_eq!(panel.issue_url.as_deref(), Some(url));
        assert_eq!(panel.markdown.as_deref(), Some("# Crash\n\nsteps"));
        assert!(panel.error.is_none());
        assert!(!panel.pending);
        assert!(painted_text(&panel).contains(url));
        assert!(painted_text(&panel).contains("Esc dismiss"));
    }

    #[test]
    fn a_long_prefilled_url_can_be_scrolled_to_its_tail() {
        let theme = Theme::load();
        let tail = "TAILMARK";
        let url = format!(
            "https://github.com/example/kepik/issues/new?body={}{tail}",
            "x".repeat(2000)
        );
        let mut panel = ReportPanel::ready(url, "body".into());
        let max = max_scroll(&panel, 80, 24, &theme);
        assert!(max > 0, "a multi-line URL must overflow the frame");
        assert!(page_rows(&panel, 80, 24, &theme) > 0);
        let first = painted_text(&panel);
        assert!(first.contains("https://github.com/example"));
        assert!(
            !first.contains(tail),
            "the tail must be out of view before scrolling"
        );
        panel.scroll = max;
        let last = painted_text(&panel);
        assert!(
            last.contains(tail),
            "scrolling must expose the daemon URL tail"
        );
    }

    #[test]
    fn an_error_response_exposes_the_message_and_no_url() {
        let mut pending = Some(json!(11));
        // A failure frame carries no URL by contract. Even a malformed frame
        // that also carries a result must never turn into a presented URL.
        let response = response(
            json!(11),
            Some(json!({
                "markdown": "# leaked",
                "issue_url": "https://example.com/leaked"
            })),
            Some(RpcError {
                code: "report_failed".into(),
                message: "daemon refused: session is unknown".into(),
                data: None,
            }),
        );
        let ReportAck::Settled(panel) =
            acknowledge_report_response(&mut pending, &response, &|_| Ok(()))
        else {
            panic!("a correlated failure must settle");
        };
        let error = panel.error.as_deref().expect("the daemon error is kept");
        assert!(
            error.contains("daemon refused: session is unknown"),
            "{error}"
        );
        assert!(
            panel.issue_url.is_none(),
            "a failure must never expose a URL"
        );
        assert!(!panel.pending);
        let painted = painted_text(&panel);
        assert!(painted.contains("daemon refused: session is unknown"));
        assert!(!painted.contains("https://"));
    }

    #[test]
    fn a_result_without_a_usable_url_is_a_failure_not_a_success() {
        for result in [
            json!({"markdown": "# no url"}),
            json!({"markdown": "# bad", "issue_url": "javascript:alert(1)"}),
            json!({"markdown": "# bad", "issue_url": "https://example.invalid/a b"}),
            json!({"markdown": "# bad", "issue_url": ""}),
        ] {
            let mut pending = Some(json!(11));
            let response = response(json!(11), Some(result), None);
            let ReportAck::Settled(panel) =
                acknowledge_report_response(&mut pending, &response, &|_| Ok(()))
            else {
                panic!("a correlated result must settle");
            };
            assert!(panel.issue_url.is_none(), "unusable URL was presented");
            assert!(panel.error.is_some(), "the refusal must be explicit");
        }
    }

    #[test]
    fn an_unrelated_response_keeps_the_pending_correlation() {
        let mut pending = Some(json!(11));
        let unrelated = response(
            json!(99),
            Some(json!({"markdown": "# other", "issue_url": "https://example.com/x"})),
            None,
        );
        assert_eq!(
            acknowledge_report_response(&mut pending, &unrelated, &|_| Ok(())),
            ReportAck::Unrelated
        );
        assert_eq!(pending, Some(json!(11)));
    }

    #[test]
    fn a_success_response_opens_the_url_once_and_marks_the_footer() {
        let url = "https://github.com/example/kepik/issues/new?body=x";
        let mut pending = Some(json!(12));
        let opened = std::cell::RefCell::new(Vec::new());
        let ack = acknowledge_report_response(
            &mut pending,
            &response(
                json!(12),
                Some(json!({"markdown": "# body", "issue_url": url})),
                None,
            ),
            &|target| {
                opened.borrow_mut().push(target.to_owned());
                Ok(())
            },
        );
        let ReportAck::Settled(panel) = ack else {
            panic!("a correlated result must settle");
        };
        assert_eq!(panel.issue_url.as_deref(), Some(url));
        assert!(panel.browser_opened, "a successful launch must be recorded");
        assert_eq!(
            *opened.borrow(),
            vec![url.to_owned()],
            "the URL must be opened exactly once"
        );
    }

    #[test]
    fn a_failed_opener_keeps_the_url_and_promises_nothing() {
        let url = "https://github.com/example/kepik/issues/new?body=x";
        let mut pending = Some(json!(13));
        let ack = acknowledge_report_response(
            &mut pending,
            &response(
                json!(13),
                Some(json!({"markdown": "", "issue_url": url})),
                None,
            ),
            &|_| Err(io::Error::new(io::ErrorKind::NotFound, "no opener")),
        );
        let ReportAck::Settled(panel) = ack else {
            panic!("a correlated result must settle");
        };
        assert_eq!(
            panel.issue_url.as_deref(),
            Some(url),
            "a failed launch must never hide the link"
        );
        assert!(!panel.browser_opened);
    }

    #[test]
    fn opener_spec_uses_the_platform_command_like_opencode_does() {
        let windows = opener_spec("https://example.com/x", "windows", false).unwrap();
        assert!(
            windows.0.to_ascii_lowercase().ends_with("cmd.exe"),
            "windows uses the command interpreter: {}",
            windows.0
        );
        assert_eq!(
            windows.1,
            vec!["/C", "start", "", "https://example.com/x"],
            "windows uses `start \"\" <url>`"
        );
        assert_eq!(
            opener_spec("https://example.com/x", "macos", false)
                .unwrap()
                .0,
            "open"
        );
        assert_eq!(
            opener_spec("https://example.com/x", "linux", false)
                .unwrap()
                .0,
            "xdg-open"
        );
        assert_eq!(
            opener_spec("https://example.com/x", "linux", true)
                .unwrap()
                .0,
            "sensible-browser",
            "WSL has no xdg-open, so the browser is chosen by the desktop"
        );
    }

    #[test]
    fn opener_spec_refuses_anything_but_plain_http_urls() {
        assert!(opener_spec("file:///etc/passwd", "linux", false).is_none());
        assert!(opener_spec("javascript:alert(1)", "linux", false).is_none());
        assert!(opener_spec("https://example.com/\"&calc", "windows", false).is_none());
    }

    /// The refusal happens before any process is created, so this test can call
    /// the real opener without launching anything.
    #[test]
    fn open_issue_url_refuses_a_non_http_url_before_spawning() {
        assert!(open_issue_url("file:///etc/passwd").is_err());
        assert!(open_issue_url("javascript:alert(1)").is_err());
    }
}
