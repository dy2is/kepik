//! W34 — SSH / remote-terminal capability robustness (adversarial).
//!
//! The client must survive the negotiation it gets when it is launched from a
//! laptop over `ssh`, inside `tmux` or `screen`, or behind a terminal that
//! silently drops an escape it does not implement. These tests pin the two
//! halves of that contract against the PUBLIC capability and preferences API:
//!
//! 1. never claim more than the link verifies — an unset `COLORTERM` on a
//!    `*-256color` TERM is a clean 256-color downgrade, and a 24-bit claim is
//!    never forwarded to something TERM says cannot pass it through;
//! 2. never destroy what cannot be parsed — a truncated or malformed
//!    preferences file never panics the client and is preserved for recovery
//!    before a fresh file is written.

#![cfg(unix)]

use crossterm::style::Color;
use kepik_tui::capability::{
    any_motion_mouse_supported, color_tier, synchronized_output_supported, CapabilityProfile,
    ColorSignals, ColorTier, GlyphTier, MouseHoverSignals, SyncOutputSignals,
};
use kepik_tui::prefs::{self, Prefs, ThemeMode};

/// A few resolved M3 role colors, including near-black and near-white tones.
fn sample_role_colors() -> [Color; 6] {
    [
        Color::Rgb {
            r: 122,
            g: 162,
            b: 247,
        },
        Color::Rgb {
            r: 24,
            g: 27,
            b: 33,
        },
        Color::Rgb { r: 250, g: 5, b: 5 },
        Color::Rgb { r: 8, g: 9, b: 11 },
        Color::Rgb {
            r: 226,
            g: 231,
            b: 240,
        },
        Color::Rgb {
            r: 0,
            g: 128,
            b: 128,
        },
    ]
}

/// `ssh` forwards `TERM` but not `COLORTERM` on a default configuration. The
/// result must be a 256-color palette — not 24-bit SGR sequences that a
/// 256-color path renders as garbage, and not a needless 16-color collapse.
#[test]
fn ssh_without_colorterm_negotiates_a_clean_256_color_downgrade() {
    for term in ["xterm-256color", "tmux-256color", "screen-256color"] {
        let profile = CapabilityProfile::detect(false, Some(term), None, true, 80, 24, true);
        assert_eq!(profile.color, ColorTier::Ansi256, "TERM={term}");
        for color in sample_role_colors() {
            match profile.color(color) {
                Color::AnsiValue(_) => {}
                other => {
                    panic!("TERM={term}: {color:?} leaked as {other:?}, not a 256-color index")
                }
            }
        }
    }
    // The same policy, reached through the explicit signal struct.
    assert_eq!(
        color_tier(ColorSignals {
            term: Some("tmux-256color"),
            stdout_is_tty: true,
            ..Default::default()
        }),
        ColorTier::Ansi256
    );
}

/// A `COLORTERM` forwarded by `ssh` (or exported in a remote shell profile)
/// must not raise a GNU screen session above the depth its TERM advertises:
/// screen's spellings never verified 24-bit passthrough, so an unverified
/// claim is exactly the "garbled colors" failure mode.
#[test]
fn a_gnu_screen_spelling_never_claims_unverified_truecolor() {
    for (term, expected) in [
        ("screen-256color", ColorTier::Ansi256),
        ("screen.xterm-256color", ColorTier::Ansi256),
        ("screen", ColorTier::Ansi16),
    ] {
        let profile =
            CapabilityProfile::detect(false, Some(term), Some("truecolor"), true, 80, 24, true);
        assert_eq!(profile.color, expected, "TERM={term}");
    }
    for color in sample_role_colors() {
        let profile = CapabilityProfile::detect(
            false,
            Some("screen-256color"),
            Some("truecolor"),
            true,
            80,
            24,
            true,
        );
        assert!(
            matches!(profile.color(color), Color::AnsiValue(_)),
            "a screen session leaked a 24-bit SGR sequence"
        );
    }
    // tmux advertises 24-bit through COLORTERM when its own feature flags
    // allow it, so it keeps the claim (only GNU screen spellings are capped).
    assert_eq!(
        CapabilityProfile::detect(
            false,
            Some("tmux-256color"),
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

/// The `KEPIK_TUI_TRUECOLOR` escape hatch follows the `KEPIK_TUI_*` convention:
/// exact `"1"` keeps a verified 24-bit claim through a multiplexer, exact
/// `"0"` never claims 24-bit, any other value changes nothing.
#[test]
fn truecolor_override_is_exact_and_bounded() {
    let signals = ColorSignals {
        term: Some("screen-256color"),
        colorterm: Some("truecolor"),
        stdout_is_tty: true,
        truecolor_override: Some("1"),
        ..Default::default()
    };
    assert_eq!(color_tier(signals), ColorTier::TrueColor);
    assert_eq!(
        color_tier(ColorSignals {
            truecolor_override: Some("0"),
            term: Some("xterm-256color"),
            colorterm: Some("truecolor"),
            stdout_is_tty: true,
            ..Default::default()
        }),
        ColorTier::Ansi256,
        "an explicit refusal must downgrade even a trustworthy terminal"
    );
    for value in ["true", "", " 1", "01", "yes"] {
        assert_eq!(
            color_tier(ColorSignals {
                truecolor_override: Some(value),
                term: Some("xterm-256color"),
                colorterm: Some("truecolor"),
                stdout_is_tty: true,
                ..Default::default()
            }),
            ColorTier::TrueColor,
            "stray override {value:?} changed detection"
        );
    }
}

/// Over SSH there is no `TERM_PROGRAM` and no vendor environment variable, so
/// every optional escape family must fail closed: no DEC 2026 synchronized
/// output, no DEC 1003 any-motion hover. Only an explicit override or a
/// positively verified tmux feature may turn them on.
#[test]
fn ssh_without_term_program_fails_closed_for_optional_escapes() {
    for term in [
        "xterm-256color",
        "tmux-256color",
        "screen-256color",
        "xterm",
    ] {
        assert!(
            !synchronized_output_supported(SyncOutputSignals {
                term: Some(term),
                ..Default::default()
            }),
            "TERM={term} claimed DEC 2026 without a verified terminal"
        );
    }
    // Plain `xterm` is the one spelling with verified 1003 support; every
    // other SSH spelling degrades.
    for term in ["xterm-256color", "tmux-256color", "screen-256color"] {
        assert!(
            !any_motion_mouse_supported(MouseHoverSignals {
                term: Some(term),
                ..Default::default()
            }),
            "TERM={term} claimed DEC 1003 hover without a verified terminal"
        );
    }
    // A remote tmux does not inherit the outer terminal's signals, and its
    // `sync` termfeature is unverified here: stay off.
    assert!(!synchronized_output_supported(SyncOutputSignals {
        in_tmux: true,
        kitty: true,
        term: Some("tmux-256color"),
        ..Default::default()
    }));
    // The explicit override and a verified termfeature are the only ways on.
    assert!(synchronized_output_supported(SyncOutputSignals {
        override_value: Some("1"),
        in_tmux: true,
        term: Some("tmux-256color"),
        ..Default::default()
    }));
    assert!(synchronized_output_supported(SyncOutputSignals {
        in_tmux: true,
        tmux_sync: Some(true),
        term: Some("tmux-256color"),
        ..Default::default()
    }));
    assert!(!any_motion_mouse_supported(MouseHoverSignals {
        in_tmux: true,
        kitty: true,
        term: Some("xterm-256color"),
        ..Default::default()
    }));
}

/// A remote login without a UTF-8 locale must keep ASCII structural glyphs
/// while the color tier stays independent of the glyph tier.
#[test]
fn a_non_utf8_remote_locale_keeps_ascii_glyphs() {
    let profile =
        CapabilityProfile::detect(false, Some("xterm-256color"), None, true, 80, 24, false);
    assert_eq!(profile.glyph, GlyphTier::Ascii);
    assert_eq!(profile.color, ColorTier::Ansi256);
    assert!(profile.alternate_screen);
}

/// TERM values are compared after trimming and case folding; a padded or
/// upper-case `dumb` must not keep colors alive.
#[test]
fn term_values_are_trimmed_and_case_folded() {
    assert_eq!(
        CapabilityProfile::detect(false, Some("  XTERM-256COLOR  "), None, true, 80, 24, true)
            .color,
        ColorTier::Ansi256
    );
    let dumb = CapabilityProfile::detect(false, Some(" DUMB "), None, true, 80, 24, true);
    assert_eq!(dumb.color, ColorTier::Monochrome);
    assert_eq!(dumb.glyph, GlyphTier::Ascii);
    assert!(!dumb.alternate_screen);
    assert_eq!(
        CapabilityProfile::detect(false, Some(" \t "), Some("truecolor"), true, 80, 24, true).color,
        ColorTier::TrueColor
    );
}

/// A truncated (partially written) preferences file must not be destroyed by
/// the next save: the unparseable bytes are moved aside for recovery and a
/// fresh, valid file is written.
#[test]
fn a_partial_save_never_destroys_an_unparseable_prefs_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tui.json");
    let original = r#"{"bell":false,"unknown_key":"keep_me","#;
    std::fs::write(&path, original).unwrap();

    prefs::save_theme_mode_to(&path, ThemeMode::Light).unwrap();

    assert_eq!(prefs::load_from(&path).theme_mode, ThemeMode::Light);
    let quarantined = dir.path().join("tui.json.corrupt");
    assert_eq!(
        std::fs::read_to_string(&quarantined).unwrap(),
        original,
        "the unparseable bytes were not preserved for recovery"
    );
    // The reduced-motion path uses the same guarded write.
    prefs::save_reduced_motion_to(&path, true).unwrap();
    assert!(prefs::load_from(&path).reduced_motion);
}

/// A valid preferences file is never quarantined, and no staging file is left
/// behind once the atomic rename completed.
#[test]
fn a_valid_prefs_file_is_not_quarantined_by_a_save() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tui.json");
    std::fs::write(&path, r#"{"bell":false,"unknown_key":"keep_me"}"#).unwrap();

    prefs::save_theme_mode_to(&path, ThemeMode::Dark).unwrap();

    assert!(!dir.path().join("tui.json.corrupt").exists());
    let loaded = prefs::load_from(&path);
    assert_eq!(loaded.theme_mode, ThemeMode::Dark);
    assert_eq!(
        loaded.extra.get("unknown_key").unwrap(),
        &serde_json::json!("keep_me")
    );
    for entry in std::fs::read_dir(dir.path()).unwrap() {
        let name = entry.unwrap().file_name();
        assert!(
            !name.to_string_lossy().ends_with(".tmp"),
            "staging file left behind: {name:?}"
        );
    }
}

/// Missing directories, a directory sitting at the preferences path, and a
/// long list of malformed payloads must all degrade to defaults without a
/// panic, and a save must report the failure instead of clobbering a
/// directory.
#[test]
fn malformed_prefs_and_missing_directories_never_panic() {
    let dir = tempfile::tempdir().unwrap();
    let nested = dir.path().join("nested").join("kern").join("tui.json");
    assert_eq!(prefs::load_from(&nested), Prefs::default());
    prefs::save_to(&nested, &Prefs::default()).unwrap();
    assert!(nested.exists());

    let as_dir = dir.path().join("kern-dir");
    std::fs::create_dir_all(&as_dir).unwrap();
    assert_eq!(prefs::load_from(&as_dir), Prefs::default());
    assert!(prefs::save_to(&as_dir, &Prefs::default()).is_err());
    assert!(prefs::save_theme_mode_to(&as_dir, ThemeMode::Dark).is_err());
    assert!(
        as_dir.is_dir(),
        "a directory at the prefs path was replaced"
    );
}

#[test]
fn malformed_prefs_payloads_fall_back_to_defaults_without_panicking() {
    let payloads: &[&[u8]] = &[
        b"",
        b"null",
        b"[]",
        b"42",
        b"\"text\"",
        b"{\"bell\":false",
        b"{\"bell\":false}trailing",
        b"{\"theme_mode\":42}",
        b"{\"bell\":\xff}",
        b"\x00\x01\x02\x03",
    ];
    for payload in payloads {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tui.json");
        std::fs::write(&path, payload).unwrap();
        let loaded = prefs::load_from(&path);
        assert_eq!(loaded, Prefs::default(), "payload {payload:?}");
    }
}
