//! M3 Expressive ranks 5-6: hover/selection state layers + Oklab LUT color
//! animation. Presentation-only client state: nothing here enters the
//! projection reducer, crosses the daemon wire, or animates model content.
//!
//! Rank 5: a state layer is ONE ink wash over a surface at a time —
//! `state_layer(base, ink, s) = tone_mix(ink, base, s)` with s = 8% hover,
//! 10% focus, 10% press, 16% drag. Selected/activated rows swap outright to
//! `secondary_container` / `on_secondary_container`; disabled rows sink to
//! `faint` with no layer and are never focusable. Press rides one surface
//! rung up on an effects spring (~230ms); HOVER IS A DISCRETE SNAP to that
//! same +1-rung 8% wash — the least truthful gesture in the set earns the
//! least motion, and a springless snap can leave nothing in flight. Hover is
//! CAPABILITY-GATED
//! (Alacritty implements 1000/1002/1004/1006/2026 but NOT 1003 any-motion);
//! focus/selection state layers always work.
//!
//! Rank 6: animated color pairs interpolate in OKLAB — linear sRGB midpoints
//! go muddy/dark. [`ColorLut`] precomputes a 32-step ramp per role pair at
//! theme load, passes EVERY entry through `capability.color()` (Ansi256 gets
//! stable discrete steps; consecutive duplicates collapse), and keeps both
//! endpoints exact so settled and deterministic frames are byte-identical to
//! the static paint. Endpoints are contrast-validated with the theme's WCAG
//! machinery; a failing LUT is dropped (animation degrades to a static snap,
//! never refuses the palette). Over the bytes-per-frame budget, blends
//! coarsen to <= 6 levels through the motion kernel's [`FrameBudget`].
//!
//! All springs are effects springs (critically damped, monotonic, no flash —
//! WCAG 2.3). `KEPIK_TUI_DETERMINISTIC=1` snaps every blend to its endpoint
//! through the shared [`SpringRegistry`], keeping PTY captures byte-stable.

use crate::capability::{CapabilityProfile, ColorTier};
use crate::diff_view::tone_mix;
use crate::motion::{FrameBudget, Spring, SpringRegistry};
use crate::theme::Theme;
use crossterm::style::Color;
use std::collections::HashMap;
use std::time::Instant;

// ── Oklab color space (Björn Ottosson, 2020) ────────────────────────────────

/// A perceptual Oklab color: lightness L and opponent axes a/b. Interpolating
/// L/a/b linearly keeps midpoints perceptually centered — unlike linear sRGB,
/// whose midpoints sink in lightness (the "muddy midpoint" defect).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Oklab {
    pub l: f64,
    pub a: f64,
    pub b: f64,
}

fn srgb_to_linear(component: u8) -> f64 {
    let c = f64::from(component) / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(component: f64) -> u8 {
    let c = component.clamp(0.0, 1.0);
    let v = if c <= 0.0031308 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (v * 255.0).round() as u8
}

/// sRGB -> Oklab. `None` for non-RGB colors (Reset / palette indices cannot
/// be interpolated without a concrete palette the TUI does not own).
pub(crate) fn rgb_to_oklab(color: Color) -> Option<Oklab> {
    let Color::Rgb { r, g, b } = color else {
        return None;
    };
    let (r, g, b) = (srgb_to_linear(r), srgb_to_linear(g), srgb_to_linear(b));
    let l = 0.412_221_470_8 * r + 0.536_332_536_3 * g + 0.051_445_992_9 * b;
    let m = 0.211_903_498_2 * r + 0.680_699_545_1 * g + 0.107_396_956_6 * b;
    let s = 0.088_302_461_9 * r + 0.281_718_837_6 * g + 0.629_978_700_5 * b;
    let (l_, m_, s_) = (l.cbrt(), m.cbrt(), s.cbrt());
    Some(Oklab {
        l: 0.210_454_255_3 * l_ + 0.793_617_785_0 * m_ - 0.004_072_046_8 * s_,
        a: 1.977_998_495_1 * l_ - 2.428_592_205_0 * m_ + 0.450_593_709_9 * s_,
        b: 0.025_904_037_1 * l_ + 0.782_771_766_2 * m_ - 0.808_675_766_0 * s_,
    })
}

/// Oklab -> sRGB, gamut-clamped per channel. Round-trips RGB endpoints within
/// one 8-bit step (the LUT pins its endpoints exactly regardless).
pub(crate) fn oklab_to_rgb(lab: Oklab) -> Color {
    let l_ = lab.l + 0.396_337_777_4 * lab.a + 0.215_803_757_3 * lab.b;
    let m_ = lab.l - 0.105_561_345_8 * lab.a - 0.063_854_172_8 * lab.b;
    let s_ = lab.l - 0.089_484_177_5 * lab.a - 1.291_485_548_0 * lab.b;
    let (l, m, s) = (l_ * l_ * l_, m_ * m_ * m_, s_ * s_ * s_);
    let r = 4.076_741_662_1 * l - 3.307_711_591_3 * m + 0.230_969_929_2 * s;
    let g = -1.268_438_004_6 * l + 2.609_757_401_1 * m - 0.341_319_396_5 * s;
    let b = -0.004_196_086_3 * l - 0.703_418_614_7 * m + 1.707_614_701_0 * s;
    Color::Rgb {
        r: linear_to_srgb(r),
        g: linear_to_srgb(g),
        b: linear_to_srgb(b),
    }
}

/// Normalize animation progress. Treat NaN as the unchanged source color;
/// infinities clamp to their respective endpoints.
fn clamp_blend(t: f64) -> f64 {
    if t.is_nan() {
        0.0
    } else {
        t.clamp(0.0, 1.0)
    }
}

/// Perceptual interpolation between two RGB colors. Endpoints are EXACT
/// (t <= 0 or NaN returns `from`, t >= 1 returns `to`, byte-for-byte); non-RGB
/// inputs cannot be interpolated and return `from` between endpoints.
pub(crate) fn oklab_mix(from: Color, to: Color, t: f64) -> Color {
    let t = clamp_blend(t);
    if t == 0.0 || from == to {
        return from;
    }
    if t == 1.0 {
        return to;
    }
    let (Some(a), Some(b)) = (rgb_to_oklab(from), rgb_to_oklab(to)) else {
        return from;
    };
    oklab_to_rgb(Oklab {
        l: a.l + (b.l - a.l) * t,
        a: a.a + (b.a - a.a) * t,
        b: a.b + (b.b - a.b) * t,
    })
}

// ── Rank 5: state layers ─────────────────────────────────────────────────────

/// The four M3 interaction state layers. ONE layer applies to a row at a
/// time; the percentages are the Material 3 state-layer tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum StateLayer {
    Hover,
    Focus,
    Press,
    Drag,
}

impl StateLayer {
    /// Material 3 state-layer opacity: hover 8%, focus 10%, press 10%,
    /// drag 16%.
    pub(crate) const fn percent(self) -> u16 {
        match self {
            Self::Hover => 8,
            Self::Focus => 10,
            Self::Press => 10,
            Self::Drag => 16,
        }
    }
}

/// `state_layer(base, ink, s) = tone_mix(ink, base, s)` — the sanctioned ink
/// washed over the surface fill at the layer's percentage.
pub(crate) fn state_layer(base: Color, ink: Color, layer: StateLayer) -> Color {
    tone_mix(ink, base, layer.percent())
}

/// The resolved state of one row — exactly one layer at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RowState {
    Normal,
    Hover,
    Focus,
    Press,
    Drag,
    Selected,
    Disabled,
}

/// Raw interaction flags for one row, fed to [`resolve_row_state`].
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct RowFlags {
    pub selected: bool,
    pub focused: bool,
    pub hovered: bool,
    pub pressed: bool,
    pub dragged: bool,
    pub disabled: bool,
}

/// One state layer at a time, in M3 priority order: a disabled row takes no
/// layer and is never focusable; selection outranks transient pointer
/// states; press outranks drag, drag outranks hover, hover outranks focus.
pub(crate) fn resolve_row_state(flags: RowFlags) -> RowState {
    if flags.disabled {
        RowState::Disabled
    } else if flags.selected {
        RowState::Selected
    } else if flags.pressed {
        RowState::Press
    } else if flags.dragged {
        RowState::Drag
    } else if flags.hovered {
        RowState::Hover
    } else if flags.focused {
        RowState::Focus
    } else {
        RowState::Normal
    }
}

// ── Rank 6: precomputed Oklab LUTs ──────────────────────────────────────────

/// Steps per role-pair LUT (blueprint: 16-32). 32 gives smooth truecolor
/// easing; Ansi256 collapses consecutive duplicates after quantization.
pub(crate) const LUT_STEPS: usize = 32;

/// A precomputed, capability-quantized color ramp between two role colors.
/// Entries interpolate in Oklab, pass through `capability.color()` once at
/// load, and dedupe consecutive duplicates (Ansi256 quantization is stable
/// and idempotent but NOT perceptually monotonic — adjacent steps can
/// collapse onto one palette index). Endpoints are exact, so a settled
/// animation is byte-identical to the static target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ColorLut {
    steps: Vec<Color>,
    /// Maps each uniformly spaced Oklab sample to its deduplicated color.
    step_indices: [u8; LUT_STEPS],
}

impl ColorLut {
    pub(crate) fn new(from: Color, to: Color, capability: &CapabilityProfile) -> Self {
        if from == to || capability.color == ColorTier::Monochrome {
            return Self {
                steps: vec![capability.color(from)],
                step_indices: [0; LUT_STEPS],
            };
        }

        let mut steps = Vec::with_capacity(LUT_STEPS);
        let step_indices = std::array::from_fn(|index| {
            let t = index as f64 / (LUT_STEPS - 1) as f64;
            let color = capability.color(oklab_mix(from, to, t));
            if steps.last() != Some(&color) {
                steps.push(color);
            }
            (steps.len() - 1) as u8
        });
        Self {
            steps,
            step_indices,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.steps.len()
    }

    pub(crate) fn steps(&self) -> &[Color] {
        &self.steps
    }

    /// Sample the original ramp position (0 = from, 1 = to), clamped.
    pub(crate) fn sample(&self, t: f64) -> Color {
        let index = (clamp_blend(t) * (LUT_STEPS - 1) as f64).round() as usize;
        self.steps[usize::from(self.step_indices[index])]
    }

    /// Sample with the motion kernel's byte-budget coarsening: over budget
    /// the blend quantizes to <= 6 discrete levels with both endpoints
    /// preserved exactly (a settled frame is never coarsened).
    pub(crate) fn sample_budget(&self, t: f64, budget: &FrameBudget, over_budget: bool) -> Color {
        self.sample(budget.coarsen(clamp_blend(t), 0.0, 1.0, over_budget))
    }
}

/// The row-bearing interactive surfaces. Rank 8 added [`Self::Gate`] for the
/// ask gate's focused option row (keyboard-only: it never has a hover hit);
/// help scrolls but has no row cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum SurfaceId {
    Picker,
    Palette,
    Inspector,
    Switcher,
    /// The ask gate's focused option row (rank 8, 8a.4). Keyboard-only, so
    /// [`hover_row_at`] never returns it — a phantom hover would lie.
    Gate,
}

impl SurfaceId {
    /// The island rung this surface paints on (spec §3.1): the switcher and
    /// the gate can take irreversible actions, so they sit one rung above the
    /// panel.
    pub(crate) fn fill(self, theme: &Theme) -> Color {
        match self {
            Self::Picker | Self::Palette | Self::Inspector => theme.surface_container_high,
            Self::Switcher | Self::Gate => theme.surface_container_highest,
        }
    }
}

/// Roles the transcript can paint as FILLS (line/span backgrounds): the
/// surface rungs, the containers and washes, the user-lane container, the
/// rail primary, the chip/menu rungs, the selection fill and the inverse
/// badge. Pure ink roles are never backgrounds and get no scrim LUT; an
/// unlisted fill still scrimms through the renderer's legacy fallback.
const SCRIM_BASE_ROLES: [&str; 20] = [
    "surface_container_lowest",
    "surface_container_low",
    "surface_container",
    "surface_container_high",
    "surface_container_highest",
    "primary",
    "primary_container",
    "secondary_container",
    "tertiary_container",
    "error_container",
    "ok_soft",
    "warn_soft",
    "danger_soft",
    "info_soft",
    "diff_added_wash",
    "diff_removed_wash",
    "chip",
    "menu",
    "selection_bg",
    "inverse_surface",
];

/// Theme-load LUT store: every animated role pair precomputed once, every
/// entry capability-quantized, endpoints contrast-validated. Rebuilt on
/// theme reload. An empty store (the default) means "no animation data" —
/// callers fall back to the static paint.
#[derive(Debug, Clone, Default)]
pub(crate) struct ColorLuts {
    /// Base fill -> full-scrim blend (endpoint == the legacy static scrim).
    scrim: HashMap<Color, ColorLut>,
    /// Island rung fill -> secondary_container (selected-row wash).
    selection_bg: HashMap<Color, ColorLut>,
    /// on_surface -> on_secondary_container, keyed by the same rung fill.
    selection_fg: HashMap<Color, ColorLut>,
    /// (rung fill, layer) -> one-rung-up state-layer wash.
    layers: HashMap<(Color, StateLayer), ColorLut>,
    /// Chrome rung -> outcome soft wash / menu layer, keyed by the target.
    washes: HashMap<Color, ColorLut>,
    /// Scrollbar thumb ink -> 16% drag state layer.
    drag: Option<ColorLut>,
    /// Rank 8: gate rail voice pairs, keyed by (pending voice, outcome tone).
    /// The resolution ghost eases the 1-cell rail ink from the pending voice
    /// to the outcome tone; the endpoint is the static outcome ink.
    gate_voice: HashMap<(Color, Color), ColorLut>,
    /// Rank 8 static button emphasis (8a.3): the keycap role pairs, resolved
    /// once at load with per-role fallback to today's chip wash.
    gate_chips: GateChipRoles,
    /// Rank 8 cell-native press: keycap fill -> its Press state-layer
    /// endpoint (10% on_surface over the fill). Static lookup — the press
    /// tell is a discrete cell change, never an ease.
    gate_press: HashMap<Color, Color>,
    /// Rank 9 turn-completion hero: the toast pop-in fill ease
    /// (surface_container_low -> inverse_surface). `None` when the pair
    /// failed validation — the toast then paints the static inverse fill.
    toast_bg: Option<ColorLut>,
    /// Rank 9: the toast pop-in ink ease (on_surface -> inverse voice),
    /// keyed by the target inverse voice so each outcome family eases to
    /// its own stepped ink. A missing entry paints the static voice.
    toast_fg: HashMap<Color, ColorLut>,
}

/// One keycap's fill + ink pair (M3 rank-4 vocabulary, bold-not-size).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ChipEmphasis {
    pub(crate) fill: Color,
    pub(crate) ink: Color,
}

/// Rank 8 (8a.3) static gate button emphasis. The SAFE DEFAULT is the
/// recommended action, so `[n] deny` is the filled primary moment; `[y]
/// allow` is the tonal secondary container; `[Esc] deny` is tertiary text.
/// Ask number keycaps and the ask rail wear tertiary; the focused row keeps
/// the ONE secondary_container selection voice (rank-5 invariant).
///
/// Every pair is validated at load. A pair that misses its WCAG floor falls
/// back to today's chip wash (`fallback`) — the palette is never refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GateChipRoles {
    /// `[n] deny (default)`: primary fill + on_primary ink.
    pub(crate) default_key: ChipEmphasis,
    /// `[y] allow`: secondary_container fill + on_secondary_container ink.
    pub(crate) allow_key: ChipEmphasis,
    /// Ask number keycaps: tertiary_container fill + on_tertiary_container.
    pub(crate) ask_key: ChipEmphasis,
    /// `[Esc] deny`: tertiary ink, no fill.
    pub(crate) tertiary_text: Color,
    /// Today's chip wash — the fallback for any failing pair.
    pub(crate) fallback: ChipEmphasis,
}

impl Default for GateChipRoles {
    fn default() -> Self {
        // An empty store (tests, never-loaded themes) paints exactly the
        // legacy chip wash.
        let fallback = ChipEmphasis {
            fill: Color::Reset,
            ink: Color::Reset,
        };
        Self {
            default_key: fallback,
            allow_key: fallback,
            ask_key: fallback,
            tertiary_text: Color::Reset,
            fallback,
        }
    }
}

impl GateChipRoles {
    /// Derive the roles straight from a resolved theme (the unit-test path;
    /// the app passes the capability-quantized LUT-store copy). Same
    /// contrast discipline as [`ColorLuts::build`]: a pair that misses the
    /// 4.5:1 text floor falls back to today's chip wash.
    pub(crate) fn from_theme(theme: &Theme) -> Self {
        const AA_TEXT: f64 = 4.5;
        let ratio = crate::theme::contrast_ratio;
        let fallback = ChipEmphasis {
            fill: theme.chip,
            ink: theme.chip_ink,
        };
        let keep = |pair: ChipEmphasis| {
            if ratio(pair.ink, pair.fill).is_some_and(|r| r >= AA_TEXT) {
                pair
            } else {
                fallback
            }
        };
        let tertiary_text = if ratio(theme.tertiary, theme.surface_container_highest)
            .is_some_and(|r| r >= AA_TEXT)
        {
            theme.tertiary
        } else {
            theme.on_surface_variant
        };
        Self {
            default_key: keep(ChipEmphasis {
                fill: theme.primary,
                ink: theme.on_primary,
            }),
            allow_key: keep(ChipEmphasis {
                fill: theme.secondary_container,
                ink: theme.on_secondary_container,
            }),
            ask_key: keep(ChipEmphasis {
                fill: theme.tertiary_container,
                ink: theme.on_tertiary_container,
            }),
            tertiary_text,
            fallback,
        }
    }
}

impl ColorLuts {
    /// Build every animated role pair from the resolved theme. Pairs whose
    /// endpoints miss the WCAG floor are dropped (the surface keeps its
    /// static paint; animation never refuses a palette).
    pub(crate) fn build(theme: &Theme, capability: &CapabilityProfile) -> Self {
        let mut luts = Self::default();
        let rungs = [
            theme.surface_container_lowest,
            theme.surface_container_low,
            theme.surface_container,
            theme.surface_container_high,
            theme.surface_container_highest,
        ];
        // Scrim: every fill role the transcript can paint, blending toward
        // the darkest rung. The endpoint is the LEGACY static full scrim so
        // settled/deterministic frames stay byte-identical.
        for role in SCRIM_BASE_ROLES {
            let Some(color) = theme.role_color(role) else {
                continue;
            };
            if color == Color::Reset {
                continue;
            }
            let full = tone_mix(
                theme.surface_container_lowest,
                color,
                crate::render::FULL_SCRIM,
            );
            luts.scrim
                .insert(color, ColorLut::new(color, full, capability));
        }
        // Selection crossfade + state layers per rung.
        for (index, fill) in rungs.iter().copied().enumerate() {
            luts.selection_bg.insert(
                fill,
                ColorLut::new(fill, theme.secondary_container, capability),
            );
            luts.selection_fg.insert(
                fill,
                ColorLut::new(theme.on_surface, theme.on_secondary_container, capability),
            );
            let next = rungs[(index + 1).min(rungs.len() - 1)];
            for layer in [
                StateLayer::Hover,
                StateLayer::Focus,
                StateLayer::Press,
                StateLayer::Drag,
            ] {
                let target = state_layer(next, theme.on_surface, layer);
                luts.layers
                    .insert((fill, layer), ColorLut::new(fill, target, capability));
            }
        }
        // Outcome chips / menu layer washes on the chrome rung.
        let chrome = theme.surface_container_low;
        for wash in [
            theme.ok_soft,
            theme.warn_soft,
            theme.danger_soft,
            theme.info_soft,
            theme.secondary_container,
            theme.menu,
        ] {
            luts.washes
                .insert(wash, ColorLut::new(chrome, wash, capability));
        }
        luts.drag = Some(ColorLut::new(
            theme.outline,
            state_layer(
                theme.surface_container_lowest,
                theme.outline,
                StateLayer::Drag,
            ),
            capability,
        ));
        // Rank 8 (8a.3): static gate button emphasis. The SAFE DEFAULT is
        // the recommended action, so deny takes the one filled primary
        // moment; allow is the tonal secondary container; Esc is tertiary
        // text. Pairs are validated below and fall back per-role.
        luts.gate_chips = GateChipRoles {
            default_key: ChipEmphasis {
                fill: capability.color(theme.primary),
                ink: capability.color(theme.on_primary),
            },
            allow_key: ChipEmphasis {
                fill: capability.color(theme.secondary_container),
                ink: capability.color(theme.on_secondary_container),
            },
            ask_key: ChipEmphasis {
                fill: capability.color(theme.tertiary_container),
                ink: capability.color(theme.on_tertiary_container),
            },
            tertiary_text: capability.color(theme.tertiary),
            fallback: ChipEmphasis {
                fill: capability.color(theme.chip),
                ink: capability.color(theme.chip_ink),
            },
        };
        // Rank 8 press layer: the keycap fill's 10% Press state layer is a
        // discrete cell change (corner squish is the primary tell), so it is
        // a precomputed static lookup rather than a spring-driven fade.
        for pair in [
            luts.gate_chips.default_key,
            luts.gate_chips.allow_key,
            luts.gate_chips.ask_key,
        ] {
            luts.gate_press.insert(
                pair.fill,
                capability.color(state_layer(pair.fill, theme.on_surface, StateLayer::Press)),
            );
        }
        // Rank 8 (8b): the resolution ghost eases its 1-cell rail ink from
        // the pending voice to the outcome tone. Three voices per outcome
        // family; endpoints exact so the settled ghost reads the static ink.
        let pending = [
            theme.warning,  // approval
            theme.tertiary, // ask (8a.3: tertiary replaces the accent rail)
        ];
        let outcomes = [theme.success, theme.warning, theme.error, theme.primary];
        for from in pending {
            for to in outcomes {
                if from == to {
                    continue;
                }
                luts.gate_voice
                    .insert((from, to), ColorLut::new(from, to, capability));
            }
        }
        // Rank 9 turn-completion hero: the toast pop-in eases the docked band
        // fill (surface_container_low -> inverse_surface) and ink (on_surface
        // -> the outcome's stepped inverse voice) together on effects_default,
        // exactly like the rank-5/6 selected-row crossfade. Every pair is
        // capability-quantized here and contrast-validated below; a failing
        // pair drops to static paint rather than rejecting the palette.
        let inverse = theme.inverse_surface;
        luts.toast_bg = Some(ColorLut::new(
            theme.surface_container_low,
            inverse,
            capability,
        ));
        for voice in [
            theme.inverse_success,
            theme.inverse_warning,
            theme.inverse_error,
        ] {
            luts.toast_fg
                .insert(voice, ColorLut::new(theme.on_surface, voice, capability));
        }
        luts.drop_failing_endpoints(theme);
        luts
    }

    /// Endpoint contrast validation through the theme's WCAG machinery
    /// (`contrast_ratio`, the same ratio the load-time validator uses).
    /// Selection endpoints must clear the 4.5:1 text floor as a pair; state
    /// layer endpoints must keep the body ink at 4.5:1; scrim endpoints (the
    /// legacy static blends) must never LOWER the body ink's contrast. A
    /// failing LUT is dropped — the surface degrades to its static paint.
    fn drop_failing_endpoints(&mut self, theme: &Theme) {
        const AA_TEXT: f64 = 4.5;
        const AA_UI: f64 = 3.0;
        let ratio = crate::theme::contrast_ratio;
        if ratio(theme.on_secondary_container, theme.secondary_container)
            .is_none_or(|r| r < AA_TEXT)
        {
            self.selection_bg.clear();
            self.selection_fg.clear();
        }
        self.layers.retain(|(fill, _), lut| {
            let Some(end) = lut.steps().last().copied() else {
                return false;
            };
            let _ = fill;
            ratio(theme.on_surface, end).is_some_and(|r| r >= AA_TEXT)
        });
        // A scrim dims toward the extreme neutral rung: it must NEVER lower
        // the body ink's contrast (the endpoint is the legacy static blend,
        // already validated as a painted pair at theme load).
        self.scrim.retain(|base, lut| {
            let Some(end) = lut.steps().last().copied() else {
                return false;
            };
            match (ratio(theme.on_surface, *base), ratio(theme.on_surface, end)) {
                (Some(start), Some(end)) => end >= start,
                _ => true,
            }
        });
        // Rank 8 button emphasis: a keycap pair must keep its ink legible on
        // its fill (the same 4.5:1 text floor the chip and selection pairs
        // use). A failing pair falls back to today's chip wash; the palette
        // is never refused. `tertiary_text` is ink on the island fill, so it
        // is checked against `surface_container_highest`.
        let fallback = self.gate_chips.fallback;
        let keeps = |pair: ChipEmphasis| ratio(pair.ink, pair.fill).is_some_and(|r| r >= AA_TEXT);
        if !keeps(self.gate_chips.default_key) {
            self.gate_chips.default_key = fallback;
        }
        if !keeps(self.gate_chips.allow_key) {
            self.gate_chips.allow_key = fallback;
        }
        if !keeps(self.gate_chips.ask_key) {
            self.gate_chips.ask_key = fallback;
        }
        if ratio(
            self.gate_chips.tertiary_text,
            theme.surface_container_highest,
        )
        .is_none_or(|r| r < AA_TEXT)
        {
            self.gate_chips.tertiary_text = theme.on_surface_variant;
        }
        // The press endpoint is a state layer over the keycap fill; it only
        // needs to stay a visible step, so a non-RGB palette simply keeps
        // the unwashed fill (the corner squish carries the press fact).
        self.gate_press.retain(|fill, pressed| *fill != *pressed);
        // The ghost's rail is a 1-cell mark, not body text: the UI floor
        // (3:1) is the honest requirement for a structural ink on the island
        // fill. A failing pair drops and the ghost paints the static outcome
        // ink instead of easing.
        self.gate_voice.retain(|(_, _to), lut| {
            let Some(end) = lut.steps().last().copied() else {
                return false;
            };
            ratio(end, theme.surface_container_highest).is_some_and(|r| r >= AA_UI)
        });
        // Rank 9 toast pop-in: validate BOTH endpoint pairs AND the Oklab
        // midpoint of the fill+ink crossfade. The start pair is the body ink
        // on the chrome rung; the end pair is the stepped inverse voice on
        // the inverse band; the midpoint is the perceptual middle of both
        // ramps. If any misses the 4.5:1 text floor, drop the fill ease and
        // that voice's ink ease together — the toast paints the static
        // inverse pair (a missing voice falls back to neutral inverse_ink at
        // paint time). Animation never refuses a palette.
        let toast_ok = |fg_start: Color, fg_end: Color, bg_start: Color, bg_end: Color| -> bool {
            let mid_fg = oklab_mix(fg_start, fg_end, 0.5);
            let mid_bg = oklab_mix(bg_start, bg_end, 0.5);
            ratio(fg_start, bg_start).is_some_and(|r| r >= AA_TEXT)
                && ratio(fg_end, bg_end).is_some_and(|r| r >= AA_TEXT)
                && ratio(mid_fg, mid_bg).is_some_and(|r| r >= AA_TEXT)
        };
        let bg_start = theme.surface_container_low;
        let bg_end = theme.inverse_surface;
        let mut any_fg = false;
        self.toast_fg.retain(|voice, _| {
            let keep = toast_ok(theme.on_surface, *voice, bg_start, bg_end);
            any_fg |= keep;
            keep
        });
        if !any_fg {
            self.toast_bg = None;
        }
    }

    pub(crate) fn scrim(&self, bg: Color) -> Option<&ColorLut> {
        self.scrim.get(&bg)
    }

    pub(crate) fn selection_bg(&self, fill: Color) -> Option<&ColorLut> {
        self.selection_bg.get(&fill)
    }

    pub(crate) fn selection_fg(&self, fill: Color) -> Option<&ColorLut> {
        self.selection_fg.get(&fill)
    }

    pub(crate) fn layer(&self, fill: Color, layer: StateLayer) -> Option<&ColorLut> {
        self.layers.get(&(fill, layer))
    }

    pub(crate) fn wash(&self, target: Color) -> Option<&ColorLut> {
        self.washes.get(&target)
    }

    pub(crate) fn drag(&self) -> Option<&ColorLut> {
        self.drag.as_ref()
    }

    /// Rank 8: the gate rail's pending-voice -> outcome-tone blend, or `None`
    /// when the pair failed validation (the ghost then paints the static
    /// outcome ink; the palette is never refused).
    pub(crate) fn gate_voice(&self, from: Color, to: Color) -> Option<&ColorLut> {
        self.gate_voice.get(&(from, to))
    }

    /// Rank 8 (8a.3): the static button-emphasis roles.
    pub(crate) fn gate_chips(&self) -> GateChipRoles {
        self.gate_chips
    }

    /// Rank 8: the press state-layer endpoint for a keycap fill (`None` when
    /// the layer would be invisible, e.g. a monochrome palette).
    pub(crate) fn gate_press(&self, fill: Color) -> Option<Color> {
        self.gate_press.get(&fill).copied()
    }

    /// Rank 9: the toast pop-in fill ease (chrome rung -> inverse band), or
    /// `None` when the pair failed validation (static inverse fill).
    pub(crate) fn toast_bg(&self) -> Option<&ColorLut> {
        self.toast_bg.as_ref()
    }

    /// Rank 9: the toast pop-in ink ease toward a stepped inverse voice, or
    /// `None` when that voice's pair failed validation (static voice ink).
    pub(crate) fn toast_fg(&self, voice: Color) -> Option<&ColorLut> {
        self.toast_fg.get(&voice)
    }
}

// ── Presentation-only per-frame row animation ───────────────────────────────

/// The animated style of one row, computed by the app from springs + LUTs.
/// `fg = None` keeps the row's own inks (hover/press wash the fill only);
/// selection remaps every piece to the sanctioned ink and bold weight.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct RowStyle {
    pub bg: Color,
    pub fg: Option<Color>,
    pub bold: bool,
}

/// Per-frame snapshot of row animation overrides. Empty = static paint.
/// The renderer owns one; paint functions consult it and never own springs.
#[derive(Debug, Clone, Default)]
pub(crate) struct RowMotion {
    rows: HashMap<(SurfaceId, usize), RowStyle>,
    /// Scrollbar thumb drag-layer blend (0 = rest ink, 1 = 16% drag wash).
    pub scrollbar_drag: f64,
}

impl RowMotion {
    pub(crate) fn row(&self, surface: SurfaceId, index: usize) -> Option<RowStyle> {
        self.rows.get(&(surface, index)).copied()
    }

    /// Insert one row override (the tracker snapshot builds the map; tests
    /// construct overrides directly).
    pub(crate) fn set_row(&mut self, surface: SurfaceId, index: usize, style: RowStyle) {
        self.rows.insert((surface, index), style);
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.rows.is_empty() && self.scrollbar_drag == 0.0
    }
}

/// One fading concern (selection, hover, press) on one surface: the current
/// row fades in while the outgoing row fades out, both on effects springs
/// that carry value + velocity through interruptions. Hover does not fade:
/// it uses [`Fade::snap`] — a discrete, springless swap.
#[derive(Debug, Default)]
struct Fade {
    current: Option<usize>,
    outgoing: Option<usize>,
}

impl Fade {
    fn sync(
        &mut self,
        target: Option<usize>,
        in_id: &'static str,
        out_id: &'static str,
        spring: Spring,
        springs: &mut SpringRegistry,
        now: Instant,
    ) {
        if self.current == target {
            return;
        }
        let old = std::mem::replace(&mut self.current, target);
        if let Some(old_row) = old {
            // Carry the CURRENT value AND velocity into the fade-out so an
            // interrupted transition never jumps or stalls.
            let value = springs.value(in_id, now).unwrap_or(1.0);
            let velocity = springs.velocity(in_id, now).unwrap_or(0.0);
            springs.start_with_velocity(out_id, spring, value, 0.0, velocity, now);
            self.outgoing = Some(old_row);
        } else {
            self.outgoing = None;
        }
        if target.is_some() {
            springs.start(in_id, spring, 0.0, 1.0, now);
        } else {
            springs.remove(in_id);
        }
    }

    /// Hover's discrete swap: retarget the row AND drop both springs, so the
    /// very next snapshot paints the settled wash and nothing is left in
    /// flight — an immediate snap, never a crossfade.
    fn snap(
        &mut self,
        target: Option<usize>,
        in_id: &'static str,
        out_id: &'static str,
        springs: &mut SpringRegistry,
    ) {
        self.current = target;
        self.outgoing = None;
        springs.remove(in_id);
        springs.remove(out_id);
    }

    fn blend(
        &self,
        row: usize,
        in_id: &'static str,
        out_id: &'static str,
        springs: &SpringRegistry,
        now: Instant,
    ) -> f64 {
        if self.current == Some(row) {
            springs.value(in_id, now).unwrap_or(1.0)
        } else if self.outgoing == Some(row) {
            springs.value(out_id, now).unwrap_or(0.0)
        } else {
            0.0
        }
    }

    fn rows(&self) -> Vec<usize> {
        let mut rows = Vec::new();
        if let Some(row) = self.current {
            rows.push(row);
        }
        if let Some(row) = self.outgoing {
            if !rows.contains(&row) {
                rows.push(row);
            }
        }
        rows
    }

    fn tick(&mut self, out_id: &'static str, springs: &SpringRegistry, now: Instant) {
        if self.outgoing.is_some() && !springs.is_active(out_id, now) {
            self.outgoing = None;
        }
    }
}

#[derive(Debug, Default)]
struct SurfaceMotion {
    selection: Fade,
    hover: Fade,
    press: Fade,
}

fn sel_in_id(surface: SurfaceId) -> &'static str {
    match surface {
        SurfaceId::Picker => "row.sel.in.picker",
        SurfaceId::Palette => "row.sel.in.palette",
        SurfaceId::Inspector => "row.sel.in.inspector",
        SurfaceId::Switcher => "row.sel.in.switcher",
        SurfaceId::Gate => "row.sel.in.gate",
    }
}

fn sel_out_id(surface: SurfaceId) -> &'static str {
    match surface {
        SurfaceId::Picker => "row.sel.out.picker",
        SurfaceId::Palette => "row.sel.out.palette",
        SurfaceId::Inspector => "row.sel.out.inspector",
        SurfaceId::Switcher => "row.sel.out.switcher",
        SurfaceId::Gate => "row.sel.out.gate",
    }
}

fn hover_in_id(surface: SurfaceId) -> &'static str {
    match surface {
        SurfaceId::Picker => "row.hover.in.picker",
        SurfaceId::Palette => "row.hover.in.palette",
        SurfaceId::Inspector => "row.hover.in.inspector",
        SurfaceId::Switcher => "row.hover.in.switcher",
        SurfaceId::Gate => "row.hover.in.gate",
    }
}

fn hover_out_id(surface: SurfaceId) -> &'static str {
    match surface {
        SurfaceId::Picker => "row.hover.out.picker",
        SurfaceId::Palette => "row.hover.out.palette",
        SurfaceId::Inspector => "row.hover.out.inspector",
        SurfaceId::Switcher => "row.hover.out.switcher",
        SurfaceId::Gate => "row.hover.out.gate",
    }
}

fn press_in_id(surface: SurfaceId) -> &'static str {
    match surface {
        SurfaceId::Picker => "row.press.in.picker",
        SurfaceId::Palette => "row.press.in.palette",
        SurfaceId::Inspector => "row.press.in.inspector",
        SurfaceId::Switcher => "row.press.in.switcher",
        SurfaceId::Gate => "row.press.in.gate",
    }
}

fn press_out_id(surface: SurfaceId) -> &'static str {
    match surface {
        SurfaceId::Picker => "row.press.out.picker",
        SurfaceId::Palette => "row.press.out.palette",
        SurfaceId::Inspector => "row.press.out.inspector",
        SurfaceId::Switcher => "row.press.out.switcher",
        SurfaceId::Gate => "row.press.out.gate",
    }
}

const DRAG_ID: &str = "row.drag.scrollbar";

/// Presentation-only tracker owning the row crossfade state. The app feeds
/// it the daemon-projected selections (read-only), the capability-gated
/// hover hit, and the pointer press; it retargets effects springs for
/// selection/press/drag in the shared registry, snaps hover (no spring),
/// and snapshots per-row colors for the renderer. Nothing here enters the
/// reducer or crosses the wire.
#[derive(Debug)]
pub(crate) struct RowMotionTracker {
    hover_enabled: bool,
    spring: Spring,
    surfaces: HashMap<SurfaceId, SurfaceMotion>,
}

impl RowMotionTracker {
    /// `hover_enabled` is the terminal's any-motion mouse capability; when
    /// false, hover inputs are ignored entirely (focus/selection still
    /// animate — they never depend on the pointer).
    pub(crate) fn new(hover_enabled: bool, spring: Spring) -> Self {
        Self {
            hover_enabled,
            spring,
            surfaces: HashMap::new(),
        }
    }

    pub(crate) fn sync_selection(
        &mut self,
        surface: SurfaceId,
        selected: Option<usize>,
        springs: &mut SpringRegistry,
        now: Instant,
    ) {
        self.surfaces.entry(surface).or_default().selection.sync(
            selected,
            sel_in_id(surface),
            sel_out_id(surface),
            self.spring,
            springs,
            now,
        );
    }

    /// Retarget the capability-gated hover hit. Hover is a DISCRETE snap, so
    /// this registers no spring at all; `_now` stays in the signature so the
    /// per-frame caller keeps one shared clock across every sync. Only a
    /// transition between rows (including enter/leave) needs a repaint.
    pub(crate) fn sync_hover(
        &mut self,
        hover: Option<(SurfaceId, usize)>,
        springs: &mut SpringRegistry,
        _now: Instant,
    ) -> bool {
        if !self.hover_enabled {
            return false;
        }
        let mut changed = false;
        for surface in [
            SurfaceId::Picker,
            SurfaceId::Palette,
            SurfaceId::Inspector,
            SurfaceId::Switcher,
        ] {
            let target = hover.filter(|(id, _)| *id == surface).map(|(_, row)| row);
            // Hover is POINTER DECORATION: it encodes "the pointer is near",
            // which carries no state a keyboard or a click does not. It is
            // therefore a DISCRETE snap (the static 8% wash), never an eased
            // crossfade — the least truthful gesture in the set earns the
            // least motion.
            let hover = &mut self.surfaces.entry(surface).or_default().hover;
            if hover.current == target {
                continue;
            }
            changed = true;
            hover.snap(target, hover_in_id(surface), hover_out_id(surface), springs);
        }
        changed
    }

    pub(crate) fn sync_press(
        &mut self,
        press: Option<(SurfaceId, usize)>,
        springs: &mut SpringRegistry,
        now: Instant,
    ) {
        for surface in [
            SurfaceId::Picker,
            SurfaceId::Palette,
            SurfaceId::Inspector,
            SurfaceId::Switcher,
        ] {
            let target = press.filter(|(id, _)| *id == surface).map(|(_, row)| row);
            self.surfaces.entry(surface).or_default().press.sync(
                target,
                press_in_id(surface),
                press_out_id(surface),
                self.spring,
                springs,
                now,
            );
        }
    }

    pub(crate) fn sync_drag(&mut self, dragging: bool, springs: &mut SpringRegistry, now: Instant) {
        springs.retarget(DRAG_ID, self.spring, f64::from(dragging), now);
    }

    /// Snapshot the per-row animated colors for this frame. Deterministic /
    /// motion-off policy snaps every spring in the registry, so the snapshot
    /// equals the exact static targets (byte-identical to the static paint).
    /// Over the byte budget, in-flight blends coarsen to <= 6 LUT levels.
    pub(crate) fn snapshot(
        &mut self,
        theme: &Theme,
        luts: &ColorLuts,
        springs: &SpringRegistry,
        budget: &FrameBudget,
        over_budget: bool,
        now: Instant,
    ) -> RowMotion {
        let mut motion = RowMotion::default();
        for (surface, state) in &mut self.surfaces {
            let surface = *surface;
            state.selection.tick(sel_out_id(surface), springs, now);
            state.hover.tick(hover_out_id(surface), springs, now);
            state.press.tick(press_out_id(surface), springs, now);
            let fill = surface.fill(theme);
            let coarsen = |t: f64, active: bool| {
                if active && over_budget {
                    budget.coarsen(t, 0.0, 1.0, true)
                } else {
                    t
                }
            };
            // Selection crossfade: the selected row swaps to the secondary
            // container pair; the outgoing row fades back to the base. The
            // CURRENT row keeps an override even at blend 0 — otherwise the
            // static fallback would paint the full selection wash instantly
            // and the crossfade would jump.
            for row in state.selection.rows() {
                let is_current = state.selection.current == Some(row);
                let active = springs.is_active(sel_in_id(surface), now)
                    || springs.is_active(sel_out_id(surface), now);
                let t = coarsen(
                    state.selection.blend(
                        row,
                        sel_in_id(surface),
                        sel_out_id(surface),
                        springs,
                        now,
                    ),
                    active,
                );
                if t <= 0.0 && !is_current {
                    continue;
                }
                let bg = luts
                    .selection_bg(fill)
                    .map(|lut| lut.sample(t))
                    .unwrap_or(theme.secondary_container);
                let fg = luts
                    .selection_fg(fill)
                    .map(|lut| lut.sample(t))
                    .unwrap_or(theme.on_secondary_container);
                motion.rows.insert(
                    (surface, row),
                    RowStyle {
                        bg,
                        fg: Some(fg),
                        bold: true,
                    },
                );
            }
            // Transient pointer layers on non-selected rows: press outranks
            // hover; ONE layer at a time. The fill rides one rung up with
            // the sanctioned ink wash; the row keeps its own inks.
            for (fade, layer, in_id, out_id) in [
                (
                    &state.press,
                    StateLayer::Press,
                    press_in_id(surface),
                    press_out_id(surface),
                ),
                (
                    &state.hover,
                    StateLayer::Hover,
                    hover_in_id(surface),
                    hover_out_id(surface),
                ),
            ] {
                for row in fade.rows() {
                    if motion.rows.contains_key(&(surface, row)) {
                        continue;
                    }
                    let active = springs.is_active(in_id, now) || springs.is_active(out_id, now);
                    let t = coarsen(fade.blend(row, in_id, out_id, springs, now), active);
                    if t <= 0.0 {
                        continue;
                    }
                    if let Some(lut) = luts.layer(fill, layer) {
                        motion.rows.insert(
                            (surface, row),
                            RowStyle {
                                bg: lut.sample(t),
                                fg: None,
                                bold: false,
                            },
                        );
                    }
                }
            }
        }
        motion.scrollbar_drag = springs.value(DRAG_ID, now).unwrap_or(0.0);
        motion
    }
}

// ── Hover hit-testing (capability-gated in the app) ─────────────────────────

/// Hit-test the pointer against the topmost interactive row surface using
/// the SAME geometry functions the paint uses (one geometry source, spec
/// §3.5). The gate owns input until resolved (rank 8 owns its motion); help
/// has no row cursor. Returns the surface and the row index the paint uses.
pub(crate) fn hover_row_at(
    view: &crate::state::ViewState,
    cols: u16,
    rows: u16,
    x: u16,
    y: u16,
) -> Option<(SurfaceId, usize)> {
    if view.gate_modal.is_some() || view.help.is_some() {
        return None;
    }
    let (cols, rows) = (cols as usize, rows as usize);
    let (x, y) = (x as usize, y as usize);
    let in_rect = |rect: crate::surface::Rect| {
        x >= rect.x && x < rect.right() && y >= rect.y && y < rect.bottom()
    };
    // Palette (topmost when open; only without picker/help/inspector).
    if view.model_picker.is_none() && view.inspector.is_none() {
        if let Some(palette) = view.palette.as_ref() {
            let (dock_x, dock_width) = crate::state::dock_bounds(cols);
            let dock_y = crate::state::dock_y_for_height(rows);
            if let Some(rect) = crate::palette::palette_rect(
                cols,
                dock_y.saturating_sub(crate::state::NOTICE_ROWS),
                dock_x,
                dock_width,
                palette.visible_len(),
            )
            .filter(|rect| rect.h >= 4)
            {
                let interior_y = rect.y + 1;
                let list_rows = rect.h.saturating_sub(3);
                let start = palette
                    .selected
                    .saturating_sub(list_rows.saturating_sub(1))
                    .min(palette.visible_len().saturating_sub(list_rows));
                if in_rect(rect) && y >= interior_y && y < interior_y + list_rows {
                    let offset = start + (y - interior_y);
                    if offset < palette.visible_len() {
                        return Some((SurfaceId::Palette, offset));
                    }
                }
            }
        }
    }
    // Session switcher.
    if let Some(switcher) = view.session_switcher.as_ref() {
        let visible = switcher.visible();
        if let Some(geometry) =
            crate::session_switcher::switcher_geometry(cols, rows, visible.len())
        {
            let interior = geometry.panel.inset(1, 1);
            let list = crate::surface::Rect::new(
                interior.x,
                interior.y + 3,
                interior.w,
                geometry.list_rows,
            );
            if in_rect(list) && !visible.is_empty() {
                let position = switcher.selected_position_clamped();
                let window =
                    crate::sessions::picker_window(position, visible.len(), geometry.list_rows);
                let offset = y - list.y;
                if let Some(visible_index) = window.clone().nth(offset) {
                    return Some((SurfaceId::Switcher, visible_index));
                }
            }
        }
    }
    // Model picker.
    if let Some(picker) = view.model_picker.as_ref() {
        if let Some(geometry) =
            crate::picker::picker_geometry(cols, rows, picker.visible_len(), picker.selected)
        {
            let interior = geometry.panel.inset(1, 1);
            let list = crate::surface::Rect::new(
                interior.x,
                interior.y + 3,
                interior.w,
                geometry.list_rows,
            );
            if in_rect(list) {
                let offset = y - list.y;
                let index = geometry.start + offset;
                if index < picker.visible_len() {
                    return Some((SurfaceId::Picker, index));
                }
            }
        }
    }
    // Inspector Queue rows (the only tab with a row cursor).
    if let Some(inspector) = view.inspector.as_ref() {
        if inspector.tab == crate::inspector::InspectorTab::Queue {
            let data = crate::inspector::InspectorData {
                queue: &view.queue_items,
                tasks: &view.tasks,
                working_notes: &view.working_notes,
                review: view.review.as_ref(),
            };
            if let Some(row_items) =
                crate::inspector::queue_row_items(inspector, data, cols, rows, view.glyph_tier)
            {
                for (row_y, item) in row_items {
                    if y == row_y {
                        return Some((SurfaceId::Inspector, item));
                    }
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability::{ColorTier, GlyphTier, LayoutTier};
    use crate::motion::{MotionPolicy, MotionScheme};
    use std::time::Duration;

    fn rgb(r: u8, g: u8, b: u8) -> Color {
        Color::Rgb { r, g, b }
    }

    fn profile(color: ColorTier) -> CapabilityProfile {
        CapabilityProfile {
            color,
            glyph: GlyphTier::UnicodeSafe,
            layout: LayoutTier::Regular,
            alternate_screen: true,
        }
    }

    fn stock() -> Theme {
        // Pin the canonical stock palette: these tests assert exact role
        // colors and must not depend on a host Matugen source.
        Theme::stock_for_tests(crate::theme::ThemeMode::Dark)
    }

    // ---- rank 5: state layers -------------------------------------------

    /// The four M3 state-layer percentages are exact, and state_layer is
    /// tone_mix(ink, base, percent) — the sanctioned ink over the fill.
    #[test]
    fn state_layer_percentages_match_material3() {
        assert_eq!(StateLayer::Hover.percent(), 8);
        assert_eq!(StateLayer::Focus.percent(), 10);
        assert_eq!(StateLayer::Press.percent(), 10);
        assert_eq!(StateLayer::Drag.percent(), 16);
        let base = rgb(40, 44, 52);
        let ink = rgb(226, 231, 241);
        for layer in [
            StateLayer::Hover,
            StateLayer::Focus,
            StateLayer::Press,
            StateLayer::Drag,
        ] {
            assert_eq!(
                state_layer(base, ink, layer),
                tone_mix(ink, base, layer.percent()),
                "{layer:?}"
            );
        }
        // A concrete 8% hover wash, computed independently.
        assert_eq!(state_layer(base, ink, StateLayer::Hover), rgb(54, 58, 67));
        // Non-RGB bases degrade to the base (tone_mix semantics).
        assert_eq!(
            state_layer(Color::Reset, ink, StateLayer::Hover),
            Color::Reset
        );
    }

    /// ONE layer at a time, in priority order; disabled takes no layer.
    #[test]
    fn row_state_resolves_one_layer_at_a_time() {
        let all = RowFlags {
            selected: true,
            focused: true,
            hovered: true,
            pressed: true,
            dragged: true,
            disabled: false,
        };
        assert_eq!(resolve_row_state(all), RowState::Selected);
        assert_eq!(
            resolve_row_state(RowFlags {
                selected: false,
                ..all
            }),
            RowState::Press
        );
        assert_eq!(
            resolve_row_state(RowFlags {
                selected: false,
                pressed: false,
                ..all
            }),
            RowState::Drag
        );
        assert_eq!(
            resolve_row_state(RowFlags {
                selected: false,
                pressed: false,
                dragged: false,
                ..all
            }),
            RowState::Hover
        );
        assert_eq!(
            resolve_row_state(RowFlags {
                selected: false,
                pressed: false,
                dragged: false,
                hovered: false,
                ..all
            }),
            RowState::Focus
        );
        assert_eq!(resolve_row_state(RowFlags::default()), RowState::Normal);
        // Disabled outranks EVERYTHING: no layer, never focusable.
        assert_eq!(
            resolve_row_state(RowFlags {
                disabled: true,
                ..all
            }),
            RowState::Disabled
        );
    }

    // ---- rank 6: Oklab correctness ---------------------------------------

    /// Oklab conversions match independently computed reference values
    /// (Ottosson matrices, cross-checked in Python to 1e-12).
    #[test]
    fn oklab_matches_known_reference_values() {
        let white = rgb_to_oklab(rgb(255, 255, 255)).expect("rgb");
        assert!((white.l - 1.0).abs() < 1e-6, "white L {}", white.l);
        assert!(white.a.abs() < 1e-6 && white.b.abs() < 1e-6);
        let black = rgb_to_oklab(rgb(0, 0, 0)).expect("rgb");
        assert!(black.l.abs() < 1e-12 && black.a.abs() < 1e-12 && black.b.abs() < 1e-12);
        let red = rgb_to_oklab(rgb(255, 0, 0)).expect("rgb");
        assert!((red.l - 0.627_955_360_615).abs() < 1e-9, "red L {}", red.l);
        assert!((red.a - 0.224_863_061_066).abs() < 1e-9, "red a {}", red.a);
        assert!((red.b - 0.125_846_298_531).abs() < 1e-9, "red b {}", red.b);
        let primary = rgb_to_oklab(rgb(122, 162, 247)).expect("rgb");
        assert!((primary.l - 0.718_976_674_042).abs() < 1e-9);
        assert!((primary.a - (-0.013_350_597_216)).abs() < 1e-9);
        assert!((primary.b - (-0.131_483_408_093)).abs() < 1e-9);
        assert_eq!(rgb_to_oklab(Color::Reset), None);
        // Round-trip stays within one 8-bit step.
        for color in [rgb(122, 162, 247), rgb(181, 165, 214), rgb(17, 20, 26)] {
            let back = oklab_to_rgb(rgb_to_oklab(color).expect("rgb"));
            let Color::Rgb { r, g, b } = back else {
                panic!("round trip must stay Rgb")
            };
            let Color::Rgb {
                r: r0,
                g: g0,
                b: b0,
            } = color
            else {
                unreachable!()
            };
            assert!(r.abs_diff(r0) <= 1 && g.abs_diff(g0) <= 1 && b.abs_diff(b0) <= 1);
        }
    }

    /// THE rank-6 defect proof: a blue->yellow midpoint in linear sRGB sinks
    /// to a muddy gray (L ~ 0.596); the Oklab midpoint stays perceptually
    /// bright (L ~ 0.709). A linear-sRGB interpolator fails this test.
    #[test]
    fn oklab_midpoint_is_not_the_muddy_srgb_midpoint() {
        let blue = rgb(0, 0, 255);
        let yellow = rgb(255, 255, 0);
        let mid = oklab_mix(blue, yellow, 0.5);
        assert_eq!(mid, rgb(108, 171, 199), "Oklab midpoint drifted: {mid:?}");
        let mid_l = rgb_to_oklab(mid).expect("rgb").l;
        let srgb_mid = rgb(127, 127, 127);
        let srgb_l = rgb_to_oklab(srgb_mid).expect("rgb").l;
        assert!(
            mid_l - srgb_l > 0.10,
            "Oklab midpoint must stay bright: {mid_l} vs {srgb_l}"
        );
        // A saturated theme pair also discriminates: primary -> secondary
        // container midpoint is (97,114,164) in Oklab, (96,115,167) in sRGB.
        let theme_mid = oklab_mix(rgb(122, 162, 247), rgb(71, 68, 87), 0.5);
        assert_eq!(theme_mid, rgb(97, 114, 164));
    }

    /// Endpoints are EXACT bytes at t=0 and t=1 (and beyond, clamped).
    #[test]
    fn oklab_mix_endpoints_are_exact() {
        let a = rgb(122, 162, 247);
        let b = rgb(71, 68, 87);
        assert_eq!(oklab_mix(a, b, 0.0), a);
        assert_eq!(oklab_mix(a, b, 1.0), b);
        assert_eq!(oklab_mix(a, b, -0.5), a);
        assert_eq!(oklab_mix(a, b, 1.5), b);
        // Non-RGB inputs return the base (no invented palette).
        assert_eq!(oklab_mix(Color::Reset, b, 0.5), Color::Reset);
        assert_eq!(oklab_mix(a, Color::Reset, 0.5), a);
    }

    // ---- rank 6: LUT construction + Ansi256 stability ---------------------

    #[test]
    fn lut_has_32_steps_with_exact_endpoints() {
        let theme = stock();
        let lut = ColorLut::new(
            theme.surface_container_high,
            theme.secondary_container,
            &profile(ColorTier::TrueColor),
        );
        assert!(lut.len() >= 16 && lut.len() <= 32, "len {}", lut.len());
        assert_eq!(lut.steps()[0], theme.surface_container_high);
        assert_eq!(
            *lut.steps().last().expect("non-empty"),
            theme.secondary_container
        );
        assert_eq!(lut.sample(0.0), theme.surface_container_high);
        assert_eq!(lut.sample(1.0), theme.secondary_container);
        assert_eq!(lut.sample(-1.0), theme.surface_container_high);
        assert_eq!(lut.sample(2.0), theme.secondary_container);
    }

    /// TrueColor LUT entries are the Oklab interpolations at the exact step
    /// fractions (independently computed references). A linear-sRGB ramp
    /// fails at the interior steps.
    #[test]
    fn lut_truecolor_entries_are_oklab_interpolations() {
        let cap = profile(ColorTier::TrueColor);
        let lut = ColorLut::new(rgb(122, 162, 247), rgb(71, 68, 87), &cap);
        assert_eq!(lut.len(), 32, "truecolor ramp must not collapse");
        // References computed independently (Python, Ottosson matrices).
        assert_eq!(lut.steps()[8], rgb(109, 137, 203));
        assert_eq!(lut.steps()[16], rgb(96, 112, 161));
        assert_eq!(lut.steps()[24], rgb(83, 88, 121));
        assert_eq!(lut.sample(0.5), lut.steps()[16]);
    }

    /// Critique refinement, VERIFIED empirically: every Ansi256 LUT entry is
    /// a real palette index, quantization is a fixed point (idempotent), the
    /// same pair rebuilds to the identical sequence (stable), consecutive
    /// duplicates collapse, and the endpoints stay distinct.
    #[test]
    fn lut_ansi256_entries_are_stable_idempotent_steps() {
        let cap = profile(ColorTier::Ansi256);
        let theme = stock();
        let pairs = [
            (theme.surface_container_high, theme.secondary_container),
            (theme.primary, theme.secondary_container),
            (theme.surface_container_low, theme.ok_soft),
            (
                theme.primary_container,
                tone_mix(theme.surface_container_lowest, theme.primary_container, 35),
            ),
        ];
        for (from, to) in pairs {
            let lut = ColorLut::new(from, to, &cap);
            let again = ColorLut::new(from, to, &cap);
            assert_eq!(lut, again, "LUT rebuild is not stable for {from:?}->{to:?}");
            assert!(lut.len() <= 32);
            for &step in lut.steps() {
                let Color::AnsiValue(_) = step else {
                    panic!("Ansi256 step is not a palette index: {step:?}");
                };
                assert_eq!(
                    cap.color(step),
                    step,
                    "quantization not idempotent: {step:?}"
                );
            }
            // Consecutive duplicates are collapsed.
            assert!(
                lut.steps().windows(2).all(|w| w[0] != w[1]),
                "consecutive duplicates survived dedupe"
            );
            assert_eq!(lut.steps()[0], cap.color(from));
            assert_eq!(*lut.steps().last().expect("non-empty"), cap.color(to));
            // Endpoints stay distinct WHEN the palette can distinguish them.
            // Two role colors can quantize to ONE Ansi256 index (verified:
            // chrome and ok_soft both land on 235) — the LUT then honestly
            // collapses to a single step and the bold weight change carries
            // the selection signal instead (meaning survives monochrome).
            if cap.color(from) != cap.color(to) {
                assert_ne!(lut.steps()[0], *lut.steps().last().expect("non-empty"));
            } else {
                assert_eq!(lut.len(), 1, "indistinguishable endpoints must collapse");
            }
        }
        // The quantizer canonicalizes duplicate palette entries (196 -> 9):
        // idempotence holds on the quantizer's OWN output, which is what the
        // LUT stores — never on arbitrary AnsiValue inputs.
        assert_eq!(cap.color(Color::AnsiValue(196)), Color::AnsiValue(9));
        assert_eq!(cap.color(Color::AnsiValue(9)), Color::AnsiValue(9));
    }

    /// Collapsing duplicate palette entries must not change their positions
    /// along the original 32-step gradient. In particular, a short ANSI ramp
    /// must not race to its endpoint merely because entries were deduplicated.
    #[test]
    fn downgraded_lut_samples_track_original_gradient_positions() {
        let from = rgb(0, 0, 0);
        let to = rgb(255, 255, 255);
        for tier in [ColorTier::Ansi256, ColorTier::Ansi16] {
            let cap = profile(tier);
            let lut = ColorLut::new(from, to, &cap);
            assert!(lut.len() < LUT_STEPS, "{tier:?}: expected deduplication");
            for index in 0..LUT_STEPS {
                let t = index as f64 / (LUT_STEPS - 1) as f64;
                let expected = cap.color(oklab_mix(from, to, t));
                assert_eq!(lut.sample(t), expected, "{tier:?} at step {index}");
            }
            assert_eq!(lut, ColorLut::new(from, to, &cap));
        }
    }

    /// Monochrome LUTs collapse to Reset endpoints without panicking.
    #[test]
    fn lut_monochrome_degrades_to_reset() {
        let cap = profile(ColorTier::Monochrome);
        let lut = ColorLut::new(rgb(10, 20, 30), rgb(200, 210, 220), &cap);
        assert!(lut.steps().iter().all(|&c| c == Color::Reset));
        assert_eq!(lut.sample(0.5), Color::Reset);
    }

    /// Endpoint contrast validation uses the theme's WCAG ratio: the stock
    /// palettes pass; a palette whose selection pair collapses is dropped.
    #[test]
    fn lut_endpoints_are_contrast_validated() {
        let theme = stock();
        let luts = ColorLuts::build(&theme, &profile(ColorTier::TrueColor));
        assert!(
            luts.selection_bg(theme.surface_container_high).is_some(),
            "stock selection LUT must survive validation"
        );
        assert!(luts
            .layer(theme.surface_container_high, StateLayer::Hover)
            .is_some());
        assert!(luts.scrim(theme.primary_container).is_some());
        // A broken theme: secondary_container == on_secondary_container
        // collapses the selection pair below 4.5:1 -> the LUTs are dropped.
        let mut broken = theme.clone();
        broken.on_secondary_container = broken.secondary_container;
        let broken_luts = ColorLuts::build(&broken, &profile(ColorTier::TrueColor));
        assert!(
            broken_luts
                .selection_bg(broken.surface_container_high)
                .is_none(),
            "a failing selection pair must drop the crossfade LUT"
        );
        // State-layer endpoints keep the body ink legible: a theme whose
        // on_surface matches the rung collapses every layer endpoint.
        let mut flat = theme.clone();
        flat.on_surface = flat.surface_container_high;
        let flat_luts = ColorLuts::build(&flat, &profile(ColorTier::TrueColor));
        assert!(
            flat_luts
                .layer(flat.surface_container_high, StateLayer::Hover)
                .is_none(),
            "a failing state-layer endpoint must drop the layer LUT"
        );
    }

    /// The scrim LUT endpoint is the LEGACY static full scrim for every role
    /// color, and the start is the unscrimmed fill — settled/deterministic
    /// frames stay byte-identical to the pre-LUT renderer.
    #[test]
    fn scrim_lut_endpoints_match_the_legacy_static_blend() {
        let theme = stock();
        let luts = ColorLuts::build(&theme, &profile(ColorTier::TrueColor));
        for role in SCRIM_BASE_ROLES {
            let Some(color) = theme.role_color(role) else {
                continue;
            };
            if color == Color::Reset {
                continue;
            }
            let lut = luts
                .scrim(color)
                .unwrap_or_else(|| panic!("role scrim LUT missing: {role}"));
            assert_eq!(lut.sample(0.0), color, "{role} start");
            assert_eq!(
                lut.sample(1.0),
                tone_mix(
                    theme.surface_container_lowest,
                    color,
                    crate::render::FULL_SCRIM
                ),
                "{role} endpoint must equal the legacy full scrim"
            );
            // The scrim never lowers the body ink's contrast.
            let start = crate::theme::contrast_ratio(theme.on_surface, color);
            let end = crate::theme::contrast_ratio(theme.on_surface, lut.sample(1.0));
            if let (Some(start), Some(end)) = (start, end) {
                assert!(
                    end >= start,
                    "{role} scrim lowered contrast {start} -> {end}"
                );
            }
        }
    }

    /// Oklab lightness moves monotonically along the scrim ramp (the WCAG
    /// 2.3 no-flash invariant for a luminance animation).
    #[test]
    fn scrim_lut_lightness_is_monotonic() {
        let theme = stock();
        let luts = ColorLuts::build(&theme, &profile(ColorTier::TrueColor));
        let lut = luts.scrim(theme.primary_container).expect("scrim LUT");
        let mut previous = f64::INFINITY;
        for &step in lut.steps() {
            let l = rgb_to_oklab(step).expect("rgb").l;
            assert!(l <= previous + 1e-9, "lightness rose: {previous} -> {l}");
            previous = l;
        }
    }

    /// Non-finite sample inputs must not accidentally jump to an endpoint or
    /// produce a different result under budget coarsening.
    #[test]
    fn lut_samples_clamp_non_finite_and_out_of_range_blends() {
        let lut = ColorLut::new(
            rgb(0, 0, 0),
            rgb(255, 255, 255),
            &profile(ColorTier::TrueColor),
        );
        let budget = FrameBudget::new(false);
        for t in [f64::NEG_INFINITY, -f64::MAX, -1.0] {
            assert_eq!(lut.sample(t), lut.sample(0.0));
            assert_eq!(lut.sample_budget(t, &budget, true), lut.sample(0.0));
        }
        for t in [f64::INFINITY, f64::MAX, 2.0] {
            assert_eq!(lut.sample(t), lut.sample(1.0));
            assert_eq!(lut.sample_budget(t, &budget, true), lut.sample(1.0));
        }
        assert_eq!(lut.sample(f64::NAN), lut.sample(0.0));
        assert_eq!(lut.sample_budget(f64::NAN, &budget, true), lut.sample(0.0));
        let from = rgb(32, 64, 96);
        let to = rgb(255, 255, 255);
        assert_eq!(oklab_mix(from, to, f64::NAN), from);
    }

    /// A palette that cannot represent a gradient must still produce exactly
    /// one stable entry, even with ASCII-only structural glyphs.
    #[test]
    fn degenerate_lut_is_stable_at_every_color_and_glyph_tier() {
        let from = rgb(32, 64, 96);
        for tier in [
            ColorTier::TrueColor,
            ColorTier::Ansi256,
            ColorTier::Ansi16,
            ColorTier::Monochrome,
        ] {
            for glyph in [GlyphTier::UnicodeSafe, GlyphTier::Ascii] {
                let mut cap = profile(tier);
                cap.glyph = glyph;
                let lut = ColorLut::new(from, from, &cap);
                assert_eq!(lut.len(), 1, "{tier:?} / {glyph:?}");
                for t in [0.0, 0.5, 1.0, f64::NAN] {
                    assert_eq!(lut.sample(t), cap.color(from));
                }
                assert_eq!(lut, ColorLut::new(from, from, &cap));
            }
        }
    }

    /// ASCII structural glyphs must not affect the color ramp.
    #[test]
    fn ascii_glyphs_do_not_change_downgraded_ramps() {
        let from = rgb(32, 64, 96);
        let to = rgb(255, 255, 255);
        for tier in [ColorTier::TrueColor, ColorTier::Ansi256, ColorTier::Ansi16] {
            let unicode = profile(tier);
            let ascii = CapabilityProfile {
                glyph: GlyphTier::Ascii,
                ..unicode
            };
            assert_eq!(
                ColorLut::new(from, to, &ascii),
                ColorLut::new(from, to, &unicode)
            );
        }
    }

    // ---- rank 8: gate hero LUTs / roles / hover exclusion -----------------

    /// The gate-voice LUT eases the pending rail ink to the outcome tone with
    /// EXACT endpoints, so a settled (or deterministic) ghost paints the
    /// static outcome ink byte-for-byte.
    #[test]
    fn gate_voice_lut_endpoints_are_exact_and_contrast_validated() {
        let theme = stock();
        for tier in [ColorTier::TrueColor, ColorTier::Ansi256, ColorTier::Ansi16] {
            let cap = profile(tier);
            let luts = ColorLuts::build(&theme, &cap);
            for (from, to) in [
                (theme.warning, theme.success),
                (theme.warning, theme.warning),
                (theme.warning, theme.error),
                (theme.tertiary, theme.success),
                (theme.tertiary, theme.warning),
                (theme.tertiary, theme.error),
            ] {
                // A dropped pair (failed the 3:1 structural floor) is the
                // designed static fallback; every SURVIVING pair must be
                // endpoint-exact and quantized through the capability.
                let Some(lut) = luts.gate_voice(from, to) else {
                    continue;
                };
                assert_eq!(
                    lut.sample(0.0),
                    cap.color(from),
                    "{tier:?}: gate_voice start endpoint"
                );
                assert_eq!(
                    lut.sample(1.0),
                    cap.color(to),
                    "{tier:?}: gate_voice end endpoint"
                );
                // Both endpoints clear the 3:1 structural floor on the island
                // fill (the ghost's rail is one cell, not body text).
                for endpoint in [lut.sample(0.0), lut.sample(1.0)] {
                    let ratio = crate::theme::contrast_ratio(
                        endpoint,
                        cap.color(theme.surface_container_highest),
                    );
                    assert!(
                        ratio.is_some_and(|ratio| ratio >= 3.0),
                        "{tier:?}: gate_voice endpoint {endpoint:?} fails 3:1: {ratio:?}"
                    );
                }
            }
        }
    }

    /// Capability-quantized endpoint-exact pop-in LUTs keep their contrast
    /// discipline. Monochrome collapses the fill to Reset, and no tier adds
    /// a celebratory wash after the pop-in.
    #[test]
    fn rank9_toast_luts_are_endpoint_exact_and_contrast_validated() {
        let theme = stock();
        for tier in [ColorTier::TrueColor, ColorTier::Ansi256, ColorTier::Ansi16] {
            let cap = profile(tier);
            let luts = ColorLuts::build(&theme, &cap);
            // The fill ease: chrome rung -> inverse band.
            if let Some(bg) = luts.toast_bg() {
                assert_eq!(
                    bg.sample(0.0),
                    cap.color(theme.surface_container_low),
                    "{tier:?}: toast_bg start endpoint"
                );
                assert_eq!(
                    bg.sample(1.0),
                    cap.color(theme.inverse_surface),
                    "{tier:?}: toast_bg end endpoint"
                );
            }
            // Each voice's ink ease: body ink -> stepped inverse voice.
            for voice in [
                theme.inverse_success,
                theme.inverse_warning,
                theme.inverse_error,
            ] {
                let Some(fg) = luts.toast_fg(voice) else {
                    continue;
                };
                assert_eq!(
                    fg.sample(0.0),
                    cap.color(theme.on_surface),
                    "{tier:?}: toast_fg start endpoint"
                );
                assert_eq!(
                    fg.sample(1.0),
                    cap.color(voice),
                    "{tier:?}: toast_fg end endpoint"
                );
                // The settled ink clears the text floor on the settled fill.
                assert!(
                    crate::theme::contrast_ratio(
                        cap.color(voice),
                        cap.color(theme.inverse_surface)
                    )
                    .is_some_and(|ratio| ratio >= 4.5),
                    "{tier:?}: toast voice fails the inverse-band floor"
                );
            }
        }
        // Monochrome: the glyph+word carries the outcome, never color alone.
        let cap = profile(ColorTier::Monochrome);
        let luts = ColorLuts::build(&theme, &cap);
        if let Some(bg) = luts.toast_bg() {
            assert_eq!(bg.sample(0.0), Color::Reset);
            assert_eq!(bg.sample(1.0), Color::Reset);
        }
    }

    /// The static button-emphasis roles: the safe default is the filled
    /// primary pair, allow the secondary container, ask the tertiary
    /// container, and every pair clears 4.5:1 — or it falls back to the chip
    /// wash (never refuses a palette).
    #[test]
    fn gate_chip_roles_are_validated_pairs_with_a_chip_fallback() {
        let theme = stock();
        let cap = profile(ColorTier::TrueColor);
        let luts = ColorLuts::build(&theme, &cap);
        let chips = luts.gate_chips();
        let ratio = crate::theme::contrast_ratio;
        for (name, pair) in [
            ("default", chips.default_key),
            ("allow", chips.allow_key),
            ("ask", chips.ask_key),
        ] {
            let measured = ratio(pair.ink, pair.fill);
            assert!(
                measured.is_some_and(|ratio| ratio >= 4.5),
                "{name} keycap pair fails 4.5:1: {measured:?}"
            );
        }
        // The default differs from allow (one filled primary moment + one
        // tonal), so the hierarchy is visible without relying on color alone
        // (the words and the `(default)` label carry it).
        assert_ne!(chips.default_key.fill, chips.allow_key.fill);
        assert_eq!(chips.fallback.fill, cap.color(theme.chip));
        assert_eq!(chips.fallback.ink, cap.color(theme.chip_ink));
        // The Esc tertiary ink is legible on the island fill.
        assert!(ratio(chips.tertiary_text, theme.surface_container_highest)
            .is_some_and(|ratio| ratio >= 4.5));
        // from_theme resolves the same pairs without the LUT store.
        let direct = GateChipRoles::from_theme(&theme);
        assert_eq!(direct.default_key, chips.default_key);
        assert_eq!(direct.allow_key, chips.allow_key);
        assert_eq!(direct.ask_key, chips.ask_key);
        assert_eq!(direct.tertiary_text, chips.tertiary_text);
        // Monochrome: every role collapses to Reset, and the fallback is the
        // designed static wash (never a refused palette).
        let mono = ColorLuts::build(&theme, &profile(ColorTier::Monochrome));
        let mono_chips = mono.gate_chips();
        assert_eq!(mono_chips.default_key.ink, Color::Reset);
        assert_eq!(mono_chips.default_key.fill, Color::Reset);
    }

    /// The press layer is a precomputed static lookup: a visible step from
    /// the keycap fill, and `None` (never a lie) when the palette cannot
    /// express one.
    #[test]
    fn gate_press_layer_is_a_precomputed_step_or_absent() {
        let theme = stock();
        let cap = profile(ColorTier::TrueColor);
        let luts = ColorLuts::build(&theme, &cap);
        let chips = luts.gate_chips();
        let pressed = luts
            .gate_press(chips.default_key.fill)
            .expect("truecolor press layer");
        assert_ne!(pressed, chips.default_key.fill, "press must be visible");
        assert_eq!(
            pressed,
            state_layer(chips.default_key.fill, theme.on_surface, StateLayer::Press),
            "press is the 10% on_surface state layer over the keycap fill"
        );
        // Monochrome collapses the layer; the lookup reports absence so the
        // paint keeps the unwashed fill (the corner squish carries the fact).
        let mono = ColorLuts::build(&theme, &profile(ColorTier::Monochrome));
        assert!(mono
            .gate_press(mono.gate_chips().default_key.fill)
            .is_none());
    }

    /// SurfaceId::Gate is KEYBOARD-ONLY: the hover hit-test must never return
    /// it (and never returns anything while the gate is open), so no phantom
    /// hover can appear on a gate row.
    #[test]
    fn hover_row_at_never_returns_the_gate_surface() {
        let mut view = crate::state::ViewState::new(80, 24);
        // Open ask gate: every pointer position resolves to nothing.
        view.gate_modal = Some(crate::gate_modal::GateModal::new(
            kepik_types::PendingGate {
                gate_id: "h".into(),
                session_id: "s".into(),
                kind: kepik_types::GateKind::Ask,
                description: "pick".into(),
                call_id: None,
                fingerprint: None,
                preview: None,
                options: vec!["a".into(), "b".into()],
                multiple: false,
            },
        ));
        for y in 0..24 {
            for x in 0..80 {
                assert_eq!(
                    hover_row_at(&view, 80, 24, x, y),
                    None,
                    "gate surface must never be hover-targeted at ({x},{y})"
                );
            }
        }
        // `SurfaceId::Gate` resolves to the ELEMENT rung (gate/switcher).
        assert_eq!(
            SurfaceId::Gate.fill(&stock()),
            stock().surface_container_highest
        );
    }

    /// The Gate row crossfade snaps to the exact selection endpoints under
    /// the deterministic policy — byte-identical to the static paint.
    #[test]
    fn gate_selection_crossfade_snaps_deterministically() {
        let theme = stock();
        let cap = profile(ColorTier::TrueColor);
        let luts = ColorLuts::build(&theme, &cap);
        let policy = MotionPolicy::new(true, false, true);
        let mut springs = SpringRegistry::new(policy);
        let mut track = tracker(false);
        let budget = FrameBudget::new(false);
        let now = Instant::now();
        track.sync_selection(SurfaceId::Gate, Some(1), &mut springs, now);
        let motion = track.snapshot(&theme, &luts, &springs, &budget, false, now);
        let row = motion.row(SurfaceId::Gate, 1).expect("focused row");
        assert_eq!(row.bg, theme.secondary_container, "deterministic endpoint");
        assert_eq!(row.fg, Some(theme.on_secondary_container));
        assert!(row.bold);
    }

    /// Over the byte budget the blend coarsens to <= 6 discrete LUT levels
    /// with both endpoints exact (motion-kernel policy reuse).
    #[test]
    fn lut_coarsens_to_six_levels_over_budget() {
        let theme = stock();
        let cap = profile(ColorTier::TrueColor);
        let lut = ColorLut::new(theme.primary, theme.secondary_container, &cap);
        let budget = FrameBudget::new(false);
        let mut levels = std::collections::BTreeSet::new();
        for step in 0..=100 {
            let t = step as f64 / 100.0;
            let coarse = lut.sample_budget(t, &budget, true);
            levels.insert(format!("{coarse:?}"));
            // Within budget: identity.
            assert_eq!(lut.sample_budget(t, &budget, false), lut.sample(t));
        }
        assert!(levels.len() <= 6, "coarsened to {} levels", levels.len());
        assert_eq!(lut.sample_budget(0.0, &budget, true), lut.sample(0.0));
        assert_eq!(lut.sample_budget(1.0, &budget, true), lut.sample(1.0));
    }

    // ---- tracker: crossfades, gating, determinism -------------------------

    fn tracker(hover_enabled: bool) -> RowMotionTracker {
        RowMotionTracker::new(hover_enabled, MotionScheme::Expressive.effects_default())
    }

    /// Selection change crossfades on an effects spring: an intermediate
    /// frame is strictly between base and target, and the settled frame is
    /// EXACTLY the static secondary-container pair.
    #[test]
    fn selection_crossfade_animates_then_settles_to_static_target() {
        let theme = stock();
        let cap = profile(ColorTier::TrueColor);
        let luts = ColorLuts::build(&theme, &cap);
        let policy = MotionPolicy::new(true, false, false);
        let mut springs = SpringRegistry::new(policy);
        let mut track = tracker(false);
        let budget = FrameBudget::new(false);
        let start = Instant::now();
        track.sync_selection(SurfaceId::Picker, Some(0), &mut springs, start);
        let first = track.snapshot(&theme, &luts, &springs, &budget, false, start);
        let row = first
            .row(SurfaceId::Picker, 0)
            .expect("selected row present");
        assert_eq!(
            row.bg, theme.surface_container_high,
            "fade starts at the base"
        );
        assert!(row.bold);
        let mid = start + Duration::from_millis(80);
        springs.tick(mid);
        let mid_motion = track.snapshot(&theme, &luts, &springs, &budget, false, mid);
        let mid_row = mid_motion.row(SurfaceId::Picker, 0).expect("row");
        assert_ne!(mid_row.bg, theme.surface_container_high);
        assert_ne!(mid_row.bg, theme.secondary_container);
        let late = start + Duration::from_secs(2);
        springs.tick(late);
        let settled = track.snapshot(&theme, &luts, &springs, &budget, false, late);
        let settled_row = settled.row(SurfaceId::Picker, 0).expect("row");
        assert_eq!(settled_row.bg, theme.secondary_container);
        assert_eq!(settled_row.fg, Some(theme.on_secondary_container));
        assert!(settled_row.bold);
    }

    /// Moving the selection carries the old row's blend into a fade-out:
    /// both rows are present mid-flight, and the old row settles back to no
    /// override (the static base paint).
    #[test]
    fn selection_move_fades_out_the_old_row() {
        let theme = stock();
        let luts = ColorLuts::build(&theme, &profile(ColorTier::TrueColor));
        let mut springs = SpringRegistry::new(MotionPolicy::new(true, false, false));
        let mut track = tracker(false);
        let budget = FrameBudget::new(false);
        let start = Instant::now();
        track.sync_selection(SurfaceId::Palette, Some(1), &mut springs, start);
        let mid = start + Duration::from_millis(100);
        springs.tick(mid);
        track.sync_selection(SurfaceId::Palette, Some(2), &mut springs, mid);
        let motion = track.snapshot(&theme, &luts, &springs, &budget, false, mid);
        assert!(
            motion.row(SurfaceId::Palette, 1).is_some(),
            "old row fading out"
        );
        assert!(
            motion.row(SurfaceId::Palette, 2).is_some(),
            "new row fading in"
        );
        let late = mid + Duration::from_secs(2);
        springs.tick(late);
        let settled = track.snapshot(&theme, &luts, &springs, &budget, false, late);
        assert!(
            settled.row(SurfaceId::Palette, 1).is_none(),
            "old row settled to base"
        );
        assert_eq!(
            settled.row(SurfaceId::Palette, 2).expect("new row").bg,
            theme.secondary_container
        );
    }

    /// Deterministic policy snaps EVERY blend: the snapshot equals the exact
    /// static targets with no intermediate frames (PTY byte-determinism).
    #[test]
    fn deterministic_policy_snaps_crossfades_to_static_targets() {
        let theme = stock();
        let luts = ColorLuts::build(&theme, &profile(ColorTier::TrueColor));
        let mut springs = SpringRegistry::new(MotionPolicy::new(true, false, true));
        let mut track = tracker(true);
        let budget = FrameBudget::new(false);
        let now = Instant::now();
        track.sync_selection(SurfaceId::Switcher, Some(3), &mut springs, now);
        track.sync_hover(Some((SurfaceId::Switcher, 5)), &mut springs, now);
        track.sync_press(Some((SurfaceId::Switcher, 6)), &mut springs, now);
        track.sync_drag(true, &mut springs, now);
        let motion = track.snapshot(&theme, &luts, &springs, &budget, false, now);
        let selected = motion.row(SurfaceId::Switcher, 3).expect("selected");
        assert_eq!(selected.bg, theme.secondary_container);
        assert_eq!(selected.fg, Some(theme.on_secondary_container));
        let hovered = motion.row(SurfaceId::Switcher, 5).expect("hovered");
        assert_eq!(
            hovered.bg,
            state_layer(
                theme.surface_container_highest,
                theme.on_surface,
                StateLayer::Hover
            ),
            "hover snaps to the exact +1-rung 8% wash"
        );
        assert_eq!(hovered.fg, None);
        let pressed = motion.row(SurfaceId::Switcher, 6).expect("pressed");
        assert_eq!(
            pressed.bg,
            state_layer(
                theme.surface_container_highest,
                theme.on_surface,
                StateLayer::Press
            )
        );
        assert_eq!(motion.scrollbar_drag, 1.0);
        assert!(!springs.tick(now), "no spring may be in flight");
        // The next frame is identical (no time dependence when snapped).
        let later = now + Duration::from_millis(16);
        let again = track.snapshot(&theme, &luts, &springs, &budget, false, later);
        assert_eq!(again.row(SurfaceId::Switcher, 3), Some(selected));
    }

    /// Hover is CAPABILITY-GATED: with any-motion unsupported, hover inputs
    /// are ignored — but selection crossfades still work (focus/selection
    /// never depend on the pointer).
    #[test]
    fn hover_is_capability_gated_but_selection_always_works() {
        let theme = stock();
        let luts = ColorLuts::build(&theme, &profile(ColorTier::TrueColor));
        let mut springs = SpringRegistry::new(MotionPolicy::new(true, false, true));
        let mut gated = tracker(false);
        let budget = FrameBudget::new(false);
        let now = Instant::now();
        gated.sync_hover(Some((SurfaceId::Picker, 2)), &mut springs, now);
        gated.sync_selection(SurfaceId::Picker, Some(1), &mut springs, now);
        let motion = gated.snapshot(&theme, &luts, &springs, &budget, false, now);
        assert!(
            motion.row(SurfaceId::Picker, 2).is_none(),
            "hover must be gated off"
        );
        assert!(
            motion.row(SurfaceId::Picker, 1).is_some(),
            "selection must still work"
        );
        // With capability, the same hover input lands.
        let mut open = tracker(true);
        open.sync_hover(Some((SurfaceId::Picker, 2)), &mut springs, now);
        let motion = open.snapshot(&theme, &luts, &springs, &budget, false, now);
        assert!(motion.row(SurfaceId::Picker, 2).is_some());
    }

    // ---- w37: hover is a discrete snap ------------------------------------

    /// w37: a hover move paints the settled static wash on the VERY NEXT
    /// frame and leaves NO spring behind. Nothing eases in, so there is no
    /// outgoing fade to finish and no residual spring to keep the frame
    /// clock awake. The wash is time-invariant (already settled).
    #[test]
    fn hover_snaps_immediately_and_leaves_no_residual_springs() {
        let theme = stock();
        let luts = ColorLuts::build(&theme, &profile(ColorTier::TrueColor));
        let mut springs = SpringRegistry::new(MotionPolicy::new(true, false, false));
        let mut track = tracker(true);
        let budget = FrameBudget::new(false);
        let now = Instant::now();
        let wash = state_layer(
            theme.surface_container_highest,
            theme.on_surface,
            StateLayer::Hover,
        );

        assert!(!track.sync_hover(None, &mut springs, now));
        assert!(track.sync_hover(Some((SurfaceId::Picker, 3)), &mut springs, now));
        assert!(!track.sync_hover(Some((SurfaceId::Picker, 3)), &mut springs, now));
        // No hover spring is registered in either direction.
        assert!(springs.value(hover_in_id(SurfaceId::Picker), now).is_none());
        assert!(springs
            .value(hover_out_id(SurfaceId::Picker), now)
            .is_none());
        // And the registry has nothing in flight to schedule a repaint.
        assert!(!springs.tick(now), "a hover snap must not schedule a frame");

        let motion = track.snapshot(&theme, &luts, &springs, &budget, false, now);
        let row = motion.row(SurfaceId::Picker, 3).expect("hovered row");
        assert_eq!(
            row.bg, wash,
            "hover paints the settled 8% wash on frame one"
        );
        assert_eq!(row.fg, None, "hover washes the fill only");
        assert!(!row.bold, "hover never changes weight");

        // Time cannot change a snapped hover: it is already at its endpoint.
        let later = now + Duration::from_secs(5);
        assert!(!springs.tick(later));
        let later_motion = track.snapshot(&theme, &luts, &springs, &budget, false, later);
        assert_eq!(later_motion.row(SurfaceId::Picker, 3), Some(row));

        // Moving the pointer is equally immediate: the old row drops back to
        // the static paint (no fade-out frame) while the new row is already
        // at the wash.
        assert!(track.sync_hover(Some((SurfaceId::Picker, 4)), &mut springs, now));
        let moved = track.snapshot(&theme, &luts, &springs, &budget, false, now);
        assert!(
            moved.row(SurfaceId::Picker, 3).is_none(),
            "the old hover row must not linger as an outgoing fade"
        );
        assert_eq!(
            moved.row(SurfaceId::Picker, 4).expect("new hovered row").bg,
            wash
        );
        assert!(!springs.tick(now));

        // Leaving the surface clears the wash on that same frame.
        assert!(track.sync_hover(None, &mut springs, now));
        assert!(!track.sync_hover(None, &mut springs, now));
        let cleared = track.snapshot(&theme, &luts, &springs, &budget, false, now);
        assert!(cleared.row(SurfaceId::Picker, 4).is_none());
        assert!(cleared.row(SurfaceId::Picker, 3).is_none());
        assert!(!springs.tick(now), "nothing may be left in flight");
    }

    /// w37: over the byte budget the coarsening only touches ACTIVE blends.
    /// A snapped hover has no spring, so its endpoint stays pixel-exact
    /// instead of being quantized to a coarse level on the first frame.
    #[test]
    fn hover_snap_is_never_coarsened_over_budget() {
        let theme = stock();
        let luts = ColorLuts::build(&theme, &profile(ColorTier::TrueColor));
        let mut springs = SpringRegistry::new(MotionPolicy::new(true, false, false));
        let mut track = tracker(true);
        let budget = FrameBudget::new(false);
        let now = Instant::now();
        track.sync_hover(Some((SurfaceId::Switcher, 1)), &mut springs, now);
        let within = track.snapshot(&theme, &luts, &springs, &budget, false, now);
        let over = track.snapshot(&theme, &luts, &springs, &budget, true, now);
        assert_eq!(
            over.row(SurfaceId::Switcher, 1),
            within.row(SurfaceId::Switcher, 1),
            "an over-budget frame must not coarsen a settled hover wash"
        );
        assert_eq!(
            over.row(SurfaceId::Switcher, 1).expect("hovered row").bg,
            state_layer(
                theme.surface_container_highest,
                theme.on_surface,
                StateLayer::Hover
            )
        );
    }

    /// w37: the hover snap is scoped to the hover concern. An in-flight
    /// selection crossfade and press fade keep their value AND velocity when
    /// the pointer moves — hover never restarts, resets or clears them.
    #[test]
    fn hover_snap_does_not_disturb_selection_or_press() {
        let theme = stock();
        let luts = ColorLuts::build(&theme, &profile(ColorTier::TrueColor));
        let mut springs = SpringRegistry::new(MotionPolicy::new(true, false, false));
        let mut track = tracker(true);
        let budget = FrameBudget::new(false);
        let start = Instant::now();
        track.sync_selection(SurfaceId::Inspector, Some(1), &mut springs, start);
        track.sync_press(Some((SurfaceId::Inspector, 2)), &mut springs, start);
        let mid = start + Duration::from_millis(40);
        springs.tick(mid);
        let selection_before = springs
            .value(sel_in_id(SurfaceId::Inspector), mid)
            .expect("selection spring");
        let press_before = springs
            .value(press_in_id(SurfaceId::Inspector), mid)
            .expect("press spring");
        assert!(selection_before > 0.0 && selection_before < 1.0);
        assert!(press_before > 0.0 && press_before < 1.0);

        track.sync_hover(Some((SurfaceId::Inspector, 3)), &mut springs, mid);
        // The other concerns are untouched, and still easing.
        assert_eq!(
            springs.value(sel_in_id(SurfaceId::Inspector), mid),
            Some(selection_before)
        );
        assert_eq!(
            springs.value(press_in_id(SurfaceId::Inspector), mid),
            Some(press_before)
        );
        assert!(springs.is_active(sel_in_id(SurfaceId::Inspector), mid));
        assert!(springs.is_active(press_in_id(SurfaceId::Inspector), mid));

        let motion = track.snapshot(&theme, &luts, &springs, &budget, false, mid);
        assert_eq!(
            motion.row(SurfaceId::Inspector, 3).expect("hovered").bg,
            state_layer(
                theme.surface_container_highest,
                theme.on_surface,
                StateLayer::Hover
            ),
            "hover is already settled in the same frame"
        );
        let selected = motion.row(SurfaceId::Inspector, 1).expect("selected");
        assert_ne!(
            selected.bg, theme.surface_container_high,
            "selection is still mid-crossfade"
        );
        assert_ne!(selected.bg, theme.secondary_container);
        let pressed = motion.row(SurfaceId::Inspector, 2).expect("pressed");
        assert_ne!(
            pressed.bg,
            state_layer(
                theme.surface_container_highest,
                theme.on_surface,
                StateLayer::Press
            ),
            "press is still mid-fade"
        );
    }

    /// Press outranks hover on the same row; a selected row takes no
    /// pointer layer (one layer at a time).
    #[test]
    fn press_outranks_hover_and_selection_outranks_both() {
        let theme = stock();
        let luts = ColorLuts::build(&theme, &profile(ColorTier::TrueColor));
        let mut springs = SpringRegistry::new(MotionPolicy::new(true, false, true));
        let mut track = tracker(true);
        let budget = FrameBudget::new(false);
        let now = Instant::now();
        track.sync_hover(Some((SurfaceId::Inspector, 4)), &mut springs, now);
        track.sync_press(Some((SurfaceId::Inspector, 4)), &mut springs, now);
        track.sync_selection(SurfaceId::Inspector, Some(7), &mut springs, now);
        track.sync_hover(Some((SurfaceId::Inspector, 7)), &mut springs, now);
        let motion = track.snapshot(&theme, &luts, &springs, &budget, false, now);
        let row4 = motion.row(SurfaceId::Inspector, 4).expect("row 4");
        assert_eq!(
            row4.bg,
            // The press wash rides ONE RUNG UP (panel -> highest) with the
            // 10% ink wash, per the blueprint's tonal elevation.
            state_layer(
                theme.surface_container_highest,
                theme.on_surface,
                StateLayer::Press
            )
        );
        let row7 = motion.row(SurfaceId::Inspector, 7).expect("row 7");
        assert_eq!(
            row7.bg, theme.secondary_container,
            "selection wins over hover"
        );
        assert_eq!(row7.fg, Some(theme.on_secondary_container));
    }

    /// Reduced motion keeps the crossfade on the identical critically damped
    /// effects spring (no overshoot, monotonic — never a flash).
    #[test]
    fn reduced_motion_crossfade_stays_on_effects_springs() {
        let theme = stock();
        let luts = ColorLuts::build(&theme, &profile(ColorTier::TrueColor));
        let policy = MotionPolicy::new(true, true, false);
        assert_eq!(policy.scheme(), MotionScheme::Standard);
        let spring = policy.scheme().effects_default();
        assert_eq!(spring, MotionScheme::Expressive.effects_default());
        assert_eq!(spring.damping, 1.0);
        let mut springs = SpringRegistry::new(policy);
        let mut track = RowMotionTracker::new(false, spring);
        let budget = FrameBudget::new(false);
        let start = Instant::now();
        track.sync_selection(SurfaceId::Picker, Some(0), &mut springs, start);
        let mut previous = 0.0;
        for step in 0..=40 {
            let now = start + Duration::from_millis(step * 16);
            springs.tick(now);
            let motion = track.snapshot(&theme, &luts, &springs, &budget, false, now);
            let row = motion.row(SurfaceId::Picker, 0).expect("row");
            let l = rgb_to_oklab(row.bg).expect("rgb").l;
            let target_l = rgb_to_oklab(theme.secondary_container).expect("rgb").l;
            let base_l = rgb_to_oklab(theme.surface_container_high).expect("rgb").l;
            let t = (l - base_l) / (target_l - base_l);
            assert!(t >= previous - 1e-6, "non-monotonic crossfade at {step}");
            assert!(t <= 1.0 + 1e-6, "overshoot at {step}");
            previous = t;
        }
    }

    /// Interrupting a crossfade carries value + velocity: the blend is
    /// continuous at the interruption instant (no jump).
    #[test]
    fn interrupted_crossfade_is_continuous() {
        let theme = stock();
        let luts = ColorLuts::build(&theme, &profile(ColorTier::TrueColor));
        let mut springs = SpringRegistry::new(MotionPolicy::new(true, false, false));
        let mut track = tracker(false);
        let budget = FrameBudget::new(false);
        let start = Instant::now();
        track.sync_selection(SurfaceId::Picker, Some(0), &mut springs, start);
        let interrupt = start + Duration::from_millis(60);
        let before = track
            .snapshot(&theme, &luts, &springs, &budget, false, interrupt)
            .row(SurfaceId::Picker, 0)
            .expect("row");
        track.sync_selection(SurfaceId::Picker, Some(1), &mut springs, interrupt);
        let after = track
            .snapshot(&theme, &luts, &springs, &budget, false, interrupt)
            .row(SurfaceId::Picker, 0)
            .expect("old row still present at the interruption");
        assert_eq!(before.bg, after.bg, "the outgoing blend jumped");
    }
}
