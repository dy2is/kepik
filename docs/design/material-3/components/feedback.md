# Feedback, progress and help

[Component finder](README.md) · [Content](../content.md) · [Motion](../motion.md) · [Review](../review.md)

Start with what the system **knows**. A request can be locally queued, accepted, working, interrupted, refused, finished or in an unknown state after disconnection. A short animation cannot settle which one occurred.

| Evidence and need | Candidate | Keep available |
| --- | --- | --- |
| Local input was received | Press or focus state, value update | Visible selection and enabled state |
| A small update belongs to a destination | Badge | Meaning with its owner |
| Waiting briefly with unknown duration | Loading indicator | An accessible description and usable context |
| Work continues with known total or multiple steps | Progress indicator | Value or step, scope and safe cancellation |
| A reversible action completed | Inline change, optional snackbar | Recovery even after the notice closes |
| Input needs correction | Inline error | Entered value, correction and focus path |
| Progress is blocked until a decision | Dialog | Cause, consequence and safe exit |
| An icon needs explanation | Tooltip | Its accessible name independent of the tooltip |

## Badges

[Geometry](https://m3.material.io/components/badges/specs) · [Positioning](https://m3.material.io/components/badges/guidelines) · [Announcements](https://m3.material.io/components/badges/accessibility)

Use a small dot to communicate presence when the exact number has little value. Use a larger badge for a short count when it changes the user’s decision. A common visual reference is 6dp for the dot and 16dp for the large badge height. Anchor it to the prescribed logical corner without covering the symbol. Account for mirroring, number shapes and text scaling.

Keep it part of its destination’s target. Give the owner a meaningful accessible description such as “Inbox, 127 unread”. A compact limit such as “99+” can coexist with the full accessible value. Decide what clears it and whether zero disappears. Reserve disruptive color and announcements for status that merits attention. Avoid meaningless dots that never clear, and avoid announcing every increment in a busy stream.

## Progress indicators

[Track, active segment and stop](https://m3.material.io/components/progress-indicators/specs) · [Placement](https://m3.material.io/components/progress-indicators/guidelines) · [Semantics](https://m3.material.io/components/progress-indicators/accessibility)

Choose linear progress when the spatial extent helps users interpret a task. Circular progress works in compact or local contexts. Use determinate progress when a trustworthy denominator exists. Indeterminate progress indicates continuing activity. Transition from unknown to known when evidence arrives. Never treat elapsed time as a percentage of uncertain model work.

- **Scope.** Attach progress to the owner. One item downloading needs local feedback. A page-level load can use one indicator near the top. Avoid stacking several animations for the same operation.
- **Visual.** Use paired active and track roles, visible separation and the appropriate end treatment. The linear baseline has a 4dp track and can be inset 4dp from the edge. For a button with its own progress, share the action’s ink and follow its compact treatment. Keep label and width steady.
- **Expressive option.** A wavy treatment can emphasize a focal operation if it remains readable. Keep the inactive portion, direction and actual progress understandable as a still. For a long attention-sensitive wait, quiet the movement.
- **Semantics.** Name the task. Expose range and current value when known. Omit a fabricated value when unknown. Announce meaningful milestones and terminal outcomes. Provide a real cancel action only when supported.
- **Transition.** A finished transfer may still need verification or installation. Show the next named phase explicitly. Avoid backtracking to zero without explaining a phase change.

**Example.** A local file copy has 25 of 100 files complete. “25 files copied” is accurate. “25% of bytes copied” needs byte counts. An assistant’s growing word count has no reliable denominator. Showing the words and a stable Stop command can be the best progress treatment.

## Loading indicator

[Default shape](https://m3.material.io/components/loading-indicator/specs) · [Placement and duration](https://m3.material.io/components/loading-indicator/guidelines) · [Labeling](https://m3.material.io/components/loading-indicator/accessibility)

Material’s expressive loading indicator is an indeterminate loop through seven shapes. The reference uses a 48dp area and a 38dp shape container. Smaller or larger variants should follow the placement guidance. A containing surface helps separate pull-to-refresh feedback from the content underneath.

Choose it for brief, focused activity. Reserve its footprint to avoid a layout jump. A short delay before showing a large indicator can avoid a flash if the work settles almost instantly. Reflect acceptance of the original action immediately. On a longer wait, move to a stable status, actual progress or a safe next action.

For an implementation based on paths, normalize the shapes to a common optical center, align winding and corresponding features, and keep the drawable bounds inside the clip with room for overshoot. See [shape morphs](../shape.md) and [spring behavior](../motion.md). A static symbol with a named waiting state can carry the meaning in reduced motion. Stop ticking as soon as the task ends or the indicator becomes invisible. Do not expose each shape as an accessibility event.

## Snackbar

[Specs](https://m3.material.io/components/snackbar/specs) · [Timing and actions](https://m3.material.io/components/snackbar/guidelines) · [Focus and announcements](https://m3.material.io/components/snackbar/accessibility)

Use for a low-priority consequence while the person can continue working. Write the outcome in one or two short lines. Place one surface near the bottom, clear of navigation, the keyboard, the input area and any focused action. Use inverse surface, inverse on-surface and inverse primary for the optional text action. Check the actual composite on hover and focus.

1. Update the original object or its list. Make the outcome recognizable near the cause. Never rely on a disappearing message as the sole record of an important change.
2. Announce once, politely, without moving focus. Let users reach an action by keyboard and leave the notice normally.
3. For a notice without an action, the reference suggests 4–10 seconds depending on platform. Honor platform time preferences. On web, retain an inline equivalent.
4. For a notice with an action, keep a visible way to dismiss and leave the action available until dismissal or replacement. Avoid stacked messages. A later notice can replace one that is obsolete. Define what happens when two actions are both still relevant.
5. On dismissal from the keyboard, return focus to the prior control if it exists. If it disappeared, choose a logical neighbor.

**Worked example.** After a successful archive, show “Conversation archived” with Undo and a separately named close icon. Undo targets the exact archived ID, even after sorting changes. Restoring from the archive is also possible. Only show the notice after persistence succeeds. A write failure keeps the original row visible and explains that the change could not be saved. If the person archives two items, one notice may cover the last action as long as both are recoverable elsewhere.

## Tooltips

[Measurements](https://m3.material.io/components/tooltips/specs) · [Plain and rich](https://m3.material.io/components/tooltips/guidelines) · [Keyboard and dismissal](https://m3.material.io/components/tooltips/accessibility)

Use a plain tooltip for a compact icon label or optional keyboard hint, for example “Search conversations   Ctrl+K”. Keep it brief. A [native rich tooltip](https://developer.android.com/develop/ui/compose/components/tooltip) can add optional explanation or an action. On the web, [ARIA tooltips](https://www.w3.org/WAI/ARIA/apg/patterns/tooltip/) do not take focus. Use a separate interactive surface such as a non-modal dialog for keyboard-accessible actions. Define the entry, Escape and focus return to the anchor. A required warning, path authorization or failure must be readable in the main workflow. Maintain the control’s accessible name if the tooltip never appears.

Show on keyboard focus as well as hover where supported. Provide a touch path for unfamiliar actions. Keep the tooltip near its owner without obscuring it. Where a visible boundary exists, start with the specified 4dp gap and adapt near window edges. Let it stay available while the pointer moves into hoverable content. Support Escape and avoid repeatedly reopening after explicit dismissal. A rich surface must have a clear route back without trapping focus. On web, review [content on hover or focus](https://www.w3.org/WAI/WCAG22/Understanding/content-on-hover-or-focus.html).

## Negative tests

- Disconnect after a provider begins work. The UI can say it lost the connection. It cannot infer whether an external action completed.
- Receive an obsolete success while a replacement request is pending. Keep the pending request intact.
- Disable motion halfway through loading. Keep the waiting state, remove decorative motion and settle the final result once.
- Hide the pointer and mute audio. Confirm that focus, progress, errors and recovery remain discoverable.
- Pause the frame during a transition. No position should suggest one irreversible command while the hit area runs another.
