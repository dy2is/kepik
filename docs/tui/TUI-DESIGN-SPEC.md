# Kern Rust TUI — Living Field: Final Material 3 Expressive Design Spec

Synthesis of the two winning proposals ("Living Field M3E", "Living Field / Spine Ledger"), the three judge verdicts, and all grafted ideas. Every fatal flaw named by a judge is resolved in §0; anything a judge flagged as unverifiable or unscoped (strike-through for Cancelled, "accent==teal in all five themes", the 150 ms island reveal) has been dropped or explicitly deferred. All file/line anchors were re-verified in this worktree.

## 0. Resolved decisions (the contradictions the judges required us to settle)

| # | Conflict | Resolution |
|---|----------|------------|
| D1 | Composer rung: P1 said "panel" in the component spec but "element/focused composer" in the surface system | **Composer dock = `surface_container_high` (panel rung) in every section.** `surface_container_highest` (element) is reserved for the approval gate, ask gate, and session switcher only. Matches `docs/RUST-TUI-SURFACES.md` §6 vocabulary. |
| D2 | Worst-case field coverage: `on_surface` floors were stated only "on every rung", but speech paints on `Color::Reset` | **Worst-case Reset rules (WCR)** adopted (§3.4): fills < 1.10:1 vs worst-case Reset carry a mandatory `outline_variant` edge; field inks are validated against the *detected* terminal background, with OSC 11 detection + `prefs.theme_mode` auto protocol (§7.3) so a light theme can never silently paint on a black terminal (the measured daylight 1.43:1 speech failure). |
| D3 | Compact status lane | The last row always shows connection and context pressure. Compact layouts drop elapsed time and queue depth first. |
| D4 | Row budget | Section 3.6 defines the field, notice band, composer and status lane. Moving the band preserves the transcript height and wrap width. |
| D5 | P1's normalize-vs-pins contradiction ("never alter current mappings" vs "normalize daylight by derivation") | **Staged, both true, written down:** Wave 1 adds roles/pairs *without altering existing mapped role values* (PTY RGB pins at `tests/pty.rs:2625-2641` and theme-reload hexes at `1435-1479` keep holding); light-mode defects are compensated by paint rules (edge rule, rail rules). Wave 2 lands Rust-side ladder derivation on top of the shared JSON (stock hex never edited) **and re-captures every affected PTY pin in the same commit**, with side-by-side light/dark captures as the evidence the user judges. |
| D6 | Validator ambiguity: "strict refusal for all illegal palettes" vs "pair-legality on user input" | **Two-tier contract:** *authored* (kern-shipped) themes get the full floor set including chroma floors and strict refusal; *user Matugen* themes get pair-legality only — failures keep last-known-good (already implemented at `theme_reload.rs:59`) and report once with role names and ratios, never file paths or source content. |
| D7 | 150 ms island reveal (P2) vs PTY byte determinism | **Cut.** All state transitions (theme swap, modal open/close, expand/collapse, gate resolution) are atomic between frames. The only continuous motion is the spinner; the only timed motion is the ~150 ms trailing resize debounce (motion *hygiene*, not animation). Reduced-motion is the default posture, not an opt-out. |
| D8 | Gate honesty spanning kern-core/kern-daemon during the rollback window | **TUI-local now.** Real command preview is built from what the TUI already holds (`$ cmd` with args, wrapped, never clipped). Wire facts (`client_truncated` flag, family, expiry, policy-persistence capability) are a **tracked daemon dependency**, to land later as serde-`default` additive fields that keep older journals and the Python wire replaying. Until then the TUI labels preview provenance honestly and never invents facts. |
| D9 | Cancelled struck intent | **Deferred.** `CellStyle` (`surface.rs:274`) has no strike attribute and neither proposal scoped one. Cancelled renders "⊘ stopped" until a strike attribute is separately designed. |
| D10 | Duplicated `classify_status` | **Merged as a stated prerequisite of all tool-card work:** the divergent copy in `tests/tool_grouping.rs` is deleted and tests re-point at production `tool_grouping::classify_status` (`tool_grouping.rs:49`), so the outcome-honesty reclassification cannot diverge between test and render. |
| D11 | PTY-only evidence | **Real-terminal evidence matrix added** (§9): tmux-256color/screen-256color (which today fall to Ansi16 because `capability.rs:84` matches only the exact string `xterm-256color`), 8-color, NO_COLOR, TERM=dumb, light-background, UTF-8 without braille fonts, and xterm-256color without COLORTERM. |

## 1. Thesis

Kern's TUI is an operator's instrument panel, so Material 3 Expressive earns its place only when every expressive choice doubles as an integrity guarantee. A terminal has monospace glyphs, 1-bit alpha, and SGR attributes — no shadows, no radius, no animation budget — so M3E is expressed through what a cell grid honestly has: a monotonic tonal elevation ladder with floors enforced in WCAG numbers; left rails and hairline frames as the shape language; a quiet ink hierarchy where every status is glyph-plus-word so it survives monochrome; and a complete role vocabulary seeded by the user's Matugen theme with contrast-validated pairs, so a theme can never paint a pair the validator has not sanctioned. The governing rule is kern's own: **a palette kern authors must be expressive; a palette kern reads must be faithful.** Every fact is painted once; every truncation is labeled and attributed truthfully; no approval is ever blind; refused, uncertain, timed-out, and interrupted are never paints of each other. Fallbacks are semantic, not approximate: degraded tiers quantize pairs and degrade the palette, never the meaning. Motion is reduced to what a terminal renders without lying, and PTY byte-determinism is treated as a feature, not a limitation.

## 2. Token system

`Theme` (`crates/kern-tui/src/theme.rs:28-51`) grows from ~19 roles to the full vocabulary below. Rules: roles are `Copy`; every value is **derived or validated once at load**, never per frame; source keys in the theme JSON win over derivation; existing mapped role values are untouched in Wave 1 (D5).

| Theme role (struct field) | M3 / Matugen source (seed-derived) | Kern stock key (source wins) | Terminal usage | Degraded fallback (256 / Ansi16 / mono) | Floor |
|---|---|---|---|---|---|
| `surface_container_lowest` (R0 "well") | surfaceContainerLowest, tone 100 light / 4 dark | `canvas` / `background` | Recessed **owned** wells only: status band, fenced-code ground, focus-mode field wash. Speech rows are never painted — the terminal owns the field. | 256: quantize pair, keep edge · A16: `Reset` + edge · mono: `Reset` + edge | ladder step ≥ 1.05 vs chrome; edge rule if < 1.10 vs worst-case Reset |
| `surface_container_low` (R1 "chrome") | surfaceContainerLow, 96 / 10 | `surface_low` | Earned fills: tool cards with inspectable content, inline-code bg, gate body well, notice band base | 256: quantize pair · A16: element-ish + glyph+word · mono: `Reset` + rail | ≥ 1.05 above lowest; text pairs ≥ 4.5 |
| `surface_container` (R2 "card") | surfaceContainer, 94 / 12 | `surface` | Recessed wells: quotes, inspector input wells, focused-row wash, diff-hunk wash. Sunken-inside-panel use is exempt from the ladder step (validator knows both cases). | same chain | vs canvas 1.05–1.35 as recessed rung |
| `surface_container_high` (R3 "panel") | surfaceContainerHigh, 92 / 17 | `surface_hi` | **All** modal islands (palette, picker, help, inspector), **composer dock fill**, diff file header | 256: quantize pair · A16: outlined element · mono: `Reset` + frame | ink = on_surface / on_surface_variant / bright only; **primary never body ink here** (daylight 4.28:1 ban) |
| `surface_container_highest` (R4 "element") | surfaceContainerHighest, 90 / 22 | `surface_hi2` | **Approval gate, ask gate, session switcher — nothing else** | same chain | adjacent ≥ 1.05; full R0→R4 climb ≥ 1.35; titles bright/on_surface + rails, never warning/accent as title ink (4.26/4.28 bans) |
| `on_surface` | onSurface, tone 10 light / 90 dark | `text` | Speech, card bodies, table cells, transcript prose | quantize pair · A16: bright-attr · mono: bold/normal | ≥ 4.5 on every painted fill; on field per WCR (§3.4) |
| `on_surface_variant` | onSurfaceVariant, 30 / 80 | `muted` | Meta: timestamps, hints, tool args, header/footer facts, counts | quantize pair · A16: dim · mono: dim | ≥ 4.5 on fills; never sole status carrier |
| `bright` **(new)** | derived neutral ~95 dark / ~15 light; canonical `bright` key wins | `bright` | High-emphasis ink: composer draft, user-lane body, gate titles, headings | 256: nearest · A16: white/bold · mono: bold | ≥ 7:1 on card/panel/element |
| `faint` **(new)** | derived neutral ~70 dark / ~45 light; `faint` key wins | `faint` | Marginalia: unavailable palette commands, hunk punctuation, `[N hidden]`, omission markers, quiet seams | A16: dim · mono: dim | ≥ 2.2 on its background; never the sole meaning carrier |
| `primary` | primary, tone 80 dark / 40 light | `primary` | Voice of focus: rails, brand word, island titles, prompt prefix, running tone, selection-derivation seed | 256: quantize · A16: bright blue/cyan · mono: bold + glyph | ≥ 4.5 as ink on Reset; on panel/element **rail/fill only** |
| `on_primary` **(new)** | onPrimary, 20 / 100 | `on_primary` | Ink on filled primary moments: focused-composer prefix block, selected rail caps | A16: black-on-white inversion · mono: reverse | ≥ 4.5 vs primary |
| `primary_container` + `on_primary_container` (existing, **currently parsed but never painted — wire them**) | primaryContainer 30 dark / 90 light + onPrimaryContainer 90 / 10 | `primary_container` / `on_primary_container` | **The raised user lane** — the one expressive container in the field | A16/mono: element fill + bright ink (Python-oracle parity, `kern/tui.py:1933`) | pair ≥ 4.5 validated as a unit at load |
| `secondary` | secondary, 80 / 40 (chroma ≈ 0.4 × primary) | `secondary` | Sparing de-emphasis voice: help section titles, thinking register | A16: dim cyan · mono: dim | ≥ 4.5 on Reset; chroma below primary |
| `secondary_container` **(new)** | secondaryContainer, 30 / 90 | `secondary_container` | Tool-group summary wash, folded-group rows | A16: dim wash + glyph · mono: `Reset` + marker | ink on wash ≥ 4.5; wash vs chrome ≥ 1.05 |
| `tertiary` **(new)** | tertiary, 80 / 40, hue +60° from seed | `tertiary` | **Ask-gate option accent and agent-voice marker** — M3's third voice finally wired to a sanctioned consumer | A16: distinct bright · mono: glyph+word | OKLCh chroma ≥ 0.048; ≥ 4.5 on element |
| `teal` **(new field; today folded into `accent`)** | user `teal` key; else derived hue-shifted from tertiary (Python de-collision rule) | `teal` | Context meters, queue/marginalia accents, informational highlights | A16: cyan · mono: glyph | load-time refusal if `accent == teal` byte-identical (occurs via fallback in themes defining no teal key); ≥ 4.5 on code ground both modes |
| `accent` | user `accent` key, scheme-faithful, never auto-saturated | `accent` | Inline + fenced code ink, links, ask-gate rail, picker accents, "available" markers | 256: quantize pair · A16: cyan · mono: underline | ≥ 4.5 on Reset and on code ground both modes |
| `success` / `warning` / `error` | kern extensions; hue-harmonized to seed (success ≈ 145°, warning ≈ 60°, error = M3 error hue 25°) | `success` / `warning` / `error` | Outcome voices: tool rails + chips, notice severity, footer states, gate rails | A16: green/yellow/red · mono: glyph+word always | ≥ 4.5 on Reset and on own soft wash; **warning is never title ink on element** — rails and chips only |
| `error_container` + `on_error` **(new; Theme lacks both today)** | errorContainer 30 dark / 90 light + onError 100 / 20 | `error_container` / `on_error` | The L3 hard error band; failed-card failure surface | A16: red bg + bright ink · mono: `!` glyph + word | pair ≥ 4.5 validated as a unit, both modes |
| `ok_soft` / `warn_soft` / `danger_soft` / `primary_soft` **(new)** | derived `tint(surface, role, 0.16)` exactly as Python builds them; source container keys win | `ok-soft` / `warn-soft` / `danger-soft` / `primary-soft` | Outcome washes: notice bands, failure bands, diff row washes, gate caution wells | 256: quantize pair, reduced floor · A16: solid dim wash · mono: no wash, glyph carries it | derived at load — **replaces all runtime `tone_mix` synthesis**; wash vs card ≥ 1.05; paired inks = validated outcome pairs |
| `diff_added` / `diff_removed` / `diff_context` / `diff_hunk` **(new)** | added ← success, removed ← error, context ← on_surface_variant, hunk ← faint; `diff-*` keys win | `diff-added` / `diff-removed` / `diff-context` / `diff-hunk` | Diff signs, gutters, hunk headers — ends secondary-as-hunk and synthesized washes | signs stay ASCII `+`/`-` in all tiers · A16: green/red · mono: signs only | context ≥ 3.0; signs carry meaning in monochrome, color reinforces |
| `selection_bg` + `selection_fg` | derived: `ensure_contrast(primary, surface_container, 3.0)` for bg, luminance-picked fg; **never verbatim** when the source omits them | `selection-bg` / `selection_fg` | All list/row selection: palette, picker, gate options, inspector, switcher | A16: reverse video · mono: reverse | pair ≥ 4.5; never repurposes a status tone |
| `chip` / `chip_hi` **(new)** | element mixed one / two steps toward on_surface | `chip` / `chip-hi` | Status-word chips, key-cap hints, paste chip; `chip_hi` is **ink on the meter, never a fill** | A16: reverse/dim · mono: brackets + word | chip word ink ≥ 4.5 on chip; chip_hi as ink ≥ 3.0 on chip fill |
| `menu` **(new)** | canonical alias of element | `menu` | Picker/palette row hover + active rungs (the M3 state-layer translation) | A16: reverse · mono: weight + word change | inherits element floors; hover always also changes weight or glyph |
| `outline` | outline, tone 60 dark / 50 light | `outline` | Meaning-bearing boundaries: island frames, focus rails, table rules, diff gutters | A16: white/dim · mono: `-`/`\|` | ≥ 3.0 vs the surface it frames; ≥ 4.6 on canvas |
| `outline_variant` | outlineVariant, 30 dark / 80 light | `outline_variant` | Recessed hairlines: scrollbar track, code-fence edges, seams, sub-1.10-fill edges | A16: dim · mono: `-` | ≥ 2.2 (kern's OUTLINE_FLOOR / OUTLINE_HI_FLOOR / OUTLINE_HI_CANVAS_FLOOR = 2.2/3.0/4.6, `_validate.py:180-189`) |
| `scrim` **(new)** | neutral tone 0 | `scrim` | Modal backdrop: field rows tone-mixed ~35% toward scrim (a terminal scrim is arithmetic, not alpha) | A16/mono: dim-blend or dimmed ink only | surviving field ink ≥ 3.0; gate fill vs scrimmed field ≥ 1.35 (depth floor) |
| `inverse_surface` + `inverse_on_surface` **(new)** | inverseSurface 90 dark / 20 light + inverseOnSurface | `inverse-*` | Transient badges (STOP), toasts, collapsed-overflow chip | A16: reverse · mono: reverse | pair ≥ 4.5 |

**Global degraded-tier chain (applies to every row):** truecolor pair validated at load → **256 tier:** quantize the *(ink, fill) pair as a unit* through the nearest-palette map, re-check the reduced floor on the quantized values (text ≥ 4.0, ladder ≥ 1.05, outlines ≥ 2.2); a pair that cannot hold the floor degrades to the sanctioned fallback (ink on Reset + attribute, or glyph+word, or outline-carrying edge) → **Ansi16:** nearest named color, text floor ≥ 3.0, else attribute/glyph fallback → **Monochrome:** glyph + word + weight carry everything; no tonal claims are made. Degraded tiers get honest claims ("degraded, not identical"); status never loses its word.

## 3. Surface and elevation policy

### 3.1 Ladder
Depth is tonal, not shadowed. Rungs R0–R4 map 1:1 onto M3's surfaceContainerLowest→Highest (§2). Adjacent rungs ≥ 1.05:1 (M3's own weakest step); full climb ≥ 1.35:1; monotonic per mode after Wave-2 derivation. The validator knows the sunken exemption (a card-rung well *inside* a panel need not clear the raised step). Any fill measuring < 1.10:1 against worst-case Reset must carry a visible `outline_variant` edge (this is the paint-rule that catches the measured 1.06:1 daylight tool-card wash in Wave 1).

### 3.2 The field is the terminal
The TUI never paints the field base it does not own: speech and marginalia rows stay `Color::Reset`. Rung fills are painted only where the TUI genuinely owns cells — bands, cards, islands, wells.

### 3.3 Z-order and scrim
The gate owns the foreground, followed by the session switcher, model picker, help, inspector and command palette. The notice band has its own row below the field. Gate feedback takes precedence over a hard error, then the turn toast, daemon notice and owner label. While a gate is open it suppresses toasts and ordinary notices. Scrim: when any modal is open, field rows blend ~35% toward `scrim` via the existing tone-mix idiom; surviving field ink ≥ 3.0:1; gate fill vs scrimmed field ≥ 1.35:1. The scrim blend is a deterministic pure function — byte-identical frames remain byte-identical.

### 3.4 Worst-case Reset rules (WCR)
1. **WCR-1 (fills):** any painted fill measuring < 1.10:1 against *both* pure black and pure white must carry an `outline_variant` edge. Unconditional.
2. **WCR-2 (field inks):** every ink painted on Reset is validated against the terminal's detected background (§7.3). When the background is unknown (OSC 11 timeout, non-TTY, `TERM=dumb`), the runtime assumes dark and refuses to select a light-authored theme there, reporting once in the status lane. This is the contract that makes the measured daylight-on-black 1.43:1 speech failure impossible by construction.
3. **WCR-3 (authored themes):** each stock theme declares its polarity and its field inks must clear 4.5:1 against that polarity's background at validation time.

### 3.5 Density and layout
Five layout bands computed **per frame from the live frame size** (never the frozen startup profile): ≥ 120 (Regular), 80–119, 60–79 (Compact), 20–59 (Minimal), < 20 (Recovery). Every island reads the shared live tier — no surface-private breakpoints, so a frame can never mix treatments.

### 3.6 Row budget

The terminal uses zero-based coordinates. The layout in `state.rs` reserves six rows below the transcript, plus one bottom edge when the terminal is at least 24 rows tall.

- **Transcript** begins at row 0 and ends immediately before the notice band. The scrollbar and overlays stay within this field. The text has a three-cell gutter on each side.
- **Notice band** occupies `dock_y - 1`. The rail, fill and text share the horizontal bounds of the composer. Empty space on both sides stays clear.
- **Composer** starts at `dock_y` and uses four panel rows with the optional edge below.
- **Status** uses the last row.

Terminals smaller than 20 columns or eight rows use the recovery view. A pending gate retains its keys-first fallback where it fits.

## 4. Shape, typography, glyph language

**Shape is a closed vocabulary of width-1 glyphs; structure lives in rails and ink, not boxes.**
- **Frames:** islands alone draw closed single-line box-drawing in `outline` (≥ 3:1 vs their fill) — exactly one frame per modal, nothing else draws a closed box. L3 modals (approval/ask gate, session switcher) use rounded corners `╭╮╰╯` in the Unicode tier, `+-+-|` in ASCII; every other surface stays square. The fenced-code block's orphan nine-cell bottom rule is abolished (§6.8).
- **Rails:** the expressive gesture. A 1-cell left rail in a voice tone (primary for the user lane, outcome tone for tool cards, warning for gates) marks ownership and state on every composite row; inner lines of a multi-line island never repeat the edge; the focus rail uses `outline` at 3:1.
- **Hairlines:** `outline_variant` (≥ 2.2) for recessed cases only — scrollbar track, table rules, seams; never where a boundary carries meaning.
- **Ledger column grammar:** column 0 semantic marker (`. > $ < ~ ! ? #` and diff signs `+ -`), column 1 single-cell active edge owned by multi-line islands, column 2 gap, column 3+ content. Speech has no rail and starts at column 3. See §6.1 for line width.
- **Glyphs (UnicodeSafe tier), each with a mandatory ASCII twin via `structural_glyph`:** `◌→o` running, `✓` success, `✕→x` failed, `⊘` refused/stopped, `?` uncertain, `◈→*` ledger, `⠋→*` spinner, `·→-` seam, `…→...` ellipsis, `⚠→!`, `│┃→|`, `›→>`, `╭╮╰╯→+-+-`. Every status is glyph **plus word** — tone loss never loses meaning. Ambiguous East Asian Width characters are banned from alignment-critical rails; structural glyphs must measure width 1 under `unicode-width`.
- **Width safety:** all geometry computed in painted cells through the grapheme-aware compositor; tables and chips compute emitted width before paint; text wraps via the layout engine and never clips tails silently — clip-with-ellipsis is the only permitted narrowing. The legacy `CellBuffer` path that drops combining marks is deprecated/removed from the public API.
- **Typography (monospace, so hierarchy = ink + attribute):** bold rationed to gate titles, card headlines, key caps, and the draft; italic for quotes/asides; dim reserved for faint contexts; reverse for selection and the cursor block. Heading scale = prefix glyph + weight + primary ink.
- **Spacing:** Regular = one blank row between speech blocks, 1 rail-cell padding on cards, islands inset ≥ 1 cell from screen edges. Compact = zero blank rows, hairline seams, hints dropped before facts. Every rung change is visible (≥ 1.05:1) so spacing never has to fake elevation.

## 5. Motion

A terminal offers four honest channels; the design spends them deliberately.
1. **The braille spinner** (10-phase `⠋…`, `*` in ASCII) is the only continuous animation: coarse tick 100–120 ms, advanced **only while a row is actually running, halted the instant the last running row resolves** — nothing ever spins forever. Bounded operations with a known percentage use a stepped meter (`█░` fill in `chip_hi` ink, "N/M") instead of a spinner.
2. **Atomic transitions:** theme swaps, modal open/close, expand/collapse, gate resolution commit between frames, never interpolated (D7; no island reveal animation ships).
3. **Motion hygiene:** resize events debounce ~150 ms trailing so a drag-settle produces one reflow, not a storm; paste/notice bursts coalesce into one frame.
4. **Discrete affordances:** scroll anchoring keeps the tail pinned during streaming (content flows, chrome holds still); selection movement is a full-frame highlight jump.

**Prohibited:** blinking, color pulsing, scrolling-region animation, text shimmer, per-token reflow animation, cursor-driven repaints, animated theme transitions, and all decorative motion. **Monochrome conscience check:** if a motion's meaning does not survive as a static glyph (spinner → `◌ running`, meter → `N/M`), it is decoration and is cut. The `reduced_motion` preference is added to `prefs.rs`, actually read and saved; long waits carry elapsed-state facts — `stalled` appears after the liveness threshold and is a fact, not a cancellation.

## 6. Component specs

### 6.1 Transcript rows (spine ledger)
- **Assistant speech:** no rail, no fill, starts at column 3, `on_surface` ink on `Color::Reset`. In a window wider than 120 columns prose stops at 112 cells, the width of the input box; code, tables and diffs use the full field.
- **User lane:** the one expressive container — `primary_container` fill + `on_primary_container` ink + 1-cell primary spine edge, wrapping at ledger width; text selection uses the selection pair; Ansi16/mono fallback = element fill + bright ink (Python-oracle parity). Replaces today's surface+on_surface card-wash rendering.
- **Quiet tool calls:** marker rows (column 0 marker), never filled rectangles.
- **Markdown:** headings bold + primary with `▌→|` rail; links accent + underline; quotes card-rung well + faint rail; block rules `outline_variant`. Rhythm = one blank row between blocks at Regular, hairline seams at Compact.

### 6.2 Tool cards
L1 chrome wash **earned by inspectable content** (a quiet one-line call is a marker row) + 1-cell outcome rail (success/warning/error) + status word chip on the chip rung; glyph + tone + word redundancy preserved for monochrome. Headline `tool target` with target extraction per schema key — path, cmd, url, query/pattern — so no bare "exec" cards. Body: head-bounded for success, tail-bounded for failure (the actual error text), `[N chars omitted]` both ways. **Outcome honesty (prerequisite: D10 merge; reducer change D8-scoped):**
- refused / rejected → `⊘ refused` warning tone, never red failure; the daemon word survives except where the reducer's success-like rewrite applies (`reducer.rs:1427-1429` scoped to success-like statuses only).
- uncertain → `?` warning, chip `outcome unknown`, hint line "inspect daemon/session" — never success.
- timeout → its own word via the error-kind channel, with "retry or inspect".
- interrupted → rows still running at turn_end are swept to `interrupted before receipt` instead of running forever.
- failed → danger-soft band on the failure rows carrying the failure tail, not just a tinted chip; card ids (call_id/event id) paint on per-group expansion.

### 6.3 Tool groups
Quiet groups form only over `>` marker rows with Ok outcomes **in the same response iteration**; any `<`/`$` mutation marker breaks the group regardless of diff presence (fixes write-without-diff joining quiet groups). Summary row on the `secondary_container` wash: `▸ Explored 3 reads · 1 search — {first target}`, wrapped/ellipsized with the expand hint surviving narrow widths. Ctrl-E expands the **focused group** (not a global flag) into ordinary cards with call_id, target, status per member; `prefs.details_shown` is wired as the persistence for the preference.

### 6.4 Diff view
One shared representation: `diff_view::parse_unified_diff` (`diff_view.rs:219`) used by transcript cards **and** the gate preview — `gate_modal.rs`'s private parser (`looks_like_unified_diff`/`diff_path`/`diff_section_stats`, `gate_modal.rs:307-413`) is deleted, removing its `--- ` mis-parse hazard. Unified below 120 usable cells; split old/new is a later measured addition. Signs always ASCII `+`/`-` carrying diff-added/removed ink on soft row washes; gutters faint right-aligned; hunk header `@@` in `diff_hunk` ink on card wash; file header paints path then `+A −D Lx-y` stats **adjacent to the path**, not right-aligned to the edge. Truncation is truthful: an explicit `client_truncated` flag prints "N chars omitted (client bound)"; a hunk-boundary cut is never silent; the row-budget tail appears only when rows are actually hidden and its hint names the correct action.

### 6.5 Approval gate (modal)
R4 element fill + closed outline frame (rounded corners) + **warning rail on the "APPROVAL" title**; title ink bright/on_surface — warning/accent are never title ink on element (the measured 4.26/4.28:1 failures). Description word-wrapped with the remainder reachable (scroll keys address description as well as preview). Command approvals show the literal `$ cmd` in primary, wrapped never clipped (TUI-layer half of the blind-execution fix; the daemon payload work is the tracked dependency, D8). Preview uses the shared diff parser — one representation for transcript and gate. Seam label prints the true total with the cap stated: `lines 1-400 of 731 (cap 400)` — never a capped count presented as N. Chips: `y allow · a always* · n deny (default) · Esc deny` — the asterisk resolved against a daemon capability flag and `always` omitted when no policy persistence is advertised; **Enter never allows; Esc/n deny**. Expiry countdown when the wire carries it. Session short-ID and family paint inside the island. Painted at every size: below the island minimum it degrades to the keys-first fallback band rather than becoming invisible while capturing keys; if even the band cannot paint, key capture is suppressed. Scrim dims the field behind it; no notice paints over it.

### 6.6 Ask gate
Same island vocabulary, R4 element, `tertiary` as the option accent: numbered option rows on selection-pair highlight, **wrapped labels, never clipped**. Free-text editor gains Left/Right/Home/End/Delete (like the inspector editor) with a visible `N/2000` counter at the cap instead of silent input stop. **Escape is journalled as dismissed, distinct from deny** (dual-protocol; Python already distinguishes).

### 6.7 Chrome: notices, error band
Notices carry a severity marker, label and validated tonal wash. Hard errors use the error container and its paired foreground. Keep the end of the cause and the /info hint when shortening a message. Completion toasts retain their inverse colors and motion policy. All three share the single row defined in §3.6.

### 6.8 Markdown and code blocks
Fenced code becomes a closed single-line `outline_variant` frame (top/bottom rules meeting a right edge) or a pure left rail on the lowest-rung ground — one idiom, replacing the open pseudo-box whose bottom rule was nine unrelated cells. Tables compute emitted width `1 + 3c + Σcol` before paint and clamp the column budget so the last column is never silently dropped. Headings primary, links accent + underline, rules `outline_variant`.

### 6.9 Composer dock
The composer uses an R3 panel with a one-cell primary rail. Center the panel at a maximum width of 112 cells. The minimum gutter is one cell below 60 columns and two cells otherwise. The draft keeps its own cursor, scrolling and paste handling.

**Reasoning cards.** A marked raw response or a provider summary has one heading. The body opens while streaming in Automatic mode and folds when the answer, a tool or a terminal event arrives. The disclosure changes atomically between frames. Received text appears at the next paint without a typing animation. Keep the viewport anchored for readers who scroll up. Reuse complete Markdown blocks and reflow the open tail once per paint. Omit elapsed time from deterministic captures.

Choose Automatic, Always open or Always folded under Appearance. Click the heading or press Alt-W to change the nearest card. Per-card choices survive reopening the conversation in a bounded local file beside the preferences. Ctrl-W or `/thinking` changes the default for all cards and clears individual choices in the current conversation. Search excludes reasoning.

### 6.10 Status lane
Single compact row at the bottom of the terminal: **LINK** lane (connected / reconnecting n/6 / view-only · owner), **TURN** lane (idle / preparing / thinking / running-tool / approval needed / answer needed / stalled), **PRESSURE** lane (ctx %, elapsed, queue n). Facts in `on_surface_variant` with faint separators; only live states earn voice ink + glyph — connecting spinner primary, degraded warning, failed error — never static color. Collapse order when narrow: elapsed + token detail, then queue, then adjectives — **ctx percentage is never hidden** (D3: the row always exists; Compact collapses facts in place). `stalled` and `outcome unknown` are distinct words from `failed`. Scrollbar bounds follow the same constants.

### 6.11 Islands: picker, palette, help, inspector, session switcher
Shared island chrome: panel fill, closed outline frame, primary title, selection-pair rows, muted meta, hover/active rows on the `menu` rung (with weight/word change for mono). All five read the shared live layout tier — no private constants.
- **Palette:** anchored to `dock_x`/dock width; the bottom edge stops above the notice row, so a refusal reason stays visible; faint for unavailable commands (never outline-as-ink); names in primary.
- **Help:** below the 52-column detail width, rows become two logical rows (bold key line, indented muted action line) instead of hiding descriptions; registry counts and gate scroll keys (PgUp/PgDn/Home/End) documented truthfully; scroll position outranks registry counts in the header; the 256-row cap prints a marker when hit.
- **Inspector:** truthful totals — `Queue 64 of 96`, `Tasks done 3 of 16 (+N hidden)` — fed by daemon totals kept beside `TODO_MAX_ITEMS=16` and the 64-row queue bound; every silent `.take()` cap prints `…+N`; qid column bounded so state/text columns keep a real measure; edit field uses the selection pair; wells on card rung.
- **Session switcher:** R4 element rung (it can take irreversible actions), rounded corners, short session IDs.
- **Reasoning effort.** `/effort` opens the daemon's choices for this session. The selected row follows the saved override. The composer shows the planned effort for the next turn. Default and service-decided are distinct from an explicit request for no reasoning.
- **Model details.** In Accounts, F6 opens details for the selected model. Review a new provider's preview with Enter. Auto uses the service facts. Yes and No override individual settings for the exact provider and model. Save changes explicitly, or save the provider after review. Enabling a format cannot add support to the service. The terminal has no attachment picker.

### 6.12 Scrollbar and pointer
The rightmost field column carries the track `│` in `outline_variant` and thumb `▐` in `outline` (contrast ≥ 2.2). Painting and drag hit testing share one visibility check. Navigation keys and wheel events target only the foremost surface, including the startup session switcher. A wheel step moves three rows and clamps at either end. Inline editors keep their caret keys. Over the unobstructed composer the wheel scrolls the draft. A hidden transcript never receives input through an overlay or the gate exit animation.

### 6.13 Tiny recovery screen (< 20 × 8)
Canvas screen: centered "terminal too small" in bright, "resize to continue" in muted, `q quit` chord with key in bright. A pending approval still renders its keys-first fallback band here — the invariant is **the keys-first band paints at any size, or key capture is suppressed** — so an operator can never face an invisible gate that is eating keys.

## 7. Theme pipeline protocol

### 7.1 Normalizer
Role-key normalizer (camelCase / snake_case / kebab-case) runs before any visual work. **Published precedence table (shipped with the normalizer + tests):** root-level keys override the selected nested `dark`/`light` dictionary; within a source, canonical kern keys (`bright`, `faint`, `teal`, `diff-*`, `*-soft`, `selection-*`) win over derived values; the seed palette wins over stock fallbacks only for roles it actually defines. Without this table, root and nested sources silently override each other in code order.

### 7.2 Validation (two-tier, D6)
Ported from `kern/themes/_validate.py` (pair floors 4.5/3.0 at `_validate.py:84-94`; outline floors 2.2/3.0/4.6 at `:180-189`): painted-pair floors on the surfaces actually painted, ladder steps ≥ 1.05, depth ≥ 1.35, selection ≥ 4.5, `accent != teal`, WCR rules. **Authored themes:** full floors including OKLCh chroma floors for voice roles; failure = loud refusal. **User Matugen themes:** pair-legality only; failure = keep last-known-good and report once with role names and ratios (never paths or source content). The bridge rule is the design's conscience: palettes kern authors must be expressive; palettes kern reads must be faithful.

### 7.3 Mode selection and persistence
`prefs.theme_mode` (already present, `Auto` default) is read at startup and saved on `/theme dark|light`. Auto resolution: explicit flag > `prefs.theme_mode` (dark/light) > `KERN_THEME` env > OSC 11 background query (100 ms timeout; dark on timeout/non-TTY/`TERM=dumb`) > stock dark. The detected/assumed polarity feeds WCR-2. `/theme auto` re-runs detection once and reports the choice in the status lane.

### 7.4 Loading and derivation
XDG-resolved Matugen chain; extended value grammar (3/6/8-digit hex with alpha policy, `transparent`, `defs`, `extends`, ANSI-256 ints); all derivation (bright, faint, chip pair, soft washes, diff roles, selection, scrim, containers) computed **once at load**; roles stay `Copy`; per-frame code never re-derives or re-validates (this is what fixes the per-reflow `layout_theme` clone/compare at `state.rs:998-1000/1205`). A deterministic test fixture replaces HOME-reading tests (`theme.rs:55`).

## 8. Staging and constraints

- **Wave 1 (TUI-local, ships first):** constants + row reassignment; composer → panel; user lane container pair; error band containers; WCR-1 edge rule paint sites; z-order + scrim; outcome-honesty merge (D10 + reducer scope, with `reducer.rs:3602-3633` lock rewrite and CHANGELOG `Unreleased` entry in the same commit); gate shared-parser deletion + keys-first fallback; inspector/help/palette truthfulness; scrollbar predicate; PTY pin updates co-landed.
- **Wave 2 (theme pipeline):** normalizer + precedence table, contrast module, two-tier validator, new roles + derivation, OSC 11 auto protocol, `reduced_motion` pref, deterministic fixture; full ladder derivation with all affected PTY pins re-captured in the same commit (D5).
- **Wave 3 (degraded tiers + evidence):** pair-aware quantization, TERM suffix rule, real-terminal matrix (§9), side-by-side light/dark captures for the judge loop.
- **Standing constraints:** shared `kern/themes/*.json` is never edited from TUI work; rollback window forbids daemon effects, native-state authority, and `~/.kern` journal writes — theme/render work stays TUI-local, gate wire additions are the sole (additive, serde-default) cross-crate exception and are deferred; user-facing strings in English; user-visible changes get `CHANGELOG.md` `Unreleased` entries.

## 9. Evidence protocol

Every wave lands with: PTY captures in dark and light (side-by-side before/after for the user, who judges visuals), the identical-frame and monochrome suites green, and the real-terminal matrix (§D11) exercised: `xterm-256color` ± COLORTERM, `tmux-256color`, `screen-256color`, 8-color `xterm`, `NO_COLOR`, `TERM=dumb`, light background (OSC 11 mock), UTF-8 without braille fonts (glyph tier shows ASCII twins). Ship gate: the judge panel re-runs on the captures; the spec is the pre-registered target, and a 10/10 requires no unresolved fatal flaw and captures that hold the floors in both modes and on every tier.
