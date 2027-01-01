//! Pure context-size and derived-budget contracts. All calibration and clock
//! inputs are explicit; this module reads no environment, health file, journal,
//! or daemon state.
use crate::provider::MediaKind;
use serde_json::Value;

#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct ContextEstimate {
    pub bytes: u64,
    pub images: u64,
    pub tokens: u64,
}

/// Planning allowance for one attachment of each kind, not measured usage:
/// the journal has no duration or page count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaTokens([u64; 4]);

impl Default for MediaTokens {
    fn default() -> Self {
        Self::from(8_192)
    }
}

/// Choose the image cost, with the usual allowance for the other kinds.
impl From<u64> for MediaTokens {
    fn from(image: u64) -> Self {
        let mut costs = [0; 4];
        costs[MediaKind::Image as usize] = image;
        costs[MediaKind::Audio as usize] = 4_096;
        costs[MediaKind::Video as usize] = 16_384;
        costs[MediaKind::File as usize] = 8_192;
        Self(costs)
    }
}

impl MediaTokens {
    /// A kind replaced by a short text marker before sending costs nothing more.
    pub(crate) fn only(mut self, sent: impl Fn(MediaKind) -> bool) -> Self {
        for kind in MediaKind::ALL {
            if !sent(kind) {
                self.0[kind as usize] = 0;
            }
        }
        self
    }
}

pub fn estimate_context(
    messages: &Value,
    system: &str,
    tools: &Value,
    media: impl Into<MediaTokens>,
    bytes_per_token: Option<f64>,
) -> std::io::Result<ContextEstimate> {
    let message_values = messages.as_array().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "messages must be an array",
        )
    })?;
    let mut volume = ContextVolume::new(system, tools)?;
    for message in message_values {
        volume.add_message(message)?;
    }
    volume.estimate(media, bytes_per_token)
}

/// This label travels with the resized message, never with the original journal row.
pub(crate) fn omission_note(omitted: usize, total: usize, images_only: bool) -> String {
    let noun = if images_only { "images" } else { "attachments" };
    format!("\n[Kepik: the first {omitted} of {total} {noun} were omitted to fit the input allowance. Do not infer their contents.]")
}

/// Give positions only when the submitted images and the exact retained
/// suffix are known. Compare in place to avoid copying large image bodies.
pub(crate) fn input_image_omission<T>(
    media: Option<&Value>,
    attachments: Option<&Value>,
    retained: &[T],
    same: impl Fn(&Value, &T) -> bool,
) -> Option<kepik_types::InputImageOmission> {
    let images = media?.as_array()?;
    let omitted = images.len().checked_sub(retained.len())?;
    let counts = kepik_types::InputImageOmission::new(omitted as u64, images.len() as u64)?;
    if !images.iter().all(|image| {
        matches!(
            image["media_type"].as_str(),
            Some("image/png" | "image/jpeg" | "image/webp" | "image/gif")
        ) && image["data"].as_str().is_some_and(|s| !s.is_empty())
    }) {
        return None;
    }
    if let Some(items) = attachments {
        let items = items.as_array()?;
        if items.len() != images.len()
            || !items.iter().zip(images).all(|(item, image)| {
                item["is_image"] == true && item["media_type"] == image["media_type"]
            })
        {
            return None;
        }
    }
    images[omitted..]
        .iter()
        .zip(retained)
        .all(|(original, sent)| same(original, sent))
        .then_some(counts)
}

/// Unrounded estimator inputs. Assemble whole candidate histories by
/// extending a suffix instead of serializing the same large messages for
/// every possible cut. Round only once, on exactly the messages sent.
#[derive(Clone, Copy)]
pub(crate) struct ContextVolume {
    bytes: u64,
    media: [u64; 4],
}

impl ContextVolume {
    pub(crate) fn new(system: &str, tools: &Value) -> std::io::Result<Self> {
        // Tools are serialized once with spaces after commas and colons.
        Ok(Self {
            bytes: (system.len() as u64).saturating_add(python_json_len(tools)?),
            media: [0; 4],
        })
    }

    pub(crate) fn add_message(&mut self, message: &Value) -> std::io::Result<()> {
        let bytes = count_value(message, self, Field::Message)?;
        self.bytes = self.bytes.saturating_add(8).saturating_add(bytes);
        Ok(())
    }

    pub(crate) fn estimate(
        self,
        media: impl Into<MediaTokens>,
        bytes_per_token: Option<f64>,
    ) -> std::io::Result<ContextEstimate> {
        let base = estimate_tokens(self.bytes, bytes_per_token)?;
        let MediaTokens(costs) = media.into();
        Ok(ContextEstimate {
            bytes: self.bytes,
            images: self.media[MediaKind::Image as usize],
            tokens: self.media.iter().zip(costs).fold(base, |sum, (n, cost)| {
                sum.saturating_add(n.saturating_mul(cost))
            }),
        })
    }
}

fn python_json_len(value: &Value) -> std::io::Result<u64> {
    Ok(match value {
        Value::Array(values) => {
            2 + values
                .iter()
                .enumerate()
                .try_fold(0_u64, |sum, (index, value)| {
                    Ok::<_, std::io::Error>(
                        sum.saturating_add(u64::from(index > 0) * 2)
                            .saturating_add(python_json_len(value)?),
                    )
                })?
        }
        Value::Object(map) => {
            2 + map
                .iter()
                .enumerate()
                .try_fold(0_u64, |sum, (index, (key, value))| {
                    let key_len = serde_json::to_string(key)
                        .map_err(std::io::Error::other)?
                        .len() as u64;
                    Ok::<_, std::io::Error>(
                        sum.saturating_add(u64::from(index > 0) * 2)
                            .saturating_add(key_len)
                            .saturating_add(2)
                            .saturating_add(python_json_len(value)?),
                    )
                })?
        }
        Value::String(text) => serde_json::to_string(text)
            .map_err(std::io::Error::other)?
            .len() as u64,
        Value::Null => 4,
        Value::Bool(true) => 4,
        Value::Bool(false) => 5,
        Value::Number(number) => number.to_string().len() as u64,
    })
}

// Native attachments carry MIME + data, without the legacy type tag.
// Restrict that interpretation to a user message's media field. An ordinary
// tool argument or result containing the same keys still costs text bytes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Message,
    UserMedia,
    Other,
}

fn count_value(value: &Value, volume: &mut ContextVolume, field: Field) -> std::io::Result<u64> {
    Ok(match value {
        Value::String(text) => text.len() as u64,
        Value::Object(map) => {
            let kind = if matches!(value["type"].as_str(), Some("image" | "image_url")) {
                Some(MediaKind::Image)
            } else if field == Field::UserMedia && value["data"].is_string() {
                map.get("media_type")
                    .or_else(|| map.get("mime"))
                    .and_then(Value::as_str)
                    .and_then(MediaKind::of)
            } else {
                None
            };
            if let Some(kind) = kind {
                // Charge 40 bytes of framing plus the allowance of its kind,
                // independent of base64 and compression.
                volume.media[kind as usize] = volume.media[kind as usize].saturating_add(1);
                return Ok(40);
            }
            let user = field == Field::Message && value["role"] == "user";
            map.iter().try_fold(8_u64, |sum, (key, value)| {
                let child = if user && key == "media" {
                    Field::UserMedia
                } else {
                    Field::Other
                };
                Ok::<_, std::io::Error>(sum.saturating_add(count_value(value, volume, child)?))
            })?
        }
        Value::Array(values) => values.iter().try_fold(2_u64, |sum, value| {
            Ok::<_, std::io::Error>(sum.saturating_add(count_value(value, volume, field)?))
        })?,
        Value::Null => 4,
        Value::Bool(_) => 5,
        Value::Number(_) => 8,
    })
}

pub fn estimate_tokens(raw_bytes: u64, bytes_per_token: Option<f64>) -> std::io::Result<u64> {
    if let Some(ratio) = bytes_per_token {
        if !ratio.is_finite() || ratio <= 0.0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "bytes-per-token ratio must be finite and positive",
            ));
        }
        return Ok(round_half_even(raw_bytes as f64 / ratio).max(0.0) as u64);
    }
    Ok(raw_bytes.saturating_add(2) / 3)
}

// Python round() uses bankers rounding; Rust f64::round uses ties away from 0.
fn round_half_even(value: f64) -> f64 {
    let floor = value.floor();
    let fraction = value - floor;
    if (fraction - 0.5).abs() < f64::EPSILON {
        if (floor as i128) & 1 == 0 {
            floor
        } else {
            floor + 1.0
        }
    } else {
        value.round()
    }
}

pub fn input_allowance(window: u64, max_output: u64) -> std::io::Result<(u64, u64)> {
    if window < 2048 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "context window must be at least 2048",
        ));
    }
    let reserve = max_output.min(window / 3).saturating_add(1024);
    Ok((window, window.saturating_sub(reserve).max(1024)))
}
pub fn recall_budget(available: i64) -> u64 {
    (available / 64).clamp(150, 450) as u64
}
pub fn anchor_budget(available: i64, chars_per_token: f64) -> std::io::Result<u64> {
    scaled_budget(available, 24, chars_per_token, 600, 2000)
}
pub fn state_budget(available: i64, chars_per_token: f64) -> std::io::Result<u64> {
    scaled_budget(available, 12, chars_per_token, 1200, 4800)
}

// ---- F3 step 1: the single calculator's calibration + conversion delta ----
// These EXTEND the existing Python-exact formulas above (CAP-12 leaves
// `scaled_budget`/`anchor_budget`/`state_budget`/`recall_budget` untouched); they
// do not copy them. One budget calculator, no separate byte/token guesses (C9).

/// Pin seating/block defaults (oracle `memory.py:702`, `context.py:1417`;
/// constraint-guard C11/G4). Wiring passes these to `set_pinned` /
/// `project_pinned_facts`; the seating/protection behavior itself is F4.
pub const PIN_CAP_SEATS: usize = 8;
pub const PIN_BLOCK_CHARS: usize = 2000;
pub const PIN_LINE_CHARS: usize = 240;
pub const PIN_DEDUP_PREFIX_CHARS: usize = 160;

/// Volatile-tail slot caps (chars), owned here so the calculator is the single
/// source. `context_engine` aliases these. The Recall slot's LIVE cap is derived
/// by `recall_slot_chars` from calibrated C (C10/G1), not a hardcoded guess.
pub const KNOWN_SLOT_CHARS: usize = 400;
pub const KEYSTONE_SLOT_CHARS: usize = 1200;
pub const TAIL_TOTAL_CHARS: usize = 4800;

/// S2/X6: render bound (CHARACTERS) for the legacy `_slate_plan` todo/notes
/// section inside the keystone. NOT a budget formula (C9): the H3b body budget
/// is derived separately; this const only caps how many whole plan/notes lines
/// may survive when they would otherwise push the block past
/// `TAIL_TOTAL_CHARS` and let `enforce_total_cap` cut the closing tag. Python
/// `_slate` is uncapped — this bound is an intentional Rust difference,
/// announced with a census line and a gap, never silent.
pub const SLATE_PLAN_SECTION_CHARS: usize = 1200;

/// S4: `_slate_subagents` caps (oracle `pager.py:855`, `:865`, `:874`).
/// `SUBAGENTS_MAX_ENDED` is the ORACLE value (the most recent ended children
/// that stay visible; everything older collapses into one counter line).
/// `SUBAGENT_TASK_CHARS` is the ORACLE per-entry task truncation, in
/// CHARACTERS (code points), not bytes. `SUBAGENT_SECTION_CHARS` is the Rust
/// bound (X6(b)) on the WHOLE subagent section: whole lines are dropped from
/// the END with a census line, never characters, so the closing
/// `</work-state>` tag can never be cut. Python `_slate` is uncapped — the
/// section bound is an intentional Rust difference, announced with a census
/// line and a gap, never silent.
pub const SUBAGENTS_MAX_ENDED: usize = 6;
pub const SUBAGENT_TASK_CHARS: usize = 70;
pub const SUBAGENT_SECTION_CHARS: usize = 1200;

/// Resolve the calibrated chars-per-token ratio C (oracle `_chars_per_token`,
/// workstate.py:3370-3379): accept a finite `0.5 <= r <= 16.0`, else fall back to
/// 3.0. Pure — the caller reads calibration (health) at the boundary and passes
/// it in; this module reads no environment or health file.
pub fn resolve_chars_per_token(calibrated: Option<f64>) -> f64 {
    match calibrated {
        Some(ratio) if ratio.is_finite() && (0.5..=16.0).contains(&ratio) => ratio,
        _ => 3.0,
    }
}

/// Reverse conversion: tokens -> chars, truncated (the forward direction is
/// `estimate_tokens`). The float cast saturates (NaN/negative -> 0), so callers
/// resolve C via `resolve_chars_per_token` first. One conversion owner (C10).
pub fn chars_for_tokens(tokens: u64, chars_per_token: f64) -> u64 {
    (tokens as f64 * chars_per_token) as u64
}

/// The C10/G1 fix: derive the VolatileTail Recall slot char cap from the
/// window-scaled injection budget (`recall_budget(A)` TOKENS, clamp(150,A//64,450))
/// and the active calibrated C — never the hardcoded ~4 chars/token (3200).
/// `VolatileTail::with_budgets` already accepts a caller recall cap; the assembly
/// wiring default is F4. Step 1 pins the calculator + composability.
pub fn recall_slot_chars(available: i64, chars_per_token: f64) -> u64 {
    chars_for_tokens(recall_budget(available), chars_per_token)
}

/// S10: the mission-packet inner-block render cap ceiling (Python
/// `context.py:1703`). The LIVE cap is `mission_packet_cap` — a render cap,
/// NOT a token budget: do not derive it from `chars_per_token` or call
/// `estimate_tokens` (Python's cap is window-scaled but not C-scaled, C9).
pub const MISSION_PACKET_MAX_CHARS: usize = 6000;

/// S10: Python `context.py:1703` exactly: `min(6000, (max(1024, A) // 20) * 4)`
/// in CODE POINTS. Python `int(available)` truncates non-integer floats; the
/// Rust seam accepts `u64` (the caller owns the int() coercion, like every
/// other budget input).
pub fn mission_packet_cap(available: u64) -> usize {
    let floor = available.max(1024);
    ((floor / 20) * 4).min(MISSION_PACKET_MAX_CHARS as u64) as usize
}

/// Pure output clamp (oracle `client.py:323-338`): `max(256, override |
/// provider_limit)`. Env/settings resolution stays at the caller (module
/// contract); `input_allowance` already owns the reserve.
pub fn default_max_output(provider_limit: u64, override_tokens: Option<u64>) -> u64 {
    override_tokens.unwrap_or(provider_limit).max(256)
}
pub fn effective_context_factor(model: &str, override_factor: Option<f64>) -> f64 {
    if let Some(value) = override_factor.filter(|value| value.is_finite()) {
        return value.clamp(0.30, 1.0);
    }
    let name = model.to_lowercase();
    for (family, factor) in [
        ("claude", 0.65),
        ("gpt", 0.65),
        ("o3", 0.65),
        ("o4", 0.65),
        ("gemini", 0.60),
        ("kimi", 0.60),
        ("glm", 0.60),
        ("qwen", 0.55),
        ("llama", 0.55),
        ("mistral", 0.55),
        ("deepseek", 0.55),
        ("gemma", 0.50),
        ("phi", 0.50),
        ("nvidia", 0.50),
    ] {
        if name.contains(family) {
            return factor;
        }
    }
    0.65
}
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct FoldThresholds {
    pub effective_available: u64,
    pub micro_compact: u64,
    pub fold: u64,
}
pub fn fold_thresholds(
    available: u64,
    factor: f64,
    micro_fraction: f64,
) -> std::io::Result<FoldThresholds> {
    if !factor.is_finite() || !micro_fraction.is_finite() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "context factors must be finite",
        ));
    }
    // Preserve the existing 1024-token floor without letting it exceed a
    // smaller allowance. Direct factors above 1 also cannot manufacture input
    // capacity; production callers resolve the factor at the boundary.
    let effective_available = ((available as f64 * factor) as u64)
        .max(1024)
        .min(available);
    // Python uses arbitrary-precision ints for `eff * 85 // 100`; widening
    // keeps that exact result for every u64 allowance instead of overflowing
    // the product once the effective allowance passes u64::MAX / 85.
    let effective_eighty_five = ((u128::from(effective_available) * 85) / 100) as u64;
    let fold_floor = available.saturating_sub(2048).max(1024).min(available);
    let fold = fold_floor.min(effective_eighty_five.max(16000).min(available));
    let micro_compact = if micro_fraction <= 0.0 {
        0
    } else {
        ((effective_available as f64 * micro_fraction) as u64).min(available)
    };
    Ok(FoldThresholds {
        effective_available,
        micro_compact,
        fold,
    })
}
fn scaled_budget(
    available: i64,
    divisor: i64,
    ratio: f64,
    low: u64,
    high: u64,
) -> std::io::Result<u64> {
    if !ratio.is_finite() || ratio < 0.0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "chars-per-token ratio must be finite and nonnegative",
        ));
    }
    Ok((((available / divisor).max(0) as f64 * ratio) as u64).clamp(low, high))
}

// ---- F4a: CAP-12 Phase A window-scaled tool-retention governor (D4) ----
// EXTENDS the single calculator (C9): the `scaled_budget`/`anchor_budget`/
// `state_budget`/`recall_budget` formulas above are UNTOUCHED. The governor
// scales ONLY inline tool retention; anchor/state/recall/known/pin budgets are
// NOT its outputs. Pure (module contract): no env/health/journal/clock — callers
// resolve KEPIK_RECENT_TOOL_BUDGET / KEPIK_CONTEXT_WINDOW / KEPIK_EFF_CTX at the
// boundary and pass them in. The retention WALK that consumes this budget is the
// parity floor in `memory/tool_retention.rs`; the derivation here is the
// documented intentional difference D4 (Python never auto-scales its 32000).

/// Conservative default window when no verified/catalog window is known
/// (never a model-claimed size). Matches the Python `context_length` fallback.
pub const DEFAULT_CONTEXT_WINDOW: u64 = 32768;
/// Minimum inline tool-retention allowance in tokens (the clamp floor). Also the
/// newest-guard minimum the degradation ladder never shrinks below while the
/// effective budget is at least that floor; a degenerate explicit override below
/// it keeps a flat ladder at the override (the walk still keeps the newest).
pub const TOOL_RETENTION_TOKEN_FLOOR: u64 = 1024;
/// Minimum dialogue/summary growth headroom in tokens (`max(2048, eff/8)`).
pub const TOOL_RETENTION_HEADROOM_MIN: u64 = 2048;
/// Strictly-reducing re-materialization ladder fractions (rung 0 .. rung 3): the
/// missing P0-3 rung 0 — re-materialize with a smaller tool budget BEFORE body
/// truncation (the parameter Python left dead in the live path).
pub const TOOL_RETENTION_LADDER: [f64; 4] = [1.0, 0.5, 0.25, 0.125];

/// The window-scaled inline tool-retention budget (CAP-12 Phase A).
///
/// Every input is session-stable (window, max_output, model, ratio, static floor
/// of the FROZEN prefix), so the budget is constant per session and does NOT
/// depend on the current view size — per-turn jitter would reshuffle the inline
/// set and destroy the h130 prefix cache. Derivation:
/// `available = input_allowance(window, max_output)`;
/// `eff = available * effective_context_factor(model, None)`;
/// `headroom = max(2048, eff/8)`;
/// `tool_tokens = clamp(eff - static_floor - headroom, 1024, 3*eff/4)`;
/// `tool_chars = chars_for_tokens(tool_tokens, C)`. An explicit override
/// (caller-resolved `KEPIK_RECENT_TOOL_BUDGET`) wins VERBATIM (exact Python parity).
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ToolRetentionBudget {
    pub window: u64,
    pub available: u64,
    pub effective_available: u64,
    pub headroom_tokens: u64,
    pub static_floor_tokens: u64,
    pub tool_tokens: u64,
    pub chars_per_token: f64,
    pub tool_chars: u64,
    pub explicit_override: bool,
    pub ladder: [u64; 4],
    pub newest_guard_floor_chars: u64,
}

impl ToolRetentionBudget {
    /// Derive the session-stable inline tool-retention budget. Refuses a window
    /// below the allowance floor exactly like [`input_allowance`]. Delegates all
    /// arithmetic to the shared calculator (C9 — no second formula).
    pub fn derive(
        window: u64,
        max_output: u64,
        model: &str,
        chars_per_token: Option<f64>,
        static_floor_tokens: u64,
        explicit_override_chars: Option<u64>,
    ) -> std::io::Result<Self> {
        let (window, available) = input_allowance(window, max_output)?;
        let factor = effective_context_factor(model, None);
        let effective_available = (available as f64 * factor) as u64;
        let headroom_tokens = (effective_available / 8).max(TOOL_RETENTION_HEADROOM_MIN);
        // The 3/4 share cap guarantees dialogue keeps >= 25% of the effective
        // allowance. The multiply happens in u128 so the cap stays EXACT over
        // u64 inputs: a saturating u64 multiply would clamp `effective * 3`
        // to u64::MAX and then divide, silently shrinking the cap by a third
        // for a synthetic u64::MAX window. When eff is tiny the cap could fall
        // below the token floor; raise it to the floor so the clamp stays
        // well-defined (floor wins).
        let share_cap =
            ((u128::from(effective_available) * 3 / 4) as u64).max(TOOL_RETENTION_TOKEN_FLOOR);
        let tool_tokens = effective_available
            .saturating_sub(static_floor_tokens)
            .saturating_sub(headroom_tokens)
            .clamp(TOOL_RETENTION_TOKEN_FLOOR, share_cap);
        let chars_per_token = resolve_chars_per_token(chars_per_token);
        let derived_chars = chars_for_tokens(tool_tokens, chars_per_token);
        let (tool_chars, explicit_override) = match explicit_override_chars {
            Some(value) => (value, true),
            None => (derived_chars, false),
        };
        // Ladder floor = newest-guard minimum: the smallest budget the governor
        // itself would emit (1024 tokens at the active C). Rungs never raise
        // above `tool_chars`, and never drop below the floor WHILE the effective
        // budget is at least the floor. A degenerate explicit override below the
        // floor (e.g. KEPIK_RECENT_TOOL_BUDGET=0) keeps a flat ladder AT the
        // override: raising a rung above the effective budget would violate
        // "rungs never raise" (DESIGNS.md). The newest-always-kept guarantee
        // lives in the WALK (select_inline_tool_results), independent of the
        // ladder budget, so an override of 0 still keeps the newest at selection.
        let newest_guard_floor_chars =
            chars_for_tokens(TOOL_RETENTION_TOKEN_FLOOR, chars_per_token);
        // F4b integer-rung fix (F4a residual): the ladder fractions
        // [1.0, 0.5, 0.25, 0.125] are exactly [1/1, 1/2, 1/4, 1/8], so
        // rung_i = tool_chars >> i. The right-shift FLOORS, guaranteeing
        // rung <= tool_chars UNIVERSALLY (any u64). The former
        // `(tool_chars as f64 * fraction) as u64` cast rounded UP for
        // tool_chars > 2^53 — e.g. an explicit override 9007199254740995
        // produced rung0 9007199254740996 — violating "rungs never raise".
        // Normal-domain ladders (tool_chars < 2^53) stay BIT-IDENTICAL: the
        // f64 multiply by a power of two is exact there and truncation equals
        // floor division (pinned by the regression test below).
        let ladder = if tool_chars >= newest_guard_floor_chars {
            let mut rungs = [0_u64; 4];
            for (i, rung) in rungs.iter_mut().enumerate() {
                *rung = (tool_chars >> i).max(newest_guard_floor_chars);
            }
            rungs
        } else {
            [tool_chars; 4]
        };
        Ok(Self {
            window,
            available,
            effective_available,
            headroom_tokens,
            static_floor_tokens,
            tool_tokens,
            chars_per_token,
            tool_chars,
            explicit_override,
            ladder,
            newest_guard_floor_chars,
        })
    }
}

/// Conservative fallback context window for well-known production models when
/// the provider's `/v1/models` catalog does not report a limit.
///
/// Catalog metadata from `/v1/models` is always preferred over this table.
/// Unknown or synthetic model IDs (e.g. `"test-model"`, `"fake-model"`) return
/// `None` so callers never invent a denominator.
pub fn known_model_context_window(model: &str) -> Option<u64> {
    let trimmed = model.trim();
    if trimmed.is_empty() {
        return None;
    }
    let bare = trimmed
        .rsplit_once('/')
        .map(|(_, tail)| tail)
        .unwrap_or(trimmed);
    let lower = bare.to_ascii_lowercase();
    if lower == "gpt-6.3-astra"
        || lower.starts_with("gpt-6.3-astra-")
        || lower == "minimax-m4"
        || lower.starts_with("minimax-m4-")
        || lower == "deepseek-v4.1-flash"
        || lower.starts_with("deepseek-v4.1-flash-")
        || lower == "gemini-4-neon"
        || lower.starts_with("gemini-4-neon-")
        || lower.starts_with("gemini-3")
        || lower.starts_with("gemini-2.5")
        || lower.starts_with("gemini-2.0")
        || lower.starts_with("gpt-4.1")
    {
        return Some(1_000_000);
    }
    if lower.starts_with("gpt-5") {
        return Some(400_000);
    }
    if lower.starts_with("gpt-4o") || lower.starts_with("gpt-4-turbo") {
        return Some(128_000);
    }
    if lower.starts_with("claude-opus-4")
        || lower.starts_with("claude-sonnet-4")
        || lower.starts_with("claude-haiku-4")
        || lower.starts_with("claude-3-7")
        || lower.starts_with("claude-3-5")
        || lower.starts_with("claude-3-")
        || lower.starts_with("claude-4-")
    {
        return Some(200_000);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn image_positions_require_an_exact_suffix_of_an_image_only_submission() {
        use kepik_types::InputImageOmission;
        let batch = ["AQID", "QkJC", "QUJD", "QUFB"]
            .map(|data| json!({"media_type":"image/png","data":data}));
        let images = json!(batch);
        let sent = images.as_array().unwrap();
        let attachments = json!(vec![json!({"is_image":true,"media_type":"image/png"}); 4]);
        let check = |original: &Value, items: Option<&Value>, retained: &[Value]| {
            input_image_omission(Some(original), items, retained, Value::eq)
        };
        assert_eq!(
            check(&images, Some(&attachments), &sent[2..]),
            InputImageOmission::new(2, 4)
        );
        assert_eq!(check(&images, None, &[]), InputImageOmission::new(4, 4));
        assert_eq!(check(&images, None, sent), None);
        assert_eq!(check(&images, None, &sent[..2]), None);
        assert_eq!(
            check(&images, None, &[sent[3].clone(), sent[2].clone()]),
            None
        );
        let mut mixed = attachments.clone();
        mixed[0] = json!({"is_image":false,"media_type":"text/plain"});
        assert_eq!(check(&images, Some(&mixed), &sent[2..]), None);
        mixed.as_array_mut().unwrap().remove(0);
        assert_eq!(check(&images, Some(&mixed), &sent[2..]), None);
        for unknown in [
            json!({"data":"AQID"}),
            json!({"media_type":"image/png"}),
            json!({"media_type":"text/plain","data":"AQID"}),
        ] {
            let mut original = images.clone();
            original[0] = unknown;
            assert_eq!(check(&original, None, &sent[2..]), None);
        }
    }

    #[test]
    fn media_reserves_are_additive_and_only_apply_to_user_parts() {
        let large = "AQID".repeat(5 * 1024 * 1024 / 4);
        let measure = |role: &str, media: Value| {
            estimate_context(
                &json!([{"role":role,"media":media}]),
                "",
                &json!([]),
                0,
                None,
            )
            .unwrap()
        };
        let mut mixed = Vec::new();
        for (mime, reserve) in [
            ("audio/mpeg", 4096),
            ("video/mp4", 16384),
            ("application/pdf", 8192),
        ] {
            let part = json!({"media_type":mime,"data":large});
            let short = json!({"media_type":mime,"data":"AQID"});
            let cost = measure("user", json!([part]));
            assert_eq!(cost, measure("user", json!([short])));
            assert_eq!(cost.images, 0);
            assert_eq!(cost.tokens, cost.bytes.div_ceil(3) + reserve);
            assert!(measure("tool", json!([part])).bytes >= large.len() as u64);
            mixed.push(short);
        }
        let cost = measure("user", json!(mixed));
        assert_eq!(cost.tokens, cost.bytes.div_ceil(3) + 4096 + 16384 + 8192);
    }

    #[test]
    fn native_user_images_cost_image_tokens_only_in_message_media() {
        let photo = json!({"media_type":"image/png","data":"AAAA".repeat(20_000)});
        let second = json!({"media_type":"image/jpeg","data":"AA=="});
        let estimate = |value| estimate_context(&value, "", &json!([]), 8192, Some(3.0)).unwrap();
        let native = estimate(json!([{"role":"user","text":"Compare.","media":[photo,second]}]));
        let tagged = estimate(json!([{"role":"user","text":"Compare.","media":[
            {"type":"image","data":"raw"},{"type":"image","data":"b"}]}]));
        assert_eq!(native, tagged);
        assert_eq!(native.images, 2);
        let single = estimate(json!([{"role":"user","media":{"mime":"image/png","data":"AAAA"}}]));
        assert_eq!(single.images, 1);
        for payload in [
            json!({"role":"tool","text":"data","media":[photo]}),
            json!({"role":"assistant","tool_calls":[{"arguments":{"media":[photo]}}]}),
            json!({"role":"user","media":[{"media_type":"text/plain","data":"x".repeat(80_000)}]}),
        ] {
            let plain = estimate(json!([payload]));
            assert_eq!(plain.images, 0);
            assert!(plain.bytes >= 80_000);
        }
    }

    #[test]
    fn recursive_estimate_counts_images_unicode_and_python_rounding() {
        let messages = json!([{"role":"user","text":"café","media":{"type":"image","data":"ignored"}},{"role":"tool","text":null,"ok":true,"n":3}]);
        let result =
            estimate_context(&messages, "sys", &json!([{"name":"read"}]), 8192, None).unwrap();
        assert_eq!(result.images, 1);
        assert_eq!(result.tokens, result.bytes.div_ceil(3) + 8192);
        assert_eq!(estimate_tokens(5, Some(2.0)).unwrap(), 2);
        assert_eq!(estimate_tokens(7, Some(2.0)).unwrap(), 4);
    }
    #[test]
    fn allowance_and_derived_budgets_are_clamped() {
        assert_eq!(input_allowance(32768, 8192).unwrap(), (32768, 23552));
        assert!(input_allowance(2047, 1).is_err());
        assert_eq!(recall_budget(0), 150);
        assert_eq!(recall_budget(12800), 200);
        assert_eq!(recall_budget(100000), 450);
        assert_eq!(anchor_budget(23552, 3.0).unwrap(), 2000);
        assert_eq!(state_budget(1024, 3.0).unwrap(), 1200);
        assert_eq!(effective_context_factor("Qwen3", None), 0.55);
        assert_eq!(effective_context_factor("qwen", Some(9.0)), 1.0);
        assert_eq!(
            fold_thresholds(23552, 0.65, 0.8).unwrap(),
            FoldThresholds {
                effective_available: 15308,
                micro_compact: 12246,
                fold: 16000
            }
        );
    }

    // ---- F3 step 1: R3 one calculator + C10 char/token (golden vs oracle) ----

    fn budget_table() -> Vec<(i64, u64, u64, u64)> {
        // (available, anchor, state, recall) parsed from the oracle golden table.
        let doc: Value = serde_json::from_str(include_str!(
            "../../../fixtures/context-memory/ws_seeded_v2/budgets.txt"
        ))
        .unwrap();
        doc["table"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                (
                    row["available"].as_i64().unwrap(),
                    row["anchor_budget_chars"].as_u64().unwrap(),
                    row["state_budget_chars"].as_u64().unwrap(),
                    row["recall_budget_tokens"].as_u64().unwrap(),
                )
            })
            .collect()
    }

    #[test]
    fn r3_1_budgets_at_a16384_match_oracle_golden() {
        assert_eq!(anchor_budget(16384, 3.0).unwrap(), 2000);
        assert_eq!(state_budget(16384, 3.0).unwrap(), 4095);
        assert_eq!(recall_budget(16384), 256);
        assert_eq!(input_allowance(32768, 8192).unwrap(), (32768, 23552));
        for (a, anchor, state, recall) in budget_table() {
            assert_eq!(anchor_budget(a, 3.0).unwrap(), anchor, "anchor at A={a}");
            assert_eq!(state_budget(a, 3.0).unwrap(), state, "state at A={a}");
            assert_eq!(recall_budget(a), recall, "recall at A={a}");
        }
    }

    #[test]
    fn r3_2_budget_clamps_floors_ceilings_and_monotonicity() {
        let grid = [
            0, 1024, 2048, 4096, 8192, 16384, 23552, 32768, 65536, 131072, 262144, 1048576,
        ];
        let mut prev = (0u64, 0u64, 0u64);
        for a in grid {
            let anchor = anchor_budget(a, 3.0).unwrap();
            let state = state_budget(a, 3.0).unwrap();
            let recall = recall_budget(a);
            assert!(
                (600..=2000).contains(&anchor),
                "anchor floor/ceiling at A={a}"
            );
            assert!(
                (1200..=4800).contains(&state),
                "state floor/ceiling at A={a}"
            );
            assert!(
                (150..=450).contains(&recall),
                "recall floor/ceiling at A={a}"
            );
            assert!(
                anchor >= prev.0 && state >= prev.1 && recall >= prev.2,
                "monotonic at A={a}"
            );
            prev = (anchor, state, recall);
        }
        assert_eq!(anchor_budget(8192, 3.0).unwrap(), 1023);
        assert_eq!(state_budget(8192, 3.0).unwrap(), 2046);
        assert_eq!(recall_budget(8192), 150);
        assert!(input_allowance(2047, 1).is_err());
    }

    #[test]
    fn r3_3_one_calculator_budgets_delegates_to_context_budget_no_second_formula() {
        // The recall slot cap is DERIVED from the single recall_budget formula and
        // the shared char->token conversion — never a second hardcoded guess.
        for a in [0, 1024, 8192, 16384, 32768, 1000000] {
            for c in [0.5, 3.0, 4.0, 16.0] {
                assert_eq!(
                    recall_slot_chars(a, c),
                    chars_for_tokens(recall_budget(a), c),
                    "recall slot must delegate at A={a} C={c}"
                );
            }
        }
        assert_eq!(chars_for_tokens(256, 3.0), 768);
        assert_eq!(recall_slot_chars(16384, 3.0), 768);
        // anchor/state remain the single source (golden table above pins them).
        assert_eq!(anchor_budget(16384, 3.0).unwrap(), 2000);
        assert_eq!(state_budget(16384, 3.0).unwrap(), 4095);
    }

    #[test]
    fn r3_4_calibrated_c_resolution_matches_oracle_acceptance_window() {
        assert_eq!(resolve_chars_per_token(None), 3.0);
        assert_eq!(resolve_chars_per_token(Some(0.1)), 3.0);
        assert_eq!(resolve_chars_per_token(Some(17.0)), 3.0);
        assert_eq!(resolve_chars_per_token(Some(f64::NAN)), 3.0);
        assert_eq!(resolve_chars_per_token(Some(f64::INFINITY)), 3.0);
        assert_eq!(resolve_chars_per_token(Some(-1.0)), 3.0);
        assert_eq!(resolve_chars_per_token(Some(0.5)), 0.5);
        assert_eq!(resolve_chars_per_token(Some(16.0)), 16.0);
        assert_eq!(resolve_chars_per_token(Some(4.0)), 4.0);
        assert_eq!(resolve_chars_per_token(Some(3.0)), 3.0);
    }

    #[test]
    fn r3_5_pin_constants_match_oracle_8_seats_2000_block_240_line_160_dedup() {
        assert_eq!(PIN_CAP_SEATS, 8);
        assert_eq!(PIN_BLOCK_CHARS, 2000);
        assert_eq!(PIN_LINE_CHARS, 240);
        assert_eq!(PIN_DEDUP_PREFIX_CHARS, 160);
        assert_eq!(KNOWN_SLOT_CHARS, 400);
        assert_eq!(KEYSTONE_SLOT_CHARS, 1200);
        assert_eq!(TAIL_TOTAL_CHARS, 4800);
        assert_eq!(default_max_output(8192, None), 8192);
        assert_eq!(default_max_output(100, None), 256);
        assert_eq!(default_max_output(8192, Some(50)), 256);
        assert_eq!(default_max_output(8192, Some(4096)), 4096);
    }

    #[test]
    fn c10_1_recall_slot_char_cap_derived_from_calibrated_c() {
        use crate::memory::context_engine::{TailSlot, VolatileTail};
        // C=3.0, recall_budget(16384)=256 -> slot <= 768 chars (NOT hardcoded 3200).
        assert_eq!(recall_slot_chars(16384, 3.0), 768);
        assert!(
            3200 > recall_slot_chars(16384, 3.0),
            "the G1 defect: 3200 over-admits at C=3.0"
        );
        let mut tail = VolatileTail::with_budgets(400, 768, 1200, 4800);
        tail.set(TailSlot::Recall, &"r".repeat(10_000));
        let rendered: String = tail.render().iter().map(|m| m.text.clone()).collect();
        assert!(rendered.chars().count() <= 768);
        // Against the deprecated default (3200) the same text over-admits.
        let mut default_tail = VolatileTail::default();
        default_tail.set(TailSlot::Recall, &"r".repeat(10_000));
        let default_rendered: String = default_tail
            .render()
            .iter()
            .map(|m| m.text.clone())
            .collect();
        assert!(default_rendered.chars().count() > 768);
    }

    #[test]
    fn c10_2_recall_block_token_accounting_fits_injection_budget() {
        use crate::memory::context_engine::{TailSlot, VolatileTail};
        use crate::memory::recall::{
            recall, render_block, tokenize, RecallDoc, RecallOptions, RecallResult,
            DEFAULT_RECALL_HEADER,
        };
        let atoms: Vec<RecallDoc> = (0..20)
            .map(|i| RecallDoc {
                id: format!("n{i}"),
                text: format!("fact number {i} about the retry budget"),
                tokens: Vec::new(),
                pinned: false,
                ts: 0.0,
                source: "note".into(),
                importance: 1,
                access_count: 0,
                kind: "semantic".into(),
                half_life_s: None,
            })
            .collect();
        let options = RecallOptions {
            now: 0.0,
            ..RecallOptions::default()
        };
        let items = recall("retry budget", &atoms, &[], "", 6, 256, options);
        let cost: usize = items
            .iter()
            .map(|item| tokenize(&item.text).len() + 8)
            .sum();
        assert!(
            cost <= 256,
            "item cost sum {cost} exceeds injection budget 256"
        );
        let results: Vec<RecallResult> = items.into_iter().map(RecallResult::Direct).collect();
        let block = render_block(&results, DEFAULT_RECALL_HEADER, 0.0).unwrap();
        // The derived slot cap bounds the rendered recall slot (one conversion owner).
        let mut tail = VolatileTail::with_budgets(
            KNOWN_SLOT_CHARS,
            recall_slot_chars(16384, 3.0) as usize,
            KEYSTONE_SLOT_CHARS,
            TAIL_TOTAL_CHARS,
        );
        tail.set(TailSlot::Recall, &block);
        let rendered: String = tail.render().iter().map(|m| m.text.clone()).collect();
        assert!(rendered.chars().count() <= 768);
    }

    // ---- F4a: CAP-12 window-scaled tool-retention governor (D4) ----
    // The budget DERIVATION is the intentional difference (Python never scales
    // its fixed 32000-char inline budget). The retention WALK parity floor lives
    // in memory/tool_retention.rs. These pins assert the governor scales with the
    // verified window, stays session-stable, and leaves every other budget alone.

    const FLOOR_TOKENS: u64 = 2593; // caller-measured static floor (probe ~2593 tok)

    fn governor(window: u64) -> ToolRetentionBudget {
        ToolRetentionBudget::derive(window, 8192, "claude-sonnet", Some(3.0), FLOOR_TOKENS, None)
            .unwrap()
    }

    #[test]
    fn tool_retention_scales_with_window() {
        // Small window: budget collapses far below the fixed 32000 AND the
        // inline budget + static floor fit the verified allowance (kills the
        // measured 2.403x overflow at window 8192).
        let small = governor(8192);
        assert!(
            small.tool_chars < 32000,
            "small-window budget {} must be < 32000",
            small.tool_chars
        );
        assert!(
            small.tool_tokens + FLOOR_TOKENS <= small.available,
            "budget_tokens {} + floor {} must fit available {}",
            small.tool_tokens,
            FLOOR_TOKENS,
            small.available
        );
        // Large window: budget grows to >= 8x the fixed 32000 (kills 1% utilization).
        let large = governor(1_048_576);
        assert!(
            large.tool_chars >= 8 * 32000,
            "large-window budget {} must be >= 256000",
            large.tool_chars
        );
        assert!(large.tool_chars > small.tool_chars);
    }

    #[test]
    fn tool_retention_monotone_non_decreasing_in_window() {
        let windows = [
            2048, 4096, 8192, 16384, 32768, 65536, 131072, 262144, 1_048_576,
        ];
        let mut prev = 0_u64;
        for w in windows {
            let b = governor(w);
            assert!(
                b.tool_chars >= prev,
                "budget must be non-decreasing at window {w}: {} < {prev}",
                b.tool_chars
            );
            prev = b.tool_chars;
        }
    }

    #[test]
    fn tool_retention_explicit_override_wins_verbatim() {
        // The 32000 parity anchor: an explicit override is used verbatim at ANY
        // window, reproducing Python's fixed-budget behavior exactly.
        for w in [8192, 32768, 1_048_576] {
            let b = ToolRetentionBudget::derive(
                w,
                8192,
                "claude-sonnet",
                Some(3.0),
                FLOOR_TOKENS,
                Some(32000),
            )
            .unwrap();
            assert_eq!(
                b.tool_chars, 32000,
                "override must win verbatim at window {w}"
            );
            assert!(b.explicit_override);
        }
        // A different override value is also honored verbatim.
        let b = ToolRetentionBudget::derive(
            8192,
            8192,
            "claude-sonnet",
            Some(3.0),
            FLOOR_TOKENS,
            Some(12345),
        )
        .unwrap();
        assert_eq!(b.tool_chars, 12345);
    }

    #[test]
    fn tool_retention_unknown_model_conservative_default() {
        // Unknown model -> factor 0.65; the default window constant is 32768.
        assert_eq!(
            effective_context_factor("totally-unknown-model", None),
            0.65
        );
        assert_eq!(DEFAULT_CONTEXT_WINDOW, 32768);
        let unknown = ToolRetentionBudget::derive(
            DEFAULT_CONTEXT_WINDOW,
            8192,
            "totally-unknown-model",
            Some(3.0),
            FLOOR_TOKENS,
            None,
        )
        .unwrap();
        let known = ToolRetentionBudget::derive(
            DEFAULT_CONTEXT_WINDOW,
            8192,
            "claude-sonnet",
            Some(3.0),
            FLOOR_TOKENS,
            None,
        )
        .unwrap();
        // Both claude and unknown resolve to 0.65, so the budgets match.
        assert_eq!(unknown.tool_chars, known.tool_chars);
    }

    #[test]
    fn tool_retention_budget_independent_of_view_size() {
        // Session-stability is STRUCTURAL: `derive` takes no view-size input, so
        // the budget cannot depend on the current view (that structural property
        // is what protects the h130 prefix cache — NOT this test). This test is a
        // DETERMINISM guard only: repeated derives with identical session inputs
        // must be bit-identical across ALL fields. The simulated view sizes below
        // are deliberately not passed anywhere — no view-consuming caller of
        // `derive` exists in this pure slice — so this does not exercise view-size
        // dependence and must not be read as an h130 regression guard.
        let baseline = governor(32768);
        for turn in 0..10 {
            let _view_size = 1000 * (turn + 1); // grows, but is NOT a governor input
            let b = governor(32768);
            assert_eq!(b, baseline, "budget drifted at turn {turn}");
        }
    }

    #[test]
    fn tool_retention_ladder_strictly_reducing_never_below_floor() {
        let b = governor(1_048_576);
        let floor = b.newest_guard_floor_chars;
        assert_eq!(b.ladder[0], b.tool_chars, "rung 0 is the full budget");
        for i in 1..b.ladder.len() {
            assert!(
                b.ladder[i] < b.ladder[i - 1],
                "ladder must strictly reduce: {:?} at rung {i}",
                b.ladder
            );
            assert!(
                b.ladder[i] >= floor,
                "rung {i} below newest-guard floor {floor}"
            );
            assert!(b.ladder[i] <= b.tool_chars, "ladder must never raise");
        }
        // Even a tiny budget never drops a rung below the newest-guard floor.
        let small = governor(2048);
        for rung in small.ladder {
            assert!(rung >= small.newest_guard_floor_chars);
        }
    }

    #[test]
    fn tool_retention_ladder_never_raises_above_degenerate_override() {
        // F1: an explicit override below the newest-guard floor (the real oracle
        // case KEPIK_RECENT_TOOL_BUDGET=0, and any override < chars_for_tokens(1024,
        // C)) must NOT produce rungs above the effective budget — "rungs never
        // raise" (DESIGNS.md). The override stays verbatim; the newest-always-kept
        // guarantee lives in the WALK (select_inline_tool_results), independent of
        // the ladder budget.
        for override_chars in [0_u64, 1000] {
            for w in [8192, 32768, 1_048_576] {
                let b = ToolRetentionBudget::derive(
                    w,
                    8192,
                    "claude-sonnet",
                    Some(3.0),
                    FLOOR_TOKENS,
                    Some(override_chars),
                )
                .unwrap();
                assert_eq!(
                    b.tool_chars, override_chars,
                    "override must stay verbatim at window {w}"
                );
                assert!(b.explicit_override);
                for (i, rung) in b.ladder.iter().enumerate() {
                    assert!(
                        *rung <= b.tool_chars,
                        "rung {i} = {rung} raises above override {} at window {w}",
                        b.tool_chars
                    );
                }
            }
        }
        // Strictly-reducing across EVERY window whose budget is >= 8x the floor
        // (not only 1048576); below that the lower rungs plateau at the floor by
        // design, so strict reduction is only asserted where it can hold.
        for w in [65536, 131072, 262144, 1_048_576] {
            let b = governor(w);
            assert!(
                b.tool_chars >= 8 * b.newest_guard_floor_chars,
                "window {w} budget {} must be >= 8x floor for this pin",
                b.tool_chars
            );
            assert_eq!(
                b.ladder[0], b.tool_chars,
                "rung 0 is the full budget at {w}"
            );
            for i in 1..b.ladder.len() {
                assert!(
                    b.ladder[i] < b.ladder[i - 1],
                    "ladder must strictly reduce at window {w}: {:?}",
                    b.ladder
                );
                assert!(
                    b.ladder[i] >= b.newest_guard_floor_chars,
                    "rung {i} below newest-guard floor at window {w}"
                );
                assert!(b.ladder[i] <= b.tool_chars, "rung {i} raises at window {w}");
            }
        }
    }

    #[test]
    fn tool_retention_ladder_integer_rungs_never_raise_above_2_53() {
        // F4b integer-rung fix (F4a residual). An explicit override > 2^53 must
        // NOT round a rung UP: the f64 cast `(tool_chars as f64 * 1.0) as u64`
        // rounded 9007199254740995 -> 9007199254740996, violating the universal
        // "rungs never raise" claim. Integer right-shift floors exactly.
        for override_chars in [9007199254740995_u64, (1_u64 << 63) + 1025, u64::MAX] {
            let b = ToolRetentionBudget::derive(
                32768,
                8192,
                "claude-sonnet",
                Some(3.0),
                FLOOR_TOKENS,
                Some(override_chars),
            )
            .unwrap();
            assert_eq!(b.tool_chars, override_chars, "override stays verbatim");
            assert_eq!(
                b.ladder[0], b.tool_chars,
                "rung0 must equal tool_chars exactly at override {override_chars}"
            );
            for (i, rung) in b.ladder.iter().enumerate() {
                assert!(
                    *rung <= b.tool_chars,
                    "rung {i} = {rung} raises above tool_chars {} at override {override_chars}",
                    b.tool_chars
                );
                assert_eq!(
                    *rung,
                    (b.tool_chars >> i).max(b.newest_guard_floor_chars),
                    "rung {i} must be the integer floor shift at override {override_chars}"
                );
            }
        }
        // The documented ladder fractions are exactly the powers of two the
        // shift implements: TOOL_RETENTION_LADDER[i] == 1 / 2^i.
        for (i, fraction) in TOOL_RETENTION_LADDER.iter().enumerate() {
            assert_eq!(*fraction, 1.0 / (1_u64 << i) as f64);
        }
        // Normal-domain BIT-IDENTITY: for every tool_chars < 2^53 the integer
        // shift equals the former f64 formula, so the fix changes nothing in the
        // realistic domain (the F4a governor pins above also stay green).
        let mut normal_budgets: Vec<u64> = [
            2048, 4096, 8192, 16384, 32768, 65536, 131072, 262144, 1_048_576,
        ]
        .iter()
        .map(|&w| governor(w).tool_chars)
        .collect();
        normal_budgets.extend([0, 1, 1000, 12345, 32000, 200000, (1_u64 << 53) - 1]);
        for tool_chars in normal_budgets {
            let b = ToolRetentionBudget::derive(
                32768,
                8192,
                "claude-sonnet",
                Some(3.0),
                FLOOR_TOKENS,
                Some(tool_chars),
            )
            .unwrap();
            let floor = b.newest_guard_floor_chars;
            for (i, rung) in b.ladder.iter().enumerate() {
                let f64_rung = if tool_chars >= floor {
                    ((tool_chars as f64 * TOOL_RETENTION_LADDER[i]) as u64).max(floor)
                } else {
                    tool_chars
                };
                assert_eq!(
                    *rung, f64_rung,
                    "normal-domain ladder drifted at tool_chars {tool_chars} rung {i}"
                );
            }
        }
    }

    #[test]
    fn tool_retention_governor_total_over_u64_inputs() {
        // F2: the 3/4 share-cap arithmetic must be TOTAL over u64 inputs. A
        // synthetic window of u64::MAX makes effective_available * 3 exceed
        // u64::MAX — it must not panic (debug) or wrap (release); the budget
        // stays bounded by the share cap and the ladder never raises.
        //
        // The cap is computed in u128, so it stays EXACT: a saturating u64
        // multiply clamped effective * 3 to u64::MAX and then divided by four,
        // silently charging a third of the allowance against the dialogue
        // share. The exact cap is the 3/4 of the effective allowance.
        for max_output in [8192_u64, u64::MAX] {
            let b = ToolRetentionBudget::derive(
                u64::MAX,
                max_output,
                "claude-sonnet",
                Some(3.0),
                FLOOR_TOKENS,
                None,
            )
            .unwrap();
            assert!(b.tool_tokens >= TOOL_RETENTION_TOKEN_FLOOR);
            let exact_share_cap = (u128::from(b.effective_available) * 3 / 4) as u64;
            assert_eq!(
                b.tool_tokens, exact_share_cap,
                "the share cap must stay exact over u64 inputs"
            );
            assert!(
                b.tool_tokens <= b.effective_available,
                "the share cap must bound tool_tokens: {}",
                b.tool_tokens
            );
            assert_eq!(b.ladder[0], b.tool_chars, "rung 0 is the full budget");
            for rung in b.ladder {
                assert!(rung <= b.tool_chars, "ladder must never raise");
            }
        }
    }

    #[test]
    fn tool_retention_leaves_other_budgets_bit_identical() {
        // The governor scales ONLY inline tool retention. anchor/state/recall and
        // the known/pin constants must be unchanged (assert against :145-153).
        let a = 16384_i64;
        let anchor_before = anchor_budget(a, 3.0).unwrap();
        let state_before = state_budget(a, 3.0).unwrap();
        let recall_before = recall_budget(a);
        let _ = governor(32768);
        let _ = governor(1_048_576);
        assert_eq!(anchor_budget(a, 3.0).unwrap(), anchor_before);
        assert_eq!(state_budget(a, 3.0).unwrap(), state_before);
        assert_eq!(recall_budget(a), recall_before);
        assert_eq!(anchor_before, 2000);
        assert_eq!(state_before, 4095);
        assert_eq!(recall_before, 256);
        assert_eq!(KNOWN_SLOT_CHARS, 400);
        assert_eq!(KEYSTONE_SLOT_CHARS, 1200);
        assert_eq!(TAIL_TOTAL_CHARS, 4800);
        assert_eq!(PIN_CAP_SEATS, 8);
        assert_eq!(PIN_BLOCK_CHARS, 2000);
    }

    #[test]
    fn tool_retention_delegates_to_single_calculator_no_second_formula() {
        // C9: the governor must DELEGATE to the shared calculator, never re-derive
        // allowance/ratio/conversion with a second (drifting) formula.
        let w = 32768_u64;
        let mo = 8192_u64;
        let b = governor(w);
        assert_eq!(b.available, input_allowance(w, mo).unwrap().1);
        assert_eq!(b.chars_per_token, resolve_chars_per_token(Some(3.0)));
        assert_eq!(
            b.tool_chars,
            chars_for_tokens(b.tool_tokens, b.chars_per_token)
        );
        // Window below the allowance floor is refused, exactly like input_allowance.
        assert!(ToolRetentionBudget::derive(2047, 8192, "claude", Some(3.0), 0, None).is_err());
    }

    // ---- S10 (mission spec §2.2): the ONE mission render cap calculator ----

    /// RED for the S10 cap matrix (mission-packet.md §5 T8, fixture
    /// `R7_cap_matrix`): A=0/512/1024 -> 204 (the 1024 floor); 4000 -> 800;
    /// 16384 -> 3276; 30000 -> 6000; 40000 -> 6000 (the 6000 ceiling).
    /// Kills: a cap of 4000 (Mu3), dropping `max(1024, A)` (Mu3), a
    /// C-calibrated/token derivation (Mu3/C9), and every non-vacuous matrix
    /// drift (five DISTINCT caps are asserted).
    #[test]
    fn mission_packet_cap_formula_matches_oracle_matrix() {
        assert_eq!(mission_packet_cap(0), 204);
        assert_eq!(mission_packet_cap(512), 204);
        assert_eq!(mission_packet_cap(1024), 204);
        assert_eq!(mission_packet_cap(4000), 800);
        assert_eq!(mission_packet_cap(16384), 3276);
        assert_eq!(mission_packet_cap(30000), 6000);
        assert_eq!(mission_packet_cap(40000), 6000);
        assert_eq!(
            mission_packet_cap(1),
            204,
            "the 1024 floor, not max(1024,A) omission"
        );
        assert_eq!(MISSION_PACKET_MAX_CHARS, 6000);
    }

    /// T8 companion: the mission cap is a RENDER cap; it must not move with the
    /// calibrated chars-per-token ratio (Python's cap is window-scaled only).
    #[test]
    fn mission_packet_cap_is_window_scaled_not_c_calibrated() {
        let a = 16384_u64;
        assert_eq!(mission_packet_cap(a), 3276);
        // The recalibration that moves other budgets must leave the cap put.
        let recalibrated = resolve_chars_per_token(Some(2.0));
        assert_ne!(
            recalibrated, 3.0,
            "non-vacuity: the calibration really moved"
        );
        assert_eq!(mission_packet_cap(a), 3276);
        assert_ne!(
            mission_packet_cap(a),
            recall_slot_chars(a as i64, recalibrated) as usize,
            "the mission cap is not the recall-slot cap"
        );
    }

    #[test]
    fn known_model_context_window_covers_known_models_and_skips_unknowns() {
        assert_eq!(known_model_context_window("gpt-6.3-astra"), Some(1_000_000));
        assert_eq!(known_model_context_window("MiniMax-M4"), Some(1_000_000));
        assert_eq!(
            known_model_context_window("deepseek-v4.1-flash"),
            Some(1_000_000)
        );
        assert_eq!(known_model_context_window("gemini-4-neon"), Some(1_000_000));
        assert_eq!(
            known_model_context_window("anthropic/claude-opus-4-6"),
            Some(200_000)
        );
        assert_eq!(known_model_context_window("gpt-5.4"), Some(400_000));
        assert_eq!(known_model_context_window("gpt-4o"), Some(128_000));
        assert_eq!(known_model_context_window("test-model"), None);
        assert_eq!(known_model_context_window("fake-model"), None);
        assert_eq!(known_model_context_window("claude-fixture"), None);
        assert_eq!(known_model_context_window(""), None);
    }
}
