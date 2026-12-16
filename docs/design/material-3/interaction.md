# Interaction and access

[Guide](README.md) · [Layout](layout.md) · [Color](color.md) · [Content](content.md) · [Component finder](components/README.md)

A pointer rests on **Oslo**. A keyboard user moves to **Kyoto**. **Lima** is still selected. Which city will **Remove selected** affect? If the answer changes with the input device, settle the interaction model before choosing a highlight.

**Scope.** Material describes [inputs](https://m3.material.io/foundations/interaction/inputs), [elements](https://m3.material.io/foundations/designing/elements), [structure](https://m3.material.io/foundations/designing/structure) and [flow](https://m3.material.io/foundations/designing/flow). WCAG levels below refer to web content. [WCAG2ICT](https://www.w3.org/TR/wcag2ict-22/) explains application to non-web software. Use the actual platform accessibility APIs and conventions. The worked behaviors below are product decisions to test.

## Specify the action once

For each action, record the object it acts on, available input methods, permission or precondition, feedback, way to cancel, effect, recovery and destination of focus. Prefer a native control with those behaviors. A custom-painted shape needs the same input handling and semantic representation. Compare [Compose defaults](https://developer.android.com/develop/ui/compose/accessibility/api-defaults) and [gesture abstraction levels](https://developer.android.com/develop/ui/compose/touch-input/pointer-input/understand-gestures).

| Decision | Example contract for moving an item |
| --- | --- |
| Discover | A named **Move** action is available without hovering. Dragging is a shortcut. |
| Target | Bind the item by durable ID. Show its title and destination before committing. A reorder cannot change the subject. |
| Authorize | Recheck eligibility at activation and at the operation boundary. A stale menu, shortcut or assistive action gets the same answer as a tap. |
| Commit | Route equivalent actions to one command. Ignore a duplicate while that operation is pending. A press preview alone changes no data. |
| Report | Keep the item discoverable. Report **Moved Lima to Saved** after confirmation. Announce a failure with a route back to the choice. |
| Recover | Offer **Undo** only if the change can be reversed. If Lima left the list, move focus to the next surviving item, then the previous one, then the list heading. |

### Resolve simultaneous states

Use [Material states](https://m3.material.io/foundations/interaction/states/overview), [applying states](https://m3.material.io/foundations/interaction/states/applying-states) and [state layers](https://m3.material.io/foundations/interaction/states/state-layers). Keep each fact independently observable.

- **Persistent meaning** includes checked, selected, current destination, expanded and invalid. A selected item retains its mark when focus moves. Invalid input keeps its explanation while the person edits.
- **Immediate feedback** includes hover, focus, press and drag. Resolve one transient layer over the persistent base using the component rules. Keep keyboard focus legible independently. See the [layer values and contrast examples](color.md#resolve-the-interaction).
- **Availability** includes enabled, read-only, disabled and pending. A read-only value may still support focus, selection and copy. Give a disabled action a visible reason when the next step is unclear. During a save, block duplicate saves while preserving any valid cancel action.
- **Interruption** clears a transient press on cancellation, lost capture, scrolling or removal. Releasing after the target became unavailable cannot activate it. Track the originating pointer or key. Use [paired interaction events](https://developer.android.com/develop/ui/compose/touch-input/user-interactions/handling-interactions) and check [reversals](motion.md).

## Make the same task reachable

### Size the usable region

Measure actual hit bounds at the current scale. A 24 dp glyph centered in a 48 dp button leaves 12 dp of input padding on every side. Reserve space in layout for that area. Overlapping invisible regions can route a tap to a neighbor. Test edges, gaps and adjacent destructive actions on hardware.

| Context | Starting point and limits |
| --- | --- |
| [Android touch](https://developer.android.com/guide/topics/ui/accessibility/apps) | Aim for at least 48 × 48 dp per target. Recheck custom controls and small icons inside rows. |
| [Apple touch guidance](https://developer.apple.com/videos/play/wwdc2024/10085/) | Start at 44 × 44 pt on iPhone and iPad. Follow native platform guidance for other devices. |
| [Windows touch](https://learn.microsoft.com/en-us/windows/apps/develop/input/guidelines-for-targeting) | Microsoft suggests roughly 7.5 mm square, illustrated by 40 × 40 pixels at 135 PPI and 100% scaling. Use system scaling and control defaults. |
| [Web AA, 2.5.8](https://www.w3.org/WAI/WCAG22/Understanding/target-size-minimum.html) | 24 × 24 CSS px minimum with exceptions for spacing, equivalent controls, inline content, user-agent sizing and essential presentation. [AAA, 2.5.5](https://www.w3.org/WAI/WCAG22/Understanding/target-size-enhanced.html) uses 44 × 44 CSS px with its own exceptions. |

**Spacing check for web AA.** Center a 24 CSS px diameter circle on the bounding box of each undersized target. Each circle must clear every other target and every other undersized target's circle to rely on spacing. Two 16 px square buttons side by side with a 4 px gap have centers 20 px apart. The circles overlap. Enlarge the controls or reserve more space. Evaluate vertical and diagonal neighbors too.

### Pair shortcuts with ordinary operations

[Material gestures](https://m3.material.io/foundations/interaction/gestures) can accelerate frequent actions. Under WCAG, check [path and multipoint input](https://www.w3.org/WAI/WCAG22/Understanding/pointer-gestures.html), [dragging](https://www.w3.org/WAI/WCAG22/Understanding/dragging-movements.html) and [keyboard operation](https://www.w3.org/WAI/WCAG22/Understanding/keyboard.html) separately. A keyboard shortcut alone still leaves a person using one pointer unable to avoid dragging. Review the narrow exceptions for essential operations and platform behavior.

| Shortcut | Single-pointer alternative | Keyboard or assistive route |
| --- | --- | --- |
| Drag to reorder | **Move before…** and choose a destination | Same command, named targets, announce the new position |
| Swipe to archive | Open row actions and choose **Archive** | Focus the row action or use its exposed custom action |
| Pinch to zoom | Zoom buttons and a reset control | Labeled commands and an accessible zoom value |
| Long press or secondary click | Visible **More actions** control | Open with the ordinary activation key |
| Shake to undo | Visible **Undo** | Undo command and an option to disable [motion actuation](https://www.w3.org/WAI/WCAG22/Understanding/motion-actuation.html) |

For ordinary buttons, preview on press and activate on release over the intended target. Let the user slide away to abort. Test press, move out, release, cancellation by the operating system and a scroll beginning inside a control. See [pointer cancellation](https://www.w3.org/WAI/WCAG22/Understanding/pointer-cancellation.html).

## Design keyboard and desktop behavior

Use [Material desktop interaction](https://m3.material.io/foundations/desktop/interaction), the [Windows keyboard guide](https://learn.microsoft.com/en-us/windows/apps/develop/input/keyboard-interactions) and [WAI keyboard patterns](https://www.w3.org/WAI/ARIA/apg/practices/keyboard-interface/). Keep touch, stylus, pointer, switch access and keyboard usable together. A person can [switch input methods](https://www.w3.org/WAI/WCAG22/Understanding/concurrent-input-mechanisms.html) between actions.

1. **Enter and traverse.** Set a meaningful reading and [focus order](https://www.w3.org/WAI/WCAG22/Understanding/focus-order.html). Tab and Shift+Tab move between controls or composite widgets. Within a composite, follow its documented arrow-key model. Provide a way to [skip repeated regions](https://www.w3.org/WAI/WCAG22/Understanding/bypass-blocks.html). Keep reading order and focus aligned after resizing or changing direction.
2. **Activate.** Use native keys. On the web, [buttons](https://www.w3.org/WAI/ARIA/apg/patterns/button/) support Enter and Space. Links follow link behavior. A custom handler that also listens for a generated click can run twice. Count commands in a test.
3. **Protect editing.** Let the editor own text selection, copy, paste, undo, dead keys and input-method composition. Enter may confirm a Japanese candidate. Respect [composition state](https://developer.mozilla.org/en-US/docs/Web/API/KeyboardEvent/isComposing) and test the actual editor. Scope [character shortcuts](https://www.w3.org/WAI/WCAG22/Understanding/character-key-shortcuts.html) to the focused control or allow disabling or remapping. Display the configured shortcut in platform notation.
4. **Open and dismiss.** A [modal dialog](https://www.w3.org/WAI/ARIA/apg/patterns/dialog-modal/) takes focus, keeps traversal inside and blocks background interaction. Focus a heading for long explanatory content or a safe action for an irreversible decision. Provide a visible exit. Escape dismisses the innermost dismissible layer first. Return to the invoker or a logical successor. A nonmodal panel must allow focus to leave. Test for [keyboard traps](https://www.w3.org/WAI/WCAG22/Understanding/no-keyboard-trap.html).
5. **Keep the target visible.** Scroll focused content above sticky bars and the on-screen keyboard. Restore its ID after filtering or virtualization. A new result can update a count without moving the caret. For [hover or focus content](https://www.w3.org/WAI/WCAG22/Understanding/content-on-hover-or-focus.html), support dismissal, moving onto it and keeping it visible while needed. Put interactive choices in an operable surface.

### Check the visible signal

Use [Material contrast guidance](https://m3.material.io/foundations/designing/color-contrast) against the actual background after state layers. Check light, dark, elevated, selected and system high-contrast appearances. Add a check, underline, outline, text or shape wherever [color alone](https://www.w3.org/WAI/WCAG22/Understanding/use-of-color.html) would carry meaning.

- [Web AA text](https://www.w3.org/WAI/WCAG22/Understanding/contrast-minimum.html) needs 4.5 to 1 for ordinary text and 3 to 1 for qualifying large text. [Essential non-text cues](https://www.w3.org/WAI/WCAG22/Understanding/non-text-contrast.html) need 3 to 1 against adjacent colors, subject to exceptions. Test the focus ring on both the selected row and the plain row.
- At AA, provide [visible keyboard focus](https://www.w3.org/WAI/WCAG22/Understanding/focus-visible.html) and keep the focused component [at least partly visible](https://www.w3.org/WAI/WCAG22/Understanding/focus-not-obscured-minimum.html). Aim to show the entire control and ring.
- For a stronger [AAA focus appearance check](https://www.w3.org/WAI/WCAG22/Understanding/focus-appearance.html), compare the **same pixels** before and after focus. A qualifying area changes by at least 3 to 1 and covers at least the area of a 2 CSS px thick perimeter of the unfocused component or subcomponent. A thin glow can fail even on a contrasting background. Check the criterion's user-agent exceptions.

## Keep selection independent of navigation

[Material selection](https://m3.material.io/foundations/interaction/selection) deserves an explicit model. Mark the current destination, focus, chosen items, range anchor and selected text separately. Define what an unmodified action does before adding modifiers.

- **One choice.** A cheap, immediate [tab](https://www.w3.org/WAI/ARIA/apg/patterns/tabs/) can activate on focus. When activation loads a large view, let arrows browse and Enter or Space commit. Avoid an unexpected [context change on focus](https://www.w3.org/WAI/WCAG22/Understanding/on-focus.html).
- **Multiple choices.** Offer a route requiring no held modifier, such as a checkbox per row. Optional Shift range and platform-specific additive selection should agree with that set. A [mixed checkbox](https://www.w3.org/WAI/ARIA/apg/patterns/checkbox/) can summarize partial selection. Specify whether **Select all** means visible, loaded or all matching records.
- **Interactive rows.** A web [listbox](https://www.w3.org/WAI/ARIA/apg/patterns/listbox/) is for options. Use ordinary grouped controls for rows containing links and menus. Choose an [interactive grid](https://www.w3.org/WAI/ARIA/apg/patterns/grid/) when its full navigation model serves the task.

**Worked policy.** Three records are selected. Filtering hides two. Keep all three IDs, show **3 selected, 2 hidden**, offer **Show selected** and name the count on the batch command. A row menu acts on the named row. A batch command acts on the displayed selection. If sorting changes the visible order, reset the range anchor before extending again. If another client removes a record, reconcile the selection and confirm the revised scope before a destructive command.

## Provide a usable accessibility tree

Start with [assistive technology](https://m3.material.io/foundations/overview/assistive-technology) and [name, role and value](https://www.w3.org/WAI/WCAG22/Understanding/name-role-value.html). Inspect the platform tree as well as the drawing. An icon, tooltip and press animation can coexist with an unnamed, unusable control.

| Inspect | Expected behavior |
| --- | --- |
| Structure | Named regions, navigable headings, meaningful item order and one focus stop per independent action. Keep the active item mounted or restore it before exposing focus. |
| Name | Include the [visible label in the accessible name](https://www.w3.org/WAI/WCAG22/Understanding/label-in-name.html), preferably first. A visible **Remove** can be **Remove Lima**. Let the platform announce the role. |
| State and value | Expose selected, checked, expanded, unavailable, progress or validation as appropriate. A toggle named **Mute** keeps its name and changes pressed state. A command that alternates **Mute** and **Unmute** describes the next action. |
| Grouping | A single checkbox and label can share one target. Keep a separate help link independently reachable. Inspect both [merged and unmerged semantics](https://developer.android.com/develop/ui/compose/accessibility/merging-clearing). |
| Updates | Use a concise [status message](https://www.w3.org/WAI/WCAG22/Understanding/status-messages.html) for a meaningful result. Prefer [polite announcements](https://developer.android.com/develop/ui/compose/accessibility/semantics). Reserve interruptions for urgent changes. Keep streaming text readable without announcing every token. |
| Alternatives | Add visible equivalents for tones and haptics, and [text alternatives for images](content.md#describe-images-by-purpose). Allow paste and password managers during [authentication](https://www.w3.org/WAI/WCAG22/Understanding/accessible-authentication-minimum.html). |

### Check the whole task for barriers

- **An interruption mid-form.** Let people review previous answers and reuse valid entries. Avoid asking them to memorize a code shown on a previous screen. Check [redundant entry](https://www.w3.org/WAI/WCAG22/Understanding/redundant-entry.html) and preserve progress safely.
- **A demonstration in a noisy or quiet place.** For a recorded tutorial, provide synchronized [captions](https://www.w3.org/WAI/WCAG22/Understanding/captions-prerecorded.html) including meaningful sounds. Describe essential visual changes in narration or [audio description](https://www.w3.org/WAI/WCAG22/Understanding/audio-description-prerecorded.html). For an [audio-only recording](https://www.w3.org/WAI/WCAG22/Understanding/audio-only-and-video-only-prerecorded.html), offer a transcript.
- **A live feed while reading.** Let the person [pause updates](https://www.w3.org/WAI/WCAG22/Understanding/pause-stop-hide.html), stay at their reading position and jump to new items deliberately. Avoid [flashing content](https://www.w3.org/WAI/WCAG22/Understanding/three-flashes-or-below-threshold.html) even when full motion is enabled.

## Verify with people and devices

Use [co-design](https://m3.material.io/foundations/building-for-all/co-design), [user needs](https://m3.material.io/foundations/building-for-all/user-needs) and [WAI guidance for evaluation](https://www.w3.org/WAI/test-evaluate/involving-users/). Invite participants to define a useful outcome before showing a solution. Offer their usual setup, accessible task materials, breaks and a synthetic dataset. Ask where the design forced extra memory, precision, reach or reading time. Revise with them.

**One repeatable test.** Select Lima, move focus to Kyoto, hover Oslo, filter, activate the batch action, cancel and repeat after a reorder. Record the expected IDs, actual operation count, focused item, accessibility output and recovery. Try these passes.

1. Keyboard only, both traversal directions, nested overlays, lost focus and a long list.
2. Touch and stylus near adjacent targets, then pointer without drag, then voice or switch scanning without hover.
3. Screen reader using browse and control navigation. Try TalkBack on Android, VoiceOver on Apple platforms or Narrator on Windows. Verify names, roles, changes and exit paths. Capture the actual platform, version and combination tested.
4. Magnification, increased contrast, enlarged text, reduced motion, muted sound and a low-height window. Keep the next step visible.
5. [Automated semantics checks and manual testing](https://developer.android.com/guide/topics/ui/accessibility/testing). Disable the action while it is focused, then invoke its shortcut and assistive action. Both must produce zero operations. Record missing coverage alongside results.
