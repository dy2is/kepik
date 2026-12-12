use crate::capability::{CapabilityProfile, ColorTier, GlyphTier, LayoutTier};
use crate::diff_view::tone_mix;
use crossterm::style::Color;
use serde_json::Value;
use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
};

/// Explicit local appearance choice. It is not inferred from session/provider
/// metadata or the terminal background, whose color may be unknown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemeMode {
    #[default]
    Dark,
    Light,
}

impl ThemeMode {
    fn scheme_key(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }

    /// Resolve the persisted `theme_mode` preference. On Windows, `Auto` reads
    /// `AppsUseLightTheme` from the system registry (falling back to dark); on
    /// other platforms `Auto` keeps the historical dark startup default.
    pub(crate) fn from_preference(preference: crate::prefs::ThemeMode) -> Self {
        match preference {
            crate::prefs::ThemeMode::Auto => Self::system_default(),
            crate::prefs::ThemeMode::Dark => Self::Dark,
            crate::prefs::ThemeMode::Light => Self::Light,
        }
    }

    fn system_default() -> Self {
        #[cfg(windows)]
        if let Some(mode) = win32_theme::read_system_theme_mode() {
            return mode;
        }
        Self::Dark
    }

    /// The preference spelling persisted for this mode.
    pub(crate) fn to_preference(self) -> crate::prefs::ThemeMode {
        match self {
            Self::Dark => crate::prefs::ThemeMode::Dark,
            Self::Light => crate::prefs::ThemeMode::Light,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Theme {
    pub mode: ThemeMode,
    pub primary: Color,
    pub primary_container: Color,
    pub on_primary_container: Color,
    /// Focus/selection pair from the canonical theme. Selection must stay
    /// legible when containers are close in tone.
    pub selection_bg: Color,
    pub selection_fg: Color,
    pub secondary: Color,
    pub success: Color,
    pub warning: Color,
    pub on_surface: Color,
    pub on_surface_variant: Color,
    pub surface_container_lowest: Color,
    pub surface_container_low: Color,
    pub surface_container: Color,
    pub surface_container_high: Color,
    pub surface_container_highest: Color,
    pub outline: Color,
    pub outline_variant: Color,
    pub accent: Color, // Teal/code accent
    pub error: Color,
    // ── Derived-role foundation (spec §2, §7.4) ───────────────────────────
    // Every role below resolves once at load: a canonical source key wins,
    // otherwise the value derives from the resolved M3 roles above so a
    // Matugen seed that omits the role still gets a palette-faithful value.
    // `drop_failing_roles` falls any of them back individually, never
    // refusing the whole palette.
    /// Highest-emphasis neutral ink: composer draft, gate titles, headings.
    pub bright: Color,
    /// Quiet marginalia ink: unavailable commands, hunk punctuation, seams.
    pub faint: Color,
    /// Ink on filled primary moments.
    pub on_primary: Color,
    /// Hard-error container wash and its sanctioned ink (failed-card
    /// failure surface, the L3 error band).
    pub error_container: Color,
    pub on_error_container: Color,
    /// De-emphasis container wash and its sanctioned ink.
    pub secondary_container: Color,
    pub on_secondary_container: Color,
    /// Diff sign inks and row washes (spec §6.4): the signs stay ASCII
    /// `+`/`-`; these inks and washes are validated as pairs at load.
    pub diff_added_ink: Color,
    pub diff_removed_ink: Color,
    pub diff_added_wash: Color,
    pub diff_removed_wash: Color,
    /// `@@` hunk-header ink on the card wash.
    pub diff_hunk: Color,
    /// Outcome soft washes (spec §2): each voice ink tinted onto the chrome
    /// rung once at load. `danger_soft` is the failure-band fill behind a
    /// failed card's failure tail; the other three back outcome chips,
    /// notice bands, and informational highlights. Derived washes replace
    /// every runtime `tone_mix` synthesis a pre-derived role can cover.
    pub danger_soft: Color,
    pub warn_soft: Color,
    pub ok_soft: Color,
    pub info_soft: Color,
    /// Status-word chip fill and the ink painted on it.
    pub chip: Color,
    pub chip_ink: Color,
    /// Active-row rung (the M3 state-layer translation) and its ink.
    pub menu: Color,
    pub menu_ink: Color,
    /// Modal backdrop target: owned field fills tone-mix toward it.
    pub scrim: Color,
    /// Transient badge pair (STOP, toasts, collapsed-overflow chip).
    pub inverse_surface: Color,
    pub inverse_ink: Color,
    // ── M3 Expressive rank 4: the tertiary family + inverse/secondary inks ──
    // The tertiary accent is the THIRD voice (TURN badges, pending-gate chips,
    // notice accents) — distinct from primary (actions) and secondary (quiet
    // containers) so the hierarchy does not flatten. The Matugen `tertiary`
    // key wins before fallback; an omitted tertiary derives from the resolved
    // secondary (hue-rotated, contrast-stepped). Every role resolves once at
    // load and falls back per-role through `drop_failing_roles`.
    /// Third-voice accent: TURN badge, pending-gate chip, notice accent.
    pub tertiary: Color,
    /// Tertiary container wash and its sanctioned ink (pending-gate chips).
    pub tertiary_container: Color,
    pub on_tertiary_container: Color,
    /// Actionable text on the inverse toast band (M3 inversePrimary).
    pub inverse_primary: Color,
    /// Ink on filled secondary moments (M3 onSecondary).
    pub on_secondary: Color,
    // ── M3 Expressive rank 9: the turn-completion hero (signature moment #2) ──
    // The STOP badge and the transient turn toast ride the inverse pair. The
    // outcome voice (success/warning/error) is validated on the chrome rungs,
    // NOT on inverse_surface, so each is STEPPED toward the contrast anchor
    // until it clears the 4.5:1 text floor on the inverse band (the same
    // algorithm as inverse_primary). A voice that cannot clear falls back to
    // the neutral inverse_ink at paint time — the palette is never refused.
    /// Success voice stepped for the inverse band (clean turn completion).
    pub inverse_success: Color,
    /// Warning voice stepped for the inverse band (refused/stopped/timeout/
    /// uncertain — never a false red failure, never success).
    pub inverse_warning: Color,
    /// Error voice stepped for the inverse band (confirmed failure).
    pub inverse_error: Color,
    /// Pre-derived Running tool-card chip fill (the legacy per-frame
    /// `tone_mix(primary, surface_container_low, 22)` resolved once at load,
    /// honoring the blueprint's "no per-frame tone_mix" rule). Byte-identical
    /// to the runtime mix it replaces.
    pub running_chip: Color,
    /// Ink for the model name chip on the composer dock's bottom row. The
    /// chip paints on `surface_container_high`, so this ink must clear the
    /// 4.5:1 text floor against THAT rung — the muted `on_surface_variant`
    /// only owes the 3.0:1 UI floor there and was the low-contrast label the
    /// user could not read. Derived from `on_surface` (the M3 surface ink),
    /// contrast-stepped across every negotiated color tier; a source value
    /// stays authoritative only while it clears the floor.
    pub model_ink: Color,
}

impl Theme {
    pub fn load() -> Self {
        // Honor the persisted `/theme dark|light` choice; `Auto` follows the
        // Windows 11 system theme on Windows and keeps dark on other platforms.
        let mode = ThemeMode::from_preference(crate::prefs::load().theme_mode);
        Self::try_load_mode(mode).unwrap_or_else(|_| Self::stock_theme(mode))
    }

    /// Read and validate a replacement palette. Callers retain their current
    /// palette on failure; startup alone may choose the built-in fallback.
    pub fn try_load() -> io::Result<Self> {
        Self::try_load_mode(ThemeMode::Dark)
    }

    /// Load the selected source scheme. Matugen/file sources take priority; on
    /// Windows when no file source exists, the Windows 11 DWM accent color is
    /// expanded into a full M3E tonal palette. Unspecified roles come from the
    /// canonical Kern stock theme for that mode.
    pub fn try_load_mode(mode: ThemeMode) -> io::Result<Self> {
        let home = crate::prefs::env_home_os().map(PathBuf::from);
        let matugen_path = std::env::var_os("MATUGEN_COLORS_PATH").map(PathBuf::from);
        match Self::try_load_sources_mode(home.as_deref(), matugen_path.as_deref(), mode) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                #[cfg(windows)]
                if let Some((r, g, b)) = win32_theme::read_accent_rgb() {
                    return Ok(Self::from_accent_rgb(r, g, b, mode));
                }
                Err(error)
            }
            result => result,
        }
    }

    /// Generate a harmonious Material 3 Expressive tonal palette from a single
    /// RGB accent seed (e.g. Windows 11 DWM `AccentColor`) and a target mode.
    /// Pure Rust and platform-independent so every contrast invariant is
    /// testable on Linux as well as Windows.
    pub fn from_accent_rgb(r: u8, g: u8, b: u8, mode: ThemeMode) -> Self {
        let (raw_hue, raw_sat, _) = rgb_to_hsl(r, g, b);
        let is_neutral = raw_sat < 0.05;
        let hue = if is_neutral { 215.0 } else { raw_hue };

        let sat_surf = if is_neutral {
            0.04
        } else {
            match mode {
                ThemeMode::Dark => (raw_sat * 0.14).clamp(0.05, 0.12),
                ThemeMode::Light => (raw_sat * 0.16).clamp(0.05, 0.14),
            }
        };
        let sat_primary = if is_neutral {
            0.38
        } else {
            raw_sat.clamp(0.45, 0.78)
        };
        let sat_secondary = if is_neutral {
            0.22
        } else {
            (raw_sat * 0.45).clamp(0.22, 0.42)
        };
        let sat_tertiary = if is_neutral {
            0.36
        } else {
            (raw_sat * 0.65).clamp(0.38, 0.65)
        };
        let sat_accent = if is_neutral {
            0.42
        } else {
            (raw_sat * 0.72).clamp(0.42, 0.72)
        };

        let (
            lowest,
            chrome,
            card,
            dock,
            element,
            chip,
            outline,
            outline_variant,
            on_surface,
            on_surface_variant,
            bright,
            anchor,
            primary_seed,
            secondary_seed,
            tertiary_seed,
            accent_seed,
            success_seed,
            warning_seed,
            error_seed,
        ) = match mode {
            ThemeMode::Dark => (
                hsl_to_color(hue, sat_surf, 0.08),
                hsl_to_color(hue, sat_surf, 0.115),
                hsl_to_color(hue, sat_surf, 0.155),
                hsl_to_color(hue, sat_surf, 0.195),
                hsl_to_color(hue, sat_surf, 0.24),
                hsl_to_color(hue, sat_surf, 0.285),
                hsl_to_color(hue, sat_surf * 0.8, 0.56),
                hsl_to_color(hue, sat_surf * 0.8, 0.44),
                hsl_to_color(hue, 0.08, 0.90),
                hsl_to_color(hue, 0.07, 0.69),
                hsl_to_color(hue, 0.08, 0.95),
                PURE_WHITE,
                hsl_to_color(hue, sat_primary, 0.74),
                hsl_to_color((hue + 24.0) % 360.0, sat_secondary, 0.72),
                hsl_to_color((hue + 60.0) % 360.0, sat_tertiary, 0.76),
                hsl_to_color((hue + 335.0) % 360.0, sat_accent, 0.78),
                Color::Rgb {
                    r: 0x9e,
                    g: 0xce,
                    b: 0x6a,
                },
                Color::Rgb {
                    r: 0xe0,
                    g: 0xaf,
                    b: 0x68,
                },
                Color::Rgb {
                    r: 0xff,
                    g: 0x7f,
                    b: 0x96,
                },
            ),
            ThemeMode::Light => (
                hsl_to_color(hue, sat_surf, 0.96),
                hsl_to_color(hue, sat_surf, 0.925),
                hsl_to_color(hue, sat_surf, 0.885),
                hsl_to_color(hue, sat_surf, 0.835),
                hsl_to_color(hue, sat_surf, 0.785),
                hsl_to_color(hue, sat_surf, 0.74),
                hsl_to_color(hue, sat_surf * 0.8, 0.40),
                hsl_to_color(hue, sat_surf * 0.8, 0.52),
                hsl_to_color(hue, 0.10, 0.16),
                hsl_to_color(hue, 0.08, 0.31),
                hsl_to_color(hue, 0.10, 0.10),
                PURE_BLACK,
                hsl_to_color(hue, sat_primary, 0.36),
                hsl_to_color((hue + 24.0) % 360.0, sat_secondary, 0.38),
                hsl_to_color((hue + 60.0) % 360.0, sat_tertiary, 0.36),
                hsl_to_color((hue + 335.0) % 360.0, sat_accent, 0.32),
                Color::Rgb {
                    r: 0x0a,
                    g: 0x61,
                    b: 0x14,
                },
                Color::Rgb {
                    r: 0x7e,
                    g: 0x52,
                    b: 0x00,
                },
                Color::Rgb {
                    r: 0xa9,
                    g: 0x07,
                    b: 0x28,
                },
            ),
        };

        // Ensure primary clears the 4.5:1 AA text floor on the highest
        // container rung so both standard UI accents and tonal keycaps read
        // cleanly across every hue.
        let primary = step_to_contrast(primary_seed, element, AA_TEXT_CONTRAST, anchor);
        let secondary = step_to_contrast(secondary_seed, dock, AA_UI_CONTRAST, anchor);
        let info_soft_preview = tone_mix(primary, chrome, 16);
        let tertiary = step_to_contrast(
            step_to_contrast(tertiary_seed, lowest, AA_UI_CONTRAST, anchor),
            info_soft_preview,
            AA_UI_CONTRAST,
            anchor,
        );
        let accent = step_to_contrast(accent_seed, dock, AA_UI_CONTRAST, anchor);
        let success = step_to_contrast(success_seed, lowest, AA_TEXT_CONTRAST, anchor);
        let warning = step_to_contrast(warning_seed, lowest, AA_TEXT_CONTRAST, anchor);
        let error = step_to_contrast(error_seed, lowest, AA_TEXT_CONTRAST, anchor);

        let primary_container = tone_mix(
            primary,
            chrome,
            match mode {
                ThemeMode::Dark => 24,
                ThemeMode::Light => 20,
            },
        );
        let candidates = ink_candidates(on_surface, bright);
        let on_primary_container = contrast_ink(primary_container, &candidates);

        let mut colors: HashMap<&'static str, Color> = HashMap::new();
        colors.insert("primary", primary);
        colors.insert("primary_container", primary_container);
        colors.insert("on_primary_container", on_primary_container);
        colors.insert("secondary", secondary);
        colors.insert("tertiary", tertiary);
        colors.insert("accent", accent);
        colors.insert("success", success);
        colors.insert("warning", warning);
        colors.insert("error", error);
        colors.insert("on_surface", on_surface);
        colors.insert("on_surface_variant", on_surface_variant);
        colors.insert("bright", bright);
        colors.insert("surface_container_lowest", lowest);
        colors.insert("surface_container_low", chrome);
        colors.insert("surface_container", card);
        colors.insert("surface_container_high", dock);
        colors.insert("surface_container_highest", element);
        colors.insert("menu", element);
        colors.insert("chip", chip);
        colors.insert("outline", outline);
        colors.insert("outline_variant", outline_variant);

        let stock = Self::stock_theme(mode);
        Self::assemble(mode, &colors, &stock)
    }

    /// Deliberate mode selection can use its stock palette when no source is
    /// available. An existing invalid source still refuses the entire change.
    pub fn select_mode(mode: ThemeMode) -> io::Result<Self> {
        match Self::try_load_mode(mode) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::stock_theme(mode)),
            result => result,
        }
    }

    /// Test-only access to the canonical stock palette, independent of any
    /// host Matugen source (rank 5/6 LUT tests pin exact role colors).
    #[cfg(test)]
    pub(crate) fn stock_for_tests(mode: ThemeMode) -> Self {
        Self::stock_theme(mode)
    }

    /// Startup load for a resolved mode. A missing or unreadable source falls
    /// back to that mode's stock palette rather than guessing the other mode.
    #[cfg(test)]
    fn load_from_sources_mode(
        home: Option<&Path>,
        matugen_path: Option<&Path>,
        mode: ThemeMode,
    ) -> Self {
        Self::try_load_sources_mode(home, matugen_path, mode)
            .unwrap_or_else(|_| Self::stock_theme(mode))
    }

    fn try_load_sources_mode(
        home: Option<&Path>,
        matugen_path: Option<&Path>,
        mode: ThemeMode,
    ) -> io::Result<Self> {
        // Honor XDG overrides the way `prefs_path` does: an explicit
        // XDG_CONFIG_HOME/XDG_CACHE_HOME wins, otherwise the paths hang off
        // HOME.
        let config_dir = xdg_dir("XDG_CONFIG_HOME", home, ".config");
        let cache_dir = xdg_dir("XDG_CACHE_HOME", home, ".cache");
        Self::try_load_source_paths(
            source_paths(matugen_path, config_dir.as_deref(), cache_dir.as_deref()),
            mode,
        )
    }

    fn try_load_source_paths(paths: Vec<PathBuf>, mode: ThemeMode) -> io::Result<Self> {
        for path in paths {
            let data = match std::fs::read_to_string(&path) {
                Ok(data) => data,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(_) => return Err(io::Error::other("theme source could not be read")),
            };
            let value = serde_json::from_str::<Value>(&data).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "theme source is not valid JSON")
            })?;
            return Self::from_json_mode(value, mode);
        }
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            "no local theme source found",
        ))
    }

    #[cfg(test)]
    fn from_json(value: Value) -> io::Result<Self> {
        Self::from_json_mode(value, ThemeMode::Dark)
    }

    fn from_json_mode(value: Value, mode: ThemeMode) -> io::Result<Self> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid theme color roles");
        let object = value.as_object().ok_or_else(invalid)?;
        let nested = object
            .get("colors")
            .map(|colors| colors.as_object().ok_or_else(invalid))
            .transpose()?;
        let nested = match nested {
            Some(colors) if colors.contains_key("dark") || colors.contains_key("light") => Some(
                colors
                    .get(mode.scheme_key())
                    .and_then(Value::as_object)
                    .ok_or_else(invalid)?,
            ),
            colors => colors,
        };
        fn parse_hex(text: &str) -> Option<Color> {
            let text = text.strip_prefix('#').unwrap_or(text);
            // Validate ASCII before slicing: a six-byte Unicode string need
            // not have character boundaries at byte offsets two and four.
            if !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return None;
            }
            let expanded;
            let hex = match text.len() {
                6 => text,
                // Short web spelling (`#abc`): each digit doubles, matching
                // the Python bridge's `to_hex`.
                3 => {
                    expanded = text.chars().flat_map(|c| [c, c]).collect::<String>();
                    expanded.as_str()
                }
                _ => return None,
            };
            Some(Color::Rgb {
                r: u8::from_str_radix(&hex[0..2], 16).ok()?,
                g: u8::from_str_radix(&hex[2..4], 16).ok()?,
                b: u8::from_str_radix(&hex[4..6], 16).ok()?,
            })
        }
        fn leaf_color(value: &Value) -> Option<Color> {
            value.as_str().and_then(parse_hex).or_else(|| {
                let fields = value.as_object()?;
                ["color", "hex"]
                    .into_iter()
                    .find_map(|name| fields.get(name).and_then(Value::as_str).and_then(parse_hex))
            })
        }
        fn role_color(value: &Value, mode: ThemeMode) -> Option<Color> {
            let Some(fields) = value.as_object() else {
                return leaf_color(value);
            };
            // Try both leaf spellings at every supported depth. An invalid
            // `color` must not mask its valid `hex` sibling. Never consult
            // the inactive mode when the selected branch is unavailable.
            [mode.scheme_key(), "default"]
                .into_iter()
                .filter_map(|name| fields.get(name))
                .find_map(leaf_color)
                .or_else(|| leaf_color(value))
        }
        let mut colors: HashMap<&'static str, Color> = HashMap::new();
        for roles in std::iter::once(object).chain(nested) {
            // Match role keys on their normalized form: standard M3/Matugen
            // exports spell roles in camelCase (`surfaceContainerHigh`,
            // `onSurfaceVariant`, `outlineVariant`), while hand-written
            // sources use snake_case or kebab-case and some use uppercase.
            // The first spelling of a role wins inside one object, and the
            // nested `colors` branch keeps overriding the root object below.
            let mut normalized: HashMap<String, &Value> = HashMap::new();
            for (key, value) in roles {
                normalized.entry(normalize_role_key(key)).or_insert(value);
            }
            for role in ROLE_KEYS {
                // The canonical spelling first, then the documented alias
                // spellings (stock JSON / Python-era sources).
                let lookup = normalized.get(&normalize_role_key(role)).or_else(|| {
                    ROLE_ALIASES
                        .iter()
                        .find(|(canonical, _)| *canonical == role)
                        .and_then(|(_, alias)| normalized.get(&normalize_role_key(alias)))
                });
                if let Some(&value) = lookup {
                    // Lampshell's root `accent` can be source metadata such
                    // as "custom"; unavailable roles can be null. Neither
                    // should discard all the valid Material colors beside it.
                    if let Some(color) = role_color(value, mode) {
                        colors.insert(role, color);
                    }
                }
            }
        }
        if colors.is_empty() {
            return Err(invalid());
        }
        let default_theme = Self::stock_theme(mode);

        // Validate the pairs the renderer actually paints before the palette
        // is applied. A role whose resolved pair misses its WCAG floor is
        // dropped to its derivation or the mode's stock fallback; a source
        // whose every role fails is rejected outright so a reload keeps
        // last-good and startup keeps the stock palette.
        let mut dropped = Vec::new();
        let candidate = loop {
            let candidate = Self::assemble(mode, &colors, &default_theme);
            let failed = Self::drop_failing_roles(&mut colors, &candidate);
            if colors.is_empty() {
                // Nothing from this source survived validation.
                return Err(invalid());
            }
            if failed.is_empty() {
                break candidate;
            }
            // Removing a source fill can invalidate an ink that passed on
            // the old fill. Reassemble and recheck until no source roles are
            // removed. Every pass removes at least one, so this is bounded
            // by the role table size and cannot oscillate.
            dropped.extend(failed);
        };
        if !dropped.is_empty() {
            eprintln!(
                "kepik-tui: theme roles failed contrast checks, stock fallback used for: {}",
                dropped.join(", ")
            );
        }
        Ok(candidate)
    }

    /// Drop source-provided roles whose painted pair misses its WCAG floor,
    /// returning what fell back. Only RGB (hex-sourced) colors are checkable;
    /// pairs are read from the assembled candidate so derived roles are
    /// checked against the values the renderer will actually paint. Each
    /// drop only replaces a source value with its derivation or the stock
    /// fill, which are self-consistent with the surviving roles (enforced by
    /// the canonical-palette golden test and the by-construction derivations).
    fn drop_failing_roles(
        colors: &mut HashMap<&'static str, Color>,
        candidate: &Theme,
    ) -> Vec<&'static str> {
        fn remove_role(
            colors: &mut HashMap<&'static str, Color>,
            dropped: &mut Vec<&'static str>,
            role: &'static str,
        ) {
            if colors.remove(role).is_some() {
                dropped.push(role);
            }
        }
        let mut dropped = Vec::new();
        for (foreground, background, floor) in PAINTED_PAIRS {
            let (Some(fg), Some(bg)) = (
                candidate.role_color(foreground),
                candidate.role_color(background),
            ) else {
                continue;
            };
            if contrast_ratio(fg, bg).is_some_and(|ratio| ratio >= floor) {
                continue;
            }
            // Prefer dropping the text/accent role: when only one side came
            // from the source, the other is the stock fill the source broke.
            // A pair both of whose sides resolved from stock or derivation
            // cannot be repaired by dropping anything and is skipped.
            let role = if colors.contains_key(foreground) {
                foreground
            } else if colors.contains_key(background) {
                background
            } else {
                continue;
            };
            remove_role(colors, &mut dropped, role);
        }
        for pair in SURFACE_LADDER.windows(2) {
            let (lower, higher) = (pair[0], pair[1]);
            let (Some(low), Some(high)) =
                (candidate.role_color(lower), candidate.role_color(higher))
            else {
                continue;
            };
            if contrast_ratio(low, high).is_some_and(|ratio| ratio >= MIN_STEP_RATIO) {
                continue;
            }
            // Steps that read as one surface defeat the elevation ladder;
            // drop the derived (higher) step first.
            let role = if colors.contains_key(higher) {
                higher
            } else if colors.contains_key(lower) {
                lower
            } else {
                continue;
            };
            remove_role(colors, &mut dropped, role);
        }
        for wash in WASH_STEPS {
            let Some(wash_color) = candidate.role_color(wash) else {
                continue;
            };
            let Some(chrome) = candidate.role_color("surface_container_low") else {
                continue;
            };
            if contrast_ratio(wash_color, chrome).is_some_and(|ratio| ratio >= MIN_STEP_RATIO) {
                continue;
            }
            // A wash that reads as the rung it sits on carries no outcome;
            // drop the wash the source provided, else the rung it broke.
            let role = if colors.contains_key(wash) {
                wash
            } else if colors.contains_key("surface_container_low") {
                "surface_container_low"
            } else {
                continue;
            };
            remove_role(colors, &mut dropped, role);
        }
        dropped
    }

    fn stock_theme(mode: ThemeMode) -> Self {
        let source = match mode {
            ThemeMode::Dark => include_str!("../themes/midnight-glass.json"),
            ThemeMode::Light => include_str!("../themes/daylight.json"),
        };
        let stock: Value = serde_json::from_str(source).expect("canonical stock theme JSON");
        let color = |name: &str| {
            let hex = stock["colors"][name]
                .as_str()
                .expect("canonical stock role")
                .trim_start_matches('#');
            Color::Rgb {
                r: u8::from_str_radix(&hex[0..2], 16).expect("canonical stock red"),
                g: u8::from_str_radix(&hex[2..4], 16).expect("canonical stock green"),
                b: u8::from_str_radix(&hex[4..6], 16).expect("canonical stock blue"),
            }
        };
        // Current renderer roles mapped to Kern's canonical surface ladder,
        // plus the canonical stock spellings of the new direct roles. The
        // remaining derived roles are computed from these bases by the same
        // `derive_roles` pass a Matugen source goes through.
        let bases = RoleBases {
            primary: color("primary"),
            secondary: color("secondary"),
            // Kern's canonical third accent is the `teal` key (a pink/plum
            // distinct from primary and secondary in both stock palettes).
            tertiary: color("teal"),
            success: color("success"),
            error: color("error"),
            warning: color("warning"),
            on_surface: color("text"),
            on_surface_variant: color("muted"),
            chrome: color("chrome"),
            card: color("card"),
            element: color("element"),
            dock: color("panel"),
            bright: color("bright"),
            faint: color("faint"),
            menu: color("menu"),
            chip: color("chip"),
            diff_added_ink: color("diff-added"),
            diff_removed_ink: color("diff-removed"),
        };
        let derived = derive_roles(&bases);
        Self {
            mode,
            primary: bases.primary,
            primary_container: color("primary-soft"),
            on_primary_container: color("text"),
            selection_bg: color("selection-bg"),
            selection_fg: color("selection-fg"),
            secondary: bases.secondary,
            success: bases.success,
            warning: color("warning"),
            on_surface: bases.on_surface,
            on_surface_variant: bases.on_surface_variant,
            surface_container_lowest: color("canvas"),
            surface_container_low: bases.chrome,
            surface_container: bases.card,
            surface_container_high: color("panel"),
            surface_container_highest: bases.element,
            outline: color("border-hi"),
            outline_variant: color("border"),
            accent: color("accent"),
            error: bases.error,
            bright: bases.bright,
            faint: bases.faint,
            on_primary: derived.on_primary,
            error_container: derived.error_container,
            on_error_container: derived.on_error_container,
            secondary_container: derived.secondary_container,
            on_secondary_container: derived.on_secondary_container,
            diff_added_ink: bases.diff_added_ink,
            diff_removed_ink: bases.diff_removed_ink,
            diff_added_wash: derived.diff_added_wash,
            diff_removed_wash: derived.diff_removed_wash,
            diff_hunk: color("diff-hunk"),
            ok_soft: derived.ok_soft,
            warn_soft: derived.warn_soft,
            danger_soft: derived.danger_soft,
            info_soft: derived.info_soft,
            chip: bases.chip,
            chip_ink: derived.chip_ink,
            menu: bases.menu,
            menu_ink: derived.menu_ink,
            scrim: derived.scrim,
            inverse_surface: derived.inverse_surface,
            inverse_ink: derived.inverse_ink,
            tertiary: bases.tertiary,
            tertiary_container: derived.tertiary_container,
            on_tertiary_container: derived.on_tertiary_container,
            inverse_primary: derived.inverse_primary,
            on_secondary: derived.on_secondary,
            inverse_success: derived.inverse_success,
            inverse_warning: derived.inverse_warning,
            inverse_error: derived.inverse_error,
            running_chip: derived.running_chip,
            model_ink: derived.model_ink,
        }
    }

    /// Resolve a complete palette from parsed source colors over the mode's
    /// stock palette. A source key wins; a role the source omits derives
    /// from the resolved M3 bases (spec §7.4) — the derivation bottoms out
    /// at the stock palette when the source omits a base as well.
    fn assemble(mode: ThemeMode, colors: &HashMap<&'static str, Color>, stock: &Theme) -> Self {
        let get = |role: &str, stock_value: Color| -> Color {
            colors.get(role).copied().unwrap_or(stock_value)
        };
        let primary = get("primary", stock.primary);
        let secondary = get("secondary", stock.secondary);
        let success = get("success", stock.success);
        let error = get("error", stock.error);
        let warning = get("warning", stock.warning);
        let on_surface = get("on_surface", stock.on_surface);
        let on_surface_variant = get("on_surface_variant", stock.on_surface_variant);
        let lowest = get("surface_container_lowest", stock.surface_container_lowest);
        let chrome = get("surface_container_low", stock.surface_container_low);
        let card = get("surface_container", stock.surface_container);
        let element = get("surface_container_highest", stock.surface_container_highest);
        // The rung the model chip paints on; resolved before the bases so the
        // chip ink derives against the source's actual dock tone.
        let dock = get("surface_container_high", stock.surface_container_high);
        let bright = get("bright", derive_bright(on_surface, mode));
        let faint = get("faint", derive_faint(on_surface_variant, card));
        let menu = get("menu", element);
        let chip = get("chip", tone_mix(on_surface, element, 5));
        let diff_added_ink = get("diff_added_ink", success);
        let diff_removed_ink = get("diff_removed_ink", error);
        // M3 Expressive rank 4: the Matugen `tertiary` key wins before
        // fallback; an omitted tertiary derives from the resolved secondary
        // against the lowest rung. Resolved before the bases so the tertiary
        // container wash mixes from the source-faithful accent.
        let tertiary = get("tertiary", derive_tertiary(secondary, lowest));
        let bases = RoleBases {
            primary,
            secondary,
            tertiary,
            success,
            error,
            warning,
            on_surface,
            on_surface_variant,
            chrome,
            card,
            element,
            dock,
            bright,
            faint,
            menu,
            chip,
            diff_added_ink,
            diff_removed_ink,
        };
        let derived = derive_roles(&bases);
        // Spec §2: a source selection pair is authoritative; an omitted one
        // derives from the resolved primary against the card rung instead of
        // keeping any stock palette's selection colors verbatim.
        let candidates = ink_candidates(on_surface, bright);
        let selection_bg = colors
            .get("selection_bg")
            .copied()
            .unwrap_or_else(|| derive_selection_bg(primary, card));
        let selection_fg = colors
            .get("selection_fg")
            .copied()
            .unwrap_or_else(|| contrast_ink(selection_bg, &candidates));
        Self {
            mode,
            primary,
            primary_container: get("primary_container", stock.primary_container),
            on_primary_container: get("on_primary_container", stock.on_primary_container),
            selection_bg,
            selection_fg,
            secondary,
            success,
            warning,
            on_surface,
            on_surface_variant,
            surface_container_lowest: lowest,
            surface_container_low: chrome,
            surface_container: card,
            surface_container_high: dock,
            surface_container_highest: element,
            outline: get("outline", stock.outline),
            outline_variant: get("outline_variant", stock.outline_variant),
            accent: get("accent", get("teal", get("tertiary", stock.accent))),
            error,
            bright,
            faint,
            on_primary: get("on_primary", derived.on_primary),
            error_container: get("error_container", derived.error_container),
            on_error_container: get("on_error_container", derived.on_error_container),
            secondary_container: get("secondary_container", derived.secondary_container),
            on_secondary_container: get("on_secondary_container", derived.on_secondary_container),
            diff_added_ink,
            diff_removed_ink,
            diff_added_wash: get("diff_added_wash", derived.diff_added_wash),
            diff_removed_wash: get("diff_removed_wash", derived.diff_removed_wash),
            diff_hunk: get("diff_hunk", faint),
            ok_soft: get("ok_soft", derived.ok_soft),
            warn_soft: get("warn_soft", derived.warn_soft),
            danger_soft: get("danger_soft", derived.danger_soft),
            info_soft: get("info_soft", derived.info_soft),
            chip,
            chip_ink: get("chip_ink", derived.chip_ink),
            menu,
            menu_ink: get("menu_ink", derived.menu_ink),
            scrim: get("scrim", derived.scrim),
            inverse_surface: get("inverse_surface", derived.inverse_surface),
            inverse_ink: get("inverse_ink", derived.inverse_ink),
            tertiary,
            tertiary_container: get("tertiary_container", derived.tertiary_container),
            on_tertiary_container: get("on_tertiary_container", derived.on_tertiary_container),
            inverse_primary: get("inverse_primary", derived.inverse_primary),
            on_secondary: get("on_secondary", derived.on_secondary),
            inverse_success: get("inverse_success", derived.inverse_success),
            inverse_warning: get("inverse_warning", derived.inverse_warning),
            inverse_error: get("inverse_error", derived.inverse_error),
            running_chip: get("running_chip", derived.running_chip),
            model_ink: get("model_ink", derived.model_ink),
        }
    }

    /// The Theme field for a canonical role name; `None` for names that are
    /// not a Theme field. Used by assembly (stock fallbacks) and validation
    /// (reading the candidate's resolved pairs).
    pub(crate) fn role_color(&self, role: &str) -> Option<Color> {
        Some(match role {
            "primary" => self.primary,
            "primary_container" => self.primary_container,
            "on_primary_container" => self.on_primary_container,
            "selection_bg" => self.selection_bg,
            "selection_fg" => self.selection_fg,
            "secondary" => self.secondary,
            "success" => self.success,
            "warning" => self.warning,
            "on_surface" => self.on_surface,
            "on_surface_variant" => self.on_surface_variant,
            "surface_container_lowest" => self.surface_container_lowest,
            "surface_container_low" => self.surface_container_low,
            "surface_container" => self.surface_container,
            "surface_container_high" => self.surface_container_high,
            "surface_container_highest" => self.surface_container_highest,
            "outline" => self.outline,
            "outline_variant" => self.outline_variant,
            "accent" => self.accent,
            "error" => self.error,
            "bright" => self.bright,
            "faint" => self.faint,
            "on_primary" => self.on_primary,
            "error_container" => self.error_container,
            "on_error_container" => self.on_error_container,
            "secondary_container" => self.secondary_container,
            "on_secondary_container" => self.on_secondary_container,
            "diff_added_ink" => self.diff_added_ink,
            "diff_removed_ink" => self.diff_removed_ink,
            "diff_added_wash" => self.diff_added_wash,
            "diff_removed_wash" => self.diff_removed_wash,
            "diff_hunk" => self.diff_hunk,
            "ok_soft" => self.ok_soft,
            "warn_soft" => self.warn_soft,
            "danger_soft" => self.danger_soft,
            "info_soft" => self.info_soft,
            "chip" => self.chip,
            "chip_ink" => self.chip_ink,
            "menu" => self.menu,
            "menu_ink" => self.menu_ink,
            "scrim" => self.scrim,
            "inverse_surface" => self.inverse_surface,
            "inverse_ink" => self.inverse_ink,
            "tertiary" => self.tertiary,
            "tertiary_container" => self.tertiary_container,
            "on_tertiary_container" => self.on_tertiary_container,
            "inverse_primary" => self.inverse_primary,
            "on_secondary" => self.on_secondary,
            "inverse_success" => self.inverse_success,
            "inverse_warning" => self.inverse_warning,
            "inverse_error" => self.inverse_error,
            "running_chip" => self.running_chip,
            "model_ink" => self.model_ink,
            _ => return None,
        })
    }
}

/// Canonical role names the renderer maps onto `Theme`, in snake_case.
pub(crate) const ROLE_KEYS: [&str; 53] = [
    "primary",
    "primary_container",
    "on_primary_container",
    "selection_bg",
    "selection_fg",
    "secondary",
    "success",
    "warning",
    "on_surface",
    "on_surface_variant",
    "surface_container_lowest",
    "surface_container_low",
    "surface_container",
    "surface_container_high",
    "surface_container_highest",
    "outline",
    "outline_variant",
    "accent",
    "teal",
    "tertiary",
    "error",
    // Derived-role foundation (spec §2/§7.4): each has a canonical stock
    // fallback and derives from the resolved M3 roles when the source omits
    // it.
    "bright",
    "faint",
    "on_primary",
    "error_container",
    "on_error_container",
    "secondary_container",
    "on_secondary_container",
    "diff_added_ink",
    "diff_removed_ink",
    "diff_added_wash",
    "diff_removed_wash",
    "diff_hunk",
    "ok_soft",
    "warn_soft",
    "danger_soft",
    "info_soft",
    "chip",
    "chip_ink",
    "menu",
    "menu_ink",
    "scrim",
    "inverse_surface",
    "inverse_ink",
    // M3 Expressive rank 4: the tertiary family + inverse/secondary inks.
    "tertiary_container",
    "on_tertiary_container",
    "inverse_primary",
    "on_secondary",
    // M3 Expressive rank 9: the inverse-band outcome voices + Running chip.
    "inverse_success",
    "inverse_warning",
    "inverse_error",
    "running_chip",
    "model_ink",
];

/// Alternate spellings that fill a canonical role when the canonical
/// spelling itself is absent: Kern's stock JSON and Python-era sources spell
/// the diff inks `diff-added`/`diff-removed`, the M3 name for the inverse
/// ink is `inverseOnSurface`, and the spec's original name for the info
/// wash was `primary_soft` (stock key `primary-soft`).
const ROLE_ALIASES: [(&str, &str); 4] = [
    ("diff_added_ink", "diff_added"),
    ("diff_removed_ink", "diff_removed"),
    ("inverse_ink", "inverse_on_surface"),
    ("info_soft", "primary_soft"),
];

/// Painted text/background pairs with the WCAG 2.x AA floor each must meet:
/// 4.5:1 for body-size text, 3.0:1 for large text and UI accents. These are
/// the pairs the renderer actually draws — body text on the page background,
/// secondary text on the painted container cards, the primary accent on the
/// highest container, status colors on the page background, and the
/// derived-role pairs (bright/faint inks on the card rung, the on-ink on
/// every container fill, menu/chip inks, the inverse badge pair, diff
/// sign inks on their washes, the outcome voice inks on their soft washes,
/// the on-surface ink on the failure band, and the selection pair).
const AA_TEXT_CONTRAST: f64 = 4.5;
const AA_UI_CONTRAST: f64 = 3.0;
/// The high-emphasis `bright` ink floor on the card rung (spec §2: ≥ 7:1).
const AAA_TEXT_CONTRAST: f64 = 7.0;
/// The quiet `faint` marginalia floor: legible, but never the sole meaning
/// carrier (spec §2: ≥ 2.2 on its background).
const FAINT_CONTRAST: f64 = 2.2;
const PAINTED_PAIRS: [(&str, &str, f64); 36] = [
    (
        "on_primary_container",
        "primary_container",
        AA_TEXT_CONTRAST,
    ),
    ("on_surface", "surface_container_lowest", AA_TEXT_CONTRAST),
    (
        "on_surface_variant",
        "surface_container_lowest",
        AA_UI_CONTRAST,
    ),
    (
        "on_surface_variant",
        "surface_container_low",
        AA_UI_CONTRAST,
    ),
    ("on_surface_variant", "surface_container", AA_UI_CONTRAST),
    (
        "on_surface_variant",
        "surface_container_high",
        AA_UI_CONTRAST,
    ),
    ("primary", "surface_container_highest", AA_UI_CONTRAST),
    ("success", "surface_container_lowest", AA_TEXT_CONTRAST),
    ("warning", "surface_container_lowest", AA_TEXT_CONTRAST),
    ("error", "surface_container_lowest", AA_TEXT_CONTRAST),
    // Derived-role pairs.
    ("bright", "surface_container", AAA_TEXT_CONTRAST),
    ("faint", "surface_container", FAINT_CONTRAST),
    ("on_primary", "primary", AA_TEXT_CONTRAST),
    ("on_error_container", "error_container", AA_TEXT_CONTRAST),
    (
        "on_secondary_container",
        "secondary_container",
        AA_TEXT_CONTRAST,
    ),
    ("menu_ink", "menu", AA_TEXT_CONTRAST),
    ("chip_ink", "chip", AA_TEXT_CONTRAST),
    ("inverse_ink", "inverse_surface", AA_TEXT_CONTRAST),
    ("diff_added_ink", "diff_added_wash", AA_UI_CONTRAST),
    ("diff_removed_ink", "diff_removed_wash", AA_UI_CONTRAST),
    ("diff_hunk", "surface_container_low", AA_UI_CONTRAST),
    // Outcome voice inks on their pre-derived soft washes (spec §2): the
    // chips, notice bands, and the failure band's failure tail.
    ("success", "ok_soft", AA_UI_CONTRAST),
    ("warning", "warn_soft", AA_UI_CONTRAST),
    ("error", "danger_soft", AA_UI_CONTRAST),
    ("primary", "info_soft", AA_UI_CONTRAST),
    ("on_surface", "danger_soft", AA_TEXT_CONTRAST),
    // The selection pair (spec §7.2: selection ≥ 4.5); an omitted pair is
    // derived from the resolved primary against the card rung.
    ("selection_fg", "selection_bg", AA_TEXT_CONTRAST),
    // M3 Expressive rank 4: the tertiary badge accent on the lowest rung and
    // on the info notice wash, the tertiary container pair, the actionable
    // inverse-band ink, and the ink on filled secondary moments.
    ("tertiary", "surface_container_lowest", AA_UI_CONTRAST),
    ("tertiary", "info_soft", AA_UI_CONTRAST),
    (
        "on_tertiary_container",
        "tertiary_container",
        AA_TEXT_CONTRAST,
    ),
    ("inverse_primary", "inverse_surface", AA_TEXT_CONTRAST),
    ("on_secondary", "secondary", AA_TEXT_CONTRAST),
    // M3 Expressive rank 9: the outcome voices stepped for the inverse band
    // (the STOP badge / turn toast). Each must clear the 4.5:1 text floor on
    // inverse_surface; a source-provided voice that misses is dropped and
    // re-derived (per-role fallback), and the paint side falls back to the
    // neutral inverse_ink — the palette is never refused.
    ("inverse_success", "inverse_surface", AA_TEXT_CONTRAST),
    ("inverse_warning", "inverse_surface", AA_TEXT_CONTRAST),
    ("inverse_error", "inverse_surface", AA_TEXT_CONTRAST),
    // The dock's model chip is body-size text, so its ink must clear the
    // 4.5:1 text floor against the rung it actually paints on — the muted
    // 3.0:1 UI floor was the unreadable label the user reported.
    ("model_ink", "surface_container_high", AA_TEXT_CONTRAST),
];
/// Adjacent surface steps must stay distinguishable (1.02:1) or the derived
/// step falls back to stock; the canonical stock palettes sit at 1.06:1 or
/// above.
const MIN_STEP_RATIO: f64 = 1.02;
const SURFACE_LADDER: [&str; 5] = [
    "surface_container_lowest",
    "surface_container_low",
    "surface_container",
    "surface_container_high",
    "surface_container_highest",
];
/// Outcome washes that sit on the chrome rung (tool-card bodies, failure
/// bands, group summaries): each must stay a visible step above the rung it
/// replaces (spec §2: wash vs chrome ≥ the ladder step).
const WASH_STEPS: [&str; 9] = [
    "error_container",
    "secondary_container",
    "tertiary_container",
    "diff_added_wash",
    "diff_removed_wash",
    "ok_soft",
    "warn_soft",
    "danger_soft",
    "info_soft",
];

/// Source role keys are matched case-, separator- and case-insensitively:
/// standard M3/Matugen exports spell roles in camelCase
/// (`surfaceContainerHigh`, `onSurfaceVariant`, `outlineVariant`), while
/// hand-written sources use snake_case or kebab-case and some use uppercase.
fn normalize_role_key(key: &str) -> String {
    key.chars()
        .filter(|character| character.is_ascii_alphanumeric())
        .map(|character| character.to_ascii_lowercase())
        .collect()
}

/// WCAG 2.x relative luminance of an RGB color; None for non-RGB terminal
/// colors, which cannot be checked.
fn relative_luminance(color: Color) -> Option<f64> {
    let Color::Rgb { r, g, b } = color else {
        return None;
    };
    let channel = |value: u8| -> f64 {
        let value = f64::from(value) / 255.0;
        if value <= 0.03928 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    Some(0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b))
}

/// WCAG 2.x contrast ratio; None when either side is not RGB.
pub(crate) fn contrast_ratio(a: Color, b: Color) -> Option<f64> {
    let (a, b) = (relative_luminance(a)?, relative_luminance(b)?);
    let (light, dark) = if a >= b { (a, b) } else { (b, a) };
    Some((light + 0.05) / (dark + 0.05))
}

/// Resolved bases the derived roles are computed from (spec §7.4): the
/// source values when the source provides them, otherwise the mode's stock
/// fills.
struct RoleBases {
    primary: Color,
    secondary: Color,
    /// The resolved third-voice accent (source `tertiary` key, else derived
    /// from secondary). The tertiary container wash mixes from it.
    tertiary: Color,
    success: Color,
    error: Color,
    /// The warning voice: the `warn_soft` wash mixes from it.
    warning: Color,
    on_surface: Color,
    on_surface_variant: Color,
    /// The chrome rung (`surface_container_low`): the rung washes mix onto.
    chrome: Color,
    /// The card rung (`surface_container`): faint steps against it.
    card: Color,
    /// The element rung (`surface_container_highest`): menu/chip alias it.
    element: Color,
    /// The dock rung (`surface_container_high`): the model chip paints on it.
    dock: Color,
    bright: Color,
    faint: Color,
    menu: Color,
    chip: Color,
    diff_added_ink: Color,
    diff_removed_ink: Color,
}

/// Derived role values (spec §2/§7.4). Every `on_*` ink is contrast-derived
/// so its pair clears the AA text floor against any fill by construction.
#[derive(Clone, Copy)]
struct DerivedRoles {
    on_primary: Color,
    error_container: Color,
    on_error_container: Color,
    secondary_container: Color,
    on_secondary_container: Color,
    diff_added_wash: Color,
    diff_removed_wash: Color,
    /// Outcome soft washes: each voice ink tinted onto the chrome rung
    /// (spec §2), validated as a painted pair and as a ladder step.
    ok_soft: Color,
    warn_soft: Color,
    danger_soft: Color,
    info_soft: Color,
    chip_ink: Color,
    menu_ink: Color,
    scrim: Color,
    inverse_surface: Color,
    inverse_ink: Color,
    /// M3 Expressive rank 4: tertiary container wash + ink, the actionable
    /// inverse-band ink, and the ink on filled secondary moments.
    tertiary_container: Color,
    on_tertiary_container: Color,
    inverse_primary: Color,
    on_secondary: Color,
    /// M3 Expressive rank 9: outcome voices stepped for the inverse band and
    /// the pre-derived Running chip fill.
    inverse_success: Color,
    inverse_warning: Color,
    inverse_error: Color,
    running_chip: Color,
    /// Ink for the dock's model chip: the body ink contrast-stepped against
    /// `surface_container_high` (the rung the chip paints on).
    model_ink: Color,
}

/// Pure black/white anchors for the ink derivations. Every ink below is
/// picked as the highest-contrast of the palette inks and these anchors, so
/// each pair clears 4.5:1 against any RGB fill by construction.
const PURE_BLACK: Color = Color::Rgb { r: 0, g: 0, b: 0 };
const PURE_WHITE: Color = Color::Rgb {
    r: 255,
    g: 255,
    b: 255,
};

/// Derive the source-omitted roles from the resolved bases, exactly as the
/// stock palettes derive theirs. A source that spells a role explicitly
/// wins before this pass ever runs (see `assemble`).
fn derive_roles(bases: &RoleBases) -> DerivedRoles {
    // The palette's own inks first, then the pure anchors: a Matugen seed
    // gets a palette-faithful ink, and the anchors guarantee the floor.
    let ink_candidates = ink_candidates(bases.on_surface, bases.bright);
    // A container wash mixes a share of the voice color into the chrome
    // rung it replaces, far enough to read as a surface of its own while
    // staying on the palette (M3 container tones).
    let error_container = tone_mix(bases.error, bases.chrome, 35);
    let secondary_container = tone_mix(bases.secondary, bases.chrome, 30);
    // The tertiary container wash mixes the resolved third-voice accent into
    // the chrome rung at the same ratio as the secondary container.
    let tertiary_container = tone_mix(bases.tertiary, bases.chrome, 30);
    // The inverse pair is the polarity flip: a surface near the mode's
    // opposite neutral with a contrast-picked ink on it.
    let inverse_surface = tone_mix(bases.on_surface, bases.element, 85);
    DerivedRoles {
        on_primary: contrast_ink(bases.primary, &ink_candidates),
        error_container,
        on_error_container: contrast_ink(error_container, &ink_candidates),
        secondary_container,
        on_secondary_container: contrast_ink(secondary_container, &ink_candidates),
        // A diff wash tints the chrome rung with the sign ink at the same
        // ratio the render path used before the roles existed.
        diff_added_wash: tone_mix(bases.diff_added_ink, bases.chrome, 16),
        diff_removed_wash: tone_mix(bases.diff_removed_ink, bases.chrome, 16),
        // The outcome soft washes tint the chrome rung with their voice ink
        // at the same ratio the diff washes use, so a failure band, a
        // warning chip, or an info highlight reads as a surface of its own
        // while staying on the palette (spec §2).
        ok_soft: tone_mix(bases.success, bases.chrome, 16),
        warn_soft: tone_mix(bases.warning, bases.chrome, 16),
        danger_soft: tone_mix(bases.error, bases.chrome, 16),
        info_soft: tone_mix(bases.primary, bases.chrome, 16),
        // The active-row rung is the element rung; the chip is the element
        // rung stepped one notch toward the ink (the M3 state layer).
        menu_ink: contrast_ink(bases.menu, &ink_candidates),
        chip_ink: contrast_ink(bases.chip, &ink_candidates),
        // Modal backdrop target: neutral tone 0, not a palette color.
        scrim: PURE_BLACK,
        inverse_surface,
        inverse_ink: contrast_ink(inverse_surface, &ink_candidates),
        // M3 Expressive rank 4: the tertiary container pair, the actionable
        // inverse-band ink (primary stepped to clear the inverse surface),
        // and the contrast-picked ink on filled secondary moments.
        tertiary_container,
        on_tertiary_container: contrast_ink(tertiary_container, &ink_candidates),
        inverse_primary: derive_inverse_voice(bases.primary, inverse_surface),
        on_secondary: contrast_ink(bases.secondary, &ink_candidates),
        // M3 Expressive rank 9: each outcome voice stepped for the inverse
        // band (the STOP badge / turn toast), and the pre-derived Running
        // chip fill (byte-identical to the legacy per-frame tone_mix).
        inverse_success: derive_inverse_voice(bases.success, inverse_surface),
        inverse_warning: derive_inverse_voice(bases.warning, inverse_surface),
        inverse_error: derive_inverse_voice(bases.error, inverse_surface),
        running_chip: tone_mix(bases.primary, bases.chrome, 22),
        model_ink: derive_model_ink(bases.on_surface, bases.bright, bases.dock),
    }
}

/// Negotiated color tiers whose quantization a painted pair must survive.
/// Monochrome is excluded deliberately: every color resolves to `Reset`, so
/// there is no RGB pair to measure and the terminal's own default
/// foreground/background carries the text (meaning is never color-only).
const MEASURABLE_COLOR_TIERS: [ColorTier; 3] =
    [ColorTier::TrueColor, ColorTier::Ansi256, ColorTier::Ansi16];

/// The xterm system colors, exactly as `capability::ANSI16_RGB` spells them.
/// Local to the theme's quantization measurement; kept in sync by the tier
/// test, which pins the quantized pairs.
const TERMINAL_16_RGB: [(u8, u8, u8); 16] = [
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

/// The RGB a terminal paints for a negotiated color, so a quantized pair can
/// be measured back in RGB space. `Reset` has no guaranteed RGB (it is the
/// terminal's own default pair) and returns `None`.
fn terminal_rgb(color: Color) -> Option<(u8, u8, u8)> {
    match color {
        Color::Reset => None,
        Color::Rgb { r, g, b } => Some((r, g, b)),
        Color::Black => Some(TERMINAL_16_RGB[0]),
        Color::DarkRed => Some(TERMINAL_16_RGB[1]),
        Color::DarkGreen => Some(TERMINAL_16_RGB[2]),
        Color::DarkYellow => Some(TERMINAL_16_RGB[3]),
        Color::DarkBlue => Some(TERMINAL_16_RGB[4]),
        Color::DarkMagenta => Some(TERMINAL_16_RGB[5]),
        Color::DarkCyan => Some(TERMINAL_16_RGB[6]),
        Color::Grey => Some(TERMINAL_16_RGB[7]),
        Color::DarkGrey => Some(TERMINAL_16_RGB[8]),
        Color::Red => Some(TERMINAL_16_RGB[9]),
        Color::Green => Some(TERMINAL_16_RGB[10]),
        Color::Yellow => Some(TERMINAL_16_RGB[11]),
        Color::Blue => Some(TERMINAL_16_RGB[12]),
        Color::Magenta => Some(TERMINAL_16_RGB[13]),
        Color::Cyan => Some(TERMINAL_16_RGB[14]),
        Color::White => Some(TERMINAL_16_RGB[15]),
        Color::AnsiValue(index) => Some(xterm_palette_rgb(index)),
    }
}

/// The xterm-256 palette entry for an index: the 0..=15 system colors, the
/// 16..=231 6×6×6 cube, and the 232..=255 grey ramp (same formula as
/// `capability::xterm_rgb`).
fn xterm_palette_rgb(index: u8) -> (u8, u8, u8) {
    let index = usize::from(index);
    match index {
        0..=15 => TERMINAL_16_RGB[index],
        16..=231 => {
            let index = index - 16;
            let component = |value: usize| -> u8 {
                if value == 0 {
                    0
                } else {
                    (55 + value * 40) as u8
                }
            };
            (
                component(index / 36),
                component((index / 6) % 6),
                component(index % 6),
            )
        }
        _ => {
            let value = (8 + (index - 232) * 10) as u8;
            (value, value, value)
        }
    }
}

/// The capability profile for one negotiated tier, enough to quantize a
/// painted pair (`theme` never consults the live terminal).
fn tier_profile(tier: ColorTier) -> CapabilityProfile {
    CapabilityProfile {
        color: tier,
        glyph: GlyphTier::UnicodeSafe,
        layout: LayoutTier::Regular,
        alternate_screen: false,
    }
}

/// Contrast of a painted pair after the terminal quantizes both sides for
/// `tier`; `None` when either side has no measurable RGB (monochrome, or a
/// non-RGB input the terminal cannot resolve).
fn tier_contrast(ink: Color, fill: Color, tier: ColorTier) -> Option<f64> {
    let profile = tier_profile(tier);
    let ink = terminal_rgb(profile.color(ink))?;
    let fill = terminal_rgb(profile.color(fill))?;
    contrast_ratio(
        Color::Rgb {
            r: ink.0,
            g: ink.1,
            b: ink.2,
        },
        Color::Rgb {
            r: fill.0,
            g: fill.1,
            b: fill.2,
        },
    )
}

/// The lowest quantized contrast across the measurable tiers — the ratio a
/// user is guaranteed to see on whichever tier they run. `None` only when no
/// tier yields a checkable pair.
fn worst_tier_contrast(ink: Color, fill: Color) -> Option<f64> {
    MEASURABLE_COLOR_TIERS
        .into_iter()
        .filter_map(|tier| tier_contrast(ink, fill, tier))
        .reduce(f64::min)
}

/// Whether the pair clears the AA text floor in EVERY measurable tier.
fn clears_model_floor(ink: Color, fill: Color) -> bool {
    worst_tier_contrast(ink, fill).is_some_and(|ratio| ratio >= AA_TEXT_CONTRAST)
}

/// The dock's model-chip ink: `on_surface` (the M3 body ink) as long as it
/// clears the AA text floor against the rung the chip paints on — in every
/// negotiated color tier, not just truecolor — otherwise stepped through
/// `bright` toward the pure anchors with the SAME contrast-stepping walk the
/// inverse voices use. Never a hardcoded white: a pair that cannot clear
/// after stepping (Ansi16 can collapse a rung to mid-grey, where white and
/// black both sit near 3.95:1) keeps the highest worst-tier contrast, a
/// neutral readable ink rather than shipping the old low-contrast label.
fn derive_model_ink(on_surface: Color, bright: Color, dock: Color) -> Color {
    // Palette inks first for harmony, then the pure anchors that clear the
    // floor against any RGB fill by construction.
    let candidates = ink_candidates(on_surface, bright);
    for ink in candidates {
        if clears_model_floor(ink, dock) {
            return ink;
        }
    }
    // Step toward whichever anchor opens the larger gap against the rung;
    // the first candidate that clears every measurable tier wins.
    let target = if contrast_ratio(PURE_WHITE, dock).unwrap_or(0.0)
        >= contrast_ratio(PURE_BLACK, dock).unwrap_or(0.0)
    {
        PURE_WHITE
    } else {
        PURE_BLACK
    };
    let mut best = on_surface;
    let mut best_worst = worst_tier_contrast(on_surface, dock);
    for percent in [25, 50, 75, 100] {
        let candidate = tone_mix(on_surface, target, percent);
        let worst = worst_tier_contrast(candidate, dock);
        if worst.is_some_and(|value| best_worst.is_none_or(|current| value > current)) {
            best = candidate;
            best_worst = worst;
        }
        if clears_model_floor(candidate, dock) {
            return candidate;
        }
    }
    best
}

/// The ink candidates every contrast-picked ink chooses from: the palette
/// inks first for harmony, then the pure anchors that clear the floor
/// against any RGB fill by construction.
fn ink_candidates(on_surface: Color, bright: Color) -> [Color; 4] {
    [on_surface, bright, PURE_WHITE, PURE_BLACK]
}

/// The selection fill derived from the resolved primary (spec §2): the
/// primary itself when it already clears the 3.0 UI floor against the card
/// rung it highlights, otherwise stepped toward the contrast anchor until
/// the floor holds. A seed that omits the selection roles therefore never
/// inherits another palette's selection color verbatim.
fn derive_selection_bg(primary: Color, card: Color) -> Color {
    if contrast_ratio(primary, card).is_none_or(|ratio| ratio >= AA_UI_CONTRAST) {
        return primary;
    }
    // Step toward whichever anchor opens the larger contrast gap against
    // the rung; the first candidate that clears the floor wins.
    let target = if contrast_ratio(PURE_WHITE, card).unwrap_or(0.0)
        >= contrast_ratio(PURE_BLACK, card).unwrap_or(0.0)
    {
        PURE_WHITE
    } else {
        PURE_BLACK
    };
    let mut best = primary;
    let mut best_ratio = contrast_ratio(primary, card);
    for percent in [25, 50, 75, 100] {
        let candidate = tone_mix(primary, target, percent);
        let ratio = contrast_ratio(candidate, card);
        if ratio.is_some_and(|value| best_ratio.is_none_or(|current| value > current)) {
            best = candidate;
            best_ratio = ratio;
        }
        if ratio.is_some_and(|value| value >= AA_UI_CONTRAST) {
            return candidate;
        }
    }
    best
}

/// The best ink for a fill: the first candidate that clears the AA text
/// floor (palette inks first for harmony), falling back to the highest
/// contrast candidate — pure black or white, which together clear 4.5:1
/// against any RGB fill. Uncheckable (non-RGB) fills keep the first
/// candidate.
fn contrast_ink(fill: Color, candidates: &[Color; 4]) -> Color {
    for &candidate in candidates {
        if contrast_ratio(candidate, fill).is_some_and(|ratio| ratio >= AA_TEXT_CONTRAST) {
            return candidate;
        }
    }
    let mut best = candidates[0];
    let mut best_ratio = contrast_ratio(best, fill);
    for &candidate in &candidates[1..] {
        let ratio = contrast_ratio(candidate, fill);
        if ratio.is_some_and(|value| best_ratio.is_none_or(|current| value > current)) {
            best = candidate;
            best_ratio = ratio;
        }
    }
    best
}

/// The high-emphasis neutral: the body ink pushed toward the mode's extreme
/// so it reads as the strongest ink on the palette (spec §2 `bright`).
fn derive_bright(on_surface: Color, mode: ThemeMode) -> Color {
    match mode {
        ThemeMode::Dark => tone_mix(PURE_WHITE, on_surface, 40),
        ThemeMode::Light => tone_mix(PURE_BLACK, on_surface, 40),
    }
}

/// The quiet marginalia ink: the meta ink stepped toward the card rung,
/// backing off until the 2.2:1 floor holds so a washed-out source still
/// keeps its faint role legible (spec §2 `faint`).
fn derive_faint(on_surface_variant: Color, card: Color) -> Color {
    for percent in [25, 15, 8, 0] {
        let candidate = tone_mix(on_surface_variant, card, percent);
        if contrast_ratio(candidate, card).is_none_or(|ratio| ratio >= FAINT_CONTRAST) {
            return candidate;
        }
    }
    on_surface_variant
}

/// Rotate an RGB color's hue by `degrees` in HSL, preserving saturation and
/// lightness. A deterministic, dependency-free approximation of the M3
/// tertiary relationship (tertiary sits ~60° around the hue wheel from the
/// seed/secondary). Non-RGB colors pass through unchanged.
fn rotate_hue(color: Color, degrees: f64) -> Color {
    let Color::Rgb { r, g, b } = color else {
        return color;
    };
    let (rf, gf, bf) = (
        f64::from(r) / 255.0,
        f64::from(g) / 255.0,
        f64::from(b) / 255.0,
    );
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let delta = max - min;
    let lightness = (max + min) / 2.0;
    if delta == 0.0 {
        // A neutral has no hue to rotate.
        return color;
    }
    let saturation = if lightness > 0.5 {
        delta / (2.0 - max - min)
    } else {
        delta / (max + min)
    };
    let mut hue = if max == rf {
        (gf - bf) / delta + (if gf < bf { 6.0 } else { 0.0 })
    } else if max == gf {
        (bf - rf) / delta + 2.0
    } else {
        (rf - gf) / delta + 4.0
    };
    hue = (hue * 60.0 + degrees).rem_euclid(360.0) / 360.0;
    let hue_to_rgb = |p: f64, q: f64, mut t: f64| -> f64 {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            return p + (q - p) * 6.0 * t;
        }
        if t < 1.0 / 2.0 {
            return q;
        }
        if t < 2.0 / 3.0 {
            return p + (q - p) * (2.0 / 3.0 - t) * 6.0;
        }
        p
    };
    let (q, p) = if lightness < 0.5 {
        (
            lightness * (1.0 + saturation),
            2.0 * lightness - lightness * (1.0 + saturation),
        )
    } else {
        (
            lightness + saturation - lightness * saturation,
            2.0 * lightness - (lightness + saturation - lightness * saturation),
        )
    };
    let channel = |t: f64| -> u8 { (hue_to_rgb(p, q, t) * 255.0).round().clamp(0.0, 255.0) as u8 };
    Color::Rgb {
        r: channel(hue + 1.0 / 3.0),
        g: channel(hue),
        b: channel(hue - 1.0 / 3.0),
    }
}

/// The third-voice accent when the source omits `tertiary` (M3 Expressive
/// rank 4): the resolved secondary hue-rotated ~60° so it reads as a distinct
/// accent, then stepped toward the contrast anchor until it clears the 3.0
/// badge floor on the lowest rung. Never a copy of primary or secondary, so
/// the badge hierarchy does not flatten.
fn derive_tertiary(secondary: Color, lowest: Color) -> Color {
    let rotated = rotate_hue(secondary, 60.0);
    if contrast_ratio(rotated, lowest).is_none_or(|ratio| ratio >= AA_UI_CONTRAST) {
        return rotated;
    }
    let target = if contrast_ratio(PURE_WHITE, lowest).unwrap_or(0.0)
        >= contrast_ratio(PURE_BLACK, lowest).unwrap_or(0.0)
    {
        PURE_WHITE
    } else {
        PURE_BLACK
    };
    let mut best = rotated;
    let mut best_ratio = contrast_ratio(rotated, lowest);
    for percent in [25, 50, 75, 100] {
        let candidate = tone_mix(rotated, target, percent);
        let ratio = contrast_ratio(candidate, lowest);
        if ratio.is_some_and(|value| best_ratio.is_none_or(|current| value > current)) {
            best = candidate;
            best_ratio = ratio;
        }
        if ratio.is_some_and(|value| value >= AA_UI_CONTRAST) {
            return candidate;
        }
    }
    best
}

/// An ink stepped for the inverse band (M3 inversePrimary and the rank-9
/// outcome voices): the resolved voice stepped toward the contrast anchor
/// until it clears the 4.5 text floor on the inverse surface. A voice that
/// already reads on the band stays verbatim. Generalized from the rank-4
/// `derive_inverse_primary` so success/warning/error share the exact same
/// stepping algorithm (the anchor walk guarantees the floor by construction:
/// for any RGB fill at least one of pure white/black clears 4.5:1).
fn derive_inverse_voice(voice: Color, inverse_surface: Color) -> Color {
    if contrast_ratio(voice, inverse_surface).is_none_or(|ratio| ratio >= AA_TEXT_CONTRAST) {
        return voice;
    }
    let target = if contrast_ratio(PURE_WHITE, inverse_surface).unwrap_or(0.0)
        >= contrast_ratio(PURE_BLACK, inverse_surface).unwrap_or(0.0)
    {
        PURE_WHITE
    } else {
        PURE_BLACK
    };
    let mut best = voice;
    let mut best_ratio = contrast_ratio(voice, inverse_surface);
    for percent in [25, 50, 75, 100] {
        let candidate = tone_mix(voice, target, percent);
        let ratio = contrast_ratio(candidate, inverse_surface);
        if ratio.is_some_and(|value| best_ratio.is_none_or(|current| value > current)) {
            best = candidate;
            best_ratio = ratio;
        }
        if ratio.is_some_and(|value| value >= AA_TEXT_CONTRAST) {
            return candidate;
        }
    }
    best
}

/// Honor XDG overrides the way `prefs_path` does: an explicit
/// XDG_CONFIG_HOME/XDG_CACHE_HOME wins, otherwise the path hangs off HOME.
fn xdg_dir(env: &str, home: Option<&Path>, fallback: &str) -> Option<PathBuf> {
    if let Ok(value) = std::env::var(env) {
        return Some(PathBuf::from(value));
    }
    home.map(|home| home.join(fallback))
}

/// Convert an 8-bit RGB triple to HSL (`hue` in `0.0..360.0`, `sat` and
/// `light` in `0.0..=1.0`). Pure Rust, dependency-free.
fn rgb_to_hsl(r: u8, g: u8, b: u8) -> (f64, f64, f64) {
    let (rf, gf, bf) = (
        f64::from(r) / 255.0,
        f64::from(g) / 255.0,
        f64::from(b) / 255.0,
    );
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let delta = max - min;
    let light = (max + min) / 2.0;
    if delta == 0.0 {
        return (0.0, 0.0, light);
    }
    let sat = if light > 0.5 {
        delta / (2.0 - max - min)
    } else {
        delta / (max + min)
    };
    let hue = if max == rf {
        ((gf - bf) / delta + if gf < bf { 6.0 } else { 0.0 }) * 60.0
    } else if max == gf {
        ((bf - rf) / delta + 2.0) * 60.0
    } else {
        ((rf - gf) / delta + 4.0) * 60.0
    };
    (
        hue.rem_euclid(360.0),
        sat.clamp(0.0, 1.0),
        light.clamp(0.0, 1.0),
    )
}

/// Convert HSL (`hue_deg` in degrees, `sat` and `light` in `0.0..=1.0`) to
/// `Color::Rgb`.
fn hsl_to_color(hue_deg: f64, sat: f64, light: f64) -> Color {
    let sat = sat.clamp(0.0, 1.0);
    let light = light.clamp(0.0, 1.0);
    if sat == 0.0 {
        let v = (light * 255.0).round().clamp(0.0, 255.0) as u8;
        return Color::Rgb { r: v, g: v, b: v };
    }
    let hue = hue_deg.rem_euclid(360.0) / 360.0;
    let q = if light < 0.5 {
        light * (1.0 + sat)
    } else {
        light + sat - light * sat
    };
    let p = 2.0 * light - q;
    let hue_to_rgb = |mut t: f64| -> f64 {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            return p + (q - p) * 6.0 * t;
        }
        if t < 1.0 / 2.0 {
            return q;
        }
        if t < 2.0 / 3.0 {
            return p + (q - p) * (2.0 / 3.0 - t) * 6.0;
        }
        p
    };
    let channel = |t: f64| -> u8 { (hue_to_rgb(t) * 255.0).round().clamp(0.0, 255.0) as u8 };
    Color::Rgb {
        r: channel(hue + 1.0 / 3.0),
        g: channel(hue),
        b: channel(hue - 1.0 / 3.0),
    }
}

/// Gently step `color` toward `target` until it clears `floor` contrast against
/// `bg`. Preserves the original color verbatim when it already clears.
fn step_to_contrast(color: Color, bg: Color, floor: f64, target: Color) -> Color {
    if contrast_ratio(color, bg).is_none_or(|ratio| ratio >= floor) {
        return color;
    }
    let mut best = color;
    let mut best_ratio = contrast_ratio(color, bg);
    for percent in (5..=100).step_by(5) {
        let candidate = tone_mix(color, target, percent);
        let ratio = contrast_ratio(candidate, bg);
        if ratio.is_some_and(|value| best_ratio.is_none_or(|current| value > current)) {
            best = candidate;
            best_ratio = ratio;
        }
        if ratio.is_some_and(|value| value >= floor) {
            return candidate;
        }
    }
    best
}

/// Decode a Windows DWM `AccentColor` REG_DWORD (`0xAABBGGRR`) into `(r, g, b)`.
#[cfg(any(windows, test))]
pub(crate) fn decode_abgr_dword(dword: u32) -> (u8, u8, u8) {
    let r = (dword & 0xFF) as u8;
    let g = ((dword >> 8) & 0xFF) as u8;
    let b = ((dword >> 16) & 0xFF) as u8;
    (r, g, b)
}

/// Decode a Windows DWM `ColorizationColor` REG_DWORD (`0xAARRGGBB`) into
/// `(r, g, b)`.
#[cfg(any(windows, test))]
pub(crate) fn decode_argb_dword(dword: u32) -> (u8, u8, u8) {
    let r = ((dword >> 16) & 0xFF) as u8;
    let g = ((dword >> 8) & 0xFF) as u8;
    let b = (dword & 0xFF) as u8;
    (r, g, b)
}

#[cfg(windows)]
mod win32_theme {
    use super::ThemeMode;
    use std::ffi::c_void;

    const HKEY_CURRENT_USER: isize = 0x8000_0001_u32 as i32 as isize;
    const RRF_RT_REG_DWORD: u32 = 0x0000_0010;
    const ERROR_SUCCESS: i32 = 0;

    #[link(name = "advapi32")]
    extern "system" {
        fn RegGetValueW(
            hkey: isize,
            lp_sub_key: *const u16,
            lp_value: *const u16,
            dw_flags: u32,
            pdw_type: *mut u32,
            pv_data: *mut c_void,
            pcb_data: *mut u32,
        ) -> i32;
    }

    fn encode_utf16_nul(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn read_hkcu_dword(subkey: &str, value: &str) -> Option<u32> {
        let subkey_w = encode_utf16_nul(subkey);
        let value_w = encode_utf16_nul(value);
        let mut data: u32 = 0;
        let mut data_size: u32 = std::mem::size_of::<u32>() as u32;
        // SAFETY: `subkey_w` and `value_w` are NUL-terminated UTF-16 buffers,
        // and `data`/`data_size` point to valid stack-allocated u32 values.
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                subkey_w.as_ptr(),
                value_w.as_ptr(),
                RRF_RT_REG_DWORD,
                std::ptr::null_mut(),
                (&mut data as *mut u32).cast::<c_void>(),
                &mut data_size,
            )
        };
        (status == ERROR_SUCCESS && data_size == std::mem::size_of::<u32>() as u32).then_some(data)
    }

    pub(super) fn read_accent_rgb() -> Option<(u8, u8, u8)> {
        if let Some(dword) = read_hkcu_dword(r"Software\Microsoft\Windows\DWM", "AccentColor") {
            return Some(super::decode_abgr_dword(dword));
        }
        read_hkcu_dword(r"Software\Microsoft\Windows\DWM", "ColorizationColor")
            .map(super::decode_argb_dword)
    }

    pub(super) fn read_system_theme_mode() -> Option<ThemeMode> {
        read_hkcu_dword(
            r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
            "AppsUseLightTheme",
        )
        .map(|value| {
            if value == 0 {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            }
        })
    }
}

/// Source priority: the explicit MATUGEN_COLORS_PATH, then the lampshell
/// scheme, then the generic Matugen cache and config exports.
fn source_paths(
    matugen_path: Option<&Path>,
    config_dir: Option<&Path>,
    cache_dir: Option<&Path>,
) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(path) = matugen_path {
        paths.push(path.to_path_buf());
    }
    if let Some(config) = config_dir {
        paths.push(config.join("quickshell/lampshell/theme/colors.json"));
    }
    if let Some(cache) = cache_dir {
        paths.push(cache.join("matugen/colors.json"));
    }
    if let Some(config) = config_dir {
        paths.push(config.join("matugen/colors.json"));
    }
    paths
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        path::{Path, PathBuf},
        sync::atomic::{AtomicU64, Ordering},
        time::{SystemTime, UNIX_EPOCH},
    };

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            static NEXT_ID: AtomicU64 = AtomicU64::new(0);
            let unique = format!(
                "kepik-tui-theme-{}-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .expect("system time before Unix epoch")
                    .as_nanos(),
                NEXT_ID.fetch_add(1, Ordering::Relaxed),
            );
            let path = std::env::temp_dir().join(unique);
            fs::create_dir(&path).expect("create test directory");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }

        fn write(&self, relative: &str, contents: &str) -> PathBuf {
            let path = self.0.join(relative);
            fs::create_dir_all(path.parent().expect("test path has parent"))
                .expect("create test parent directory");
            fs::write(&path, contents).expect("write test theme");
            path
        }

        // Use the fixture's source roots, not the runner's XDG environment.
        fn try_load_theme(&self, explicit: Option<&Path>, mode: ThemeMode) -> io::Result<Theme> {
            let config = self.path().join(".config");
            let cache = self.path().join(".cache");
            Theme::try_load_source_paths(source_paths(explicit, Some(&config), Some(&cache)), mode)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Parse a six-digit test hex spelling into an RGB color.
    fn hex_color(text: &str) -> Color {
        let hex = text.strip_prefix('#').expect("test hex has a # prefix");
        Color::Rgb {
            r: u8::from_str_radix(&hex[0..2], 16).expect("test hex red"),
            g: u8::from_str_radix(&hex[2..4], 16).expect("test hex green"),
            b: u8::from_str_radix(&hex[4..6], 16).expect("test hex blue"),
        }
    }

    #[test]
    fn matugen_hex_siblings_are_used_at_every_supported_object_depth() {
        let expected = Color::Rgb {
            r: 171,
            g: 205,
            b: 239,
        };
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let hex = match mode {
                ThemeMode::Dark => "#abcdef",
                ThemeMode::Light => "#234567",
            };
            let expected = if mode == ThemeMode::Dark {
                expected
            } else {
                Color::Rgb {
                    r: 35,
                    g: 69,
                    b: 103,
                }
            };
            for value in [
                serde_json::json!({"color":"broken", "hex":hex}),
                serde_json::json!({"default":{"color":"broken", "hex":hex}}),
                serde_json::json!({mode.scheme_key():{"color":"broken", "hex":hex}}),
            ] {
                let theme = Theme::from_json_mode(serde_json::json!({"primary":value}), mode)
                    .unwrap_or_else(|error| panic!("{mode:?}: {value}: {error}"));
                assert_eq!(theme.primary, expected, "{mode:?}: {value}");
            }
        }
    }

    #[test]
    fn contrast_is_rechecked_after_a_source_role_falls_back() {
        let theme = Theme::from_json(serde_json::json!({
            "primary":"#101010", "on_primary":"#ffffff", "on_surface":"#eae0e1"
        }))
        .unwrap();
        assert_eq!(theme.primary, Theme::stock_theme(ThemeMode::Dark).primary);
        assert!(
            contrast_ratio(theme.on_primary, theme.primary)
                .is_some_and(|ratio| ratio >= AA_TEXT_CONTRAST),
            "on_primary was only validated against the rejected primary"
        );
        assert_eq!(
            theme.on_surface,
            Color::Rgb {
                r: 234,
                g: 224,
                b: 225
            }
        );
    }

    #[test]
    fn primary_container_ink_is_checked_against_its_resolved_fill() {
        let theme = Theme::from_json(serde_json::json!({
            "primary_container":"#ffffff", "on_primary_container":"#ffffff",
            "primary":"#abcdef"
        }))
        .unwrap();
        assert!(
            contrast_ratio(theme.on_primary_container, theme.primary_container)
                .is_some_and(|ratio| ratio >= AA_TEXT_CONTRAST)
        );
        assert_eq!(
            theme.primary,
            Color::Rgb {
                r: 171,
                g: 205,
                b: 239
            }
        );
    }

    #[test]
    fn role_table_covers_each_theme_color_once_except_the_teal_input_alias() {
        let mut unique = std::collections::HashSet::new();
        for role in ROLE_KEYS {
            assert!(unique.insert(role), "duplicate role: {role}");
            for mode in [ThemeMode::Dark, ThemeMode::Light] {
                let color = Theme::stock_theme(mode).role_color(role);
                if role == "teal" {
                    assert!(color.is_none(), "teal is an input alias, not a Theme field");
                } else {
                    assert!(matches!(color, Some(Color::Rgb { .. })), "{mode:?}: {role}");
                }
            }
        }
        // One mode field plus 52 color fields. Changing the Theme table must
        // keep this explicit count in sync with the public struct.
        assert_eq!(unique.len() - 1, 52);
    }

    #[test]
    fn resolved_stock_roles_downgrade_deterministically_for_each_terminal_tier() {
        use crate::capability::{CapabilityProfile, ColorTier, GlyphTier};

        for (term, colorterm, no_color, tier) in [
            (
                "xterm-256color",
                Some("truecolor"),
                false,
                ColorTier::TrueColor,
            ),
            ("tmux-256color", None, false, ColorTier::Ansi256),
            ("xterm", None, false, ColorTier::Ansi16),
            (
                "xterm-direct",
                Some("truecolor"),
                true,
                ColorTier::Monochrome,
            ),
            ("dumb", Some("truecolor"), false, ColorTier::Monochrome),
        ] {
            let profile =
                CapabilityProfile::detect(no_color, Some(term), colorterm, true, 80, 24, true);
            assert_eq!(profile.color, tier);
            assert_eq!(profile.alternate_screen, term != "dumb");
            assert_eq!(
                profile.glyph,
                if term == "dumb" {
                    GlyphTier::Ascii
                } else {
                    GlyphTier::UnicodeSafe
                }
            );
            for mode in [ThemeMode::Dark, ThemeMode::Light] {
                let theme = Theme::stock_theme(mode);
                for (role, color) in ROLE_KEYS
                    .into_iter()
                    .filter_map(|role| theme.role_color(role).map(|color| (role, color)))
                {
                    let adapted = profile.color(color);
                    let context = format!("{term}: {mode:?} {role}");
                    assert_eq!(profile.color(adapted), adapted, "{context}");
                    match tier {
                        ColorTier::TrueColor => assert_eq!(adapted, color, "{context}"),
                        ColorTier::Ansi256 => {
                            assert!(matches!(adapted, Color::AnsiValue(_)), "{context}")
                        }
                        ColorTier::Ansi16 => assert!(
                            !matches!(
                                adapted,
                                Color::Rgb { .. } | Color::AnsiValue(_) | Color::Reset
                            ),
                            "{context}"
                        ),
                        ColorTier::Monochrome => assert_eq!(adapted, Color::Reset, "{context}"),
                    }
                }
            }
            // Pin a real role's bytes/indices, not just the output type.
            let primary = Theme::stock_theme(ThemeMode::Dark).primary;
            assert_eq!(
                profile.color(primary),
                match tier {
                    ColorTier::TrueColor => Color::Rgb {
                        r: 122,
                        g: 162,
                        b: 247
                    },
                    ColorTier::Ansi256 => Color::AnsiValue(111),
                    ColorTier::Ansi16 => Color::Grey,
                    ColorTier::Monochrome => Color::Reset,
                }
            );
        }
    }

    #[test]
    fn failed_source_reload_never_commits_a_partial_palette_or_layout() {
        use crate::{theme_reload::commit_theme_reload, ViewState};

        let dir = TestDir::new();
        let path = dir.write(
            "colors.json",
            r##"{"primaryContainer":"#162c54","primary":"#abcdef"}"##,
        );
        let load = || Theme::try_load_sources_mode(None, Some(&path), ThemeMode::Dark);
        let mut active = load().unwrap();
        let original = active.clone();
        let mut view = ViewState::new(80, 24);
        view.push_turn_with_id("u", "last good user turn".into(), true, &active);
        let assert_painted = |view: &ViewState, theme: &Theme| {
            assert!(view.wrapped_lines.iter().any(|line| {
                line.bg == Some(theme.primary_container)
                    && line
                        .spans
                        .iter()
                        .any(|span| span.text.contains("last good user turn"))
            }));
        };
        assert_painted(&view, &original);

        // The new fill is valid on its own, but the writer has not finished
        // the JSON. It must not leak into either the theme or cached rows.
        fs::write(&path, r##"{"primaryContainer":"#402030","primary": "##).unwrap();
        let truncated = load();
        assert_eq!(
            truncated.as_ref().unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        fs::remove_file(&path).unwrap();
        let missing = load();
        assert_eq!(
            missing.as_ref().unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        for failed in [truncated, missing] {
            assert_eq!(
                commit_theme_reload(failed, &mut active, &mut view),
                "theme reload failed; current palette retained"
            );
            assert_eq!(active, original);
            assert_painted(&view, &original);
        }

        fs::write(
            &path,
            r##"{"primaryContainer":"#402030","primary":"#f1b7c8"}"##,
        )
        .unwrap();
        let candidate = load().unwrap();
        assert_ne!(candidate.primary_container, original.primary_container);
        assert_ne!(candidate.primary, original.primary);
        assert_eq!(
            commit_theme_reload(Ok(candidate.clone()), &mut active, &mut view),
            "theme reloaded"
        );
        assert_eq!(active, candidate);
        assert_painted(&view, &candidate);
    }

    #[test]
    fn lampshell_source_selector_does_not_discard_the_real_material_palette() {
        let home = TestDir::new();
        let path = home.write(
            ".config/quickshell/lampshell/theme/colors.json",
            r##"{
            "accent":"custom", "accent_source":"custom", "source_color":"#f1b7c8",
            "primary":"#f1b7c8", "tertiary":"#dfc1ac", "on_surface":"#eae0e1",
            "surface_container_lowest":"#110d0e", "surface_container_low":"#1f1a1b",
            "surface_container":"#231f20", "surface_container_high":"#2e292a",
            "surface_container_highest":"#393435", "outline":"#9c8d90",
            "outline_variant":"#504447", "on_primary_container":null
        }"##,
        );
        let theme = home.try_load_theme(None, ThemeMode::Dark).unwrap();
        assert_eq!(
            theme.primary,
            Color::Rgb {
                r: 241,
                g: 183,
                b: 200
            }
        );
        assert_eq!(
            theme.accent,
            Color::Rgb {
                r: 223,
                g: 193,
                b: 172
            }
        );
        assert_eq!(
            theme.surface_container_lowest,
            Color::Rgb {
                r: 17,
                g: 13,
                b: 14
            }
        );
        assert_eq!(
            theme.surface_container_low,
            Color::Rgb {
                r: 31,
                g: 26,
                b: 27
            }
        );
        assert_eq!(
            theme.surface_container,
            Color::Rgb {
                r: 35,
                g: 31,
                b: 32
            }
        );
        assert_eq!(
            theme.surface_container_high,
            Color::Rgb {
                r: 46,
                g: 41,
                b: 42
            }
        );
        assert_eq!(
            theme.surface_container_highest,
            Color::Rgb {
                r: 57,
                g: 52,
                b: 53
            }
        );
        assert_eq!(
            theme,
            Theme::try_load_sources_mode(None, Some(&path), ThemeMode::Dark).unwrap()
        );
    }

    #[test]
    fn per_role_color_falls_back_to_valid_hex_sibling() {
        let theme = Theme::from_json_mode(
            serde_json::json!({
                "primary":{"default":{"color":null,"hex":"#abcdef"}},
                "tertiary":{"dark":{"color":"broken","hex":"#dfc1ac"}},
                "on_surface":"#eae0e1"
            }),
            ThemeMode::Dark,
        )
        .unwrap();
        assert_eq!(
            theme.primary,
            Color::Rgb {
                r: 171,
                g: 205,
                b: 239
            }
        );
        assert_eq!(
            theme.accent,
            Color::Rgb {
                r: 223,
                g: 193,
                b: 172
            }
        );
    }

    #[test]
    fn valid_roles_survive_metadata_nulls_and_per_role_matugen_objects() {
        let theme = Theme::from_json_mode(
            serde_json::json!({
                "primary":{"default":{"color":"#f1b7c8"}}, "accent":"custom",
                "tertiary":{"dark":{"hex":"#dfc1ac"},"light":{"color":"#123456"}},
                "error":null, "outline":"not a color", "on_surface":"#eae0e1"
            }),
            ThemeMode::Dark,
        )
        .unwrap();
        assert_eq!(
            theme.primary,
            Color::Rgb {
                r: 241,
                g: 183,
                b: 200
            }
        );
        assert_eq!(
            theme.accent,
            Color::Rgb {
                r: 223,
                g: 193,
                b: 172
            }
        );
        assert_eq!(
            theme.on_surface,
            Color::Rgb {
                r: 234,
                g: 224,
                b: 225
            }
        );
        let explicit = Theme::from_json(
            serde_json::json!({"accent":"#010203","teal":"#112233","tertiary":"#abcdef"}),
        )
        .unwrap();
        assert_eq!(explicit.accent, Color::Rgb { r: 1, g: 2, b: 3 });
    }

    #[test]
    fn both_stock_fallbacks_match_every_used_canonical_role() {
        for (mode, source) in [
            (
                ThemeMode::Dark,
                include_str!("../themes/midnight-glass.json"),
            ),
            (ThemeMode::Light, include_str!("../themes/daylight.json")),
        ] {
            let stock: Value = serde_json::from_str(source).unwrap();
            let canonical = &stock["colors"];
            let theme = Theme::stock_theme(mode);
            assert_eq!(theme.mode, mode);
            for (color, role) in [
                (theme.primary, "primary"),
                (theme.primary_container, "primary-soft"),
                (theme.on_primary_container, "text"),
                (theme.on_surface, "text"),
                (theme.on_surface_variant, "muted"),
                (theme.surface_container_lowest, "canvas"),
                (theme.surface_container_low, "chrome"),
                (theme.surface_container, "card"),
                (theme.surface_container_high, "panel"),
                (theme.surface_container_highest, "element"),
                (theme.outline, "border-hi"),
                (theme.outline_variant, "border"),
                (theme.accent, "accent"),
                (theme.error, "error"),
                (theme.bright, "bright"),
                (theme.faint, "faint"),
                (theme.menu, "menu"),
                (theme.chip, "chip"),
                (theme.diff_added_ink, "diff-added"),
                (theme.diff_removed_ink, "diff-removed"),
                (theme.diff_hunk, "diff-hunk"),
                (theme.tertiary, "teal"),
            ] {
                let Color::Rgb { r, g, b } = color else {
                    panic!("stock role {role} is not RGB")
                };
                assert_eq!(
                    format!("#{r:02x}{g:02x}{b:02x}"),
                    canonical[role].as_str().unwrap()
                );
            }
        }
    }

    #[test]
    fn multischeme_selection_is_explicit_preserves_roles_and_never_blends_modes() {
        let data = serde_json::json!({
            "source_color":"#112233", "accent":"#123456",
            "colors":{
                "dark":{"primary":"#abcdef", "on_surface":"#f1f2f3"},
                "light":{"primary":"#234567", "on_surface":"#101112"}
            }
        });
        let dark = Theme::from_json_mode(data.clone(), ThemeMode::Dark).unwrap();
        let light = Theme::from_json_mode(data.clone(), ThemeMode::Light).unwrap();
        assert_eq!(
            dark.primary,
            Color::Rgb {
                r: 171,
                g: 205,
                b: 239
            }
        );
        assert_eq!(
            light.primary,
            Color::Rgb {
                r: 35,
                g: 69,
                b: 103
            }
        );
        assert_eq!(
            light.on_surface,
            Color::Rgb {
                r: 16,
                g: 17,
                b: 18
            }
        );
        assert_eq!(dark.accent, light.accent);
        assert_eq!(
            light.accent,
            Color::Rgb {
                r: 18,
                g: 52,
                b: 86
            }
        );
        assert_eq!(
            light.surface_container_highest,
            Theme::stock_theme(ThemeMode::Light).surface_container_highest
        );
        assert_eq!(
            dark.surface_container_highest,
            Theme::stock_theme(ThemeMode::Dark).surface_container_highest
        );
        assert_ne!(
            dark.surface_container_highest,
            light.surface_container_highest
        );
        // The inactive scheme is irrelevant, even if it is being written.
        let mut malformed = data;
        malformed["colors"]["dark"] = serde_json::json!({"primary":"invalid"});
        assert!(Theme::from_json_mode(malformed.clone(), ThemeMode::Light).is_ok());
        let dark = Theme::from_json_mode(malformed, ThemeMode::Dark).unwrap();
        assert_eq!(dark.primary, Theme::stock_theme(ThemeMode::Dark).primary);
        assert_eq!(dark.accent, light.accent);
    }

    #[test]
    fn multischeme_source_reloads_requested_mode_and_rejects_missing_or_invalid_branch() {
        let home = TestDir::new();
        let path = home.write(
            "scheme.json",
            r##"{"colors":{"dark":{"primary":"#112233"},"light":{"primary":"#445566"}}}"##,
        );
        let light = Theme::try_load_sources_mode(None, Some(&path), ThemeMode::Light).unwrap();
        assert_eq!(light.mode, ThemeMode::Light);
        assert_eq!(
            light.primary,
            Color::Rgb {
                r: 68,
                g: 85,
                b: 102
            }
        );
        fs::write(
            &path,
            r##"{"colors":{"dark":{"primary":"#123456"},"light":{"primary":"#334455"}}}"##,
        )
        .unwrap();
        let reloaded = Theme::try_load_sources_mode(None, Some(&path), light.mode).unwrap();
        assert_eq!(reloaded.mode, ThemeMode::Light);
        assert_eq!(
            reloaded.primary,
            Color::Rgb {
                r: 51,
                g: 68,
                b: 85
            }
        );
        for invalid in [
            r##"{"primary":"#aabbcc","colors":{"dark":{"primary":"#112233"}}}"##,
            r##"{"colors":{"light":[],"dark":{"primary":"#112233"}}}"##,
            r##"{"colors":{"light":{"primary":"broken"},"dark":{"primary":"#112233"}}}"##,
        ] {
            fs::write(&path, invalid).unwrap();
            let error =
                Theme::try_load_sources_mode(None, Some(&path), ThemeMode::Light).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        }
    }

    #[test]
    fn reload_reads_changed_source_and_rejects_invalid_replacements() {
        let home = TestDir::new();
        let source = home.write(
            "source.json",
            r##"{"primary":"#7dcfff","on_surface":"#aabbcc"}"##,
        );
        let first = home.try_load_theme(Some(&source), ThemeMode::Dark).unwrap();
        assert_eq!(
            first.primary,
            Color::Rgb {
                r: 125,
                g: 207,
                b: 255
            }
        );
        fs::write(&source, r##"{"primary":"#7dcfff","on_surface":"#ddeeff"}"##).unwrap();
        let second = home.try_load_theme(Some(&source), ThemeMode::Dark).unwrap();
        assert_eq!(
            second.on_surface,
            Color::Rgb {
                r: 221,
                g: 238,
                b: 255
            }
        );
        for invalid in [
            "{unfinished",
            "[]",
            "null",
            "{}",
            r##"{"unrelated":"#ffffff"}"##,
            r##"{"primary":"broken","error":null}"##,
            r##"{"colors":{"error":17}}"##,
        ] {
            fs::write(&source, invalid).unwrap();
            let error = home
                .try_load_theme(Some(&source), ThemeMode::Dark)
                .unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
            assert!(!error.to_string().contains(invalid));
            assert!(!error.to_string().contains(source.to_str().unwrap()));
        }
        fs::remove_file(source).unwrap();
        assert_eq!(
            home.try_load_theme(None, ThemeMode::Dark)
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::NotFound
        );
    }

    #[test]
    fn invalid_preferred_source_does_not_replace_current_palette_with_lower_priority_source() {
        let home = TestDir::new();
        let explicit = home.write("explicit.json", "{incomplete");
        home.write(".cache/matugen/colors.json", r##"{"primary":"#abcdef"}"##);
        assert_eq!(
            home.try_load_theme(Some(&explicit), ThemeMode::Dark)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
        fs::remove_file(&explicit).unwrap();
        assert_eq!(
            home.try_load_theme(Some(&explicit), ThemeMode::Dark)
                .unwrap()
                .primary,
            Color::Rgb {
                r: 171,
                g: 205,
                b: 239
            }
        );
    }

    #[test]
    fn flat_and_simple_nested_roles_preserve_explicit_colors() {
        let flat =
            Theme::from_json(serde_json::json!({"primary":"#7dcfff","error":"aabbcc"})).unwrap();
        let nested =
            Theme::from_json(serde_json::json!({"colors":{"primary":"#7dcfff","error":"aabbcc"}}))
                .unwrap();
        assert_eq!(flat, nested);
        let override_roles = Theme::from_json(
            serde_json::json!({"primary":"#000000","colors":{"primary":"#7dcfff"}}),
        )
        .unwrap();
        assert_eq!(override_roles.primary, flat.primary);
        let multi = serde_json::json!({"colors":{"dark":{"primary":"#abcdef"},"light":{"primary":"#123456"}}});
        assert_eq!(
            Theme::from_json(multi.clone()).unwrap().primary,
            Color::Rgb {
                r: 171,
                g: 205,
                b: 239
            }
        );
        assert_eq!(
            Theme::from_json_mode(multi, ThemeMode::Light)
                .unwrap()
                .primary,
            Color::Rgb {
                r: 18,
                g: 52,
                b: 86
            }
        );
    }

    #[test]
    fn malformed_hex_is_rejected_without_unicode_slice_panics() {
        for malformed in [
            "#a界bb",
            "界abc",
            "##123456",
            "#12345g",
            "#12",
            "#12345678",
            " 123456",
            "#👩💻",
        ] {
            assert!(
                Theme::from_json(serde_json::json!({"primary":malformed})).is_err(),
                "accepted {malformed:?}"
            );
        }
    }

    #[test]
    fn explicit_matugen_source_takes_precedence() {
        let home = TestDir::new();
        let explicit = home.write("custom/colors.json", r##"{"primary":"#7dcfff"}"##);
        home.write(
            ".config/quickshell/lampshell/theme/colors.json",
            r##"{"primary":"#aabbcc"}"##,
        );
        home.write(".cache/matugen/colors.json", r##"{"primary":"#ddeeff"}"##);

        let theme = home
            .try_load_theme(Some(&explicit), ThemeMode::Dark)
            .unwrap();

        assert_eq!(
            theme.primary,
            Color::Rgb {
                r: 125,
                g: 207,
                b: 255
            }
        );
        assert_eq!(theme.accent, Theme::stock_theme(ThemeMode::Dark).accent);
    }

    #[test]
    fn generic_matugen_cache_is_used_after_lampshell() {
        let home = TestDir::new();
        home.write(
            ".cache/matugen/colors.json",
            r##"{"primary":"#7dcfff","accent":"#abcdef"}"##,
        );

        let theme = home.try_load_theme(None, ThemeMode::Dark).unwrap();

        assert_eq!(
            theme.primary,
            Color::Rgb {
                r: 125,
                g: 207,
                b: 255
            }
        );
        assert_eq!(
            theme.accent,
            Color::Rgb {
                r: 171,
                g: 205,
                b: 239
            }
        );
    }

    #[test]
    fn missing_home_uses_the_default_palette() {
        let theme = Theme::load_from_sources_mode(None, None, ThemeMode::Dark);
        assert_eq!(theme, Theme::stock_theme(ThemeMode::Dark));
        assert_eq!(theme.accent, Theme::stock_theme(ThemeMode::Dark).accent);
    }

    #[test]
    fn role_keys_match_across_camel_snake_kebab_and_uppercase() {
        assert_eq!(
            normalize_role_key("surfaceContainerHigh"),
            "surfacecontainerhigh"
        );
        assert_eq!(
            normalize_role_key("surface_container_high"),
            "surfacecontainerhigh"
        );
        assert_eq!(
            normalize_role_key("SURFACE-CONTAINER-HIGH"),
            "surfacecontainerhigh"
        );
        assert_eq!(
            normalize_role_key("onSurfaceVariant"),
            normalize_role_key("on_surface_variant")
        );
        // The derived-role foundation normalizes the same way: Matugen
        // camelCase, kebab stock keys, and uppercase hand-written keys.
        for spellings in [
            ["onPrimary", "on_primary", "ON-PRIMARY"],
            ["errorContainer", "error_container", "ERROR-CONTAINER"],
            [
                "onErrorContainer",
                "on_error_container",
                "ON-ERROR-CONTAINER",
            ],
            [
                "secondaryContainer",
                "secondary_container",
                "SECONDARY-CONTAINER",
            ],
            [
                "onSecondaryContainer",
                "on_secondary_container",
                "ON-SECONDARY-CONTAINER",
            ],
            ["diffHunk", "diff_hunk", "DIFF-HUNK"],
            ["menuInk", "menu_ink", "MENU-INK"],
            ["chipInk", "chip_ink", "CHIP-INK"],
            ["inverseSurface", "inverse_surface", "INVERSE-SURFACE"],
            [
                "inverseOnSurface",
                "inverse_on_surface",
                "INVERSE-ON-SURFACE",
            ],
            ["diffAddedWash", "diff_added_wash", "DIFF-ADDED-WASH"],
            ["diffRemovedWash", "diff_removed_wash", "DIFF-REMOVED-WASH"],
            ["scrim", "SCRIM", "Scrim"],
            ["menu", "MENU", "Menu"],
            ["bright", "BRIGHT", "Bright"],
            ["faint", "FAINT", "Faint"],
            ["okSoft", "ok_soft", "OK-SOFT"],
            ["warnSoft", "warn_soft", "WARN-SOFT"],
            ["dangerSoft", "danger_soft", "DANGER-SOFT"],
            ["infoSoft", "info_soft", "INFO-SOFT"],
            [
                "tertiaryContainer",
                "tertiary_container",
                "TERTIARY-CONTAINER",
            ],
            [
                "onTertiaryContainer",
                "on_tertiary_container",
                "ON-TERTIARY-CONTAINER",
            ],
            ["inversePrimary", "inverse_primary", "INVERSE-PRIMARY"],
            ["onSecondary", "on_secondary", "ON-SECONDARY"],
        ] {
            let expected = normalize_role_key(spellings[0]);
            assert!(!expected.is_empty());
            for spelling in spellings {
                assert_eq!(normalize_role_key(spelling), expected, "{spelling}");
            }
        }
    }

    #[test]
    fn stock_and_python_spellings_alias_into_the_canonical_roles() {
        // Kern's stock JSON spells the diff inks `diff-added`/`diff-removed`
        // and the M3 name for the inverse ink is `inverseOnSurface`; the
        // canonical Theme fields still receive them. The spec's original
        // name for the info wash was `primary-soft`; it aliases in too.
        let theme = Theme::from_json(serde_json::json!({
            "diff-added": "#9ece6a",
            "diff-removed": "#ff7f96",
            "inverseOnSurface": "#101014",
            "diff-added-wash": "#20261f",
            "primary-soft": "#202839",
        }))
        .unwrap();
        assert_eq!(
            theme.diff_added_ink,
            Color::Rgb {
                r: 158,
                g: 206,
                b: 106
            }
        );
        assert_eq!(
            theme.diff_removed_ink,
            Color::Rgb {
                r: 255,
                g: 127,
                b: 150
            }
        );
        assert_eq!(
            theme.inverse_ink,
            Color::Rgb {
                r: 16,
                g: 16,
                b: 20
            }
        );
        assert_eq!(
            theme.diff_added_wash,
            Color::Rgb {
                r: 32,
                g: 38,
                b: 31
            }
        );
        assert_eq!(
            theme.info_soft,
            Color::Rgb {
                r: 32,
                g: 40,
                b: 57
            }
        );
    }

    #[test]
    fn camelcase_matugen_roles_contribute_the_full_palette() {
        let theme = Theme::from_json_mode(
            serde_json::json!({
                "sourceColor": "#f1b7c8",
                "primary": "#f1b7c8",
                "onPrimary": "#3a1c26",
                "onPrimaryContainer": "#ffd9e0",
                "primaryContainer": "#5b2b38",
                "onSurface": "#eae0e1",
                "onSurfaceVariant": "#d0c3c6",
                "surfaceContainerLowest": "#110d0e",
                "surface-container-low": "#1f1a1b",
                "surfaceContainer": "#231f20",
                "surfaceContainerHigh": "#2e292a",
                "surfaceContainerHighest": "#393435",
                "OUTLINE": "#9c8d90",
                "outlineVariant": "#504447",
                "tertiary": "#dfc1ac",
                "errorContainer": "#5c1a24",
                "onErrorContainer": "#ffd9de",
                "secondaryContainer": "#4a4458",
                "onSecondaryContainer": "#e6dff7",
                "menu": "#3a3d44",
                "menuInk": "#e6e9ef",
                "chip": "#454850",
                "chipInk": "#eef1f6",
                "scrim": "#000000",
                "inverseSurface": "#c9cdd6",
                "inverseOnSurface": "#1a1c20",
                "diffAdded": "#9ece6a",
                "diffRemoved": "#ff7f96",
                "diffHunk": "#8c8f96"
            }),
            ThemeMode::Dark,
        )
        .unwrap();
        assert_eq!(
            theme.primary_container,
            Color::Rgb {
                r: 91,
                g: 43,
                b: 56
            }
        );
        // `onPrimary` fills the on-primary slot for filled primary moments.
        assert_eq!(
            theme.on_primary,
            Color::Rgb {
                r: 58,
                g: 28,
                b: 38
            }
        );
        // `onPrimaryContainer` still fills the on-primary-container slot.
        assert_eq!(
            theme.on_primary_container,
            Color::Rgb {
                r: 255,
                g: 217,
                b: 224
            }
        );
        assert_eq!(
            theme.on_surface_variant,
            Color::Rgb {
                r: 208,
                g: 195,
                b: 198
            }
        );
        assert_eq!(
            theme.surface_container_low,
            Color::Rgb {
                r: 31,
                g: 26,
                b: 27
            }
        );
        assert_eq!(
            theme.surface_container_high,
            Color::Rgb {
                r: 46,
                g: 41,
                b: 42
            }
        );
        assert_eq!(
            theme.outline,
            Color::Rgb {
                r: 156,
                g: 141,
                b: 144
            }
        );
        assert_eq!(
            theme.outline_variant,
            Color::Rgb {
                r: 80,
                g: 68,
                b: 71
            }
        );
        assert_eq!(
            theme.error_container,
            Color::Rgb {
                r: 92,
                g: 26,
                b: 36
            }
        );
        assert_eq!(
            theme.on_error_container,
            Color::Rgb {
                r: 255,
                g: 217,
                b: 222
            }
        );
        assert_eq!(
            theme.secondary_container,
            Color::Rgb {
                r: 74,
                g: 68,
                b: 88
            }
        );
        assert_eq!(
            theme.on_secondary_container,
            Color::Rgb {
                r: 230,
                g: 223,
                b: 247
            }
        );
        assert_eq!(
            theme.menu,
            Color::Rgb {
                r: 58,
                g: 61,
                b: 68
            }
        );
        assert_eq!(
            theme.menu_ink,
            Color::Rgb {
                r: 230,
                g: 233,
                b: 239
            }
        );
        assert_eq!(
            theme.chip,
            Color::Rgb {
                r: 69,
                g: 72,
                b: 80
            }
        );
        assert_eq!(
            theme.chip_ink,
            Color::Rgb {
                r: 238,
                g: 241,
                b: 246
            }
        );
        assert_eq!(theme.scrim, Color::Rgb { r: 0, g: 0, b: 0 });
        assert_eq!(
            theme.inverse_surface,
            Color::Rgb {
                r: 201,
                g: 205,
                b: 214
            }
        );
        assert_eq!(
            theme.inverse_ink,
            Color::Rgb {
                r: 26,
                g: 28,
                b: 32
            }
        );
        assert_eq!(
            theme.diff_added_ink,
            Color::Rgb {
                r: 158,
                g: 206,
                b: 106
            }
        );
        assert_eq!(
            theme.diff_removed_ink,
            Color::Rgb {
                r: 255,
                g: 127,
                b: 150
            }
        );
        assert_eq!(
            theme.diff_hunk,
            Color::Rgb {
                r: 140,
                g: 143,
                b: 150
            }
        );
    }

    #[test]
    fn role_below_contrast_floor_falls_back_to_stock_keeping_valid_roles() {
        let theme = Theme::from_json_mode(
            serde_json::json!({"primary": "#101010", "on_surface": "#eae0e1"}),
            ThemeMode::Dark,
        )
        .unwrap();
        assert_eq!(theme.primary, Theme::stock_theme(ThemeMode::Dark).primary);
        assert_eq!(
            theme.on_surface,
            Color::Rgb {
                r: 234,
                g: 224,
                b: 225
            }
        );
    }

    #[test]
    fn every_painted_floor_name_is_a_theme_field_and_stock_clears_it_both_modes() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let stock = Theme::stock_theme(mode);
            for (fg, bg, floor) in PAINTED_PAIRS {
                let (Some(fg), Some(bg)) = (stock.role_color(fg), stock.role_color(bg)) else {
                    panic!("{mode:?}: painted pair names a non-field role: {fg} on {bg}");
                };
                let ratio = contrast_ratio(fg, bg)
                    .unwrap_or_else(|| panic!("{mode:?}: pair {fg:?} on {bg:?} is not checkable"));
                assert!(
                    ratio >= floor,
                    "{mode:?}: {fg:?} on {bg:?} is {ratio:.2}:1, floor {floor}"
                );
            }
            for pair in SURFACE_LADDER.windows(2) {
                let (Some(low), Some(high)) =
                    (stock.role_color(pair[0]), stock.role_color(pair[1]))
                else {
                    panic!("{mode:?}: ladder names a non-field role: {}", pair[0]);
                };
                let ratio = contrast_ratio(low, high).expect("stock ladder is RGB");
                assert!(
                    ratio >= MIN_STEP_RATIO,
                    "{mode:?}: ladder step {} -> {} is {ratio:.2}:1",
                    pair[0],
                    pair[1]
                );
            }
            for wash in WASH_STEPS {
                let Some(wash) = stock.role_color(wash) else {
                    panic!("{mode:?}: wash step names a non-field role: {wash}");
                };
                let ratio =
                    contrast_ratio(wash, stock.surface_container_low).expect("stock wash is RGB");
                assert!(
                    ratio >= MIN_STEP_RATIO,
                    "{mode:?}: wash {wash:?} reads as the chrome rung: {ratio:.2}:1"
                );
            }
        }
    }

    #[test]
    fn omitted_new_roles_derive_from_the_resolved_bases_without_panicking() {
        // A seed that names no new role: every derived role must come out
        // palette-faithful and floor-valid, for both modes (each seed is a
        // mode-appropriate ink on its stock field).
        let hex = |text: &str| -> Color {
            let channel = |range: std::ops::Range<usize>| {
                u8::from_str_radix(&text[range], 16).expect("test seed hex digit")
            };
            Color::Rgb {
                r: channel(1..3),
                g: channel(3..5),
                b: channel(5..7),
            }
        };
        let seeds = [
            (ThemeMode::Dark, "#7dcfff", "#d6e2f0"),
            (ThemeMode::Light, "#324dcd", "#262830"),
        ];
        for (mode, primary, ink) in seeds {
            let theme = Theme::from_json_mode(
                serde_json::json!({"primary": primary, "onSurface": ink}),
                mode,
            )
            .unwrap();
            // Roles the seed provided are kept verbatim.
            assert_eq!(theme.primary, hex(primary));
            assert_eq!(theme.on_surface, hex(ink));
            // Derivations follow the seed, not the stock values.
            assert_ne!(theme.bright, Theme::stock_theme(mode).bright);
            assert_eq!(
                theme.bright,
                derive_bright(theme.on_surface, mode),
                "bright derives from the resolved body ink"
            );
            // Every new role is a real color, and every painted pair holds
            // its floor on the derived palette too.
            for role in [
                "bright",
                "faint",
                "on_primary",
                "error_container",
                "on_error_container",
                "secondary_container",
                "on_secondary_container",
                "diff_added_ink",
                "diff_removed_ink",
                "diff_added_wash",
                "diff_removed_wash",
                "diff_hunk",
                "ok_soft",
                "warn_soft",
                "danger_soft",
                "info_soft",
                "selection_bg",
                "selection_fg",
                "chip",
                "chip_ink",
                "menu",
                "menu_ink",
                "scrim",
                "inverse_surface",
                "inverse_ink",
                "tertiary",
                "tertiary_container",
                "on_tertiary_container",
                "inverse_primary",
                "on_secondary",
                "model_ink",
            ] {
                let color = theme.role_color(role).expect("derived role names a field");
                assert_ne!(color, Color::Reset, "{mode:?}: {role} stayed unset");
            }
            for (fg, bg, floor) in PAINTED_PAIRS {
                let (fg, bg) = (
                    theme.role_color(fg).expect("field"),
                    theme.role_color(bg).expect("field"),
                );
                let ratio = contrast_ratio(fg, bg).expect("derived palette is RGB");
                assert!(
                    ratio >= floor,
                    "{mode:?}: derived {fg:?} on {bg:?} is {ratio:.2}:1, floor {floor}"
                );
            }
        }
    }

    #[test]
    fn omitted_roles_derive_from_their_spec_bases() {
        let theme = Theme::from_json(serde_json::json!({"faint": "#8c8f96"})).unwrap();
        // `diff_hunk` derives from faint (spec §2: hunk ← faint).
        assert_eq!(theme.diff_hunk, theme.faint);
        // `menu` is the canonical alias of the element rung.
        assert_eq!(theme.menu, theme.surface_container_highest);
        // Diff sign inks follow the outcome voices.
        assert_eq!(theme.diff_added_ink, theme.success);
        assert_eq!(theme.diff_removed_ink, theme.error);
        // Washes tint the chrome rung with the resolved sign ink.
        assert_eq!(
            theme.diff_added_wash,
            tone_mix(theme.diff_added_ink, theme.surface_container_low, 16)
        );
        assert_eq!(
            theme.diff_removed_wash,
            tone_mix(theme.diff_removed_ink, theme.surface_container_low, 16)
        );
        // The on-inks stay contrast-valid against their fills.
        for (ink, fill) in [
            (theme.on_primary, theme.primary),
            (theme.on_error_container, theme.error_container),
            (theme.on_secondary_container, theme.secondary_container),
            (theme.menu_ink, theme.menu),
            (theme.chip_ink, theme.chip),
            (theme.inverse_ink, theme.inverse_surface),
        ] {
            let ratio = contrast_ratio(ink, fill).expect("derived pair is RGB");
            assert!(
                ratio >= AA_TEXT_CONTRAST,
                "derived ink pair is {ratio:.2}:1"
            );
        }
    }

    #[test]
    fn a_failing_new_role_falls_back_alone_keeping_the_rest_of_the_source() {
        // bright misses its 7:1 card floor, on_primary collides with the
        // primary, and the added wash reads as the chrome rung it must step
        // from. Each falls back individually; the valid source roles stay.
        let theme = Theme::from_json_mode(
            serde_json::json!({
                "bright": "#23262b",
                "on_primary": "#7aa2f7",
                "diff_added_wash": "#181b21",
                "on_surface": "#eae0e1",
                "primary": "#7dcfff",
            }),
            ThemeMode::Dark,
        )
        .unwrap();
        assert_eq!(
            theme.on_surface,
            Color::Rgb {
                r: 234,
                g: 224,
                b: 225
            }
        );
        assert_eq!(
            theme.primary,
            Color::Rgb {
                r: 125,
                g: 207,
                b: 255
            }
        );
        // bright re-derives from the seed's body ink and clears its floor.
        assert_ne!(
            theme.bright,
            Color::Rgb {
                r: 35,
                g: 38,
                b: 43
            }
        );
        assert!(contrast_ratio(theme.bright, theme.surface_container)
            .is_some_and(|ratio| ratio >= AAA_TEXT_CONTRAST));
        // on_primary re-derives as the contrast-picked ink on the primary.
        assert_eq!(theme.on_primary, PURE_BLACK);
        assert!(contrast_ratio(theme.on_primary, theme.primary)
            .is_some_and(|ratio| ratio >= AA_TEXT_CONTRAST));
        // The wash re-derives from the sign ink and steps above chrome.
        assert_ne!(
            theme.diff_added_wash,
            Color::Rgb {
                r: 24,
                g: 27,
                b: 33
            }
        );
        assert!(
            contrast_ratio(theme.diff_added_wash, theme.surface_container_low)
                .is_some_and(|ratio| ratio >= MIN_STEP_RATIO)
        );
    }

    #[test]
    fn source_where_every_provided_role_fails_contrast_is_rejected() {
        let error = Theme::from_json(serde_json::json!({"primary": "#101010"})).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn indistinguishable_surface_steps_fall_back_to_stock() {
        let theme = Theme::from_json_mode(
            serde_json::json!({
                "surface_container_lowest": "#111318",
                "surface_container_low": "#111318",
                "on_surface": "#eae0e1"
            }),
            ThemeMode::Dark,
        )
        .unwrap();
        assert_eq!(
            theme.surface_container_lowest,
            Color::Rgb {
                r: 17,
                g: 19,
                b: 24
            }
        );
        assert_eq!(
            theme.surface_container_low,
            Theme::stock_theme(ThemeMode::Dark).surface_container_low
        );
    }

    #[test]
    fn short_hex_roles_expand_each_digit_like_the_python_bridge() {
        let theme =
            Theme::from_json(serde_json::json!({"primary": "#7af", "error": "f96"})).unwrap();
        assert_eq!(
            theme.primary,
            Color::Rgb {
                r: 119,
                g: 170,
                b: 255
            }
        );
        assert_eq!(
            theme.error,
            Color::Rgb {
                r: 255,
                g: 153,
                b: 102
            }
        );
    }

    #[test]
    fn wcag_contrast_helpers_match_the_reference_scale() {
        let white = Color::Rgb {
            r: 255,
            g: 255,
            b: 255,
        };
        let black = Color::Rgb { r: 0, g: 0, b: 0 };
        assert!((contrast_ratio(white, black).unwrap() - 21.0).abs() < 1e-9);
        assert!((contrast_ratio(white, white).unwrap() - 1.0).abs() < 1e-9);
        assert!(relative_luminance(Color::Blue).is_none());
    }

    #[test]
    fn source_paths_keep_priority_and_move_with_xdg_roots() {
        let config = PathBuf::from("/cfg");
        let cache = PathBuf::from("/cache");
        assert_eq!(
            source_paths(None, Some(&config), Some(&cache)),
            vec![
                config.join("quickshell/lampshell/theme/colors.json"),
                cache.join("matugen/colors.json"),
                config.join("matugen/colors.json"),
            ]
        );
        let explicit = PathBuf::from("/x/colors.json");
        assert_eq!(
            source_paths(Some(&explicit), Some(&config), Some(&cache))[0],
            explicit
        );
        assert_eq!(source_paths(Some(&explicit), None, None), vec![explicit]);
    }

    #[test]
    fn startup_falls_back_to_the_selected_mode_stock_palette() {
        assert_eq!(
            Theme::load_from_sources_mode(None, None, ThemeMode::Light),
            Theme::stock_theme(ThemeMode::Light)
        );
        assert_eq!(
            Theme::load_from_sources_mode(None, None, ThemeMode::Dark),
            Theme::stock_theme(ThemeMode::Dark)
        );
    }

    #[test]
    fn theme_mode_preference_keeps_auto_on_dark_and_round_trips() {
        assert_eq!(
            ThemeMode::from_preference(crate::prefs::ThemeMode::Auto),
            ThemeMode::Dark
        );
        assert_eq!(
            ThemeMode::from_preference(crate::prefs::ThemeMode::Dark),
            ThemeMode::Dark
        );
        assert_eq!(
            ThemeMode::from_preference(crate::prefs::ThemeMode::Light),
            ThemeMode::Light
        );
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            assert_eq!(ThemeMode::from_preference(mode.to_preference()), mode);
        }
        assert_eq!(
            Theme::load_from_sources_mode(None, None, ThemeMode::Light).mode,
            ThemeMode::Light
        );
    }

    /// Spec §2: the outcome soft washes are derived once at load — each
    /// voice ink tinted onto the chrome rung at the diff-wash ratio — and
    /// every painted pair on them holds its floor in both modes.
    #[test]
    fn soft_washes_derive_from_the_voice_inks_and_hold_their_floors() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let stock = Theme::stock_theme(mode);
            assert_eq!(
                stock.ok_soft,
                tone_mix(stock.success, stock.surface_container_low, 16)
            );
            assert_eq!(
                stock.warn_soft,
                tone_mix(stock.warning, stock.surface_container_low, 16)
            );
            assert_eq!(
                stock.danger_soft,
                tone_mix(stock.error, stock.surface_container_low, 16)
            );
            assert_eq!(
                stock.info_soft,
                tone_mix(stock.primary, stock.surface_container_low, 16)
            );
            for (ink, wash) in [
                (stock.success, stock.ok_soft),
                (stock.warning, stock.warn_soft),
                (stock.error, stock.danger_soft),
                (stock.primary, stock.info_soft),
            ] {
                let ratio = contrast_ratio(ink, wash).expect("stock wash is RGB");
                assert!(
                    ratio >= AA_UI_CONTRAST,
                    "{mode:?}: voice ink on its soft wash is {ratio:.2}:1"
                );
            }
            let body = contrast_ratio(stock.on_surface, stock.danger_soft)
                .expect("stock danger wash is RGB");
            assert!(
                body >= AA_TEXT_CONTRAST,
                "{mode:?}: on-surface ink on the failure band is {body:.2}:1"
            );
            for wash in ["ok_soft", "warn_soft", "danger_soft", "info_soft"] {
                let wash_color = stock.role_color(wash).expect("soft role is a field");
                let step = contrast_ratio(wash_color, stock.surface_container_low)
                    .expect("stock wash is RGB");
                assert!(
                    step >= MIN_STEP_RATIO,
                    "{mode:?}: {wash} reads as the chrome rung: {step:.2}:1"
                );
            }
        }
        // A seed that names a soft wash keeps it verbatim; one that omits
        // the role derives it from the resolved voice ink.
        let theme = Theme::from_json_mode(
            serde_json::json!({
                "primary": "#f1b7c8",
                "on_surface": "#eae0e1",
                "danger-soft": "#3a2028",
                "okSoft": "#2c3a2c",
            }),
            ThemeMode::Dark,
        )
        .unwrap();
        assert_eq!(
            theme.danger_soft,
            Color::Rgb {
                r: 58,
                g: 32,
                b: 40
            }
        );
        assert_eq!(
            theme.ok_soft,
            Color::Rgb {
                r: 44,
                g: 58,
                b: 44
            }
        );
        assert_eq!(
            theme.warn_soft,
            tone_mix(theme.warning, theme.surface_container_low, 16)
        );
    }

    /// Spec §2: a source that omits the selection roles gets a pair derived
    /// from its own resolved primary against the card rung — never another
    /// palette's selection colors verbatim; an explicit pair stays
    /// authoritative.
    #[test]
    fn selection_roles_derive_from_the_resolved_primary_when_omitted() {
        // The lampshell pink seed: primary already clears the 3.0 UI floor
        // against the card rung, so it becomes the selection fill itself
        // and the ink is contrast-picked on it — not the midnight-glass blue.
        let theme = Theme::from_json_mode(
            serde_json::json!({"primary": "#f1b7c8", "on_surface": "#eae0e1"}),
            ThemeMode::Dark,
        )
        .unwrap();
        assert_eq!(
            theme.selection_bg,
            Color::Rgb {
                r: 241,
                g: 183,
                b: 200
            }
        );
        assert_ne!(
            theme.selection_bg,
            Theme::stock_theme(ThemeMode::Dark).selection_bg
        );
        let ink = contrast_ratio(theme.selection_fg, theme.selection_bg)
            .expect("derived selection pair is RGB");
        assert!(ink >= AA_TEXT_CONTRAST, "selection pair is {ink:.2}:1");
        let fill = contrast_ratio(theme.selection_bg, theme.surface_container)
            .expect("derived selection fill is RGB");
        assert!(
            fill >= AA_UI_CONTRAST,
            "selection fill vs card is {fill:.2}:1"
        );

        // A dark-on-dark primary cannot clear the floor; the fill steps
        // toward the contrast anchor until it does.
        let theme = Theme::from_json_mode(
            serde_json::json!({"primary": "#2a3a55", "on_surface": "#eae0e1"}),
            ThemeMode::Dark,
        )
        .unwrap();
        let fill = contrast_ratio(theme.selection_bg, theme.surface_container)
            .expect("stepped selection fill is RGB");
        assert!(
            fill >= AA_UI_CONTRAST,
            "stepped fill vs card is {fill:.2}:1"
        );
        assert_ne!(
            theme.selection_bg,
            Color::Rgb {
                r: 42,
                g: 58,
                b: 85
            }
        );

        // An explicit source pair stays authoritative.
        let theme = Theme::from_json_mode(
            serde_json::json!({
                "primary": "#f1b7c8",
                "selection-bg": "#123456",
                "selection_fg": "#fedcba",
            }),
            ThemeMode::Dark,
        )
        .unwrap();
        assert_eq!(
            theme.selection_bg,
            Color::Rgb {
                r: 18,
                g: 52,
                b: 86
            }
        );
        assert_eq!(
            theme.selection_fg,
            Color::Rgb {
                r: 254,
                g: 220,
                b: 186
            }
        );
    }

    /// M3 Expressive rank 4: the tertiary family, `inverse_primary` and
    /// `on_secondary` are real resolved roles. The Matugen `tertiary` key
    /// wins before any fallback; an omitted tertiary derives from the
    /// resolved secondary (hue-rotated, contrast-stepped) so the badge
    /// accent never flattens into primary or secondary. Every new painted
    /// pair holds its WCAG floor in both modes.
    #[test]
    fn tertiary_family_inverse_primary_and_on_secondary_resolve_as_roles() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let stock = Theme::stock_theme(mode);
            let mut resolved = std::collections::HashMap::new();
            for role in [
                "tertiary",
                "tertiary_container",
                "on_tertiary_container",
                "inverse_primary",
                "on_secondary",
            ] {
                let color = stock
                    .role_color(role)
                    .unwrap_or_else(|| panic!("{mode:?}: role {role} is absent"));
                assert_ne!(color, Color::Reset, "{mode:?}: {role} stayed unset");
                resolved.insert(role, color);
            }
            let tertiary = resolved["tertiary"];
            // The badge accent is a third voice, not a primary/secondary copy.
            assert_ne!(
                tertiary, stock.primary,
                "{mode:?}: tertiary flattens to primary"
            );
            assert_ne!(
                tertiary, stock.secondary,
                "{mode:?}: tertiary flattens to secondary"
            );
            for (fg, bg, floor) in [
                ("tertiary", "surface_container_lowest", AA_UI_CONTRAST),
                ("tertiary", "info_soft", AA_UI_CONTRAST),
                (
                    "on_tertiary_container",
                    "tertiary_container",
                    AA_TEXT_CONTRAST,
                ),
                ("inverse_primary", "inverse_surface", AA_TEXT_CONTRAST),
                ("on_secondary", "secondary", AA_TEXT_CONTRAST),
            ] {
                let ratio = contrast_ratio(resolved[fg], stock.role_color(bg).unwrap())
                    .unwrap_or_else(|| panic!("{mode:?}: {fg} on {bg} not checkable"));
                assert!(
                    ratio >= floor,
                    "{mode:?}: {fg} on {bg} is {ratio:.2}:1, floor {floor}"
                );
            }
        }
        // The Matugen tertiary key wins before fallback, and its container
        // derives from the resolved tertiary exactly like secondary's does.
        let theme = Theme::from_json_mode(
            serde_json::json!({
                "primary": "#f1b7c8",
                "on_surface": "#eae0e1",
                "tertiary": "#dfc1ac",
            }),
            ThemeMode::Dark,
        )
        .unwrap();
        assert_eq!(
            theme.role_color("tertiary"),
            Some(Color::Rgb {
                r: 223,
                g: 193,
                b: 172
            })
        );
        assert_eq!(
            theme.role_color("tertiary_container"),
            Some(tone_mix(
                theme.role_color("tertiary").unwrap(),
                theme.surface_container_low,
                30
            ))
        );
        // A seed that omits tertiary derives it from the resolved secondary,
        // never from the stock palette verbatim, and keeps the floors.
        for (mode, primary, ink) in [
            (ThemeMode::Dark, "#7dcfff", "#d6e2f0"),
            (ThemeMode::Light, "#324dcd", "#262830"),
        ] {
            let theme = Theme::from_json_mode(
                serde_json::json!({"primary": primary, "onSurface": ink}),
                mode,
            )
            .unwrap();
            let tertiary = theme.role_color("tertiary").expect("tertiary derives");
            assert_ne!(tertiary, theme.primary);
            assert_ne!(tertiary, theme.secondary);
            assert_ne!(
                tertiary,
                Theme::stock_theme(mode).role_color("tertiary").unwrap(),
                "{mode:?}: omitted tertiary copied the stock value verbatim"
            );
            assert!(
                contrast_ratio(tertiary, theme.surface_container_lowest)
                    .is_some_and(|ratio| ratio >= AA_UI_CONTRAST),
                "{mode:?}: derived tertiary misses the badge floor"
            );
        }
    }

    /// M3 Expressive rank 4: a source tertiary that cannot clear the 3:1
    /// badge floor on the lowest rung falls back alone — the rest of the
    /// source palette survives, and the re-derived tertiary holds the floor.
    #[test]
    fn tertiary_below_the_badge_floor_falls_back_alone() {
        let theme = Theme::from_json_mode(
            serde_json::json!({
                "primary": "#7dcfff",
                "on_surface": "#eae0e1",
                "tertiary": "#15181e",
            }),
            ThemeMode::Dark,
        )
        .unwrap();
        let tertiary = theme.role_color("tertiary").expect("tertiary re-derives");
        assert_ne!(
            tertiary,
            Color::Rgb {
                r: 21,
                g: 24,
                b: 30
            },
            "failing tertiary survived validation"
        );
        assert!(contrast_ratio(tertiary, theme.surface_container_lowest)
            .is_some_and(|ratio| ratio >= AA_UI_CONTRAST));
        // The valid source roles stay verbatim.
        assert_eq!(
            theme.primary,
            Color::Rgb {
                r: 125,
                g: 207,
                b: 255
            }
        );
        assert_eq!(
            theme.on_surface,
            Color::Rgb {
                r: 234,
                g: 224,
                b: 225
            }
        );
    }

    /// M3 Expressive rank 4: `inverse_primary` is the actionable ink on the
    /// inverse toast band and `on_secondary` the ink on filled secondary
    /// moments. Explicit source values stay authoritative when valid; an
    /// omitted or failing value derives contrast-valid against its fill.
    #[test]
    fn inverse_primary_and_on_secondary_derive_contrast_valid() {
        for (mode, primary, ink) in [
            (ThemeMode::Dark, "#7dcfff", "#d6e2f0"),
            (ThemeMode::Light, "#324dcd", "#262830"),
        ] {
            let theme = Theme::from_json_mode(
                serde_json::json!({"primary": primary, "on_surface": ink}),
                mode,
            )
            .unwrap();
            let inverse_primary = theme
                .role_color("inverse_primary")
                .expect("inverse_primary derives");
            let on_secondary = theme
                .role_color("on_secondary")
                .expect("on_secondary derives");
            assert!(
                contrast_ratio(inverse_primary, theme.inverse_surface)
                    .is_some_and(|ratio| ratio >= AA_TEXT_CONTRAST),
                "{mode:?}: inverse_primary misses the toast-band floor"
            );
            assert!(
                contrast_ratio(on_secondary, theme.secondary)
                    .is_some_and(|ratio| ratio >= AA_TEXT_CONTRAST),
                "{mode:?}: on_secondary misses the secondary fill floor"
            );
        }
        // An explicit valid pair stays authoritative.
        let theme = Theme::from_json_mode(
            serde_json::json!({
                "primary": "#7dcfff",
                "on_surface": "#eae0e1",
                "inversePrimary": "#101418",
                "onSecondary": "#000000",
            }),
            ThemeMode::Dark,
        )
        .unwrap();
        assert_eq!(
            theme.role_color("inverse_primary"),
            Some(Color::Rgb {
                r: 16,
                g: 20,
                b: 24
            })
        );
        assert_eq!(
            theme.role_color("on_secondary"),
            Some(Color::Rgb { r: 0, g: 0, b: 0 })
        );
        // An inverse_primary that collides with the inverse band falls back.
        let stock = Theme::stock_theme(ThemeMode::Dark);
        let Color::Rgb { r, g, b } = stock.inverse_surface else {
            panic!("stock inverse surface is RGB")
        };
        let colliding = format!("#{r:02x}{g:02x}{b:02x}");
        let theme = Theme::from_json_mode(
            serde_json::json!({
                "primary": "#7dcfff",
                "on_surface": "#eae0e1",
                "inverse_primary": colliding,
            }),
            ThemeMode::Dark,
        )
        .unwrap();
        let inverse_primary = theme.role_color("inverse_primary").unwrap();
        assert_ne!(inverse_primary, stock.inverse_surface);
        assert!(contrast_ratio(inverse_primary, theme.inverse_surface)
            .is_some_and(|ratio| ratio >= AA_TEXT_CONTRAST));
    }

    /// M3 Expressive rank 9: the inverse-band outcome voices (the STOP badge /
    /// turn toast) and the clean-only pulse wash must clear the 4.5:1 text
    /// floor on the inverse surface in BOTH stock modes, by construction of
    /// the shared `derive_inverse_voice` stepping. The pulse wash is the 16%
    /// success Drag layer over the inverse band; the success ink must stay
    /// legible on it (and on the Oklab midpoint of the wash).
    #[test]
    fn rank9_inverse_voices_and_pulse_wash_clear_the_floor_both_modes() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let theme = Theme::stock_theme(mode);
            for voice in [
                theme.inverse_success,
                theme.inverse_warning,
                theme.inverse_error,
            ] {
                assert!(
                    contrast_ratio(voice, theme.inverse_surface)
                        .is_some_and(|ratio| ratio >= AA_TEXT_CONTRAST),
                    "{mode:?}: an inverse voice misses the toast-band floor"
                );
            }
            // The pulse wash fill (16% success Drag over the inverse band).
            let wash = crate::color_anim::state_layer(
                theme.inverse_surface,
                theme.success,
                crate::color_anim::StateLayer::Drag,
            );
            assert!(
                contrast_ratio(theme.inverse_success, wash)
                    .is_some_and(|ratio| ratio >= AA_TEXT_CONTRAST),
                "{mode:?}: success ink misses the pulse-wash floor"
            );
            let mid = crate::color_anim::oklab_mix(theme.inverse_surface, wash, 0.5);
            assert!(
                contrast_ratio(theme.inverse_success, mid)
                    .is_some_and(|ratio| ratio >= AA_TEXT_CONTRAST),
                "{mode:?}: success ink misses the pulse-wash midpoint floor"
            );
            // The pre-derived Running chip is byte-identical to the legacy mix.
            assert_eq!(
                theme.running_chip,
                tone_mix(theme.primary, theme.surface_container_low, 22),
                "{mode:?}: running_chip drifted from the legacy tone_mix"
            );
        }
    }

    /// M3 Expressive rank 9: a source-provided inverse voice that collides with
    /// the inverse band is dropped and re-derived to clear the floor (per-role
    /// fallback), never painted unvalidated.
    #[test]
    fn rank9_colliding_inverse_voice_is_rederived_to_clear_the_floor() {
        let stock = Theme::stock_theme(ThemeMode::Dark);
        let Color::Rgb { r, g, b } = stock.inverse_surface else {
            panic!("stock inverse surface is RGB")
        };
        let colliding = format!("#{r:02x}{g:02x}{b:02x}");
        let theme = Theme::from_json_mode(
            serde_json::json!({
                "primary": "#7dcfff",
                "on_surface": "#eae0e1",
                "inverse_success": colliding,
            }),
            ThemeMode::Dark,
        )
        .unwrap();
        let voice = theme.role_color("inverse_success").unwrap();
        assert_ne!(voice, stock.inverse_surface);
        assert!(
            contrast_ratio(voice, theme.inverse_surface)
                .is_some_and(|ratio| ratio >= AA_TEXT_CONTRAST),
            "a colliding inverse_success was not re-derived to clear the floor"
        );
    }

    /// The dock's model chip: the resolved `model_ink` must clear the 4.5:1
    /// text floor against the rung the chip paints on (`surface_container_high`)
    /// in EVERY negotiated color tier — truecolor, 256, and 16 — in both stock
    /// modes. The old muted role only owed 3.0:1 there, which is exactly the
    /// low-contrast label the user reported.
    #[test]
    fn model_ink_clears_the_text_floor_against_the_dock_rung_every_tier() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let theme = Theme::stock_theme(mode);
            let ink = theme.role_color("model_ink").expect("model_ink is a field");
            for tier in MEASURABLE_COLOR_TIERS {
                let ratio = tier_contrast(ink, theme.surface_container_high, tier)
                    .unwrap_or_else(|| panic!("{mode:?}: {tier:?} pair not measurable"));
                assert!(
                    ratio >= AA_TEXT_CONTRAST,
                    "{mode:?}: model ink on surface_container_high is {ratio:.2}:1 on {tier:?}, floor {AA_TEXT_CONTRAST}"
                );
            }
            // Truecolor also holds the floor directly (the same pair the
            // PAINTED_PAIRS table validates, spelled here for the failure
            // message a user-tier regression would produce).
            let direct =
                contrast_ratio(ink, theme.surface_container_high).expect("stock pair is RGB");
            assert!(
                direct >= AA_TEXT_CONTRAST,
                "{mode:?}: {direct:.2}:1 truecolor"
            );
        }
    }

    /// Derivations follow a Matugen seed, not the stock values: an omitted
    /// `model_ink` derives from the seed's resolved body ink against the
    /// seed's resolved dock rung, and still clears every measurable tier.
    #[test]
    fn model_ink_derives_from_the_seed_bases_and_holds_the_floor() {
        for (mode, primary, ink) in [
            (ThemeMode::Dark, "#7dcfff", "#d6e2f0"),
            (ThemeMode::Light, "#324dcd", "#262830"),
        ] {
            let theme = Theme::from_json_mode(
                serde_json::json!({"primary": primary, "onSurface": ink}),
                mode,
            )
            .unwrap();
            let expected_ink = hex_color(ink);
            let derived =
                derive_model_ink(theme.on_surface, theme.bright, theme.surface_container_high);
            assert_eq!(
                theme.model_ink, derived,
                "{mode:?}: assembly skipped the derivation"
            );
            // A seed ink that already clears every tier is kept verbatim
            // (palette-faithful); otherwise the stepping picked something
            // that does.
            if contrast_ratio(expected_ink, theme.surface_container_high)
                .is_some_and(|ratio| ratio >= AA_TEXT_CONTRAST)
            {
                assert_eq!(theme.model_ink, expected_ink, "{mode:?}: seed ink altered");
            }
            for tier in MEASURABLE_COLOR_TIERS {
                let ratio = tier_contrast(theme.model_ink, theme.surface_container_high, tier)
                    .unwrap_or_else(|| panic!("{mode:?}: {tier:?} pair not measurable"));
                assert!(
                    ratio >= AA_TEXT_CONTRAST,
                    "{mode:?}: derived model ink is {ratio:.2}:1 on {tier:?}"
                );
            }
        }
    }

    /// Honest degradation: a source palette whose body ink collides with the
    /// dock rung falls back alone — the chip keeps a neutral readable ink
    /// that clears every measurable tier instead of shipping the unreadable
    /// label.
    #[test]
    fn model_ink_colliding_with_the_dock_rung_falls_back_alone() {
        // The dark dock rung is #2d3037; a chip ink one step off it cannot
        // clear 4.5:1 on any tier.
        let theme = Theme::from_json_mode(
            serde_json::json!({
                "primary": "#7dcfff",
                "on_surface": "#eae0e1",
                "model_ink": "#2d3037",
            }),
            ThemeMode::Dark,
        )
        .unwrap();
        let ink = theme.role_color("model_ink").expect("model_ink re-derives");
        assert_ne!(
            ink,
            Color::Rgb {
                r: 45,
                g: 48,
                b: 55
            },
            "the colliding source ink survived validation"
        );
        for tier in MEASURABLE_COLOR_TIERS {
            let ratio = tier_contrast(ink, theme.surface_container_high, tier)
                .unwrap_or_else(|| panic!("{tier:?} pair not measurable"));
            assert!(
                ratio >= AA_TEXT_CONTRAST,
                "{tier:?}: fallback model ink is {ratio:.2}:1"
            );
        }
        // The valid source roles stay verbatim.
        assert_eq!(
            theme.on_surface,
            Color::Rgb {
                r: 234,
                g: 224,
                b: 225
            }
        );
    }

    /// The regression the user reported: the model label must NEVER resolve
    /// back to the old muted role, whose only floor on the dock rung was the
    /// 3.0:1 UI floor. The resolved model ink clears 4.5:1 everywhere the
    /// muted role does not, in both modes.
    #[test]
    fn model_label_never_falls_back_to_the_low_contrast_muted_role() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let theme = Theme::stock_theme(mode);
            assert_ne!(
                theme.model_ink, theme.on_surface_variant,
                "{mode:?}: model ink collapsed back to the muted role"
            );
            let muted = contrast_ratio(theme.on_surface_variant, theme.surface_container_high)
                .expect("muted pair is RGB");
            let ink = contrast_ratio(theme.model_ink, theme.surface_container_high)
                .expect("model pair is RGB");
            assert!(
                ink >= AA_TEXT_CONTRAST,
                "{mode:?}: model ink {ink:.2}:1 misses the text floor"
            );
            assert!(
                ink > muted,
                "{mode:?}: model ink {ink:.2}:1 is not stronger than the muted {muted:.2}:1"
            );
        }
    }

    /// Monochrome and NO_COLOR degrade honestly: every role (model ink
    /// included) resolves to `Reset` under a monochrome profile, and
    /// detection still reports Monochrome for NO_COLOR / TERM=dumb — the
    /// terminal's own default pair carries the text, unchanged from before.
    #[test]
    fn monochrome_and_no_color_degrade_the_model_chip_like_every_role() {
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let theme = Theme::stock_theme(mode);
            let ink = theme.role_color("model_ink").expect("model_ink is a field");
            assert_eq!(
                tier_profile(ColorTier::Monochrome).color(ink),
                Color::Reset,
                "{mode:?}: monochrome must keep the plain reset ink"
            );
        }
        let no_color = CapabilityProfile::detect(
            true,
            Some("xterm-direct"),
            Some("truecolor"),
            true,
            80,
            24,
            true,
        );
        assert_eq!(no_color.color, ColorTier::Monochrome);
        let dumb =
            CapabilityProfile::detect(false, Some("dumb"), Some("truecolor"), true, 80, 24, true);
        assert_eq!(dumb.color, ColorTier::Monochrome);
        assert_eq!(dumb.glyph, GlyphTier::Ascii);
    }

    #[test]
    fn decode_abgr_dword_and_argb_dword_extract_rgb_channels() {
        // Windows 11 DWM AccentColor uses 0xAABBGGRR byte order.
        // Example: Windows Blue #0078D4 -> R=0x00, G=0x78, B=0xD4 -> 0xFFD47800.
        assert_eq!(decode_abgr_dword(0xFF_D4_78_00), (0x00, 0x78, 0xD4));
        assert_eq!(decode_abgr_dword(0xFF_11_22_33), (0x33, 0x22, 0x11));
        assert_eq!(decode_abgr_dword(0x00_00_00_00), (0x00, 0x00, 0x00));
        // ColorizationColor uses 0xAARRGGBB byte order.
        assert_eq!(decode_argb_dword(0xC4_00_78_D4), (0x00, 0x78, 0xD4));
        assert_eq!(decode_argb_dword(0xFF_33_22_11), (0x33, 0x22, 0x11));
    }

    #[test]
    fn from_accent_rgb_satisfies_all_wcag_pairs_and_surface_ladders_across_accents() {
        let accents = [
            ("windows_blue", (0x00, 0x78, 0xD4)),
            ("iris_purple", (0x74, 0x4D, 0xA9)),
            ("teal", (0x00, 0xB7, 0xC3)),
            ("coral_red", (0xE7, 0x48, 0x56)),
            ("gold", (0xFF, 0xB9, 0x00)),
            ("forest_green", (0x10, 0x7C, 0x10)),
            ("pure_black", (0x00, 0x00, 0x00)),
            ("pure_white", (0xFF, 0xFF, 0xFF)),
            ("mid_grey", (0x80, 0x80, 0x80)),
            ("neon_yellow", (0xFF, 0xFF, 0x00)),
        ];
        for (name, (r, g, b)) in accents {
            for mode in [ThemeMode::Dark, ThemeMode::Light] {
                let theme = Theme::from_accent_rgb(r, g, b, mode);
                assert_eq!(theme.mode, mode, "{name} {mode:?}: mode mismatch");
                for (fg_role, bg_role, floor) in PAINTED_PAIRS {
                    let fg = theme.role_color(fg_role).unwrap();
                    let bg = theme.role_color(bg_role).unwrap();
                    let ratio = contrast_ratio(fg, bg).unwrap();
                    assert!(
                        ratio >= floor,
                        "{name} {mode:?}: {fg_role} on {bg_role} contrast {ratio:.2}:1 < {floor:.2}:1"
                    );
                }
                for pair in SURFACE_LADDER.windows(2) {
                    let low = theme.role_color(pair[0]).unwrap();
                    let high = theme.role_color(pair[1]).unwrap();
                    let ratio = contrast_ratio(low, high).unwrap();
                    assert!(
                        ratio >= MIN_STEP_RATIO,
                        "{name} {mode:?}: ladder {} -> {} step {ratio:.3} < {MIN_STEP_RATIO}",
                        pair[0],
                        pair[1]
                    );
                }
                let chrome = theme.role_color("surface_container_low").unwrap();
                for wash in WASH_STEPS {
                    let wash_color = theme.role_color(wash).unwrap();
                    let ratio = contrast_ratio(wash_color, chrome).unwrap();
                    assert!(
                        ratio >= MIN_STEP_RATIO,
                        "{name} {mode:?}: wash {wash} vs chrome {ratio:.3} < {MIN_STEP_RATIO}"
                    );
                }
            }
        }
    }
}
