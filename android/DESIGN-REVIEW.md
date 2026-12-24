# DESIGN-REVIEW — Kepik Mobile

**Audience:** the three implementation agents (theme/primitives, onboarding/sessions, transcript).
**Scope:** composition, hierarchy, type, color, shape, spacing, motion, content. No code was changed.
**Date:** 2026-12-24.
**Guide:** `kepik-quality/docs/design/material-3/` (edition 2026-12-16). Chapter citations are inline.

---

## 0. Evidence

| Item | Value |
|---|---|
| Device | `CPH2653` (OnePlus), `f57729c1`, 1080 × 2376 px, **density override 360 → 2.25 px/dp** |
| Font scale | **0.85** (`settings get system font_scale`) — every `sp` below renders 15 % smaller than authored |
| Build | debug APK `versionName=1.0`, `lastUpdateTime` **06:15:54** (onboarding, sessions, transcript) and **06:11:27** (light mode). Compose BOM `2026.03.01` → **material3 1.4.0** (verified in the resolved POM, not 1.5.0) |
| State | paired over Tailscale, `Live`, **113 sessions**, 1 project group |
| Screenshots | `%TEMP%\opencode\review_onboarding_current.png`, `review_sessions_113.png`, `review_transcript_current2.png`, `review_settings.png` (build 06:01), `review_light_sessions.png` (build 06:11), `review_onboarding.png` (superseded flat page, build 06:01) |

Not verified: light-mode onboarding, 200 % text, TalkBack, RTL, tablet/foldable, reduced motion on device.

The three implementers were writing files and reinstalling during capture (06:07–06:15). Every finding below is phrased against a **screen composition or a token**, and every P0 carries an acceptance check that survives a refactor. Line numbers are deliberately absent.

---

## 1. Verdict

1. **What reads generic:** the first screen is a three-blob gradient with a 10 s drift and a marketing headline — the exact "abstract gradient + big wordmark" pattern the guide names as an identity failure (`foundations.md:42`), and it is the first thing anyone sees.
2. **What already works:** the pairing sheet's hierarchy (overline → Connect → URL → one filled pill), the transcript's calm reading column, the tonal monogram system, the 8 dp spacing scale, and the one instrument readout that earns its monospace (`v0.6.0 · protocol kepik.ws.v1`).
3. **The single biggest gap:** the app has **no content model for a session**. In the captured list, 16 of 16 visible rows read **"Untitled session"**, with the same 44 dp pale disc, the same chevron, and the only differentiator being a model string and an event count. No visual system rescues a list where every item has the same name (`review.md:21`).
4. **Second gap:** type identity. The phone renders Roboto at ExtraBold 800 with −1.0 sp tracking; the PC renders Google Sans Flex with a dedicated display instance. That single difference accounts for most of "pas ouf comparée au PC".
5. **What to keep:** the generated M3 scheme, the shape scale, `KepikSpacing`, the composer's single rounded surface, and the discipline of never inventing progress.

---

## 2. Screen-by-screen critique

Legend: **F#** = finding id, used by the fix list in §6. Every fix names a component, a token and a dimension.

### 2.1 Onboarding (`review_onboarding_current.png`, build 06:15:54)

**F1 — The hero is a gradient wash, not a silhouette.**
Three rotated rounded planes (`secondaryContainer` 0.42, `tertiaryContainer` 0.30) plus a radial orb (`tertiaryContainer` 0.45) plus a 10 s phase drift, all over `surface`. Measured pixels: `#455941`, `#5B7052`, `#4D5A42`, `#2C3626` — a muddy olive field occupying ~72 % of the viewport. The guide asks for "one intentional silhouette, a distinctive display face, space around both" and explicitly warns against "gradients and abstract symbols without a connection to the product" (`foundations.md:42`; also `shape.md:15`). It also spends continuous frames on a still screen (`motion.md:211`).
**Fix:** delete the orb, the rotation and the drift in `KepikHeroBackdrop`. Keep two **flat** planes (`primaryContainer` slab + a `secondaryContainer` plane offset 12 dp) and one silhouette — the mascot in §3. Keep the 56 dp bottom curve; it is the only part that reads as Kepik.

**F2 — The headline is a slogan, not orientation.**
"Your sessions, in your pocket." at 36 sp ExtraBold, two lines, ~46 characters. A heading should state "orientation or the decision" (`content.md:13`). This states neither; it also promises "in your pocket", which is not a capability.
**Fix:** `Connect to your PC` in `displaySmall`, with body `Your sessions stay on your machine.` The product name belongs in the mark, not the headline.

**F3 — The subtitle fails contrast on the wash.**
Measured: subtitle glyph `#99B09E` on local background `#4D5A42` = **3.17:1**, and **2.33:1** on the lightest patch `#5B7052`. The text renders at 16 sp × 0.85 = **13.6 sp**, i.e. not "large text", so AA requires 4.5:1 (`color.md:165`, `interaction.md:74`). The headline (`#D3ECD5`, 5.44:1) passes only because it is large.
**Fix:** put all body copy on `surface` (outside the slab), or cap the slab at tone ≤ 20 so `onSurfaceVariant` clears 4.5:1. Add the pair to the role tests in `SeedSchemeTest`.

**F4 — A third identity: the 3-bar tile and "KEPIK · MOBILE".**
The mark is neither the launcher glyph nor the desktop hedgehog; it is invented for this screen. The overline repeats the product name and adds a platform qualifier nobody needs (`content.md:22`).
**Fix:** use the launcher mark or the mascot; delete "· MOBILE". One mark per product.

**F5 — The sheet is a fake bottom sheet.**
A static panel with a drag handle that cannot be dragged. A bottom sheet is a temporary surface (`components/README.md` — surfaces); a handle that does nothing is a false affordance (`interaction.md:9`).
**Fix:** remove the handle and square the top edge, or make it a real `ModalBottomSheet` with `skipPartiallyExpanded = true` and a dismiss path.

**F6 — The largest object carries no information.**
Squint at the capture: the gradient is the biggest mass, the headline second, the decision third (`foundations.md:34`). On a pairing screen the decision should be second.
**Fix:** slab height `min(0.44 × windowHeight, 380 dp)`; the connection card overlaps the seam by 24 dp. See the wireframe in §7.

**F7 — Two connection vocabularies.**
"Not connected" here, "Live" / "Offline" / "Retry" elsewhere (`ConnectionPill`). Same fact, three words.
**Fix:** one component (`StatusChip`), one vocabulary: `Connected` / `Connecting…` / `Offline`.

**F8 — The USB path is sized like a caption.**
`Use a local daemon over USB` is `labelLarge` 13 sp → 11 sp effective, under a 56 dp primary button.
**Fix:** a 48 dp `TextButton` row, label 14 sp, 18 dp USB glyph, `onSurfaceVariant`.

### 2.2 Sessions list (`review_sessions_113.png`, build 06:15:54)

**F9 — Every row is "Untitled session". This is the screen-killer.**
16 of 16 visible rows, identical text, identical 44 dp `US` disc, identical chevron. 113 sessions total. The guide: derive a fallback title from the first accepted prompt and keep identity stable (`conversations.md:70`); a row must let a person recognize the thread (`example.md:64`).
**Fix:** derive the title from the first user prompt in the snapshot (2 lines max, 40 chars, ellipsis at a word boundary); fallback `Project · 24 Dec`; never render the literal "Untitled session" twice in a row. If the snapshot has no prompt text, the row is not ready to show — show the model + project until it does.

**F10 — The monogram carries no identity and is the brightest thing on screen.**
`primaryContainer` at tone 90 is the lightest fill in the app; repeating it 16× turns the list into a column of lamps. The initials are "US" for every row, so the mark encodes nothing (`shape.md:16` "everything looks like a button"; `foundations.md:46` "repeated headers").
**Fix:** one identity per **project**, not per row: 8 dp `primary` rule in the group header, no disc in rows; or a 24 dp project initial only on the first row of each group. Never a 44 dp disc per row.

**F11 — "15905 events" is instrument noise in the recognition slot.**
Event count is not recency: "message count makes a long old discussion look recent" (`conversations.md:70`). It is also the second thing the eye reads after the title.
**Fix:** `model · 18:02` once the wire carries `lastActivityAt`; until then `model` alone. Add the timestamp to the protocol rather than inventing "2 h ago".

**F12 — 16 cards with 6 dp gaps and 1 dp borders.**
A list is repeated rows people scan (`components/README.md` — Lists), not 16 lozenges. The border plus the near-identical fill (page `#07100A`, card `#08170C`, ΔL* ≈ 1.4) produces a "washed" surface with hairlines (`shape.md:16`).
**Fix:** rows on `surfaceContainerLow`, **no border**, 16 dp horizontal padding, 72 dp min height, 1 dp `outlineVariant` at 40 % inset 20 dp between rows. Or one grouped surface with 2 dp seams (`shape.md:69-77`).

**F13 — A chevron on every row.**
16 arrows that all mean "this row opens". The whole row is already the target (`example.md:50`).
**Fix:** delete the chevron; press feedback is shape 20 → 16 dp + a 10 % state layer, bounds fixed (`motion.md:74`).

**F14 — The permanent 56 dp search field promises a field that does not exist.**
Placeholder "Search title, project, or model" — there are no titles. At 113 sessions search is justified, but a full outlined field permanently consumes 96 dp of vertical space on a phone (`conversations.md:36`: a visible search action that expands from its origin).
**Fix:** a 48 dp search **row** (icon + "Search sessions") that expands into a full-screen search surface; placeholder "Search sessions"; drop "title" until titles exist.

**F15 — "KEPIK · 113 SESSIONS" over "Sessions".**
The brand repeats; the count is the only new fact (`content.md:22`).
**Fix:** title `Sessions`, trailing count `113` in `labelLarge`/`onSurfaceVariant`; no overline.

**F16 — The "Live" pill is the loudest filled element in the app bar.**
A stable connection should be quiet: "what should remain quiet — provider setup after connection" (`foundations.md:19`). Right now the eye lands on a green capsule before it lands on a session.
**Fix:** 8 dp `primary` dot + `Live` in `labelSmall` beside the title, no container; a filled `StatusChip` only when the state is not connected.

**F17 — The project path is a Windows extended-length path.**
`\\?\C:\Users\Dysis\Documents\Projects\vsllm-hub` verbatim under the group header. Truncation must preserve the distinguishing segment (`content.md:105`).
**Fix:** `…\Projects\vsllm-hub` with a middle ellipsis; full path in the accessibility label and a long-press copy.

**F18 — 113 sessions, one visible group, no way to jump.**
The header shows `16` for the first group; the other 97 are below an unscrollable mental model. On a long list, give a way to narrow scope (`conversations.md:37` chips; `components/README.md` — chips).
**Fix:** sticky group headers + a filter chip row (`All`, `vsllm-hub`, …) with selected semantics; or collapsible groups with counts.

**F19 — Empty and no-result states are centred in the middle of the screen.**
`EmptyState` centres a column at 70 % height. A centred block in a large viewport reads as a placeholder (`foundations.md:34` "all content is centered").
**Fix:** left-aligned at 1/3 height, title `titleLarge`, one action, max 320 dp measure.

### 2.3 Session transcript (`review_transcript_current2.png`, build 06:15:54)

**F20 — A Markdown table is dumped as raw pipes.**
`| browser | outcome | |---|---|---| | without the extension | token minted in 18.1 s (toklen 773) | …` occupies 4 lines and is the most information-dense part of the answer. The parser has no table case; the result is unreadable (`content.md:99`, `typography.md:61`).
**Fix:** parse tables into a `Column` of label/value rows at `bodyMedium`, or a horizontally scrollable monospace block with a `Table` label. Never render `|---|`.

**F21 — `<system_token>` is rendered literally.**
A control token from the model stream reaches the reader. Strip `<[a-z_]+>` spans in `MarkdownParser`; if unknown, render as inline code, never raw.

**F22 — "unrecognized daemon event: quality_completion_honesty" is shown to the user.**
A protocol diagnostic in a notice row. Raw service internals must not reach the UI (`content.md:83`).
**Fix:** drop unknown events from the transcript; log them; expose a `Diagnostics` section in Settings for the last N unknown events.

**F23 — Inline code is painted as a filled block, striping every paragraph.**
`/login`, `_cfSolveTabLock`, `visibilityState` each get a container fill, so three paragraphs look highlighted. Inline code needs a quiet treatment (`typography.md:61`).
**Fix:** `FontFamily.Monospace`, `onSurface`, 6 % `primary` tint, 2 dp radius, 1 dp vertical padding — or no background at all.

**F24 — Model headings outrank app chrome.**
`## The one decisive result…` renders at `headlineSmall` 24 sp Bold; the app's own screen title is `titleLarge` 22 sp. Content should not out-shout navigation (`typography.md:9` "choose a role before a size").
**Fix:** h1 → `titleLarge` 20 sp SemiBold, h2 → `titleMedium` 16 sp Medium, h3 → `labelLarge` 13 sp; add 20 dp above and 8 dp below.

**F25 — "Kepik" + monogram repeats before every assistant block.**
Four visible repetitions. Long reading should not carry repeated headers (`foundations.md:46`).
**Fix:** show the author row only when the author changes (first assistant block after a user turn); 20 dp monogram + `labelMedium` name, then nothing for continuations.

**F26 — Tool rows are cards with borders and colored chips, and there are more of them than paragraphs.**
Six 20 dp cards, each with a 1 dp border and a pastel chip (`ok` tertiary, `stopped` secondary, `error` error). They outweigh the answer (`kepik.md:18` "tool rows describe reported operations"; `conversations.md:95` "every row looks important").
**Fix:** 40 dp single-line rows, no card, no border: a 2 dp leading status rule (3 dp wide, `tertiary`/`outlineVariant`/`error`), `name` in `labelLarge`, `target` in mono 12 sp truncated, chevron only when output exists. Status as a word, not a pill.

**F27 — The provider error block is six lines of JSON, a billing URL and a request id.**
Full-width `errorContainer`, the loudest object on the screen. "Keep secrets and raw service responses out of user-facing errors" (`content.md:83`).
**Fix:** one line — `The model rejected this request (free-tier limit).` — plus `Details` disclosure and `Copy request id`. Max 2 lines at rest, `bodyMedium`, no full-bleed red.

**F28 — The user bubble's tail is on the wrong side.**
`KepikShapes.Bubble` sets `bottomStart = 6.dp`; the bubble is right-aligned, so the tight corner points away from the speaker. Confirmed in the crop. A tail must square the attached edge (`shape.md:13`).
**Fix:** `topStart 20, topEnd 20, bottomEnd 6, bottomStart 20`.

**F29 — The scroll-to-bottom FAB covers the last message.**
In `review_light_sessions.png` the FAB (`↓ 1`) sits on top of "Relaunch the suba…". Nothing important may be obscured (`interaction.md:75`).
**Fix:** when the FAB is visible, add 56 dp to `contentPadding.bottom`; or dock the FAB to the composer's trailing edge. Verify at the bottom of a 200-message transcript.

**F30 — Separators appear only before user turns.**
A hairline before user turns, nothing before assistant turns, so the reading rhythm is arbitrary (`shape.md:22` gap ownership).
**Fix:** 24 dp space + a 1 dp `outlineVariant` rule **only when the speaker changes**, inset 20 dp, both directions.

**F31 — The header shows the project only.**
`vsllm-hub` — two sessions in one project are indistinguishable. The title must identify the thread (`example.md:64`).
**Fix:** title = derived session title (F9), subtitle = project, no 44 dp monogram in the bar.

**F32 — No timestamps anywhere.**
A transcript without time cannot answer "when did this happen" (`conversations.md:42`).
**Fix:** `12 sp onSurfaceVariant` timestamp at the turn boundary, `18:02`; full date in the accessibility label.

**F33 — The composer is a pill inside a pill.**
Outer 28 dp card, inner 16 dp field, inner border transparent, so the inner radius is invisible and the concentric relationship is wrong (`shape.md:86`: child radius = `max(0, outer − inset)`).
**Fix:** outer 28 dp, field 20 dp with 8 dp inset; or remove the field's shape and let the card own the boundary.

**F34 — "1 queued" is ambiguous.**
`1 queued` above the composer — queued what, by whom?
**Fix:** `1 message waiting` with an accessible name, or a queue icon + count.

**F35 — Three states disagree while loading.**
"Live" pill, enabled composer, and "Loading session…" at once (`interaction.md:28` availability).
**Fix:** disable send until attach completes; the pill reflects the transport, the composer reflects the attach.

### 2.4 Settings (`review_settings.png`, build 06:01 — re-verify on the current build)

**F36 — Design-system jargon in the UI.**
"Dynamic", "Seed", "Sync with PC", "Seed color" are implementation words (`content.md:32`).
**Fix:** `System colors` / `Kepik colors` / `Match my PC`; "Seed color" → "Accent".

**F37 — Six unlabeled 44 dp color circles; selection is color-only.**
No names, no check until selected, no text (`interaction.md:72`).
**Fix:** radio rows with a 24 dp swatch + name + check; or chips with names. Keep 48 dp targets.

**F38 — Four section labels in `primary` plus a `primary` Reconnect button.**
The accent marks navigation *and* the action, so the action stops being the loudest thing (`foundations.md:43`).
**Fix:** section labels `onSurfaceVariant` 12 sp; `primary` only on the one primary action and the selected state.

**F39 — Two Disconnect actions.**
A text button next to Reconnect and a full-width error-outlined button at the bottom (`content.md:35` consolidate).
**Fix:** one destructive row at the bottom, `error` text, no outline.

**F40 — Six dividers turn settings into a form.**
`shape.md:22`: assign the gap to one owner. Dividers + 18 dp gaps + labels make every section equal.
**Fix:** 24 dp section gaps, no dividers, 12 dp internal gaps; keep one divider only above the destructive row.

**F41 — Keep the daemon readout.** `v0.6.0 · protocol kepik.ws.v1` in monospace is the one place the instrument voice is earned. Do not "clean it up".

**F42 — Light mode has no tonal separation.**
Measured page `#E8F5E9`-family vs row `#DFF0E0`-family (ΔL* ≈ 1.5); cards survive only because of their 1 dp outline. The generated containers are 98/96/94/92/90 — 2-tone steps.
**Fix:** widen the steps in `kepikTones` (see §4.3) and drop the outline where the delta is ≥ 4 L*.

---

## 3. The expressive moment: **the night watch**

Kepik Mobile should own **one** signature element, and it should be the thing the PC already owns: the hedgehog.

The desktop draws it as a **dot/oval composition**, not an image: `illustration.rs` positions every feature with `center + (x − 100, y − 64) × s`, using `dot(x, y, r, color)` and `oval(x, y, w, h, color)`. Its eye follows the pointer and its quills lift on hover (`workspace.rs`, `motion.rs::watch_mascot`). That is a specific, owned silhouette — the opposite of a gradient (`foundations.md:42`).

**Build it without stock art**

1. **Port the table, not a bitmap.** A `Canvas` with ~60 lines of `drawCircle` / `drawOval` reproduces the character at any size. Three tonal roles only: body `onPrimaryContainer` at 0.92, quills `onPrimaryContainer`, eye `surface`. Add one `tertiaryContainer` quill accent so it is not monochrome.
2. **Give it a stage, not a glow.** A full-bleed slab: `primaryContainer`, flat fill, height `min(0.44 × h, 380 dp)`, bottom corners 56 dp. A second `secondaryContainer` plane sits behind it, offset 12 dp up/left, at 40 % — two planes, no blur, no gradient, no rotation.
3. **One response, once.** On first frame the quill fan scales 0.86 → 1.0 over 240 ms (`fast spatial` 0.60/800); the slab settles 8 dp (`default spatial` 0.80/380). Nothing loops. At t = 2 s the screen is still. Reduced motion renders the final frame (`motion.md:166`).
4. **Place it twice, never more.** Onboarding (once) and the empty transcript (still, no animation). Never in the sessions list: the list is work, and routine reading stays calm (`foundations.md:46`).
5. **Let the wordmark step back.** `Kepik` in `displaySmall` at the slab's bottom-left, 24 dp above the seam, `onPrimaryContainer`. The silhouette carries identity; the wordmark only names it.

**Why this and not the gradient:** a gradient is a mood with no owner; the hedgehog is a character that already exists in the product, in the same repository, under OFL-compatible code. It also gives the phone a visual link to the PC that a blob cannot.

**Acceptance:** a screenshot at t = 0 and t = 2 s are identical except for the quill fan; `infiniteRepeatable` appears zero times in onboarding; no `Brush.radialGradient` / `verticalGradient` on the onboarding screen; the silhouette is recognizable at 96 dp and at 180 dp.

---

## 4. Design tokens

### 4.1 Type

**Bundle Google Sans Flex.** The desktop already ships `GoogleSansFlex-Body.ttf` (400), `-Medium` (500), `-Bold` (700) and `-Display` (540), with `GoogleSansFlex-OFL.txt`. Copy them to `res/font/` with the license, expose `FontFamily` with `Font(..., FontWeight.Normal/Medium/Bold)` and a display family, and keep `FontFamily.Default` as the last fallback for CJK/emoji. Rationale: "use a recognizable brand face and a legible plain face" (`typography.md:55`); the display face only enters at display/heading sizes (`typography.md:29-51`).

| Role | Face | Weight | Size / line | Tracking |
|---|---|---:|---:|---:|
| displayLarge | Display | 540 | 57 / 64 | −1.0 |
| displayMedium | Display | 540 | 45 / 52 | −0.75 |
| displaySmall | Display | 540 | 36 / 44 | −0.5 |
| headlineLarge | Display | 540 | 32 / 40 | −0.4 |
| headlineMedium | Display | 540 | 28 / 36 | −0.3 |
| headlineSmall | Display | 540 | 24 / 32 | −0.2 |
| titleLarge | Medium | 500 | **20** / 26 | 0 |
| titleMedium | Medium | 500 | 16 / 24 | +0.15 |
| titleSmall | Medium | 500 | 14 / 20 | +0.1 |
| bodyLarge | Body | 400 | 16 / 25 | +0.1 |
| bodyMedium | Body | 400 | 14 / 21 | +0.15 |
| bodySmall | Body | 400 | 12 / 17 | +0.2 |
| labelLarge | Medium | 500 | 13 / 18 | +0.2 |
| labelMedium | Medium | 500 | 12 / 16 | +0.4 |
| labelSmall | Medium | 500 | 11 / 16 | +0.5 |
| overline | Medium | 500 | 11 / 16 | +1.2 |

- Supply **both** members of every emphasized pair; Compose gives them independent defaults (`typography.md:51`).
- At the user's 0.85 scale, 11 sp → 9.35 sp. **Forbid** `labelSmall`/`overline` for required information; minimum 12 sp for metadata, 13 sp for chips and tool names.
- `titleLarge` drops 22 → 20 so model headings (F24) cannot outrank app chrome.

### 4.2 Shape

| Token | Value | Use |
|---|---|---|
| Card | 28 | passive and emphasized cards |
| Row | 20 | list rows, tool rows |
| Field | **20** (not 16) | text fields, inside a 28 dp card |
| Chip | 20 | status chips |
| Sheet | 32 top | bottom sheets |
| Dialog | 32 | dialogs |
| Bubble | `20, 20, 6, 20` | right-aligned user message (F28) |
| Group first / middle / last | `20 20 6 6` / `6` / `6 6 20 20` | grouped rows (`shape.md:69`) |

Press changes **shape, not scale**: card 28 → 20, row 20 → 16, bounds fixed (`motion.md:74`). The current `scale(0.98f)` in `KepikCard` is the generic "card squish"; the desktop presses radius 20 → 8, and the guide asks for shape as feedback.

### 4.3 Color and surfaces

Keep the seed generator. Change two things:

1. **Widen the container steps** in `kepikTones` so tonal layering is visible without borders (`color.md:95-104`):

| Level | Light now → **new** | Dark now → **new** |
|---|---|---|
| lowest | 100 → 100 | 4 → 4 |
| low | 96 → **95** | 10 → **9** |
| container | 94 → **92** | 12 → **13** |
| high | 92 → **88** | 17 → **17** |
| highest | 90 → **84** | 22 → **22** |

Invariant to test in `SeedSchemeTest`: adjacent light containers differ by ≥ 4 L*.

2. **Semantic aliases** so screens stop choosing levels ad hoc: `page = surface`, `row = surfaceContainerLow`, `raised = surfaceContainerHigh`, `overlay = surfaceContainerHighest`, `selected = secondaryContainer`.

**Accent budget.** `primary` appears on exactly one filled action per screen plus the selected state. Not on section labels (F38), not on 3 dp rules (`SectionHeader`), not on repeated discs (F10), not on a permanent pill (F16).

**Measured pairs to fix:** onboarding subtitle 3.17:1 / 2.33:1 (F3). Keep the role tests and add this composited pair.

### 4.4 Spacing

`KepikSpacing` is correct; add semantic names so screens stop inventing margins: `ScreenMargin 20`, `SectionGap 24`, `RowGap 2`, `CardPadding 20`, `ListTop 8`, `ComposerBottom 8`. Every gap has one owner (`shape.md:22`).

### 4.5 Motion

- **Adopt `MaterialExpressiveTheme`.** It exists in the resolved 1.4.0 AAR (`MaterialThemeKt$MaterialExpressiveTheme`, `MotionScheme$ExpressiveMotionSchemeImpl`), gated by `@ExperimentalMaterial3ExpressiveApi`. Wrap the app once with `motionScheme = MotionScheme.expressive()` so stock components (sheet, buttons, switch, chip, ripple) move expressively. The comment in `Motion.kt` claiming it is internal is wrong for 1.4.0; verify with the resolved artifact.
- **Alias** `KepikMotion` to `MaterialTheme.motionScheme.*` and delete the duplicate spring values, or keep them as documented fallbacks. One owner per token (`foundations.md:55`).
- Press: shape interpolation on `fastSpatial` (0.60 / 800) + 10 % state layer on `defaultEffects` (1.0 / 1600).
- List insert/remove: `Modifier.animateItem` on `defaultSpatial` (0.80 / 380), keyed by session id (`motion.md:16`).
- Route Sessions → Session: shared-axis X (24 dp + fade, `slowSpatial` 0.80 / 200) or a container transform via `SharedTransitionLayout`; not the default fade-through (`motion.md:53-58`).
- **One pulse only:** 1200 ms, 0.35 → 1.0, for the single live indicator; delete the 900 ms duplicates (`RunningDot`, `ConnectionPill`).
- **No ambient loops.** A 28 s backdrop drift and a 10 s orb are frames spent on nothing (`motion.md:9`, `motion.md:211`).

---

## 5. What not to do

| Tell | Where it is now | Replace with |
|---|---|---|
| Gradient/glow as identity | `KepikHeroBackdrop` orb + drift; `TonalBackdrop` 28 s drift | flat tonal planes + one silhouette (§3) |
| Marketing headline in a tool | "Your sessions, in your pocket." | orientation: "Connect to your PC" |
| Invented mark beside a real one | 3-bar tile, "KEPIK · MOBILE" | launcher mark or mascot |
| Cards everywhere | 16 session cards, 6 tool cards, error card, notice card | rows + one emphasized surface |
| Chevron on every row | sessions list | none; the row is the target |
| Repeated bright avatars | 16 × 44 dp `primaryContainer` discs | one project identity per group |
| Raw internals in UI | `{"error":…}`, `<system_token>`, `unrecognized daemon event`, `\\?\C:\` | summarized copy + disclosure |
| Design-system jargon | Seed / Dynamic / protocol | System colors / Kepik colors / Accent |
| Color-only selection | 6 unlabeled swatches | labeled radios with a check |
| Centered empty states | `EmptyState` at 70 % height | left-aligned at 1/3 height |
| Duplicate actions and words | two Disconnects; "Not connected" vs "Offline" | one action, one vocabulary |
| Ambient animation | 900/1200/10 000/28 000 ms loops | one 1200 ms live pulse |
| Fake precision | none found | keep it that way |
| Emoji as UI | none found | keep it that way |

---

## 6. Prioritized fix list

### P0 — must fix before showing the user again

| # | Owner | Fix | Acceptance check |
|---|---|---|---|
| 1 | sessions | Real titles from the first user prompt; project+date fallback (F9) | A 16-row capture contains **0** rows reading "Untitled session"; every visible row has a unique title |
| 2 | session | Stop leaking internals: strip `<…>`, drop unknown events, render tables, summarize provider errors (F20–F22, F27) | `adb shell uiautomator dump` contains none of `{"error"`, `<system_token`, `unrecognized daemon event`, `\|---` |
| 3 | theme | Replace the gradient hero with the flat two-plane slab + mascot; delete every ambient loop (F1, F3, F6) | No `radialGradient`/`verticalGradient` in onboarding; 0 `infiniteRepeatable` there; t=0 and t=2 s frames identical; subtitle ≥ 4.5:1 |
| 4 | theme | Bundle Google Sans Flex; map all 15 roles + emphasized pairs (§4.1) | A display heading renders the brand face (glyph `a`/`g` differ from Roboto); `FontFamily.Default` only as fallback |
| 5 | sessions | Row system: no card, no border, no chevron, one project identity, time instead of event count (F10–F13, F17) | No chevron in the list; no "events" string; 10 rows fit without card seams; path uses a middle ellipsis |
| 6 | session | Bubble tail on the trailing side; FAB never covers a message (F28, F29) | The 6 dp corner is bottom-end; at rest the FAB does not overlap any text in a scrolled-to-bottom capture |

### P1 — next pass

| # | Owner | Fix | Acceptance |
|---|---|---|---|
| 7 | theme | `MaterialExpressiveTheme` + motion aliases; press = shape, not scale (§4.5) | A press on a card changes radius 28→20; stock sheet/switch use expressive motion |
| 8 | theme | Widen container steps; drop outlines where ΔL* ≥ 4 (§4.3) | Light-mode rows separate from the page at 100 % zoom without a border |
| 9 | sessions | Search as a 48 dp expanding row; header without the brand overline; Live as a dot (F14–F16) | No filled capsule in the app bar when connected; search expands from its row |
| 10 | sessions | Sticky group headers + project filter chips (F18) | 113 sessions reachable in ≤ 2 taps to any project |
| 11 | session | Tool rows as 40 dp single-line rows, status as a word (F26) | No bordered card in the transcript; 6 tool rows take < 300 dp |
| 12 | session | Transcript type roles, inline code, author label once (F23–F25) | h1 ≤ 20 sp; no filled inline-code block; "Kepik" appears once per turn |
| 13 | sessions | Settings: vocabulary, labeled accents, one Disconnect, accent budget (F36–F40) | No "Seed"/"Dynamic"/"protocol" in visible strings; one destructive action |
| 14 | sessions | Onboarding: fake handle, 3-bar mark, headline copy (F2, F4, F5) | No drag handle on a static panel; no "MOBILE" qualifier |
| 15 | session | Timestamps at turn boundaries (F32) | Every turn shows `HH:mm`; full date in the accessibility label |

### P2 — polish

| # | Owner | Fix | Acceptance |
|---|---|---|---|
| 16 | session | Composer concentric radii, queued copy, loading-state agreement (F33–F35) | Field radius = card radius − inset; one state per fact |
| 17 | sessions | Empty/no-result state, path truncation (F19, F17) | Empty state is left-aligned, not centred |
| 18 | theme | `SectionHeader` 3 dp accent rule → neutral, or remove | No decorative accent rule in lists |
| 19 | theme | One pulse duration everywhere | A single `1200` constant in the codebase |
| 20 | session | Speaker-change separator rhythm (F30) | Dividers appear only when the speaker changes |

---

## 7. Reference composition

### 7.1 Onboarding — ship this

```
┌────────────────────────────────────────┐
│ 06:20                        ▮▮▮ 100%  │  status bar, transparent
│                                        │
│ ╭────────────────────────────────────╮ │  A  slab: primaryContainer, flat,
│ │                                    │ │     bottom corners 56dp, h = 44%
│ │            (night watch)           │ │  B  mascot: 180dp, onPrimaryContainer
│ │                                    │ │     + one tertiaryContainer quill
│ │  Kepik                             │ │  C  wordmark displaySmall
│ ╰────────────────────────────────────╯ │
│ ┌────────────────────────────────────┐ │  D  card overlaps the seam by 24dp
│ │ DAEMON                             │ │     surfaceContainerLow, 28dp, 20dp pad
│ │ Connect to your PC        ● Live   │ │  E  title titleLarge + status dot
│ │ ┌────────────────────────────────┐ │ │  F  field 20dp, 56dp
│ │ │ wss://…                        │ │ │
│ │ └────────────────────────────────┘ │ │
│ │ ( Connect                       →) │ │  G  primary pill 56dp, full width
│ │  ⇅  Use a local daemon (USB)       │ │  H  text button 48dp, 14sp
│ └────────────────────────────────────┘ │
│  Sessions stay on your machine.        │  I  labelMedium onSurfaceVariant
└────────────────────────────────────────┘
```

Reading order: **B** silhouette → **E** title → **G** Connect → **F** URL → **H** USB → **I** privacy.
Quiet: everything else. Nothing loops. The slab is a shape, not a glow.

### 7.2 Sessions — ship this

```
┌────────────────────────────────────────┐
│ Sessions                          113  │  A  title titleLarge + count labelLarge
│ ● Live              ⟳        ⚙         │  B  8dp dot + labelSmall; 48dp icons
│ ┌────────────────────────────────────┐ │
│ │ ⌕  Search sessions                 │ │  C  48dp row, expands on tap
│ └────────────────────────────────────┘ │
│ ▎VSLLM-HUB                        16   │  D  sticky group header, 12sp + count
│ ─────────────────────────────────────  │
│ Relay diagnosis                        │  E  derived title, titleMedium, 2 lines
│ deepseek-v4.1-flash · 18:02        ●   │  F  bodySmall model · time; 6dp run dot
│ ─────────────────────────────────────  │
│ Turnstile audit                        │
│ gpt-6.3-astra · 17:41                  │
│ ─────────────────────────────────────  │
│ Browser extension interference         │
│ kimi-k3.1-pro · 16:58                  │
│                                        │
│           (no FAB: the phone cannot    │
│            start a session)            │
└────────────────────────────────────────┘
```

Reading order: **E** titles → **D** groups → **C** search → **F** metadata → **A** count.
Quiet: connection, counts, paths. No discs, no chevrons, no borders, no filled pills in the bar.

### 7.3 Transcript — the three rules that matter

```
┌────────────────────────────────────────┐
│ ‹  Relay diagnosis                     │  title = session, subtitle = project
│    vsllm-hub · deepseek-v4.1-flash     │  one metadata line, no capsule
│                                        │
│ Kepik · 18:02                          │  author only when it changes
│                                        │
│ The one decisive result                │  h1 titleLarge 20sp, not 24
│                                        │
│ Same Pi, same exit IP, same `/login`   │  inline code: mono + 6% tint
│ page:                                  │
│                                        │
│ ┌ browser ──────────┬ outcome ───────┐ │  table → real rows, never pipes
│ │ without extension │ 18.1 s         │ │
│ │ with extension    │ never completes│ │
│ └───────────────────┴────────────────┘ │
│                                        │
│  ▎exec  pi_relay_diag.sh           ⌄   │  40dp row, 2dp status rule, no card
│  ▎list_dir  scratch                ⌄   │
│                                        │
│                        ( Relaunch … )  │  bubble: tail bottom-end
│                                        │
│  ⚠ Request rejected (free-tier limit)  │  one line + Details
│ ┌────────────────────────────────────┐ │
│ │ Message Kepik…                  →  │ │  one surface, field radius 20
│ └────────────────────────────────────┘ │
└────────────────────────────────────────┘
```

---

## Appendix — measurements and commands

```
adb devices -l                                  # f57729c1, CPH2653
adb shell wm size / wm density                  # 1080x2376, override 360
adb shell settings get system font_scale        # 0.85
adb shell cmd uimode night no|yes               # light-mode spot check, restored
adb exec-out screencap -p > review_*.png
```

| Sample | Value |
|---|---|
| Page (dark) | `#07100A` |
| Session card (dark) | `#08170C` (ΔL* ≈ 1.4 from page) |
| Primary (dark, tone 80) | `#A7D0B0` |
| Onboarding hero patches | `#455941`, `#5B7052`, `#4D5A42`, `#2C3626` |
| Onboarding subtitle | `#99B09E` → **3.17:1** on `#4D5A42`, **2.33:1** on `#5B7052` |
| Onboarding headline | `#D3ECD5` → 5.44:1 on `#515F45` (large text only) |
| Error container (dark) | `#8C1D18` |

Resolved Material 3: `compose-bom 2026.03.01` → `material3 1.4.0`; `MaterialExpressiveTheme` and `MotionScheme` present in `material3.aar` under `@ExperimentalMaterial3ExpressiveApi`.

Captured but not shown here: `review_onboarding.png` (superseded flat page, build 06:01) — kept only to show the trajectory from "wordmark + form card" to "gradient hero". The gradient did not fix the identity problem; it changed its costume.
