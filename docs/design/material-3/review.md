# Review, test and hand off a Material interface

[Guide](README.md) · [Kepik mapping](kepik.md) · [Source index](sources.md)

A review should leave enough evidence for another person to repeat a decision. Separate the design intent, simulated interactions, observed implementation, measurements and user feedback. This is a practical review protocol. The thresholds and breakpoints that are specific to Kepik are identified below.

## A ten-minute first pass

Start with a populated screen someone else has prepared. Name the task without naming a control. For example, “Find the question about the calendar shortcut, then take your unfinished answer to the right folder.” Watch the first click and the first unexpected state. Give the same task to an independent reviewer without the implementation story.

| Question | Strong evidence | Change to try when it fails |
| --- | --- | --- |
| Can a new person start? | They can type immediately, identify the next step and tell whether the app can currently read files. | Remove an unrelated prerequisite. Show a short, contextual action near the composer. |
| Can they identify the main action? | At thumbnail size, location and visual weight suggest the next action. At full size the label confirms it. | Remove competing filled actions. Group related controls. Make the intended action easier to reach. |
| Can they tell what changed? | Selection survives pointer exit. The result remains interpretable in grayscale. A completed action has a visible consequence. | Add a persistent shape, text or marker. Tie the transition to the actual state change. |
| Can they leave and recover? | Escape returns to a meaningful target. A failed operation preserves input. Undo reverses the advertised action. | Keep identity, text and focus with the object. Explain irreversible consequences before a decision. |
| Can they use it for an hour? | Reading stays calm, scrolling is predictable, progress settles and the idle screen does not demand attention. | Reserve movement for actions, changes of place and a genuine wait. Remove unnecessary animation and repeated explanations. |

### Look for generic output

Hide the logo. If the screen could equally well be a finance dashboard, a recipe app or a chat client, identify which parts actually represent the user's work. Generic greetings, summary cards without decisions, unrelated badges, repeated action colors, an icon for every sentence and simulated activity all deserve scrutiny. A feature earns space by changing what a person can understand or do. Visual trends alone are weak evidence about how an interface was made.

- Cross out every label that repeats visible information. Restore anything needed for accessibility, scope, consequence or disambiguation.
- Trace each visible count, status and permission to its owner. A progress number must describe measured progress. An animated operation must settle after its owner stops.
- Inspect a long conversation alongside the empty welcome. Keep the distinctive illustration if it helps recognition. Move recurring decoration away from the work.
- Compare alternatives with identical content, zoom, typography, errors and tasks. A polished empty state and a cramped populated state should never be compared as equivalents.
- Record the first wrong assumption and how to falsify the proposed fix. See [foundations](foundations.md) for the design rationale and [conversation research](conversations.md) for evidence and limits.

## Evidence by layer

| Layer | What to exercise | What it can establish | What still requires another check |
| --- | --- | --- | --- |
| Token or function | Resolved roles, measured pairs, shape interpolation, text matching, stale identities | The function's invariants and edge cases | Real compositing, clipping and operating-system behavior |
| App frame | Drive the actual update loop. Send input and read accessible nodes, focus and issued requests. | Input, state changes and exposed semantics in the harness | Narrator or another screen reader speaking on the target device |
| Recorded render | Render the real widgets and fonts with deterministic example data, using a recorded time base. | Geometry, state visibility and sampled transitions | Hardware frame pacing, server latency and user comprehension |
| Service integration | Launch a matching daemon in a temporary home. Use a disposable workspace and local provider fixture. Restart and reattach. | Protocol, state persistence and effects exercised by the fixture | An actual remote provider, billing, network behavior and private data |
| Native device | Run a packaged build on the target system. Resize, change scale, use real input methods and accessibility tools. | Platform integration observed on that device | Other platforms and other users |
| User study | Observe consented participants doing the same tasks on comparable designs. | Their behavior and explanations under those conditions | Population-wide claims from a small convenience sample |

### Test matrix

1. **Sizes.** Exercise the smallest supported window, both sides of each layout breakpoint and a large display. Kepik examples in logical points are 460 × 530, widths 599, 600, 839, 840, 1120, 1200 and 1600. Repeat while typing, searching and viewing a confirmation. Exercise zoom, OS text scale, long paths and at least one remote display configuration where available.
2. **Appearance.** Try light, dark and a system change while open. In Kepik check ten [styles](color.md), standard, medium and high contrast, a near-gray seed, near-black, near-white and vivid hues. For CMF compare one source, two different sources and repeated sources. Sample normal, hover, pressed, selected and focused states on the surface that will actually be painted. Check brand marks, code and image content separately.
3. **Language and text.** Test English and French in Kepik. Try a three-line localized label, URLs, combining characters, emoji sequences, a 200-character unbroken word, a path with the same prefix as a neighboring path and a multiline paste. A multilingual product also needs real bidirectional layout and shaping tests. Do not claim a locale because a sample glyph renders.
4. **Input and assistive use.** Try pointer, keyboard, touch where supported and assistive activation. Traverse in both directions. Inspect name, role, value, disabled status, group, error and the actual focus node. Verify the focus indicator on each background. Check that a touch target belongs to exactly one command. See [Interaction](interaction.md).
5. **Motion.** Try normal and reduced motion, slowing time only for inspection. Reverse changes mid-flight. Test single-frame updates, a long pause and an interrupted stream. Check the first and last frame, not just the midpoint.
6. **Data.** Use zero, one and a thousand synthetic conversations, duplicate names, old pins, archived items, missing folders, incomplete pages, expired cursors and delayed replies. Exercise a fresh install and an older preference file. Include two windows with concurrent changes.
7. **Failure.** Disconnect during submission, scope change, search and generation. Delay an acknowledgement. Deny a folder. Cancel a pending operation. Restart with an interrupted thread. Check all input and focus again. Ensure a retry cannot silently repeat an effect or increase authority.

### A motion review that can find defects

Record the event that caused each change. At 60 frames per second preserve at least one rest frame, the first changed frame, the fastest part, a reversal, the last perceptible change and a settled frame. Inspect at playback speed, then sample the active portion densely. Observe the whole composition as well as a cropped control. Track the location of one edge against time. If the renderer is driven by simulated time, call the result a 60 Hz simulation. Do not infer a 60 fps performance result.

| Observation | Diagnostic step |
| --- | --- |
| A dialog flashes different content during exit | Compare the content ID during close with the interactive state ID. Retain the outgoing visual while releasing its input. |
| An inline result jumps | Compare line wrapping before and after the animation. Check actual text metrics, baseline, width and stable row IDs. |
| A hover shape feels elastic but the next click misses | Draw the allocated and painted rectangles. Check the event target at the midpoint and the endpoints. |
| Rapid backtracking produces a hitch | Sample position and velocity immediately before and after reversal. Check duplicate update passes and delayed timers. |
| A reduced-motion user cannot see a change | Inspect the final frame alone. Preserve a clear selected state, status, focus destination and description. |

For a trace, save the platform, scale, viewport in logical points and physical pixels, sample interval, sequence of actions, animation preference, provider source, timestamps and any failure frames. Prefer fabricated messages over recorded private histories. See the [spring reference and example](motion.md).

## Repeatable Kepik checks

Use the repository's [current commands](../../../CLAUDE.md) as the authority. Run the acceptance sequence in WSL as `marty`. These are instructions for a run. Their presence here is not a result.

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --locked --no-fail-fast
cargo build --workspace --release --locked
```

For faster iteration on an isolated checkout use the appropriate subset.

```bash
cargo test --locked -p kepik-desktop -p kepik-setup
cargo test --locked -p kepik-desktop design::color::tests
cargo test --locked -p kepik-desktop library::tests::window
cargo test --locked -p kepik-desktop conversation::delivery
cargo test --locked -p kepik-daemon --lib daemon::settings::library
cargo test --locked -p kepik-daemon --lib folderless
cargo test --locked -p kepik-core --lib folderless
cargo build --locked -p kepik-daemon
KEPIK_DESKTOP_TEST_DAEMON="${CARGO_TARGET_DIR:-$PWD/target}/debug/kepik-daemon" \
  cargo test -p kepik-desktop --locked owned_daemon -- --ignored --nocapture
```

Inspect the matching test count. A filter that selected zero tests provides no evidence. The last line opts into sibling-daemon fixtures. Do not silently include unrelated ignored tests. See [Desktop](../../DESKTOP.md) for shortcuts and product decisions.

### Negative controls

Use a disposable copy of the exact source under test, outside a collaborator's working files. Run the focused test as written, remove one protection at a time, repeat the same command, and verify that the intended assertion fails. A build error, panic in setup, unrelated failure or missing test is inconclusive. Restore the exact file bytes and rerun. Keep the command, mutation, failure name and exit status with the evidence.

| Protection | Example temporary change | Expected test evidence |
| --- | --- | --- |
| Preserve a draft on uncertain delivery | Ignore the delivery status while retaining the other identity checks. | A fixture with an indeterminate delivery loses its draft. |
| Match the approved scope | Accept any path as a project identity. | A neighboring folder is accepted incorrectly. |
| Search accurately | Replace the highlighted cursor with the first result for Enter. | Keyboard navigation opens a different thread from the accessible selection. |
| Keep two CMF inputs | Ignore the optional second input. | Tertiary no longer changes with the chosen accent. |
| Distinguish highlights | Always use primary container behind matching text. | At least one tested selected surface loses the necessary boundary. |

### Handoff record

```text
Task and expected first action
Version, commit, OS, locale, motion setting, scale, data source
Observed initial state, action, result and owner
Paths to pictures or recording with exact timestamps
Command, exit status, selected count, failures and relevant output
Negative control and its specific failed assertion
Any simulated input, uncertain claim or missing device check
Decision, remaining risk and next owner
```

Make the record useful after a context reset. Keep it outside tracked source when it includes local evidence. Never include a real journal, secret, personal file path, connection identifier or user message in a shared fixture. Update the [appropriate chapter](README.md) when a decision changes.
