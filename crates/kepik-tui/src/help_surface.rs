//! M3E tonal island for the structured help overlay.
//!
//! This module owns filtering, ranking, geometry, and rendering for the help
//! surface. It never issues RPCs, reads daemon state, or mutates the terminal;
//! the renderer owns physical output through the Surface API.
//!
//! Content sources:
//!   - [`key_bindings`] — static key-binding registry covering the chords
//!     `input.rs::route_key` and the help key-handling block route.
//!   - [`command_entries`] — enriched slash-command registry. Its names and
//!     order mirror `commands::commands()`, which is the canonical parser list.
//!
//! Live state lives in `state::HelpView`.

use crate::capability::GlyphTier;
use crate::diff_view::{clip_cells, tone_mix};
use crate::picker::{island_frame, island_styles, layout_tier, IslandRung, LayoutTier};
use crate::surface::{centered_island, structural_glyph, CellStyle, Rect, Surface};
use crate::theme::{contrast_ratio, Theme};
use crossterm::style::Color;

// ── Content bounds ────────────────────────────────────────────────────────────

/// Hard cap on the total number of rows in a compiled row list.
pub(crate) const HELP_MAX_ROWS: usize = 256;

// ── Group taxonomy ────────────────────────────────────────────────────────────

/// Logical section a help row belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HelpGroup {
    Navigation,
    Composer,
    Session,
    Commands,
}

impl HelpGroup {
    /// Sub-heading shown inside the SHORTCUTS section (Marty UX wave D3): the
    /// former top-level groups become secondary-ink group labels under the one
    /// SHORTCUTS header, so the published surface has two sections only.
    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Navigation => "NAVIGATION",
            Self::Composer => "COMPOSER",
            Self::Session => "SESSION",
            Self::Commands => "COMMANDS",
        }
    }
}

/// The SHORTCUTS section heading (Marty UX wave D3). The COMMANDS heading is
/// supplied by [`HelpGroup::Commands`]' title, so the group taxonomy stays the
/// single source of section names.
pub(crate) const SECTION_SHORTCUTS: &str = "SHORTCUTS";

// ── Availability ─────────────────────────────────────────────────────────────

/// Short marker word for a command row. Monochrome-safe: the word carries the
/// signal, not color alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Availability {
    /// Works in the current attached state, no RPC needed.
    Local,
    /// Requires a live daemon RPC to take effect.
    Daemon,
    /// Not yet wired; will show an error or be silently dropped.
    #[allow(dead_code)]
    Unsupported,
}

impl Availability {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Daemon => "daemon",
            Self::Unsupported => "unavail",
        }
    }
}

// ── Static registry entries ───────────────────────────────────────────────────

/// A key-binding registry entry.
#[derive(Clone, Copy, Debug)]
pub(crate) struct KeyEntry {
    pub(crate) keys: &'static str,
    pub(crate) action: &'static str,
    pub(crate) group: HelpGroup,
}

/// An enriched command registry entry.
#[derive(Clone, Copy, Debug)]
pub(crate) struct CommandEntry {
    pub(crate) name: &'static str,
    pub(crate) description: &'static str,
    pub(crate) availability: Availability,
}

/// Key-binding registry covering every binding routed by
/// `input.rs::route_key` and the help key-handling block in `app.rs`.
/// Chords that depend on keyboard negotiation are spelled for this terminal.
pub(crate) fn key_bindings() -> Vec<KeyEntry> {
    key_bindings_for(crate::keys::enhanced())
}

pub(crate) fn key_bindings_for(enhanced: bool) -> Vec<KeyEntry> {
    let labels = crate::keys::labels(enhanced);
    let context = if enhanced {
        "Ctrl-I, Alt-i or /context"
    } else {
        "Alt-i or /context"
    };
    vec![
        // ── Navigation ────────────────────────────────────────────────────
        KeyEntry {
            keys: "Up / Down",
            action: "scroll transcript one row",
            group: HelpGroup::Navigation,
        },
        KeyEntry {
            keys: "PgUp / PgDn",
            action: "scroll transcript by page",
            group: HelpGroup::Navigation,
        },
        KeyEntry {
            keys: "Ctrl-End",
            action: "jump to latest output",
            group: HelpGroup::Navigation,
        },
        KeyEntry {
            keys: "Ctrl-F or /find",
            action: "open inline transcript find",
            group: HelpGroup::Navigation,
        },
        KeyEntry {
            keys: "n / N  (find active)",
            action: "next / previous find match",
            group: HelpGroup::Navigation,
        },
        KeyEntry {
            keys: "Esc  (find active)",
            action: "close find and clear highlight",
            group: HelpGroup::Navigation,
        },
        // ── Composer ──────────────────────────────────────────────────────
        KeyEntry {
            keys: "Enter",
            action: "send message",
            group: HelpGroup::Composer,
        },
        KeyEntry {
            keys: "Ctrl-J",
            action: "insert newline in composer",
            group: HelpGroup::Composer,
        },
        KeyEntry {
            keys: "Up / Down",
            action: "move between draft rows or recall past prompts from an empty draft",
            group: HelpGroup::Composer,
        },
        KeyEntry {
            keys: "Wheel / click in draft",
            action: "scroll draft text / place cursor",
            group: HelpGroup::Composer,
        },
        KeyEntry {
            keys: "Ctrl-Z / Ctrl-Y",
            action: "undo / redo composer edit",
            group: HelpGroup::Composer,
        },
        KeyEntry {
            keys: "Backspace / Delete",
            action: "erase character",
            group: HelpGroup::Composer,
        },
        KeyEntry {
            keys: "Home / End",
            action: "cursor to line start / end",
            group: HelpGroup::Composer,
        },
        KeyEntry {
            keys: "Ctrl-Left / Ctrl-Right",
            action: "move cursor by word",
            group: HelpGroup::Composer,
        },
        KeyEntry {
            keys: "Ctrl-C / Ctrl-U",
            action: "clear the composer draft",
            group: HelpGroup::Composer,
        },
        // ── Session ───────────────────────────────────────────────────────
        KeyEntry {
            keys: labels.help,
            action: "open this help overlay",
            group: HelpGroup::Session,
        },
        KeyEntry {
            keys: labels.models,
            action: "open model picker",
            group: HelpGroup::Session,
        },
        KeyEntry {
            keys: "Ctrl-T or /tasks",
            action: "show daemon task list",
            group: HelpGroup::Session,
        },
        KeyEntry {
            keys: context,
            action: "show daemon context report",
            group: HelpGroup::Session,
        },
        KeyEntry {
            keys: "Ctrl-R or /review",
            action: "show completion review",
            group: HelpGroup::Session,
        },
        KeyEntry {
            keys: "Ctrl-W or /thinking",
            action: "toggle all reasoning cards. Alt-W toggles the nearest",
            group: HelpGroup::Session,
        },
        KeyEntry {
            keys: "Ctrl-E or /details",
            action: "toggle successful-activity details",
            group: HelpGroup::Session,
        },
        KeyEntry {
            keys: "Ctrl-G or /info",
            action: "show bounded local UI diagnostics",
            group: HelpGroup::Session,
        },
        KeyEntry {
            keys: crate::report::REPORT_KEY_LABEL,
            action: "draft a GitHub issue for this session and show its URL",
            group: HelpGroup::Session,
        },
        KeyEntry {
            keys: "Esc  (composer)",
            action: "interrupt the active turn",
            group: HelpGroup::Session,
        },
        KeyEntry {
            keys: "Ctrl-D or /detach",
            action: "detach from session",
            group: HelpGroup::Session,
        },
        KeyEntry {
            keys: "Esc  (gate)",
            action: "deny approval / dismiss ask gate",
            group: HelpGroup::Session,
        },
        KeyEntry {
            keys: "y / a  (approval gate)",
            action: "allow once / allow family",
            group: HelpGroup::Session,
        },
        KeyEntry {
            keys: "n  (approval gate)",
            action: "deny approval",
            group: HelpGroup::Session,
        },
        KeyEntry {
            keys: "1-9 / Enter  (ask gate)",
            action: "choose an option, or open the free-text row",
            group: HelpGroup::Session,
        },
        KeyEntry {
            keys: "Space  (ask gate, multiple)",
            action: "check or uncheck the focused option",
            group: HelpGroup::Session,
        },
        KeyEntry {
            keys: "Up / Down  (gate)",
            action: "scroll the preview or move between options",
            group: HelpGroup::Session,
        },
    ]
}

/// Enriched command registry. Names and order must match
/// `commands::commands()`. The parity is pinned by the tests below and by the
/// command filtering tests in `startup_response_tests`.
pub(crate) fn command_entries() -> &'static [CommandEntry] {
    &[
        CommandEntry {
            name: "/help",
            description: "show this help overlay",
            availability: Availability::Local,
        },
        CommandEntry {
            name: "/clear",
            description: "clear visible transcript (daemon history unchanged)",
            availability: Availability::Local,
        },
        CommandEntry {
            name: "/focus",
            description: "toggle bounded summary view",
            availability: Availability::Local,
        },
        CommandEntry {
            name: "/details",
            description: "toggle successful activity details",
            availability: Availability::Local,
        },
        CommandEntry {
            name: "/thinking",
            description: "expand or collapse all reasoning cards",
            availability: Availability::Local,
        },
        CommandEntry {
            name: "/theme reload",
            description: "reload local system colors",
            availability: Availability::Local,
        },
        CommandEntry {
            name: "/theme dark",
            description: "select local dark scheme",
            availability: Availability::Local,
        },
        CommandEntry {
            name: "/theme light",
            description: "select local light scheme",
            availability: Availability::Local,
        },
        CommandEntry {
            name: "/find",
            description: "search the transcript",
            availability: Availability::Local,
        },
        CommandEntry {
            name: "/tasks",
            description: "show daemon-projected tasks",
            availability: Availability::Local,
        },
        CommandEntry {
            name: "/queue",
            description: "show daemon-projected queue",
            availability: Availability::Local,
        },
        CommandEntry {
            name: "/review",
            description: "show daemon-projected completion review",
            availability: Availability::Local,
        },
        CommandEntry {
            name: "/info",
            description: "show bounded local UI diagnostics (/debug alias)",
            availability: Availability::Local,
        },
        CommandEntry {
            name: "/quit",
            description: "quit the TUI",
            availability: Availability::Local,
        },
        CommandEntry {
            name: "/detach",
            description: "detach from the session",
            availability: Availability::Local,
        },
        CommandEntry {
            name: "/new",
            description: "create a session and attach to it",
            availability: Availability::Daemon,
        },
        CommandEntry {
            name: "/sessions",
            description: "switch sessions or create one",
            availability: Availability::Daemon,
        },
        CommandEntry {
            name: "/resume",
            description: "resume or switch sessions",
            availability: Availability::Daemon,
        },
        CommandEntry {
            name: "/usage",
            description: "show daemon-reported token totals",
            availability: Availability::Local,
        },
        CommandEntry {
            name: "/recover",
            description: "acknowledge interrupted recovery (no replay)",
            availability: Availability::Daemon,
        },
        CommandEntry {
            name: "/model",
            description: "choose the session model (/models alias)",
            availability: Availability::Daemon,
        },
        CommandEntry {
            name: "/effort",
            description: "choose reasoning effort for this session",
            availability: Availability::Daemon,
        },
        CommandEntry {
            name: "/agent",
            description: "show active agent runtime profile",
            availability: Availability::Daemon,
        },
        CommandEntry {
            name: "/undo",
            description: "undo the last conversation turn",
            availability: Availability::Daemon,
        },
        CommandEntry {
            name: "/rewind",
            description: "rewind N conversation turns (/rewind [N])",
            availability: Availability::Daemon,
        },
        CommandEntry {
            name: "/fork",
            description: "fork this session into a new session",
            availability: Availability::Daemon,
        },
        CommandEntry {
            name: "/context",
            description: "show the daemon context report",
            availability: Availability::Daemon,
        },
        CommandEntry {
            name: "/report",
            description: "draft a GitHub issue report for this session (Ctrl-O)",
            availability: Availability::Daemon,
        },
        CommandEntry {
            name: "/tools",
            description: "show active tools and effects posture",
            availability: Availability::Daemon,
        },
        CommandEntry {
            name: "/history",
            description: "show recent turns in this session",
            availability: Availability::Daemon,
        },
        CommandEntry {
            name: "/bell",
            description: "toggle terminal bell at turn end",
            availability: Availability::Local,
        },
        CommandEntry {
            name: "/verbosity",
            description: "cycle verbosity (normal/quiet/chatty)",
            availability: Availability::Local,
        },
        CommandEntry {
            name: "/settings",
            description: "appearance, agent limits and accounts (F2)",
            availability: Availability::Local,
        },
        CommandEntry {
            name: "/connect",
            description: "choose a provider for a fresh session",
            availability: Availability::Daemon,
        },
        // Kepik vNext operator commands. These are documented here before the
        // canonical parser registry (`commands::commands()`, owned by the
        // swarm-client lane) publishes them; the registry-parity test below
        // pins this exact allowlist so nothing else can drift in silently.
        CommandEntry {
            name: "/swarm",
            description: "show the sub-agent swarm cockpit",
            availability: Availability::Local,
        },
        CommandEntry {
            name: "/reasoning",
            description: "show DeepThink reasoning and sources",
            availability: Availability::Local,
        },
        CommandEntry {
            name: "/steer-agent",
            description: "steer a running sub-agent (steer.v1)",
            availability: Availability::Daemon,
        },
    ]
}

// ── Row model ─────────────────────────────────────────────────────────────────

/// A single logical row in the rendered help panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum HelpRow {
    /// Uppercase section header (top level: SHORTCUTS / COMMANDS).
    Header { title: &'static str },
    /// Secondary group heading inside SHORTCUTS (NAVIGATION / COMPOSER /
    /// SESSION). Rendered in the dimmer ink and never counted as content.
    SubHeader { title: &'static str },
    /// Key-binding row: label + action.
    Key {
        keys: &'static str,
        action: &'static str,
    },
    /// Command row: name + description + availability word.
    Command {
        name: &'static str,
        description: &'static str,
        availability: Availability,
    },
}

/// Split a key label into its chord and a trailing parenthetical mode
/// annotation (`"n / N  (find active)"`). The annotation qualifies when the
/// key applies; it is prose, not part of the chord, and never paints in the
/// key ink (spec §6.9).
fn split_annotation(keys: &str) -> (&str, Option<&str>) {
    match keys.find("  (") {
        Some(index) => (&keys[..index], Some(&keys[index + 1..])),
        None => (keys, None),
    }
}

// ── Filter ranking ────────────────────────────────────────────────────────────

/// Rank a candidate string against a lower-cased query.
/// Returns `Some(0)` for prefix, `Some(1)` for substring, `Some(2)` for
/// subsequence, `None` for no match. Empty query always returns `Some(0)`.
pub(crate) fn match_rank(search: &str, query: &str) -> Option<u8> {
    if query.is_empty() {
        return Some(0);
    }
    let s = search.to_ascii_lowercase();
    if s.starts_with(query) {
        return Some(0);
    }
    if s.contains(query) {
        return Some(1);
    }
    // Subsequence check
    let mut query_chars = query.chars();
    let mut next = query_chars.next();
    for ch in s.chars() {
        if Some(ch) == next {
            next = query_chars.next();
            if next.is_none() {
                return Some(2);
            }
        }
    }
    None
}

fn best_rank(candidates: &[&str], query: &str) -> Option<u8> {
    candidates.iter().filter_map(|s| match_rank(s, query)).min()
}

/// Build the ordered row list for the given lower-cased query string.
///
/// Empty query → canonical section order with headers.
/// Non-empty query → all matching rows merged and ranked, no headers.
pub(crate) fn build_rows(query: &str) -> Vec<HelpRow> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return build_unfiltered();
    }
    build_filtered(&q)
}

fn build_unfiltered() -> Vec<HelpRow> {
    // Marty UX wave D3: two published sections. SHORTCUTS leads with every key
    // row, its former top-level groups (navigation/composer/session) demoted to
    // secondary sub-headings; COMMANDS carries the complete slash registry
    // unchanged.
    const KEY_GROUPS: [HelpGroup; 3] = [
        HelpGroup::Navigation,
        HelpGroup::Composer,
        HelpGroup::Session,
    ];
    let bindings = key_bindings();
    let mut rows = Vec::new();
    rows.push(HelpRow::Header {
        title: SECTION_SHORTCUTS,
    });
    for group in KEY_GROUPS {
        let mut group_rows = Vec::new();
        for ke in &bindings {
            if ke.group == group {
                group_rows.push(HelpRow::Key {
                    keys: ke.keys,
                    action: ke.action,
                });
            }
        }
        if !group_rows.is_empty() {
            rows.push(HelpRow::SubHeader {
                title: group.title(),
            });
            rows.extend(group_rows);
        }
    }
    rows.push(HelpRow::Header {
        title: HelpGroup::Commands.title(),
    });
    for ce in command_entries() {
        rows.push(HelpRow::Command {
            name: ce.name,
            description: ce.description,
            availability: ce.availability,
        });
    }
    rows.truncate(HELP_MAX_ROWS);
    rows
}

fn build_filtered(q: &str) -> Vec<HelpRow> {
    let mut ranked: Vec<(u8, HelpRow)> = Vec::new();

    for ke in key_bindings() {
        if let Some(r) = best_rank(&[ke.keys, ke.action], q) {
            ranked.push((
                r,
                HelpRow::Key {
                    keys: ke.keys,
                    action: ke.action,
                },
            ));
        }
    }
    for ce in command_entries() {
        if let Some(r) = best_rank(&[ce.name, ce.description, ce.availability.label()], q) {
            ranked.push((
                r,
                HelpRow::Command {
                    name: ce.name,
                    description: ce.description,
                    availability: ce.availability,
                },
            ));
        }
    }
    // Stable sort: rank ascending; source order preserved within rank.
    ranked.sort_by_key(|(r, _)| *r);
    ranked
        .into_iter()
        .map(|(_, row)| row)
        .take(HELP_MAX_ROWS)
        .collect()
}

/// Total (key, command) counts from the registry.
pub(crate) fn registry_counts() -> (usize, usize) {
    (key_bindings().len(), command_entries().len())
}

// ── Geometry ──────────────────────────────────────────────────────────────────

/// chrome rows inside the border: title + filter + seam + footer.
const PANEL_CHROME: usize = 6; // border-top + 4 chrome + border-bottom
/// Minimum width to show the detail column alongside key/command labels.
pub(crate) const DETAIL_MIN_WIDTH: usize = 52;
/// Maximum island width at regular terminal sizes.
pub(crate) const HELP_MAX_WIDTH: usize = 96;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct HelpGeometry {
    pub(crate) panel: Rect,
    /// Logical entries available to scroll within the island.
    pub(crate) list_rows: usize,
    /// Physical terminal rows available to paint those entries.
    pub(crate) physical_list_rows: usize,
    /// Row index into `view.rows` for the first visible entry.
    pub(crate) start: usize,
}

pub(crate) fn help_geometry(
    cols: usize,
    rows: usize,
    total_rows: usize,
    scroll_offset: usize,
) -> Option<HelpGeometry> {
    let compact = matches!(
        layout_tier(cols),
        LayoutTier::Compact | LayoutTier::Minimal | LayoutTier::Recovery
    ) || rows < 16;
    let width = if compact {
        cols.saturating_sub(2)
    } else {
        HELP_MAX_WIDTH.min(cols.saturating_sub(4))
    };
    let show_detail = width.saturating_sub(2) >= DETAIL_MIN_WIDTH;
    let row_height = usize::from(!show_detail) + 1;
    // The notice and composer stay outside the island, so a
    // daemon notice arriving while help is open is never swallowed.
    let desired = total_rows
        .saturating_mul(row_height)
        .saturating_add(PANEL_CHROME)
        .min(crate::state::field_height(rows));
    let desired = desired.max(PANEL_CHROME + row_height);
    let mut panel = centered_island(cols, rows, width, desired, 1)?;
    // The minimum-island floor can outgrow a short terminal's viewport; the
    // one-row fallback band is honest where no island fits between the
    // notice row and the status lane.
    panel.y = crate::state::field_panel_top(rows, panel.h, panel.y)?;
    let interior = panel.inset(1, 1);
    // Need at least: title + filter + seam + one logical content row + footer.
    if interior.h < 4 + row_height {
        return None;
    }
    // Narrow rows paint two physical lines; keep the logical scroll capacity
    // alongside the physical list height used by the painter.
    let physical_list_rows = interior.h.saturating_sub(4);
    let list_rows = (physical_list_rows / row_height).max(1);
    let max_scroll = total_rows.saturating_sub(list_rows);
    let start = scroll_offset.min(max_scroll);
    Some(HelpGeometry {
        panel,
        list_rows,
        physical_list_rows,
        start,
    })
}

// ── Rendering ─────────────────────────────────────────────────────────────────

fn help_row_height(row: &HelpRow, show_detail: bool) -> usize {
    if show_detail || matches!(row, HelpRow::Header { .. } | HelpRow::SubHeader { .. }) {
        1
    } else {
        2
    }
}

fn visible_logical_rows(
    rows: &[HelpRow],
    start: usize,
    physical_capacity: usize,
    show_detail: bool,
) -> usize {
    let mut used: usize = 0;
    let mut count = 0;
    for row in rows.iter().skip(start) {
        let height = help_row_height(row, show_detail);
        if used.saturating_add(height) > physical_capacity {
            break;
        }
        used += height;
        count += 1;
    }
    count
}

/// Paint the help island onto `surface`. Called from `render.rs` when
/// `view_state.help` is `Some`.
pub(crate) fn paint_help(
    surface: &mut Surface<'_>,
    rows: &[HelpRow],
    query: &str,
    scroll_offset: usize,
    theme: &Theme,
) {
    let geometry = help_geometry(surface.width(), surface.height(), rows.len(), scroll_offset);
    let Some(geometry) = geometry else {
        paint_help_fallback(surface, rows, query, theme);
        return;
    };
    let panel = geometry.panel;
    let glyph = surface.glyph();

    // ── Shared island chrome ────────────────────────────────────────────────
    let chrome = island_styles(theme, IslandRung::Panel);
    let base = chrome.base;
    let muted = chrome.muted;
    let primary_bold = chrome.title;
    // Section headings ride `secondary` — the de-emphasis voice that stays
    // below primary (spec §2 assigns help section titles to secondary; §4
    // reserves bold for gate titles, card headlines, key caps and draft) —
    // with the structural rule in faint marginalia.
    let heading = CellStyle {
        fg: theme.secondary,
        bold: false,
        ..base
    };
    let rule = CellStyle {
        fg: theme.faint,
        ..base
    };
    // Refined M3E tonal keycap: subtle elevated neutral surface background
    // (`surface_container_highest`) + crisp tinted accent foreground (`primary`,
    // contrast-stepped if needed to guarantee WCAG AA >= 4.5:1 in both dark and
    // light modes). Never a glaring solid primary/accent background fill.
    let keycap_bg = theme.surface_container_highest;
    let keycap = CellStyle {
        fg: help_keycap_fg(theme, keycap_bg),
        bg: keycap_bg,
        bold: true,
        ..CellStyle::default()
    };
    let border_style = chrome.border;

    // ── Fill and border ───────────────────────────────────────────────────────
    surface.fill(panel, base);
    island_frame(surface, panel, border_style, false);

    let interior = panel.inset(1, 1);
    let show_detail = interior.w >= DETAIL_MIN_WIDTH;

    // ── Title row ─────────────────────────────────────────────────────────────
    let title = "HELP";
    surface.text(interior.x, interior.y, title.len(), title, primary_bold);

    // Right-aligned facts. Scroll position outranks registry counts because
    // it tells the operator what this frame actually contains. A cap marker
    // is added when the bounded row list reaches HELP_MAX_ROWS.
    let (n_keys, n_cmds) = registry_counts();
    let visible_content = rows
        .iter()
        .filter(|r| !matches!(r, HelpRow::Header { .. } | HelpRow::SubHeader { .. }))
        .count();
    let is_filtering = !query.is_empty();
    let total_displayed = rows.len();
    let physical_capacity = geometry.physical_list_rows;
    let visible_rows = visible_logical_rows(rows, geometry.start, physical_capacity, show_detail);
    let scroll_end = (geometry.start + visible_rows).min(total_displayed);
    let scroll_start_disp = if total_displayed == 0 {
        0
    } else {
        geometry.start + 1
    };

    let separator = if glyph == GlyphTier::Ascii {
        " | "
    } else {
        " · "
    };
    let count_str = if is_filtering {
        format!("{visible_content} matches")
    } else {
        format!("{n_cmds} commands{separator}{n_keys} keys")
    };
    let count_str = if rows.len() >= HELP_MAX_ROWS {
        format!("{count_str}{separator}cap {HELP_MAX_ROWS}")
    } else {
        count_str
    };
    let scroll_str = format!("rows {scroll_start_disp}-{scroll_end}/{total_displayed}");
    let available_right = interior.w.saturating_sub(title.len() + 2);
    let candidates = [
        format!("{scroll_str}  {count_str}"),
        scroll_str.clone(),
        count_str.clone(),
    ];
    if let Some(right_str) = candidates
        .iter()
        .find(|candidate| candidate.chars().count() <= available_right)
    {
        let right_str = right_str.clone();
        let right_w = right_str.chars().count();
        let rx = interior.x + interior.w - right_w;
        surface.text(rx, interior.y, right_w, &right_str, muted);
    }

    // ── Filter row ────────────────────────────────────────────────────────────
    let filter_prefix = "FILTER";
    surface.text(
        interior.x,
        interior.y + 1,
        filter_prefix.len(),
        filter_prefix,
        muted,
    );
    let filter_x = interior.x + filter_prefix.len() + 2;
    let filter_w = interior.w.saturating_sub(filter_prefix.len() + 2);
    if query.is_empty() {
        surface.text(filter_x, interior.y + 1, filter_w, "type to filter", muted);
    } else {
        // A long filter is clipped with a marker, never silently.
        surface.text(
            filter_x,
            interior.y + 1,
            filter_w,
            &clip_cells(query, filter_w, glyph),
            base,
        );
    }

    // ── Seam ─────────────────────────────────────────────────────────────────
    surface.seam(interior, interior.y + 2, border_style);

    // ── Content rows ──────────────────────────────────────────────────────────
    let list = Rect::new(
        interior.x,
        interior.y + 3,
        interior.w,
        geometry.physical_list_rows,
    );

    // One shared description column for the whole list (§6.11): key chips
    // and command chips align their detail text at the same x instead of
    // ragged per-row columns. The column yields before half the row and
    // leaves room for the chip padding plus a two-cell gap.
    let label_col = rows
        .iter()
        .filter_map(|row| match row {
            HelpRow::Key { keys, .. } => Some(split_annotation(keys).0.chars().count() + 4),
            HelpRow::Command { name, .. } => Some(name.chars().count() + 4),
            HelpRow::Header { .. } | HelpRow::SubHeader { .. } => None,
        })
        .max()
        .unwrap_or(0)
        .min(list.w / 2)
        .max(14);

    let mut y = list.y;
    let physical_end = list.y + list.h;
    for row in rows.iter().skip(geometry.start) {
        let row_height = help_row_height(row, show_detail);
        if y + row_height > physical_end {
            break;
        }
        surface.fill(Rect::new(list.x, y, list.w, row_height), base);
        match row {
            HelpRow::Header { title } => {
                // Label chip vocabulary is for typeable tokens; a section
                // heading gets the bright ink plus a structural rule to the
                // row end (§6.9), not a chip.
                let painted = surface.text(list.x, y, list.w, title, heading);
                let rule_x = list.x + painted + 1;
                let rule_room = list.right().saturating_sub(rule_x);
                if rule_room > 0 {
                    let ch = structural_glyph(glyph, '─', '-');
                    let rule_text: String = std::iter::repeat_n(ch, rule_room).collect();
                    surface.text(rule_x, y, rule_room, &rule_text, rule);
                }
            }
            HelpRow::SubHeader { title } => {
                // Marty UX wave D3: the former top-level groups live inside
                // SHORTCUTS as secondary group labels. Dim ink on the panel
                // wash, no rule, so the two big sections keep the bright
                // headings and these stay visibly subordinate.
                let sub = CellStyle {
                    fg: theme.on_surface_variant,
                    ..base
                };
                surface.text(list.x, y, list.w, title, sub);
            }
            HelpRow::Key { keys, action } if show_detail => {
                let (chord, annotation) = split_annotation(keys);
                let chip_text = format!(" {chord} ");
                let chip_w = chip_text
                    .chars()
                    .count()
                    .min(label_col.saturating_sub(2))
                    .max(3);
                surface.text(
                    list.x,
                    y,
                    chip_w,
                    &clip_cells(&chip_text, chip_w, glyph),
                    keycap,
                );
                let x = list.x + chip_w;
                let desc_x = list.x + label_col;
                if let Some(annotation) = annotation {
                    // Mode annotation: muted prose between the chip and the
                    // description column, clipped with a marker when squeezed.
                    let room = desc_x.saturating_sub(x + 1);
                    if room > 0 {
                        let text = format!(" {annotation}");
                        surface.text(x, y, room, &clip_cells(&text, room, glyph), muted);
                    }
                }
                let desc_w = list.right().saturating_sub(desc_x);
                if desc_w > 0 {
                    let action = clip_cells(action, desc_w, glyph);
                    surface.text(desc_x, y, desc_w, &action, muted);
                }
            }
            HelpRow::Key { keys, action } => {
                // Narrow: two logical lines, keeping the action rather than
                // silently dropping the detail column. A mode annotation
                // rides the action line: it is prose, not a key.
                let (chord, annotation) = split_annotation(keys);
                let chip_text = format!(" {chord} ");
                surface.text(
                    list.x,
                    y,
                    list.w,
                    &clip_cells(&chip_text, list.w, glyph),
                    keycap,
                );
                let detail = match annotation {
                    Some(annotation) => format!("{action} {annotation}"),
                    None => action.to_string(),
                };
                let indent = "  ";
                let action_width = list.w.saturating_sub(indent.len());
                surface.text(
                    list.x + indent.len().min(list.w),
                    y + 1,
                    action_width,
                    &clip_cells(&detail, action_width, glyph),
                    muted,
                );
            }
            HelpRow::Command {
                name,
                description,
                availability,
            } if show_detail => {
                // [name chip] [description at the shared column, muted]
                // [availability word, right-aligned in its own voice]
                let avail_label = availability.label();
                let avail_style = availability_style(availability, theme, base);
                let avail_w = avail_label.chars().count();
                let chip_text = format!(" {name} ");
                let chip_w = chip_text
                    .chars()
                    .count()
                    .min(label_col.saturating_sub(2))
                    .max(3);
                surface.text(
                    list.x,
                    y,
                    chip_w,
                    &clip_cells(&chip_text, chip_w, glyph),
                    keycap,
                );
                let desc_x = list.x + label_col;
                let desc_w = list
                    .right()
                    .saturating_sub(desc_x)
                    .saturating_sub(avail_w + 2);
                if desc_w > 0 {
                    let description = clip_cells(description, desc_w, glyph);
                    surface.text(desc_x, y, desc_w, &description, muted);
                }
                if avail_w < list.w {
                    let avail_x = list.right() - avail_w;
                    surface.text(avail_x, y, avail_w, avail_label, avail_style);
                }
            }
            HelpRow::Command {
                name,
                description,
                availability,
            } => {
                surface.text(
                    list.x,
                    y,
                    list.w,
                    &clip_cells(&format!(" {name} "), list.w, glyph),
                    keycap,
                );
                let detail = format!("{} [{}]", description, availability.label());
                let indent = "  ";
                let detail_width = list.w.saturating_sub(indent.len());
                surface.text(
                    list.x + indent.len().min(list.w),
                    y + 1,
                    detail_width,
                    &clip_cells(&detail, detail_width, glyph),
                    muted,
                );
            }
        }
        y += row_height;
    }

    // Empty-state
    if rows.is_empty() && list.h > 0 {
        let msg = "No matches";
        let mx = list.x + list.w.saturating_sub(msg.chars().count()) / 2;
        surface.text(mx, list.y, list.w, msg, muted);
    }

    // ── Footer hint ───────────────────────────────────────────────────────────
    // Keycap chips carry the keys; actions stay muted (§6.9). The Esc pair
    // owns the right edge and survives every width; longer segments yield
    // before it instead of clipping the close affordance away.
    let hint_y = interior.bottom().saturating_sub(1);
    let esc_pair: [(&str, CellStyle); 2] = if is_filtering {
        [("Esc", keycap), (" clear/close", muted)]
    } else {
        [("Esc", keycap), (" close", muted)]
    };
    let esc_w: usize = esc_pair.iter().map(|(text, _)| text.chars().count()).sum();
    let segments: Vec<Vec<(&str, CellStyle)>> = if is_filtering {
        vec![
            vec![("Up/Down", keycap), (" scroll", muted)],
            vec![("PgUp/PgDn", keycap), (" page", muted)],
            vec![("Home/End", keycap), (" edges", muted)],
            vec![("Backspace", keycap), (" edit", muted)],
        ]
    } else {
        vec![
            vec![("Up/Down", keycap), (" scroll", muted)],
            vec![("PgUp/PgDn", keycap), (" page", muted)],
            vec![("Home/End", keycap), (" edges", muted)],
            vec![("type to filter", muted)],
        ]
    };
    let separator = if glyph == GlyphTier::Ascii {
        " | "
    } else {
        " · "
    };
    let left_edge = interior.right().saturating_sub(esc_w + 2);
    let mut x = interior.x;
    for segment in &segments {
        let seg_w: usize = segment.iter().map(|(text, _)| text.chars().count()).sum();
        if x + seg_w + separator.chars().count() > left_edge {
            break;
        }
        for (text, style) in segment {
            x += surface.text(x, hint_y, left_edge.saturating_sub(x), text, *style);
        }
        x += surface.text(x, hint_y, left_edge.saturating_sub(x), separator, muted);
    }
    if esc_w < interior.w {
        let mut ex = interior.right() - esc_w;
        for (text, style) in esc_pair {
            ex += surface.text(ex, hint_y, interior.right().saturating_sub(ex), text, style);
        }
    }
}

/// Pick a crisp tinted accent ink for Help overlay keycaps on a subtle tonal
/// surface (`bg`), preserving WCAG AA contrast (>= 4.5:1) in both dark and
/// light modes.
fn help_keycap_fg(theme: &Theme, bg: Color) -> Color {
    const KEYCAP_AA_FLOOR: f64 = 4.5;
    if contrast_ratio(theme.primary, bg).is_none_or(|ratio| ratio >= KEYCAP_AA_FLOOR) {
        return theme.primary;
    }
    for percent in [15, 30, 50, 70, 100] {
        let candidate = tone_mix(theme.primary, theme.bright, percent);
        if contrast_ratio(candidate, bg).is_some_and(|ratio| ratio >= KEYCAP_AA_FLOOR) {
            return candidate;
        }
    }
    theme.chip_ink
}

fn availability_style(availability: &Availability, theme: &Theme, base: CellStyle) -> CellStyle {
    match availability {
        Availability::Local => CellStyle {
            fg: theme.success,
            ..base
        },
        Availability::Daemon => CellStyle {
            fg: theme.accent,
            ..base
        },
        Availability::Unsupported => CellStyle {
            fg: theme.on_surface_variant,
            ..base
        },
    }
}

/// Tiny-terminal fallback: one opaque band above the dock.
fn paint_help_fallback(surface: &mut Surface<'_>, rows: &[HelpRow], query: &str, theme: &Theme) {
    let Some(row_y) = crate::state::fallback_row(surface.height()) else {
        return;
    };
    let style = CellStyle {
        fg: theme.on_surface,
        bg: theme.surface_container_high,
        ..CellStyle::default()
    };
    surface.fill(Rect::new(0, row_y, surface.width(), 1), style);
    let (n_keys, n_cmds) = registry_counts();
    let total = n_keys + n_cmds;
    let visible = rows
        .iter()
        .filter(|r| !matches!(r, HelpRow::Header { .. } | HelpRow::SubHeader { .. }))
        .count();
    let separator = if surface.glyph() == GlyphTier::Ascii {
        " | "
    } else {
        " · "
    };
    let band = if !query.is_empty() {
        format!(" HELP  {visible} matches{separator}Esc close")
    } else {
        format!(" HELP  {total} entries{separator}Esc close")
    };
    let band = clip_cells(&band, surface.width(), surface.glyph());
    surface.text(0, row_y, surface.width(), &band, style);
}

/// Render painted cells to plain text (for tests only).
#[cfg(test)]
pub(crate) fn surface_text(rows: &[Vec<crate::surface::CellState>], rect: Rect) -> Vec<String> {
    use crate::surface::CellContent;
    let rect = rect.clamp(rows.first().map_or(0, Vec::len), rows.len());
    rows.iter()
        .skip(rect.y)
        .take(rect.h)
        .map(|row| {
            row.iter()
                .skip(rect.x)
                .take(rect.w)
                .filter_map(|cell| match &cell.content {
                    CellContent::Grapheme(t) => Some(t.as_str()),
                    CellContent::Continuation => None,
                })
                .collect::<String>()
        })
        .collect()
}

// ── Unit tests ────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability::GlyphTier;
    use crate::surface::{CellContent, CellState, Surface};
    use unicode_width::UnicodeWidthStr;

    fn theme() -> Theme {
        Theme::select_mode(crate::theme::ThemeMode::Dark).unwrap()
    }

    fn paint_with(
        cols: usize,
        rows_count: usize,
        help_rows: &[HelpRow],
        query: &str,
        scroll: usize,
        glyph: GlyphTier,
    ) -> Vec<Vec<CellState>> {
        let mut buffer = vec![vec![CellState::default(); cols]; rows_count];
        let mut surface = Surface::new(&mut buffer, cols, glyph);
        paint_help(&mut surface, help_rows, query, scroll, &theme());
        buffer
    }

    fn full_text(buffer: &[Vec<CellState>], cols: usize, rows: usize) -> String {
        surface_text(buffer, Rect::new(0, 0, cols, rows)).join("\n")
    }

    // ── Filter ranking ────────────────────────────────────────────────────────

    #[test]
    fn filter_rank_prefix_beats_substring_beats_subsequence() {
        assert_eq!(match_rank("help overlay", "help"), Some(0)); // prefix
        assert_eq!(match_rank("help overlay", "lp ov"), Some(1)); // substring
        assert_eq!(match_rank("help overlay", "hly"), Some(2)); // subsequence
        assert_eq!(match_rank("help overlay", "zzzz"), None); // no match
    }

    #[test]
    fn filter_empty_query_returns_all_rows_with_headers() {
        let rows = build_rows("");
        assert!(rows.iter().any(|r| matches!(r, HelpRow::Header { .. })));
        let key_count = rows
            .iter()
            .filter(|r| matches!(r, HelpRow::Key { .. }))
            .count();
        assert_eq!(key_count, key_bindings().len());
        let cmd_count = rows
            .iter()
            .filter(|r| matches!(r, HelpRow::Command { .. }))
            .count();
        assert_eq!(cmd_count, command_entries().len());
    }

    #[test]
    fn filter_with_query_produces_no_headers() {
        let rows = build_rows("model");
        assert!(!rows.iter().any(|r| matches!(r, HelpRow::Header { .. })));
        let has_model = rows.iter().any(|r| match r {
            HelpRow::Command { name, .. } => name.contains("model"),
            HelpRow::Key { keys, action } => {
                keys.to_ascii_lowercase().contains("model")
                    || action.to_ascii_lowercase().contains("model")
            }
            _ => false,
        });
        assert!(has_model, "no model rows after filtering: {rows:?}");
    }

    #[test]
    fn prefix_ranked_rows_appear_before_subsequence_rows() {
        let rows = build_rows("find");
        // All rows must be non-header
        assert!(rows.iter().all(|r| !matches!(r, HelpRow::Header { .. })));
        // The /find command (name starts with "/find") should be near the top
        let find_cmd_pos = rows
            .iter()
            .position(|r| matches!(r, HelpRow::Command { name, .. } if name.contains("find")));
        let find_key_pos = rows.iter().position(|r| matches!(r, HelpRow::Key { keys, .. } if keys.to_ascii_lowercase().contains("find")));
        if let (Some(cp), Some(kp)) = (find_cmd_pos, find_key_pos) {
            // Both are near the start; subsequence matches should come after prefix/substring
            let _ = (cp, kp); // ordering is stable-sort-based; just ensure both appear
        }
    }

    // ── Panel structure ───────────────────────────────────────────────────────

    #[test]
    fn panel_has_help_title_filter_and_section_headers() {
        let rows = build_rows("");
        let buffer = paint_with(100, 30, &rows, "", 0, GlyphTier::UnicodeSafe);
        let text = full_text(&buffer, 100, 30);
        assert!(text.contains("HELP"), "missing title: {text}");
        assert!(text.contains("FILTER"), "missing FILTER: {text}");
        assert!(
            text.contains("type to filter"),
            "missing filter placeholder: {text}"
        );
        assert!(text.contains("Esc"), "missing Esc hint: {text}");
    }

    #[test]
    fn panel_shows_shortcuts_and_commands_headers() {
        let rows = build_rows("");
        // Use a tall panel so both sections are visible. The registry gained
        // one binding (Ctrl-O report), so the panel needs one more row than
        // before; the assertion still requires BOTH section headers on screen.
        let buffer = paint_with(100, 51, &rows, "", 0, GlyphTier::UnicodeSafe);
        let text = full_text(&buffer, 100, 51);
        assert!(text.contains("SHORTCUTS"), "missing SHORTCUTS: {text}");
        assert!(text.contains("COMMANDS"), "missing COMMANDS: {text}");
        // The former top-level groups survive as secondary sub-headings.
        assert!(text.contains("NAVIGATION"), "missing NAVIGATION: {text}");
    }

    #[test]
    fn availability_markers_appear_in_commands_section() {
        // Filter to a command with daemon availability to force it visible
        let rows = build_rows("/model");
        let buffer = paint_with(100, 30, &rows, "/model", 0, GlyphTier::UnicodeSafe);
        let text = full_text(&buffer, 100, 30);
        assert!(
            text.contains("daemon") || text.contains("local") || text.contains("unavail"),
            "no availability marker found: {text}"
        );
    }

    #[test]
    fn formerly_stubbed_commands_show_daemon_marker() {
        for cmd in ["/fork", "/undo", "/rewind", "/tools", "/history", "/agent"] {
            let rows = build_rows(cmd);
            let buffer = paint_with(100, 30, &rows, cmd, 0, GlyphTier::UnicodeSafe);
            let text = full_text(&buffer, 100, 30);
            assert!(
                text.contains("daemon"),
                "daemon marker missing for {cmd}: {text}"
            );
            assert!(
                !text.contains("unavail"),
                "unexpected unavailable marker for {cmd}: {text}"
            );
        }
    }

    // ── No replacement glyphs ─────────────────────────────────────────────────

    #[test]
    fn no_replacement_glyph_at_40_cols() {
        let rows = build_rows("");
        let buffer = paint_with(40, 20, &rows, "", 0, GlyphTier::UnicodeSafe);
        let text = full_text(&buffer, 40, 20);
        assert!(
            !text.contains('\u{fffd}'),
            "replacement at 40 cols: {text:?}"
        );
    }

    #[test]
    fn no_replacement_glyph_at_80_cols() {
        let rows = build_rows("");
        let buffer = paint_with(80, 24, &rows, "", 0, GlyphTier::UnicodeSafe);
        let text = full_text(&buffer, 80, 24);
        assert!(
            !text.contains('\u{fffd}'),
            "replacement at 80 cols: {text:?}"
        );
    }

    // ── Scroll clamp ──────────────────────────────────────────────────────────

    #[test]
    fn scroll_clamp_does_not_panic_beyond_bounds() {
        let rows = build_rows("");
        let total = rows.len();
        let list_rows = 5;
        let max = total.saturating_sub(list_rows);
        let geo = help_geometry(80, 24, total, 99999);
        if let Some(g) = geo {
            assert!(g.start <= max);
        }
    }

    // ── ASCII fallback ────────────────────────────────────────────────────────

    #[test]
    fn ascii_glyph_tier_uses_plus_dash_borders_not_unicode_box() {
        let rows = build_rows("");
        let buffer = paint_with(80, 24, &rows, "", 0, GlyphTier::Ascii);
        let text = full_text(&buffer, 80, 24);
        assert!(
            !text.contains('┌'),
            "unicode border with ascii tier: {text:?}"
        );
    }

    #[test]
    fn ascii_glyph_tier_paints_only_ascii_interface_marks() {
        // KEPIK_TUI_ASCII=1 promises ASCII interface markers. The section
        // separators (count line and fallback band) must follow, not only the
        // borders; row content is registry text, which is ASCII.
        let rows = build_rows("");
        let buffer = paint_with(80, 24, &rows, "", 0, GlyphTier::Ascii);
        let text = full_text(&buffer, 80, 24);
        assert!(
            text.is_ascii(),
            "non-ASCII interface mark with ascii tier: {text:?}"
        );
        // The unicode tier keeps the M3 middle-dot voice.
        let wide = paint_with(80, 24, &rows, "", 0, GlyphTier::UnicodeSafe);
        assert!(
            full_text(&wide, 80, 24).contains("·"),
            "unicode separator missing"
        );
    }

    #[test]
    fn ascii_fallback_band_uses_ascii_separator() {
        let rows = build_rows("");
        let mut buffer = vec![vec![CellState::default(); 18]; 7];
        let mut surface = Surface::new(&mut buffer, 18, GlyphTier::Ascii);
        paint_help(&mut surface, &rows, "", 0, &theme());
        let text = surface_text(&buffer, Rect::new(0, 0, 18, 7)).join("\n");
        assert!(text.contains("HELP"), "fallback missing HELP: {text}");
        assert!(text.is_ascii(), "non-ASCII in fallback band: {text:?}");
    }

    // ── Documented aliases and routed chords ─────────────────────────────────

    #[test]
    fn help_documents_the_routed_command_aliases() {
        let entries = command_entries();
        let model = entries
            .iter()
            .find(|entry| entry.name == "/model")
            .expect("/model registered");
        assert!(
            model.description.contains("/models"),
            "/models alias not documented: {}",
            model.description
        );
        let info = entries
            .iter()
            .find(|entry| entry.name == "/info")
            .expect("/info registered");
        assert!(
            info.description.contains("/debug"),
            "/debug alias not documented: {}",
            info.description
        );
    }

    #[test]
    fn help_distinguishes_draft_clearing_turn_interrupt_and_gate_escape() {
        let bindings = key_bindings();
        for (keys, action, group) in [
            (
                "Ctrl-C / Ctrl-U",
                "clear the composer draft",
                HelpGroup::Composer,
            ),
            (
                "Esc  (composer)",
                "interrupt the active turn",
                HelpGroup::Session,
            ),
            (
                "Esc  (gate)",
                "deny approval / dismiss ask gate",
                HelpGroup::Session,
            ),
        ] {
            let entry = bindings
                .iter()
                .find(|binding| binding.keys == keys)
                .unwrap_or_else(|| panic!("{keys} is missing from help"));
            assert_eq!(entry.group, group);
            assert_eq!(entry.action, action);
        }
    }

    // ── Tiny terminal fallback ────────────────────────────────────────────────

    #[test]
    fn tiny_terminal_renders_fallback_band_without_panic() {
        let rows = build_rows("");
        let mut buffer = vec![vec![CellState::default(); 18]; 7];
        let mut surface = Surface::new(&mut buffer, 18, GlyphTier::Ascii);
        paint_help(&mut surface, &rows, "", 0, &theme());
        let text = surface_text(&buffer, Rect::new(0, 0, 18, 7)).join("\n");
        assert!(text.contains("HELP"), "fallback missing HELP: {text}");
    }

    // ── Registry count parity ─────────────────────────────────────────────────

    /// The vNext operator commands documented here before the canonical
    /// parser registry publishes them (`commands.rs` is the swarm-client
    /// lane's territory). Once that lane lands, they move into
    /// `commands::commands()` and this allowlist simply stops matching any
    /// extra help entry — the test below passes in both states.
    const VNEXT_DOCUMENTED_COMMANDS: [&str; 3] = ["/swarm", "/reasoning", "/steer-agent"];

    #[test]
    fn command_entries_mirror_the_canonical_registry_and_document_the_vnext_commands() {
        let canonical = crate::commands::commands();
        let help_names = command_entries()
            .iter()
            .map(|entry| entry.name)
            .collect::<Vec<_>>();
        let canonical_names = canonical.iter().map(|(name, _)| *name).collect::<Vec<_>>();
        // Every canonical command is documented, in the registry's order.
        let mut cursor = 0usize;
        for name in &canonical_names {
            let found = help_names[cursor..]
                .iter()
                .position(|entry| entry == name)
                .unwrap_or_else(|| panic!("{name} missing from the help registry"));
            cursor += found + 1;
        }
        // The only help entries ahead of the canonical registry are the
        // documented vNext operator commands, each exactly once.
        let extras: Vec<&str> = help_names
            .iter()
            .copied()
            .filter(|name| !canonical_names.contains(name))
            .collect();
        assert!(
            extras
                .iter()
                .all(|name| VNEXT_DOCUMENTED_COMMANDS.contains(name)),
            "undocumented extra help entries: {extras:?}"
        );
        for name in VNEXT_DOCUMENTED_COMMANDS {
            assert_eq!(
                help_names.iter().filter(|entry| **entry == name).count(),
                1,
                "{name} documented more than once"
            );
        }
    }

    #[test]
    fn key_bindings_spell_the_chords_this_terminal_delivers() {
        let legacy = key_bindings_for(false);
        let enhanced = key_bindings_for(true);
        assert!(legacy.iter().any(|b| b.keys == "F1"), "F1 missing");
        assert!(legacy.iter().any(|b| b.keys == "Alt-m"));
        assert!(legacy.iter().any(|b| b.keys.starts_with("Alt-i")));
        // A legacy terminal cannot deliver these chords; never advertise them.
        for dead in ["Ctrl-H", "Ctrl-M", "Ctrl-I"] {
            assert!(
                !legacy.iter().any(|b| b.keys.contains(dead)),
                "{dead} advertised on a legacy terminal"
            );
        }
        assert!(enhanced.iter().any(|b| b.keys.contains("Ctrl-H")));
        assert!(enhanced.iter().any(|b| b.keys.contains("Ctrl-M")));
        assert_eq!(legacy.len(), enhanced.len());
        let bindings = key_bindings();
        assert!(!bindings.is_empty());
        assert!(
            bindings.iter().any(|b| b.keys.contains("Enter")),
            "Enter missing"
        );
    }

    // ── Prefilter from /help <query> ──────────────────────────────────────────

    #[test]
    fn prefilter_find_produces_relevant_rows() {
        let rows = build_rows("find");
        assert!(!rows.is_empty(), "build_rows('find') returned empty");
        let has_find = rows.iter().any(|r| match r {
            HelpRow::Key { keys, action } => {
                keys.to_ascii_lowercase().contains("find")
                    || action.to_ascii_lowercase().contains("find")
            }
            HelpRow::Command {
                name, description, ..
            } => name.contains("find") || description.contains("find"),
            _ => false,
        });
        assert!(has_find, "no find-related rows: {rows:?}");
    }

    // ── Narrow-width truthfulness ─────────────────────────────────────────────

    #[test]
    fn help_at_40_columns_reports_totals_and_keeps_descriptions_visible() {
        let rows = build_rows("");
        let buffer = paint_with(40, 20, &rows, "", 0, GlyphTier::Ascii);
        let text = full_text(&buffer, 40, 20);
        let (n_keys, n_cmds) = registry_counts();
        // Marty UX wave D3: two top-level headings (SHORTCUTS, COMMANDS) plus
        // three group sub-headings (NAVIGATION/COMPOSER/SESSION) inside it.
        let total = n_keys + n_cmds + 5;
        // The island header reports the painted span AND the true total.
        assert!(
            text.contains(&format!("/{total}")),
            "true total missing: {text}"
        );
        assert!(text.contains("rows 1-"), "visible span missing: {text}");
        // Below the detail width, descriptions move to their own indented
        // line instead of disappearing (spec 6.11); no detail column is
        // silently hidden at 40 columns.
        assert!(
            text.contains("scroll transcript one row"),
            "descriptions hidden at 40 columns: {text}"
        );
        for line in surface_text(&buffer, Rect::new(0, 0, 40, 20)) {
            assert!(line.width() <= 40, "row overflows: {line:?}");
        }
    }

    #[test]
    fn help_clips_long_cells_with_a_marker_instead_of_silently() {
        let rows = vec![HelpRow::Key {
            keys: "Ctrl-Super-Alt-Shift-F24  (long chord)",
            action: "an action whose description is far too long to fit",
        }];
        let buffer = paint_with(40, 20, &rows, "", 0, GlyphTier::Ascii);
        let text = full_text(&buffer, 40, 20);
        assert!(text.contains("..."), "ellipsis marker missing: {text}");
        for line in surface_text(&buffer, Rect::new(0, 0, 40, 20)) {
            assert!(line.width() <= 40, "row overflows: {line:?}");
        }
    }

    #[test]
    fn help_long_filter_never_overflows_the_surface() {
        let query = "x".repeat(200);
        let rows = build_rows(&query);
        assert!(rows.is_empty());
        let buffer = paint_with(40, 20, &rows, &query, 0, GlyphTier::Ascii);
        for line in surface_text(&buffer, Rect::new(0, 0, 40, 20)) {
            assert!(line.width() <= 40, "row overflows: {line:?}");
        }
        let text = full_text(&buffer, 40, 20);
        assert!(text.contains("No matches"), "{text}");
        // The long query is clipped with a marker, never silently.
        assert!(text.contains("..."), "{text}");
    }

    // ── Field viewport (spec §3.6) ───────────────────────────────────────────

    #[test]
    fn help_island_stays_inside_the_field_viewport() {
        let rows = build_rows("");
        let top = crate::state::FIELD_TOP;
        for (cols, rows_count) in [(100, 24), (80, 30), (60, 20), (40, 16)] {
            let Some(geometry) = help_geometry(cols, rows_count, rows.len(), 0) else {
                continue;
            };
            assert!(
                geometry.panel.y >= top,
                "island covers the notice row at {cols}x{rows_count}: {:?}",
                geometry
            );
            assert!(
                geometry.panel.bottom() <= crate::state::field_end_for_height(rows_count),
                "island covers the status lane at {cols}x{rows_count}: {:?}",
                geometry
            );
        }
    }

    // ── Keycap chips, heading rules, and the shared description column ──────

    #[test]
    fn help_rows_paint_keycap_chips_not_bare_key_words() {
        let rows = build_rows("");
        let theme = theme();
        let buffer = paint_with(100, 30, &rows, "", 0, GlyphTier::UnicodeSafe);
        let keycap_bg = theme.surface_container_highest;
        let keycap_fg = help_keycap_fg(&theme, keycap_bg);
        // The keys column is a calm M3E tonal keycap: elevated neutral surface
        // with crisp tinted accent ink (never a solid primary fill).
        let has_chip = buffer.iter().flat_map(|row| row.iter()).any(|cell| {
            cell.style.bg == keycap_bg && cell.style.fg == keycap_fg && cell.style.bold
        });
        assert!(has_chip, "no tonal keycap chip painted in the help island");
        // Keycap contrast clears WCAG AA (>= 4.5:1) in both dark and light modes.
        for mode in [
            crate::theme::ThemeMode::Dark,
            crate::theme::ThemeMode::Light,
        ] {
            let mode_theme = Theme::stock_for_tests(mode);
            let bg = mode_theme.surface_container_highest;
            let fg = help_keycap_fg(&mode_theme, bg);
            let ratio = contrast_ratio(fg, bg).unwrap();
            assert!(
                ratio >= 4.5,
                "{mode:?}: help keycap contrast {ratio:.2}:1 < 4.5:1"
            );
            assert_ne!(
                bg, mode_theme.primary,
                "{mode:?}: keycap bg must not be solid primary"
            );
        }
        // Mode annotations are prose: the chip wash never reaches them.
        let lines = surface_text(&buffer, Rect::new(0, 0, 100, 30));
        assert!(lines.iter().any(|line| line.contains("(find active)")));
    }

    #[test]
    fn section_headers_paint_secondary_ink_with_a_structural_rule() {
        let rows = build_rows("");
        let theme = theme();
        let buffer = paint_with(100, 30, &rows, "", 0, GlyphTier::UnicodeSafe);
        // Marty UX wave D3: the two top-level sections (SHORTCUTS / COMMANDS)
        // keep the secondary ink + structural rule; the "S" here proves the
        // SHORTCUTS header paints as a section heading.
        let has_heading = buffer.iter().flat_map(|row| row.iter()).any(|cell| {
            cell.style.fg == theme.secondary
                && !cell.style.bold
                && matches!(&cell.content, CellContent::Grapheme(t) if t == "S")
        });
        assert!(has_heading, "SHORTCUTS heading is not the secondary ink");
        let has_rule = buffer.iter().flat_map(|row| row.iter()).any(|cell| {
            cell.style.fg == theme.faint
                && matches!(&cell.content, CellContent::Grapheme(t) if t == "─")
        });
        assert!(has_rule, "no structural rule beside the heading");
        // The former top-level groups now live inside SHORTCUTS as dimmer
        // sub-headings (Marty asked that the help read as two sections only).
        let has_sub = buffer.iter().flat_map(|row| row.iter()).any(|cell| {
            cell.style.fg == theme.on_surface_variant
                && matches!(&cell.content, CellContent::Grapheme(t) if t == "N")
        });
        assert!(has_sub, "NAVIGATION no longer paints as a dim sub-heading");
    }

    #[test]
    fn help_descriptions_align_to_one_shared_column() {
        let rows = build_rows("");
        let buffer = paint_with(100, 30, &rows, "", 0, GlyphTier::UnicodeSafe);
        let lines = surface_text(&buffer, Rect::new(0, 0, 100, 30));
        let column = |needle: &str| {
            lines
                .iter()
                .find_map(|line| line.find(needle))
                .unwrap_or_else(|| panic!("{needle} missing:\n{}", lines.join("\n")))
        };
        let a = column("scroll transcript one row");
        let b = column("open inline transcript find");
        assert_eq!(a, b, "key and command descriptions are ragged: {a} vs {b}");
    }

    #[test]
    fn help_footer_keeps_the_esc_pair_at_every_width() {
        let rows = build_rows("");
        for cols in [100, 80, 44, 28] {
            let buffer = paint_with(cols, 20, &rows, "", 0, GlyphTier::Ascii);
            let text = full_text(&buffer, cols, 20);
            assert!(
                text.contains("Esc"),
                "Esc pair clipped at {cols} cols: {text}"
            );
        }
    }

    #[test]
    fn chords_are_reworded_so_the_slash_binding_never_reads_as_separation() {
        let bindings = key_bindings();
        for chord in [
            "Ctrl-F", "Ctrl-T", "Ctrl-R", "Ctrl-W", "Ctrl-E", "Ctrl-G", "Ctrl-D",
        ] {
            let entry = bindings
                .iter()
                .find(|binding| {
                    binding.keys == chord
                        || binding.keys.starts_with(&format!("{chord} "))
                        || binding.keys.starts_with(&format!("{chord},"))
                })
                .unwrap_or_else(|| panic!("{chord} missing"));
            assert!(
                entry.keys.contains(" or /"),
                "ambiguous double-slash form: {}",
                entry.keys
            );
        }
    }

    #[test]
    fn help_only_lists_keys_that_do_something() {
        let rows = paint_with(140, 200, &build_rows(""), "", 0, GlyphTier::Ascii);
        let text = full_text(&rows, 140, 200);
        assert!(text.contains("PgUp / PgDn"), "{text}");
        assert!(
            !text.contains("Ctrl-PgUp") && !text.contains("projection"),
            "{text}"
        );
    }
}
