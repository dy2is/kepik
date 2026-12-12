//! Terminal capability detection for the TUI.

use crossterm::style::Color;

/// Detect the conventional 256-color TERM spellings, including multiplexer
/// suffixes such as `screen-256color` and `tmux-256color`.
fn is_ansi256_term(term: &str) -> bool {
    let term = term.trim().to_ascii_lowercase();
    term == "xterm-256color" || term.ends_with("-256color")
}

/// GNU screen spellings (`screen`, `screen-256color`,
/// `screen.xterm-256color`). NOT tmux: tmux advertises 24-bit passthrough
/// itself (setting `COLORTERM` in its panes when the `RGB`/`Tc` feature is
/// enabled), while a GNU screen session has no verified 24-bit path —
/// typically the outer `COLORTERM` that `ssh` forwarded leaks in through the
/// remote shell.
fn is_gnu_screen_term(term: &str) -> bool {
    let term = term.trim().to_ascii_lowercase();
    term == "screen" || term.starts_with("screen-") || term.starts_with("screen.")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ColorTier {
    Monochrome,
    Ansi16,
    Ansi256,
    TrueColor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlyphTier {
    Ascii,
    UnicodeSafe,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutTier {
    Tiny,
    Compact,
    Regular,
}

/// Per-frame density band, computed from the live frame size (design spec
/// §3.5). The startup [`CapabilityProfile::layout`] stays a startup fact for
/// surfaces that need it, but rendering must read the live band so a resize
/// moves every surface together and a frame can never mix treatments.
///
/// Bands per spec: >= 120 `Regular`, 80-119 `Medium` (the spec's unnamed
/// full-dock band), 60-79 `Compact`, 20-59 `Minimal`, < 20 (or fewer than 8
/// rows, which cannot host the chrome) `Recovery`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutBand {
    Recovery,
    Minimal,
    Compact,
    Medium,
    Regular,
}

impl LayoutBand {
    pub fn live(cols: u16, rows: u16) -> Self {
        if cols < 20 || rows < 8 {
            Self::Recovery
        } else if cols < 60 {
            Self::Minimal
        } else if cols < 80 {
            Self::Compact
        } else if cols < 120 {
            Self::Medium
        } else {
            Self::Regular
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CapabilityProfile {
    pub color: ColorTier,
    pub glyph: GlyphTier,
    pub layout: LayoutTier,
    pub alternate_screen: bool,
}

/// Explicit color-tier signals for [`color_tier`], kept apart from
/// [`CapabilityProfile::detect`] so the negotiation for a remote (SSH/tmux/
/// screen) environment is testable without mutating the process environment.
#[derive(Debug, Clone, Copy, Default)]
pub struct ColorSignals<'a> {
    /// `NO_COLOR` is present (presence-based), or `KEPIK_ANSI=0`.
    pub color_disabled: bool,
    /// `TERM`.
    pub term: Option<&'a str>,
    /// `COLORTERM`.
    pub colorterm: Option<&'a str>,
    /// Whether stdout is a terminal.
    pub stdout_is_tty: bool,
    /// `KEPIK_TUI_TRUECOLOR`: exact `"1"` keeps a 24-bit claim even through a
    /// multiplexer the user has verified, exact `"0"` never claims 24-bit;
    /// any other value leaves negotiation unchanged (KEPIK_TUI_* convention).
    pub truecolor_override: Option<&'a str>,
}

/// Negotiate the color tier for one terminal.
///
/// The base rule is the classic one: a `COLORTERM` claiming truecolor wins,
/// then `TERM`-implied 24-bit (`*-direct`), then the 256-color TERM spellings,
/// then 16 colors. On top of that sits one fail-closed rule for remote
/// sessions: a 24-bit claim must never outrun what the multiplexer between
/// the client and the terminal can carry. `ssh` forwards `TERM` but usually
/// not `COLORTERM`, and when it does forward `COLORTERM` into a GNU screen
/// session the outer claim says nothing about what screen passes through —
/// emitting 24-bit SGR there is the garbled-colors failure mode. GNU screen
/// spellings are therefore capped at what their own TERM advertises;
/// tmux spellings keep the claim because tmux reports its own 24-bit support
/// through `COLORTERM`.
pub fn color_tier(signals: ColorSignals<'_>) -> ColorTier {
    let term = signals.term.map(str::trim);
    let term_is_dumb = term.is_some_and(|value| value.eq_ignore_ascii_case("dumb"));
    if !signals.stdout_is_tty || signals.color_disabled || term_is_dumb {
        return ColorTier::Monochrome;
    }
    let truecolor_claim = signals.colorterm.is_some_and(|value| {
        let value = value.to_ascii_lowercase();
        value.contains("truecolor") || value.contains("24bit")
    }) || term
        .is_some_and(|value| value.to_ascii_lowercase().contains("direct"));
    let palette_tier = if term.is_some_and(is_ansi256_term) {
        ColorTier::Ansi256
    } else {
        ColorTier::Ansi16
    };
    let tier = if truecolor_claim {
        ColorTier::TrueColor
    } else {
        palette_tier
    };
    match signals.truecolor_override {
        // A verified 24-bit path: keep the claim even through a multiplexer.
        Some("1") => tier,
        // Never claim 24-bit, whatever COLORTERM says.
        Some("0") => tier.min(palette_tier),
        // Cap an unverified GNU screen session at what TERM advertises.
        _ => {
            if term.is_some_and(is_gnu_screen_term) {
                tier.min(palette_tier)
            } else {
                tier
            }
        }
    }
}

impl CapabilityProfile {
    /// Adapt a color to the terminal's negotiated color tier.
    ///
    /// The ANSI palettes are the conventional xterm palettes. Terminals may
    /// customize these entries, so this is necessarily an approximation.
    pub fn color(&self, color: Color) -> Color {
        if color == Color::Reset {
            return Color::Reset;
        }
        match self.color {
            ColorTier::Monochrome => Color::Reset,
            ColorTier::TrueColor => color,
            ColorTier::Ansi16 => {
                let (index, _) = nearest_palette_index(rgb(color), &ANSI16_RGB);
                ANSI16_COLORS[index]
            }
            ColorTier::Ansi256 => {
                let (index, _) = nearest_palette_index(rgb(color), &XTERM_256_RGB);
                Color::AnsiValue(index as u8)
            }
        }
    }

    /// Return whether environment policy disables terminal colors.
    ///
    /// `NO_COLOR` is presence-based and always wins. `KEPIK_ANSI` only
    /// disables color when it is exactly `"0"`; all other values leave
    /// negotiated terminal capability unchanged.
    pub fn color_disabled(no_color: bool, kern_ansi: Option<&str>) -> bool {
        no_color || kern_ansi == Some("0")
    }

    pub fn detect(
        no_color: bool,
        term: Option<&str>,
        colorterm: Option<&str>,
        stdout_is_tty: bool,
        cols: u16,
        rows: u16,
        unicode_locale: bool,
    ) -> Self {
        let truecolor_override = std::env::var("KEPIK_TUI_TRUECOLOR").ok();
        let color = color_tier(ColorSignals {
            color_disabled: no_color,
            term,
            colorterm,
            stdout_is_tty,
            truecolor_override: truecolor_override.as_deref(),
        });
        let term = term.map(str::trim);
        let term_is_dumb = term.is_some_and(|value| value.eq_ignore_ascii_case("dumb"));

        let glyph = if term_is_dumb || !unicode_locale {
            GlyphTier::Ascii
        } else {
            GlyphTier::UnicodeSafe
        };
        let layout = if cols < 20 || rows < 8 {
            LayoutTier::Tiny
        } else if cols < 60 || rows < 16 {
            LayoutTier::Compact
        } else {
            LayoutTier::Regular
        };

        Self {
            color,
            glyph,
            layout,
            alternate_screen: stdout_is_tty && !term_is_dumb && layout != LayoutTier::Tiny,
        }
    }
}

/// Explicit environment signals for DEC 2026 synchronized-output support
/// (M3 Expressive rank 3). Detection is capability-based, never a terminal
/// version floor: the blueprint's "tmux 3.7+" claim was unsupported, so under
/// tmux the caller verifies the `sync` termfeature (tmux's own reported
/// support for synchronized updates) and degrades to off when it cannot be
/// verified. Unknown terminals degrade to off — DEC 2026 wrapping is an
/// optimization, never a requirement.
#[derive(Debug, Clone, Copy, Default)]
pub struct SyncOutputSignals<'a> {
    /// `KEPIK_TUI_SYNC_OUTPUT`: exact `"1"` forces on, exact `"0"` forces off;
    /// any other value leaves detection unchanged (KEPIK_TUI_* convention).
    pub override_value: Option<&'a str>,
    /// `TMUX` is set (the client runs inside a tmux pane).
    pub in_tmux: bool,
    /// Verified tmux `sync` termfeature: `Some(true)` only when a tmux query
    /// positively reported synchronized-update support; `None` = unknown.
    pub tmux_sync: Option<bool>,
    /// `TERM`.
    pub term: Option<&'a str>,
    /// `TERM_PROGRAM`.
    pub term_program: Option<&'a str>,
    /// `KITTY_WINDOW_ID` is set.
    pub kitty: bool,
    /// `WEZTERM_PANE` is set.
    pub wezterm: bool,
    /// `GHOSTTY_RESOURCES_DIR` is set.
    pub ghostty: bool,
}

/// Whether DEC 2026 synchronized-output (BSU/ESU) wrapping may be emitted for
/// this terminal. Pure and deterministic so the policy is unit-testable; the
/// motion policy's deterministic gate is applied separately by the caller.
pub fn synchronized_output_supported(signals: SyncOutputSignals<'_>) -> bool {
    match signals.override_value {
        Some("0") => return false,
        Some("1") => return true,
        _ => {}
    }
    if signals.in_tmux {
        // No tmux version floor is assumed: enable only when tmux itself
        // positively reports the `sync` termfeature; otherwise degrade.
        return signals.tmux_sync == Some(true);
    }
    let term = signals.term.unwrap_or_default().to_ascii_lowercase();
    let term_program = signals
        .term_program
        .unwrap_or_default()
        .to_ascii_lowercase();
    signals.kitty
        || term.contains("kitty")
        || signals.wezterm
        || term_program == "wezterm"
        || signals.ghostty
        || term_program == "ghostty"
        || term.starts_with("foot")
        || term_program == "contour"
        || term == "alacritty"
        || term_program == "alacritty"
}

/// Explicit environment signals for any-motion mouse tracking (M3 Expressive
/// rank 5). Hover state layers require DEC 1003 any-motion reports: Alacritty
/// implements 1000/1002/1004/1006/2026 but NOT 1003, so a pointer at rest
/// never reports its position there and hover must stay off. Focus/selection
/// state layers NEVER depend on this capability. Unknown terminals degrade
/// to off — hover is an enhancement, never a requirement.
#[derive(Debug, Clone, Copy, Default)]
pub struct MouseHoverSignals<'a> {
    /// `KEPIK_TUI_MOUSE_HOVER`: exact `"1"` forces on, exact `"0"` forces off;
    /// any other value leaves detection unchanged (KEPIK_TUI_* convention).
    pub override_value: Option<&'a str>,
    /// `TMUX` is set: any-motion passthrough is unreliable, degrade to off.
    pub in_tmux: bool,
    /// `TERM`.
    pub term: Option<&'a str>,
    /// `TERM_PROGRAM`.
    pub term_program: Option<&'a str>,
    /// `KITTY_WINDOW_ID` is set.
    pub kitty: bool,
    /// `WEZTERM_PANE` is set.
    pub wezterm: bool,
    /// `GHOSTTY_RESOURCES_DIR` is set.
    pub ghostty: bool,
}

/// Whether the terminal reports any-motion mouse moves (DEC 1003), so hover
/// state layers may track the pointer. Pure and deterministic; the motion
/// policy's deterministic gate is applied separately by the caller.
pub fn any_motion_mouse_supported(signals: MouseHoverSignals<'_>) -> bool {
    match signals.override_value {
        Some("0") => return false,
        Some("1") => return true,
        _ => {}
    }
    if signals.in_tmux {
        return false;
    }
    let term = signals.term.unwrap_or_default().to_ascii_lowercase();
    let term_program = signals
        .term_program
        .unwrap_or_default()
        .to_ascii_lowercase();
    // Alacritty: 1000/1002/1004/1006/2026 only — NO 1003 any-motion.
    if term == "alacritty" || term_program == "alacritty" {
        return false;
    }
    signals.kitty
        || term.contains("kitty")
        || signals.wezterm
        || term_program == "wezterm"
        || signals.ghostty
        || term_program == "ghostty"
        || term.starts_with("foot")
        || term_program == "contour"
        // Plain `xterm` is real xterm (1003 since patch 277). The generic
        // `xterm-256color` spelling is AMBIGUOUS — Alacritty users often set
        // it and Alacritty exports no TERM_PROGRAM — so it degrades to off;
        // KEPIK_TUI_MOUSE_HOVER=1 forces hover on for those setups.
        || term == "xterm"
}

const ANSI16_COLORS: [Color; 16] = [
    Color::Black,
    Color::DarkRed,
    Color::DarkGreen,
    Color::DarkYellow,
    Color::DarkBlue,
    Color::DarkMagenta,
    Color::DarkCyan,
    Color::Grey,
    Color::DarkGrey,
    Color::Red,
    Color::Green,
    Color::Yellow,
    Color::Blue,
    Color::Magenta,
    Color::Cyan,
    Color::White,
];

const ANSI16_RGB: [(u8, u8, u8); 16] = [
    (0, 0, 0),
    (128, 0, 0),
    (0, 128, 0),
    (128, 128, 0),
    (0, 0, 128),
    (128, 0, 128),
    (0, 128, 128),
    (192, 192, 192),
    (128, 128, 128),
    (255, 0, 0),
    (0, 255, 0),
    (255, 255, 0),
    (0, 0, 255),
    (255, 0, 255),
    (0, 255, 255),
    (255, 255, 255),
];

const fn xterm_component(value: usize) -> u8 {
    match value {
        0 => 0,
        value => (55 + value * 40) as u8,
    }
}

const fn xterm_rgb(index: usize) -> (u8, u8, u8) {
    match index {
        0..=15 => ANSI16_RGB[index],
        16..=231 => {
            let index = index - 16;
            (
                xterm_component(index / 36),
                xterm_component((index / 6) % 6),
                xterm_component(index % 6),
            )
        }
        index => {
            let value = (8 + (index - 232) * 10) as u8;
            (value, value, value)
        }
    }
}

const XTERM_256_RGB: [(u8, u8, u8); 256] = {
    let mut palette = [(0, 0, 0); 256];
    let mut index = 0;
    while index < 256 {
        palette[index] = xterm_rgb(index);
        index += 1;
    }
    palette
};

fn rgb(color: Color) -> (u8, u8, u8) {
    match color {
        Color::Reset => (0, 0, 0),
        Color::Black => ANSI16_RGB[0],
        Color::DarkRed => ANSI16_RGB[1],
        Color::DarkGreen => ANSI16_RGB[2],
        Color::DarkYellow => ANSI16_RGB[3],
        Color::DarkBlue => ANSI16_RGB[4],
        Color::DarkMagenta => ANSI16_RGB[5],
        Color::DarkCyan => ANSI16_RGB[6],
        Color::Grey => ANSI16_RGB[7],
        Color::DarkGrey => ANSI16_RGB[8],
        Color::Red => ANSI16_RGB[9],
        Color::Green => ANSI16_RGB[10],
        Color::Yellow => ANSI16_RGB[11],
        Color::Blue => ANSI16_RGB[12],
        Color::Magenta => ANSI16_RGB[13],
        Color::Cyan => ANSI16_RGB[14],
        Color::White => ANSI16_RGB[15],
        Color::AnsiValue(index) => xterm_rgb(index as usize),
        Color::Rgb { r, g, b } => (r, g, b),
    }
}

fn nearest_palette_index(color: (u8, u8, u8), palette: &[(u8, u8, u8)]) -> (usize, u32) {
    palette
        .iter()
        .enumerate()
        .map(|(index, &(r, g, b))| {
            let distance = [color.0, color.1, color.2]
                .into_iter()
                .zip([r, g, b])
                .map(|(left, right)| (i32::from(left) - i32::from(right)).unsigned_abs())
                .map(|component| component * component)
                .sum();
            (index, distance)
        })
        .min_by_key(|&(index, distance)| (distance, index))
        .expect("color palette is non-empty")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_policy_only_treats_exact_zero_as_ansi_disabled() {
        assert!(CapabilityProfile::color_disabled(false, Some("0")));
        assert!(!CapabilityProfile::color_disabled(false, Some("")));
        assert!(!CapabilityProfile::color_disabled(false, Some("00")));
        assert!(!CapabilityProfile::color_disabled(false, Some("false")));
        assert!(!CapabilityProfile::color_disabled(false, Some("1")));
        assert!(CapabilityProfile::color_disabled(true, Some("1")));
        assert!(CapabilityProfile::color_disabled(true, Some("0")));
        assert_eq!(
            CapabilityProfile::detect(
                CapabilityProfile::color_disabled(false, Some("0")),
                Some("xterm-direct"),
                Some("truecolor"),
                true,
                80,
                24,
                true,
            )
            .color,
            ColorTier::Monochrome
        );
        assert_eq!(
            CapabilityProfile::detect(
                CapabilityProfile::color_disabled(false, Some("1")),
                Some("xterm-direct"),
                Some("truecolor"),
                true,
                80,
                24,
                true,
            )
            .color,
            ColorTier::TrueColor
        );
    }

    #[test]
    fn color_detection_recognizes_256_color_multiplexer_terms() {
        for term in ["xterm-256color", "screen-256color", "tmux-256color"] {
            assert_eq!(
                CapabilityProfile::detect(false, Some(term), None, true, 80, 24, true).color,
                ColorTier::Ansi256,
                "TERM={term} should identify the 256-color palette"
            );
        }
        assert_eq!(
            CapabilityProfile::detect(false, Some("SCREEN-256COLOR"), None, true, 80, 24, true)
                .color,
            ColorTier::Ansi256
        );
        assert_eq!(
            CapabilityProfile::detect(false, Some("screen"), None, true, 80, 24, true).color,
            ColorTier::Ansi16
        );
    }

    #[test]
    fn color_detection_respects_terminal_and_no_color() {
        assert_eq!(
            CapabilityProfile::detect(false, Some("xterm-direct"), None, true, 80, 24, true).color,
            ColorTier::TrueColor
        );
        assert_eq!(
            CapabilityProfile::detect(false, Some("xterm-256color"), None, true, 80, 24, true)
                .color,
            ColorTier::Ansi256
        );
        assert_eq!(
            CapabilityProfile::detect(
                true,
                Some("xterm-direct"),
                Some("truecolor"),
                true,
                80,
                24,
                true
            )
            .color,
            ColorTier::Monochrome
        );
        assert_eq!(
            CapabilityProfile::detect(false, Some("xterm"), None, false, 80, 24, true).color,
            ColorTier::Monochrome
        );
    }

    #[test]
    fn glyph_and_layout_detection_are_independent() {
        let profile = CapabilityProfile::detect(false, Some("dumb"), None, true, 59, 16, true);
        assert_eq!(profile.glyph, GlyphTier::Ascii);
        assert_eq!(profile.layout, LayoutTier::Compact);
        assert!(!profile.alternate_screen);

        let profile = CapabilityProfile::detect(false, Some("xterm"), None, true, 80, 24, false);
        assert_eq!(profile.glyph, GlyphTier::Ascii);
        assert_eq!(profile.layout, LayoutTier::Regular);
        assert!(profile.alternate_screen);
    }

    #[test]
    fn tiny_layout_disables_alternate_screen() {
        let profile = CapabilityProfile::detect(false, Some("xterm"), None, true, 19, 24, true);
        assert_eq!(profile.layout, LayoutTier::Tiny);
        assert!(!profile.alternate_screen);

        let profile = CapabilityProfile::detect(false, Some("xterm"), None, false, 80, 24, true);
        assert!(!profile.alternate_screen);
    }

    /// Critique refinement (M3 Expressive rank 3): DEC 2026 support is
    /// detected per terminal, never assumed from a tmux version floor. The
    /// explicit override wins; tmux requires a positively verified `sync`
    /// termfeature; unknown terminals degrade to off.
    #[test]
    fn sync_output_detection_is_capability_gated() {
        let base = SyncOutputSignals {
            term: Some("xterm-256color"),
            ..Default::default()
        };
        // Unknown terminal: degrade to off.
        assert!(!synchronized_output_supported(base));
        // Explicit override wins in both directions, even under tmux.
        assert!(synchronized_output_supported(SyncOutputSignals {
            override_value: Some("1"),
            in_tmux: true,
            ..base
        }));
        assert!(!synchronized_output_supported(SyncOutputSignals {
            override_value: Some("0"),
            kitty: true,
            ..base
        }));
        // Stray override values leave detection unchanged.
        assert!(!synchronized_output_supported(SyncOutputSignals {
            override_value: Some("true"),
            ..base
        }));
        // Known supporters (verified DEC 2026 implementations).
        for signals in [
            SyncOutputSignals {
                kitty: true,
                ..base
            },
            SyncOutputSignals {
                term: Some("xterm-kitty"),
                ..base
            },
            SyncOutputSignals {
                wezterm: true,
                ..base
            },
            SyncOutputSignals {
                term_program: Some("WezTerm"),
                ..base
            },
            SyncOutputSignals {
                ghostty: true,
                ..base
            },
            SyncOutputSignals {
                term_program: Some("ghostty"),
                ..base
            },
            SyncOutputSignals {
                term: Some("foot-extra"),
                ..base
            },
            SyncOutputSignals {
                term_program: Some("contour"),
                ..base
            },
            SyncOutputSignals {
                term: Some("alacritty"),
                ..base
            },
            SyncOutputSignals {
                term_program: Some("Alacritty"),
                ..base
            },
        ] {
            assert!(synchronized_output_supported(signals), "{signals:?}");
        }
        // tmux: NO version floor. Unknown support degrades to off; only a
        // positively verified `sync` termfeature enables wrapping.
        assert!(!synchronized_output_supported(SyncOutputSignals {
            in_tmux: true,
            kitty: true, // outer terminal signals do not leak through tmux
            ..base
        }));
        assert!(!synchronized_output_supported(SyncOutputSignals {
            in_tmux: true,
            tmux_sync: Some(false),
            ..base
        }));
        assert!(synchronized_output_supported(SyncOutputSignals {
            in_tmux: true,
            tmux_sync: Some(true),
            ..base
        }));
    }

    /// Critique refinement (M3 Expressive rank 5): hover is capability-gated
    /// on DEC 1003 any-motion. Alacritty implements 1000/1002/1004/1006/2026
    /// but NOT 1003, so hover stays off there even though clicks work;
    /// unknown and ambiguous terminals degrade to off; the explicit override
    /// wins in both directions. Focus/selection never consult this gate.
    #[test]
    fn any_motion_mouse_hover_is_capability_gated() {
        let base = MouseHoverSignals {
            term: Some("xterm-256color"),
            ..Default::default()
        };
        // Ambiguous generic spelling: degrade to off.
        assert!(!any_motion_mouse_supported(base));
        // Alacritty: mouse clicks work, any-motion does NOT.
        assert!(!any_motion_mouse_supported(MouseHoverSignals {
            term: Some("alacritty"),
            ..base
        }));
        assert!(!any_motion_mouse_supported(MouseHoverSignals {
            term_program: Some("Alacritty"),
            ..base
        }));
        assert!(!any_motion_mouse_supported(MouseHoverSignals {
            term: Some("xterm-256color"),
            term_program: Some("Alacritty"),
            ..base
        }));
        // Unknown terminals degrade to off.
        assert!(!any_motion_mouse_supported(MouseHoverSignals {
            term: Some("some-unknown-term"),
            ..base
        }));
        // tmux passthrough is unreliable: degrade even over a supporter.
        assert!(!any_motion_mouse_supported(MouseHoverSignals {
            in_tmux: true,
            kitty: true,
            ..base
        }));
        // Verified 1003 supporters.
        for signals in [
            MouseHoverSignals {
                kitty: true,
                ..base
            },
            MouseHoverSignals {
                term: Some("xterm-kitty"),
                ..base
            },
            MouseHoverSignals {
                wezterm: true,
                ..base
            },
            MouseHoverSignals {
                term_program: Some("WezTerm"),
                ..base
            },
            MouseHoverSignals {
                ghostty: true,
                ..base
            },
            MouseHoverSignals {
                term_program: Some("ghostty"),
                ..base
            },
            MouseHoverSignals {
                term: Some("foot-extra"),
                ..base
            },
            MouseHoverSignals {
                term_program: Some("contour"),
                ..base
            },
            MouseHoverSignals {
                term: Some("xterm"),
                ..base
            },
        ] {
            assert!(any_motion_mouse_supported(signals), "{signals:?}");
        }
        // Explicit override wins in both directions, even under tmux.
        assert!(any_motion_mouse_supported(MouseHoverSignals {
            override_value: Some("1"),
            in_tmux: true,
            ..base
        }));
        assert!(!any_motion_mouse_supported(MouseHoverSignals {
            override_value: Some("0"),
            kitty: true,
            ..base
        }));
        // Stray override values leave detection unchanged.
        assert!(!any_motion_mouse_supported(MouseHoverSignals {
            override_value: Some("true"),
            ..base
        }));
    }

    /// The live band comes from the frame size, never the frozen startup
    /// profile (spec §3.5): every breakpoint crossing is exact, and a frame
    /// too short for the chrome is Recovery at any width.
    #[test]
    fn live_band_tracks_the_frame_size() {
        use LayoutBand::{Compact, Medium, Minimal, Recovery, Regular};
        for (cols, rows, expected) in [
            (19, 24, Recovery),
            (120, 24, Regular),
            (120, 7, Recovery),
            (119, 24, Medium),
            (80, 24, Medium),
            (79, 24, Compact),
            (60, 24, Compact),
            (59, 24, Minimal),
            (20, 24, Minimal),
            (20, 7, Recovery),
            (80, 30, Medium),
        ] {
            assert_eq!(LayoutBand::live(cols, rows), expected, "{cols}x{rows}");
        }
    }

    fn profile(color: ColorTier) -> CapabilityProfile {
        CapabilityProfile {
            color,
            glyph: GlyphTier::UnicodeSafe,
            layout: LayoutTier::Regular,
            alternate_screen: true,
        }
    }

    #[test]
    fn monochrome_preserves_reset_and_discards_colors() {
        let profile = profile(ColorTier::Monochrome);
        assert_eq!(profile.color(Color::Reset), Color::Reset);
        assert_eq!(
            profile.color(Color::Rgb {
                r: 10,
                g: 20,
                b: 30
            }),
            Color::Reset
        );
        assert_eq!(profile.color(Color::AnsiValue(42)), Color::Reset);
    }

    #[test]
    fn truecolor_is_unchanged() {
        let color = Color::Rgb {
            r: 12,
            g: 34,
            b: 56,
        };
        assert_eq!(profile(ColorTier::TrueColor).color(color), color);
    }

    #[test]
    fn ansi_tiers_use_deterministic_nearest_entries() {
        let color = Color::Rgb { r: 250, g: 5, b: 5 };
        assert_eq!(profile(ColorTier::Ansi16).color(color), Color::Red);
        assert_eq!(
            profile(ColorTier::Ansi256).color(color),
            // Both palette entries 9 and 196 are pure red; ties choose the
            // lower xterm palette index deterministically.
            Color::AnsiValue(9)
        );
        assert_eq!(
            profile(ColorTier::Ansi256).color(Color::AnsiValue(42)),
            Color::AnsiValue(42)
        );
    }

    /// Critique refinement (M3 Expressive rank 1/6 groundwork): Ansi256
    /// quantization is verified, not assumed. `capability.color()` quantizes
    /// each color independently by nearest-RGB with a deterministic
    /// lower-index tie-break, so a tone ramp maps to a STABLE, reproducible
    /// step sequence and quantization is idempotent. It is NOT perceptually
    /// monotonic: adjacent ramp steps can collapse onto one palette index
    /// (and indices can jitter), so a future eased LUT must quantize once,
    /// dedupe consecutive duplicates, and ease over the collapsed sequence.
    #[test]
    fn ansi256_quantization_gives_stable_reproducible_steps() {
        let profile = profile(ColorTier::Ansi256);
        // A 32-step linear tone ramp between two resolved-role colors
        // (midnight-glass primary and its chrome rung).
        let (a, b) = ((122u8, 162u8, 247u8), (24u8, 27u8, 33u8));
        let ramp: Vec<Color> = (0..=32)
            .map(|step| {
                let mix = |x: u8, y: u8| -> u8 {
                    ((u16::from(x) * step + u16::from(y) * (32 - step)) / 32) as u8
                };
                Color::Rgb {
                    r: mix(a.0, b.0),
                    g: mix(a.1, b.1),
                    b: mix(a.2, b.2),
                }
            })
            .collect();
        let quantized: Vec<Color> = ramp.iter().map(|&color| profile.color(color)).collect();
        // Stable: the same ramp quantizes to the identical sequence again.
        let again: Vec<Color> = ramp.iter().map(|&color| profile.color(color)).collect();
        assert_eq!(quantized, again, "quantization is not reproducible");
        // Every step is a real palette entry, and quantizing it again is a
        // fixed point (idempotent) — the LUT can be precomputed once at load.
        for &color in &quantized {
            let Color::AnsiValue(_) = color else {
                panic!("Ansi256 step is not a palette index: {color:?}")
            };
            assert_eq!(profile.color(color), color, "quantization not idempotent");
        }
        // Consecutive collapse is real and must be tolerated by LUT consumers.
        let mut deduped = quantized.clone();
        deduped.dedup();
        assert!(
            deduped.len() >= 2,
            "the ramp endpoints collapsed to a single step"
        );
        assert!(
            deduped.len() <= quantized.len(),
            "dedupe grew the step sequence"
        );
        // The endpoints stay distinct: the ramp reads as a change, not a flat.
        assert_ne!(quantized.first(), quantized.last());
    }
}
