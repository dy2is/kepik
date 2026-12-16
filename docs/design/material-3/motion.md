# Motion

[Field guide](README.md) · [Shape](shape.md) · [Interaction and access](interaction.md) · [Review](review.md)

A person opens a search result while reading a long conversation. Which part should move? Keep the search entry and the reading column recognizable. Reveal the matching turn once. Emphasize that turn locally. Keep the text, the scroll destination and the keyboard focus available when every animation is turned off.

## Decide what movement will explain

Write the starting state, the event, the destination, the element that stays put and what a second input should do. Then choose the smallest visible change that answers the user's question.

| User question | Primary cue | What stays stable | If interrupted |
| --- | --- | --- | --- |
| Did the button register? | Pressed shape and state layer | Label, hit region, focus | A cancelled press relaxes without firing |
| Which option did I select? | Switch thumb travels or one selection marker changes | Row order, checked semantics, track bounds | A second activation changes the target immediately |
| Where did this inspector come from? | Pane emerges from its anchored edge | Selected item and reading position | Close reverses the pane from its current position |
| What changed in this list? | Insert, remove or move the affected item | Other identities and the first visible reading anchor | Coalesce updates by item ID |
| Is the task still running? | One local indicator beside a persistent status label | Stop action and existing results | Replace the status on completion, failure or cancellation |
| What just arrived? | Brief emphasis on newly received text | Earlier paragraphs, selection and copy | Show all received content immediately |

**Practical hierarchy.** Give the change of task or destination the largest movement. Let the input that caused it respond locally. Supporting changes can use color or opacity. If the destination, title, action button, every row and the background all move independently, hold everything except the destination still and review again. Repeating navigation, typing and reading deserve a quieter treatment than a first reveal.

## Choose a scheme, property and speed

**Material guidance.** The [motion physics system](https://m3.material.io/styles/motion/overview/how-it-works) defines a scheme for the product. Expressive gives prominent actions a more visible response. Standard suits frequent utility work with very little rebound. Use one coherent default. Override a region only when the repeated task or physical constraints warrant it. A scheme change can reuse the same semantic roles, such as `md.sys.motion.spring.fast.spatial`.

Choose **spatial** for translation, rotation, size, expansion and rounded corners. Choose **effects** for changes such as tint, state-layer strength and opacity. One component often needs both. A switch can move its thumb and change its track color on separate curves, starting from the same input. Default is a useful first choice. Use fast for a small local change and slow for a large change across much of the viewport. Distance, repetition and the next likely input matter more than the name of the widget.

### Numeric reference

The pairs below are **damping ratio ζ and stiffness k**, in that order, for unit mass and time in seconds. These are the AndroidX Compose Material 3 values in generated token version 41.1.19. Compare the [Expressive tokens](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/tokens/ExpressiveMotionTokens.kt#L21-L33) and [Standard tokens](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/tokens/StandardMotionTokens.kt#L21-L33) with the [Material specs](https://m3.material.io/styles/motion/overview/specs) when targeting another device family. These links pin the revision used for the table.

| Speed | Expressive spatial | Standard spatial | Effects in either scheme | Example pair |
| --- | ---: | ---: | ---: | --- |
| Fast | 0.60, 800 | 0.90, 1400 | 1.00, 3800 | Thumb travel and track tint |
| Default | 0.80, 380 | 0.90, 700 | 1.00, 1600 | Sheet travel and scrim opacity |
| Slow | 0.80, 200 | 0.90, 300 | 1.00, 800 | Full-screen expansion and content replacement |

In Compose, resolve [MotionScheme](https://developer.android.com/reference/kotlin/androidx/compose/material3/MotionScheme) through the theme. For example, use `MaterialTheme.motionScheme.fastSpatialSpec<Float>()` for a small moving element and `fastEffectsSpec<Float>()` for its opacity. Verify which scheme the theme provides. In the [AndroidX theme implementation](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/MaterialTheme.kt#L175-L261), the base theme defaults to Standard and an outer `MaterialExpressiveTheme` defaults to Expressive. Check the version shipped by the application.

- Greater stiffness increases the natural frequency. At fixed ratio and mass, quadrupling stiffness doubles that frequency.
- A ratio below one allows oscillation. One is critical damping. From rest, a critical spring approaches its target monotonically. An incoming velocity can still carry it across a newly chosen target. Bound displayed alpha, progress and color interpolation to their legal ranges.
- For an API with mass `m`, physical stiffness `K` and damping coefficient `c`, use `K = m × k` and `c = 2ζ√(Km)` to preserve the table's timing and damping. At unit mass, Expressive fast spatial corresponds to approximately 33.94 for the coefficient. Passing 0.6 into a coefficient field would produce extreme oscillation.
- A spring has no single duration. Starting speed, travel, the chosen parameters and the stopping thresholds all affect when the renderer can stop. Reserve a fixed timeline for explicitly timed sequences, such as the cadence of a loading indicator.

**Budget for overshoot before drawing.** For a step from rest the first peak above target is `exp(−πζ / √(1−ζ²))` times the travel when `0 < ζ < 1`. Expressive fast spatial peaks near 139 ms at 109.48% of travel. That adds about 1.9 logical units to a 20-unit thumb movement. Expressive default spatial peaks near 269 ms at 101.52%. On a 300-unit panel that extra 4.5 units can rewrap a paragraph. Clip or bound the rendered width and let an interior detail settle freely. Recheck the peak during reversals because the calculation assumes zero initial velocity.

**When only fixed easing is available**, sample an uninterrupted spring from rest to settlement. Include the peak and the return. Map elapsed time to percentages and progress to output values. On the web, [CSS linear()](https://developer.mozilla.org/en-US/docs/Web/CSS/Reference/Values/easing-function/linear) can interpolate between those samples. This works for a predetermined entrance. A sampled curve has no memory of the velocity from an interrupted drag. For direct manipulation, retain a live spring state or regenerate the curve from the current position and velocity.

## Choose the transition by relationship

The [Material Android transition patterns](https://github.com/material-components/material-components-android/blob/master/docs/theming/Motion.md#container-transform) give names to relationships. Choose the relationship first. Apply the current motion scheme separately. Historical transition samples also contain fixed timings that belong to their implementations.

| Relationship | Pattern | How to stage it |
| --- | --- | --- |
| The same object opens into more detail | Container transform | Match stable IDs. Move the bounds, corner treatment and clip together. Exchange interior content as space becomes available. Return to the original item if it still exists. |
| Two steps have an order or depth | [Shared axis](https://github.com/material-components/material-components-android/blob/master/docs/theming/Motion.md#shared-axis) | Keep a common frame. Express forward and back on the same axis in opposite directions. Mirror logical horizontal navigation for RTL. Preserve physical anchors such as the actual edge of a drawer. |
| Two peer destinations replace each other | [Fade through](https://github.com/material-components/material-components-android/blob/master/docs/theming/Motion.md#fade-through) | Clear the outgoing content before the incoming content becomes legible. Keep tabs, toolbar and selected navigation visible. Avoid overlapping two readable paragraphs. |
| A transient surface appears in place | [Fade](https://github.com/material-components/material-components-android/blob/master/docs/theming/Motion.md#fade) | Keep the surrounding page still. Fade the overlay and use a small origin-aware shift when it helps locate the trigger. Dismiss promptly. |
| The user is dragging | Direct manipulation, then settle | Follow the pointer during contact, respect cancellation and transfer release velocity into the settling spring. Convert velocity into the same units as position. |

For a shared image, use the same content key at both ends. For a card that becomes a detail view, the bounds can stay continuous while the contents change. [Compose shared elements and shared bounds](https://developer.android.com/develop/ui/compose/animation/shared-elements) illustrate this distinction. If a virtualized row has disappeared, fall back to a local fade. Never animate a different item from the old row index.

### Choreograph a panel

1. **On input**, acknowledge the trigger once. Commit which panel is open. Install modal input handling and choose a safe initial focus target. Keep the source selection visible behind the scrim.
2. **During entry**, start spatial movement and scrim opacity together. Give the panel a single origin. Measure text at its intended width and reveal it through a clip. Move the interactive bounds with any moving controls.
3. **Inside the panel**, keep the header and close control still. For a deeper page, move the body a short distance along the navigation axis. If the person immediately goes back, reverse from current state or settle directly when another pulse would impede reading.
4. **On dismissal**, retire the outgoing controls from interaction and accessibility navigation. Consume the dismissal event once so it cannot activate the surface underneath. Restore focus to the invoker or a logical successor. Release retained visuals when the exit finishes.

For a changing list, record old bounds by item ID, measure the new layout once, then animate offsets toward zero. Keep hit testing and clipping aligned with visible positions. A long result set should become usable together. Stagger only when the order conveys a real dependency. Never delay a clickable action until a decorative sequence finishes.

## Shape and state layers

The [Expressive button update](https://m3.material.io/components/buttons/overview) uses shape as feedback. Choose a rest silhouette, a pressed silhouette and, for toggles, an unmistakable selected state. Interpolate each corner independently. Keep the label baseline, icon center and target fixed. For grouped controls preserve the outside contour while the inside seams respond. Test the narrowest and widest siblings together.

For a more complex silhouette, match scale, center, winding and corresponding features before morphing. Inspect the midpoint for self-intersections, uneven optical weight and clipping. The [Compose shape guide](https://developer.android.com/develop/ui/compose/graphics/draw/shapes) shows how rounded polygons and morphs can represent this. A corner interpolation is sufficient when only radii change.

Resolve overlapping states deliberately. Persistent selection belongs to the underlying control. Hover, focus and press provide feedback above it. Use one state layer with a defined priority and draw a clear focus indicator independently. Check text contrast at intermediate colors and ensure the ring survives clipping. A quiet press can still feel responsive when the silhouette changes visibly.

## Implement interruption without jumps

A spring state belongs to one property of one stable control. Keep its position, velocity, target, parameters and latest monotonic timestamp. At a new input, advance the previous motion to that instant **before** changing the destination. Carry the updated position and velocity into the next interval. If the gesture reports pixels per second and the state is normalized, divide by the signed travel in pixels. Handle zero travel by snapping.

For unit mass, the displacement `y = position − target` satisfies `y'' + 2ζ√k y' + k y = 0`. The example below solves one interval analytically for the underdamped and critical cases used in the table. It needs no fixed frame rate. The [AndroidX spring simulation](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/animation/animation-core/src/commonMain/kotlin/androidx/compose/animation/core/SpringSimulation.kt) also handles overdamping. [Compose animation customization](https://developer.android.com/develop/ui/compose/animation/customize) explains velocity continuity when a target changes.

### Worked example of an interruptible press

**Kepik adaptation.** A compact button uses one bounded signal for shape and state-layer strength. The critically damped default effects values prevent the radius and ink from rebounding. Material's usual starting point for shape is a spatial spring. Here the shared bounded response deliberately trades rebound for predictability.

This runnable JavaScript uses seconds. It models a 40-unit pill whose radius goes from 20 to 8. The 60 ms minimum visual cue keeps a keyboard activation or a click shorter than one frame visible. The owning control dispatches its action once on an accepted activation. The sampler only returns paint data. A cancelled pointer press sets `held` false without an activation.

```js
function atRest(time, value = 0) {
  return { time, x: value, v: 0, target: value, until: -Infinity }
}

function advance(s, now, ratio, stiffness) {
  const dt = now - s.time
  if (dt < 0 || ratio <= 0 || ratio > 1 || stiffness <= 0) {
    throw new RangeError("Invalid clock or spring")
  }
  const a = ratio * Math.sqrt(stiffness)
  const w = Math.sqrt(stiffness * (1 - ratio * ratio))
  const b = w === 0 ? dt : Math.sin(w * dt) / w
  const c = Math.cos(w * dt)
  const decay = Math.exp(-a * dt)
  const y = s.x - s.target
  const v = s.v
  s.x = s.target + decay * (y * c + (v + a * y) * b)
  s.v = decay * (v * c - (stiffness * y + a * v) * b)
  s.time = now
}

function press(s, now, { held = false, activated = false,
                         enabled = true, motion = true } = {}) {
  if (!motion || !enabled || now < s.time) {
    Object.assign(s, atRest(now, Number(enabled && held)))
  } else {
    advance(s, now, 1, 1600)
    if (activated) s.until = now + 0.060
    s.target = Number(held || now < s.until)
    if (Math.abs(s.x - s.target) < 0.001 && Math.abs(s.v) < 0.02) {
      s.x = s.target
      s.v = 0
    }
  }
  const amount = Math.max(0, Math.min(1, s.x))
  const active = s.x !== s.target || s.v !== 0 || now < s.until
  return { amount, radius: Math.round(20 - 12 * amount), active }
}

const button = atRest(0)
for (const ms of [0, 50, 60, 75, 100, 140, 200, 330]) {
  const frame = press(button, ms / 1000, { activated: ms === 0 })
  console.log(ms, frame.amount.toFixed(3), frame.radius, frame.active)
}
```

| Time | Amount | Radius | What to see |
| ---: | ---: | ---: | --- |
| 0 ms | 0.000 | 20 | The activation is already accepted |
| 50 ms | 0.594 | 13 | The corners visibly tighten |
| 60 ms | 0.692 | 12 | The cue expires and the target changes to zero |
| 75 ms | 0.679 | 12 | The moving shape has reversed smoothly |
| 100 ms | 0.433 | 15 | The pill is returning |
| 140 ms | 0.147 | 18 | Only a small difference remains |
| 200 ms | 0.021 | 20 | Rounded pixels look settled while velocity decays |
| 330 ms | 0.000 | 20 | Both thresholds are met and repainting can stop |

The table includes an exact sample at the deadline. On a frame-driven display, expiration occurs on the first sampled frame at or after 60 ms. For an event-timestamped implementation, split the interval at the deadline. A second press at 100 ms starts near 0.433 with a velocity near −9.99 per second. Restarting at zero would produce a visible snap.

Request another frame while `active` is true. Keep separate state for separate properties. Seed a first appearance from the current logical value unless an entrance is intentional. Discard state for recycled controls. A dropped render frame should advance by real elapsed time. A control that left the view and came back should normally start at rest. For physical coordinates, choose stopping thresholds in visible units and units per second. The example's thresholds apply to normalized progress.

## Status, attention and reduced motion

| Situation | Motion-enabled presentation | Persistent equivalent |
| --- | --- | --- |
| Work with measurable progress | Advance a track from real completed units | Value, total and current operation |
| Work with unknown duration | One localized repeating indicator while work is live | Specific status and an available cancel action |
| A stream of text | Tint only newly arrived graphemes briefly | All received text is immediately readable and copyable |
| An error or blocked operation | End the waiting loop immediately | Explain the failure, preserve input and show the next action |
| Decorative illustration | A restrained response to deliberate interaction | A still illustration |

Use [determinate and indeterminate progress](https://developer.android.com/develop/ui/compose/components/progress) according to the evidence available. A [loading indicator](https://m3.material.io/components/loading-indicator/overview) communicates activity. Never infer a percentage, success or remaining time from its rotation. Announce meaningful [status changes](https://www.w3.org/WAI/WCAG22/Understanding/status-messages.html) through the platform accessibility API. Animation frames should produce no announcements.

**Reduced motion is a complete interaction path.** Respect platform preferences where available and provide an in-product control. On the web use [prefers-reduced-motion](https://www.w3.org/WAI/WCAG22/Techniques/css/C39). When the setting changes during an animation, clear velocity, pulse timers and pending decorative work. Render the current logical state immediately. Keep focus, state labels, progress, selection, reading order and user-controlled scrolling intact. Re-enabling motion should leave the current frame at rest.

[WCAG 2.3.3](https://www.w3.org/WAI/WCAG22/Understanding/animation-from-interactions.html) addresses disabling nonessential interaction-triggered motion at level AAA. [WCAG 2.2.2](https://www.w3.org/WAI/WCAG22/Understanding/pause-stop-hide.html) separately covers automatically moving content shown alongside other content for more than five seconds and has a distinct rule for automatic updates. Check the applicable exceptions and provide pause, stop or hide controls where required. These are web criteria and useful review questions for native applications.

**Keyboard and assistive activation.** Use the platform's semantic button action. Test Enter and Space for [web buttons](https://www.w3.org/WAI/ARIA/apg/patterns/button/), a pointer click and assistive activation separately. Ensure one activation causes one action even when a framework synthesizes a click. Show focus on the first focused frame. Keep it visible throughout movement. Verify Tab, Shift+Tab, Escape and focus restoration with the [modal dialog pattern](https://www.w3.org/WAI/ARIA/apg/patterns/dialog-modal/).

## Read the Kepik implementation

These are **local decisions** in the desktop sources. Treat the values as examples for review.

| Source | Behavior to preserve or reconsider |
| --- | --- |
| [Spring sampler](../../../crates/kepik-desktop/src/design/motion.rs) | `FastSpatial`, `Spatial`, `FastEffects` and `Effects` implement the fast and default Expressive pairs. Slow tokens are absent. `sample` preserves velocity on reversal, bounds effects, resets after a missed widget frame and caps elapsed time at one second. `remaining` describes a one-way entrance from rest. Use `sample` when the destination can change. |
| [Controls](../../../crates/kepik-desktop/src/design.rs) and [corner interpolation](../../../crates/kepik-desktop/src/design/shape.rs) | Hover uses fast effects. One layer resolves 8% hover and 10% press or focus without addition. A focused control also draws a ring. The switch commits immediately, then animates its thumb with fast spatial and constrains the circle to the track. Ordinary 40-unit buttons press toward radius 8, taller buttons at 48 and above toward 12. Stop reverses the silhouette. |
| [Drawer](../../../crates/kepik-desktop/src/chrome.rs) and [dialogs](../../../crates/kepik-desktop/src/panels.rs) | Entry separates default spatial travel from default effects opacity. Exit uses fast effects for both to avoid a secondary bounce. The drawer clamps width and clips a fixed-width child. Dialog entry shifts 24 logical units and changes radius from 16 to 28. Settings depth changes shift the body up to 20 units while its opacity begins at 75% and reaches full strength in 140 ms. Fast backtracking suppresses a repeated pulse. |
| [Waiting indicator](../../../crates/kepik-desktop/src/design/motion.rs) | The four local contours use the 650 ms morph interval and 4,666 ms global rotation period of the [AndroidX loading indicator](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/LoadingIndicator.kt#L706-L707). The [component-specific spring](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/LoadingIndicator.kt#L405-L427) uses 0.6 and 200. This is separate from the six scheme roles. The visible loop requests a repaint after 32 ms and leaves the label in place. |
| [Streaming and work status](../../../crates/kepik-desktop/src/conversation/render/motion.rs) | The live tint settles over 160 ms on grapheme boundaries. A local wave accompanies the working label. Reduced motion clears the tint and freezes the wave. Replaying a journal should never replay its typing animation. |
| [First message](../../../crates/kepik-desktop/src/workspace.rs) | Keep the composer alive as it docks. The welcome illustration exits through a short fade before the first message appears. On return, display the new welcome view without keeping a copy of the previous conversation. |
| [Desktop preferences](../../../crates/kepik-desktop/src/preferences.rs), [system listener](../../../crates/kepik-desktop/src/system_theme.rs) and [Setup](../../../crates/kepik-setup/src/native.rs) | Windows reports [whether animation is enabled](https://learn.microsoft.com/en-us/uwp/api/windows.ui.viewmanagement.uisettings.animationsenabled) and may send [change events](https://learn.microsoft.com/en-us/uwp/api/windows.ui.viewmanagement.uisettings.animationsenabledchanged). Desktop also has an independent reduced motion preference. Either restriction suppresses motion. Setup starts with the client-area setting. WSL samples Windows at launch when interop is available. |

**A rendering trap.** Fading every overlapping primitive can make an opaque illustration look transparent inside. At intermediate opacity a quill behind an animal's face can suddenly show through. On a flat background, composite the opaque illustration first, then blend the background over the completed drawing. On a complex background, fade a grouped layer. Inspect a frame near one-third opacity. Check that the old illustration has no pointer targets or accessibility nodes after the new content takes over.

**An overlap that a still image missed.** At the first accepted turn, the conversation list had two properties changing at once. Its surface entered the screen and its contents changed from rail to drawer. At 67 ms, the compact search icon sat underneath the expanded Ctrl+K hint. The final state looked correct. Decide the destination layout from width and preference before the history exists. Use one reveal for that layout. For intentional rail changes, preserve spatial continuity and give the two contents separate opacity intervals. With a bounded effects sample `x` from zero to one, use `max(0, 1 − 2x)` for the icons and `max(0, 2x − 1)` for the list. Their product must stay zero even during reversals. In this example both reach zero at the midpoint. This split is a local choice for overlapping ink.

## Audit real frames

Combine controlled time with a recording of the rendered application. A clock test catches a velocity discontinuity. A recording catches clipped ink, disappearing labels and a cursor that misses its moving target. [Compose animation tests](https://developer.android.com/develop/ui/compose/animation/testing) illustrate how to control a test clock and account for frame rounding.

1. **Capture a baseline.** Record the window, pointer and visible focus at native resolution. Note display refresh, capture rate, scale, motion preference and build. Try a compact window and a wide one. Show the still frame before the input and after settling.
2. **Inspect at normal speed first.** Can a person tell what changed and where to act next? Then step through the input frame, first visible response, strongest change, reversal and final frame. At 60 frames per second, frames 1, 3, 6, 9, 12 and 18 correspond to approximately 17, 50, 100, 150, 200 and 300 ms. Use actual timestamps for variable-rate recordings.
3. **Measure one property and one invariant.** For a press, log radius while the target bounds stay fixed. For a switch, overlay the thumb against the track and check the new semantic value before arrival. For a drawer, compare wrap points and clip edges. For a dialog, attempt input on a closing control and on the background underneath it.
4. **Interrupt deliberately.** Reverse at 50 ms, skip a 100 ms interval, change direction twice, turn reduced motion on mid-flight, hide and restore the view, resize while moving, and repeat with keyboard alone. Compare samples at equal elapsed time across 30, 60 and 120 Hz when possible.
5. **Observe idle behavior.** Finish, cancel and fail the operation. Scroll the indicator out of view. Check that the animation stops requesting frames when hidden or settled. Separate animation work from unrelated application updates.
6. **Keep the evidence.** Record the event, timestamp, expected state, measured geometry or opacity, action count, focus owner and result. State which inputs, platforms and refresh rates remain untested.

### Diagnose frequent failures

| Symptom | First check | Correction |
| --- | --- | --- |
| A quick click looks inert | Does the down state survive any rendered frame? | Retain a brief paint-only cue after an accepted click. Keep the action immediate. |
| Reversal snaps or stalls | Is a fresh timeline created on every target change? | Advance to the input time and retain position and velocity. |
| Every control seems to bounce | Is fast spatial driving large travel or color? | Put opacity on effects and choose travel speed by scale. Protect hard edges. |
| An unrelated row animates | Is state keyed by visual index or shared across properties? | Key by object ID and property. Clear state on reuse. |
| The dialog shifts twice | Are both the toolkit entrance and a custom reveal active? | Give the transition a single owner and disable the duplicate. |
| Text appears late or moves while being read | Is content queued for a visual sequence? | Show received content immediately. Preserve the reading anchor. |
| A still screen consumes continuous frames | Does a hidden loop or nonzero velocity keep scheduling work? | Gate repaints on visibility and activity. Snap only after both thresholds pass. |

For a focused Kepik check from the repository root, run the following tests. Inspect the reported test names and counts. A zero-match filter supplies no evidence.

```sh
cargo test -p kepik-desktop --locked design::motion::tests
cargo test -p kepik-desktop --locked motion_tests
cargo test -p kepik-desktop --locked switch_commits
cargo test -p kepik-desktop --locked progress_tracks_only_live_work
cargo test -p kepik-desktop --locked first_history_uses_the_destination
cargo test -p kepik-desktop --locked resizing_navigation_never
```

In a disposable copy, replace retained velocity with zero at reversal. The interruption test should fail. As a second negative control, keep the indicator moving with reduced motion enabled. The still-shape test should detect the change. Restore both guards and repeat the original checks.
