# Actions and emphasis

[Component finder](README.md) · [Shape](../shape.md) · [Motion](../motion.md) · [State and input](../interaction.md)

A button promises a consequence. Give it a verb, a scope and a result. Decide which consequence matters most **in this state**. A screen can have many useful actions with one visually obvious next step. A prominent action can move from “Choose account” to “Send” to “Stop” without moving the editor.

## Buttons

[Family comparison](https://m3.material.io/components/all-buttons) · [Sizes and tokens](https://m3.material.io/components/buttons/specs) · [Use](https://m3.material.io/components/buttons/guidelines) · [Access](https://m3.material.io/components/buttons/accessibility)

| Intent | First candidate | Resting relationship |
| --- | --- | --- |
| Complete the main task | Filled | Primary with on-primary |
| Important alternative | Filled tonal | Secondary container with its on-color |
| Medium emphasis on a busy or patterned background | Elevated | A low container, primary label and the specified shadow |
| Secondary decision requiring a boundary | Outlined | A transparent container, primary label and visible outline |
| Optional, local or dialog action | Text | Primary text on the actual parent surface |

Use the same hierarchy for remote, local and destructive tasks. Reserve destructive color for consequences. A reversible stop may be more intelligible as a distinct square stop icon and label in the existing action position. Use a button for commands, a link for navigation to a resource, a toggle for a persistent state. Make an unavailable action understandable even if it cannot receive focus.

### Expressive geometry

In the default density, common buttons have five nominal size classes. These are starting dimensions in dp. Always recheck the selected family and implementation version. A component’s **painted height** and its **interaction area** are independent.

| Size | Height | Resting radius for square style | Pressed radius | Inner corner for a connected round group |
| --- | ---: | ---: | ---: | ---: |
| XS | 32 | 12 | 8 | 4 |
| S | 40 | 12 | 8 | 8 |
| M | 56 | 16 | 12 | 8 |
| L | 96 | 28 | 16 | 16 |
| XL | 136 | 28 | 16 | 20 |

The round style starts at full rounding. A square style still has rounded corners. Choose the size from reading distance, hierarchy and available space. Use the specified type and icon sizes for that class. A wide label primarily needs horizontal room. For small painted sizes, extend the active area toward at least 48 × 48 in touch contexts. Never overlap neighboring targets to reach that number. Keep both padding and targets usable with magnification.

### Content inside a common button

Use the [AndroidX measurements](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/tokens/MeasurementTokens.kt) and size-specific token files from the same revision. Distances below are dp for leading icons in a left-to-right layout. Label names are [type roles](../typography.md). The outline column applies to an outlined style.

| Size | Label | Icon | Gap to label | Each horizontal inset | Outline |
| --- | --- | ---: | ---: | ---: | ---: |
| [XS](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/tokens/ButtonXSmallTokens.kt) | Label Large | 20 | 4 | 12 | 1 |
| [S](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/tokens/ButtonSmallTokens.kt) | Label Large | 20 | 8 | 16 | 1 |
| [M](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/tokens/ButtonMediumTokens.kt) | Title Medium | 24 | 8 | 24 | 1 |
| [L](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/tokens/ButtonLargeTokens.kt) | Headline Small | 32 | 12 | 48 | 2 |
| [XL](https://github.com/androidx/androidx/blob/dbf22052e19d295ff062b59c100e7a8f41626f32/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/tokens/ButtonXLargeTokens.kt) | Headline Large | 40 | 16 | 64 | 3 |

A medium button with a 91 dp label and an icon needs 24 + 24 + 8 + 91 + 24 = 171 dp before additional minimum constraints. Without the icon, remove its gap as well. Verify the chosen library's content padding and any optical adjustments in the actual layout.

**Worked example.** For a confirm action, measure “Add folder” and its translation in the actual label face, add horizontal padding and reserve a separate cancel target. When these no longer fit, stack or reflow. Let the title and path grow. A crop that makes “Close account” and “Close account settings” identical is a functional bug.

### Action lifecycle

```text
ready + activate       -> pending(request id), consume activation once
pending + repeat       -> ignore, keep keyboard orientation
pending + matching ok  -> integrate the confirmed result, expose its destination
pending + refusal      -> preserve input, explain and re-enable a safe action
pending + unknown      -> reconcile before inviting a second side effect
any + stale response   -> leave the newer state alone
```

Keep the target stable while the shape responds. Separate pointer-down feedback from activation on release. Sliding off should cancel the click. Enter or Space and assistive activation must reach the same action once. Provide a visible keyboard ring independent of hover. A bounded loading indicator can replace an icon while retaining the accessible label, busy state and width.

## Icon buttons

[Variants, widths and sizes](https://m3.material.io/components/icon-buttons/specs) · [Guidance](https://m3.material.io/components/icon-buttons/guidelines) · [Semantics](https://m3.material.io/components/icon-buttons/accessibility)

- Start with a standard icon button for routine commands inside an app bar. Increase container emphasis when a stronger relationship is needed. Use a visible name for infrequent, ambiguous or consequential actions.
- For a stable toggle such as pin, expose its pressed state and give a consistent name. Filled versus outlined artwork, a shape change or a persistent marker can supplement the state. For a changing command such as Play → Pause, update its announced action. Do not mix the two naming contracts.
- Choose narrow, default or wide proportions to fit a row. Keep optical weight and target size independent. A 24-unit symbol can sit in a 40-unit state layer and a 48-unit target.
- Keep the text alternative and tooltip localized. Announce “Search conversations” rather than the icon identifier. Add the shortcut as a hint without requiring memorization. A close icon needs a clear owner when several panes are open.

**Test.** Inspect the accessibility tree. One name, one action, one focus stop. Check that the icon font did not become the spoken label. Verify hover and focus on light, dark and monochrome surfaces.

## Button groups

[Group geometry](https://m3.material.io/components/button-groups/specs) · [Behaviors](https://m3.material.io/components/button-groups/guidelines) · [Keyboard](https://m3.material.io/components/button-groups/accessibility)

| Standard | Connected |
| --- | --- |
| A collection of peer commands. Adjacent buttons can give up a little visual width to an expanding pressed neighbor. | A tightly related set such as views, sort order or filters. Keep neighboring geometry stable as the active segment changes. |
| Keep outer bounds, label position and target assignment steady. | Use a shared outer silhouette, distinct seams and a persistent selection cue. |
| Start with the same size class and compatible shapes. If the row overflows, preserve order and offer reachable overflow actions. | Keep the complete choice set discoverable. Collapse into another selection component if labels cease to fit. |

In a connected group, start with a 2dp seam. Apply outer corners only on the two outside edges and inner corners on facing edges. For a selected segment, the shape can shift toward round while the surrounding group remains legible. Press and selection are separate state inputs. A selected item can still have hover, focus and press feedback. Interpolate from the **current** corners after interruption.

**Example.** A contrast setting contains Standard, Medium and High. Save exactly one value. Expose a named single-selection group, a physical checkmark, a selected container and a separate focus indication. The first arrow key changes the active value according to the host convention. If a translation needs two lines, grow the entire row together or switch to stacked rows. The color previews for ten different schemes require a different layout. A single row of ten segments would make comparison and keyboard use difficult.

## Split button

[Anatomy](https://m3.material.io/components/split-button/specs) · [Usage](https://m3.material.io/components/split-button/guidelines) · [Focus](https://m3.material.io/components/split-button/accessibility)

The leading part performs a specific, safe, predictable main action. The trailing expand control opens related alternatives and exposes whether the menu is open. Give each a name and a separate hit area. Keep their geometry visibly related. Opening the menu cannot run the main action. Closing it restores focus to the trigger. If the main action changes based on the last choice, update its label before the next activation.

**Example.** “Export PDF” plus a trailing “Other export formats” control works if PDF is the common choice. A send button with an adjacent menu that silently changes who receives the message requires a separate, persistent destination indicator.

## Floating action button

[Styles](https://m3.material.io/components/floating-action-button/specs) · [Placement](https://m3.material.io/components/floating-action-button/guidelines) · [Access](https://m3.material.io/components/floating-action-button/accessibility)

Choose a FAB for a positive action that belongs to the whole destination. Its spatial prominence survives scrolling. Start from the medium option and check the placement for the actual breakpoint. Keep it away from navigation targets, text selection and system insets. At the end of a scroll, the last item and its focus indicator must be fully reachable. Do not attach notifications to it. A repeated action in every row belongs to the row.

## Extended FAB

[Anatomy](https://m3.material.io/components/extended-fab/specs) · [Behavior](https://m3.material.io/components/extended-fab/guidelines) · [Access](https://m3.material.io/components/extended-fab/accessibility)

Use an extended FAB when the verb benefits from a label. Reserve space for the actual translation. An expanded side rail may carry “New conversation”. The collapsed presentation can show the same glyph on a contained target. Keep the same action, accessible name, focus and keyboard shortcut across the transition. Collapse the label only when the icon remains recognizable. A second prominent shortcut for the same action next to it usually adds noise.

## FAB menu

[Geometry](https://m3.material.io/components/fab-menu/specs) · [Grouping](https://m3.material.io/components/fab-menu/guidelines) · [Initial focus](https://m3.material.io/components/fab-menu/accessibility)

Use when one frequent action has two to six closely related methods. A single Create control may reveal Note, Drawing and Recording. Name each method. The trigger turns into a close control. The reference uses a 56dp close control, 16dp margins and a suggested 4dp gap to the menu. Start focus at close, permit movement through all actions and support Back or Escape. Return to the trigger on cancellation. In reduced motion, show the complete expanded set immediately. Avoid a disconnected list of settings, links and unrelated commands.

## Segmented buttons

[Legacy behavior](https://m3.material.io/components/segmented-buttons/guidelines) · [Migration target](https://m3.material.io/components/button-groups/guidelines)

During an Expressive update, migrate comparable controls to a connected group. Preserve whether one, none or several options can be selected. Retain the option order, stored identifiers, disabled reasons, keyboard movement, focus and automation names. A painted divider between old segments can give way to a narrow seam without changing the saved value.

## Toolbars

[Variants](https://m3.material.io/components/toolbars/specs) · [Placement](https://m3.material.io/components/toolbars/guidelines) · [Input](https://m3.material.io/components/toolbars/accessibility)

Use docked or floating toolbars for a stable set of frequently used commands near the working area. A horizontal or vertical floating group can follow the available geometry. Group by function, show selected values persistently, put rare commands in an overflow menu, and keep a way to restore a hidden toolbar. A destination switcher belongs to navigation.

For text selection, preserve the selected range while keyboard focus moves through the toolbar. On smaller windows, check that the keyboard, system gestures, contextual menu and toolbar can coexist. Include one-click alternatives to drag, a predictable way back to the editor and an explicit end to transient selection. Repeated speech announcements from every incremental selection change can make the control unusable.

## Final checks

Change density, zoom and translation. Test an action on the seam between two buttons. Cancel a drag off target. Hold Space and release. Interrupt a press with a menu. Switch between pointer and keyboard while the selection remains visible. Verify that a disabled command and its shortcut cannot perform work, then inspect one actual request and its confirmed result.
