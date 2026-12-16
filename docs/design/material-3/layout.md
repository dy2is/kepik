# Adaptive layout and navigation

[Guide](README.md) · [Spacing](shape.md) · [Navigation components](components/navigation.md) · [Interaction](interaction.md)

Start with the **window class** the platform reports for the current app window. Use it for broad layout choices. Separately measure the usable content area after accounting for the space already taken by system controls, insets, the keyboard and app chrome. Handle split screen, zoom and resizable windows. A desktop app may be compact. A foldable device may have two separated usable regions. Keep orientation, input, window height and occlusion as independent inputs. Use density-independent units for layout and scalable type for text. Convert through the platform once at the rendering boundary.

## Choose a canonical relationship

| User task | Structure | Compact behavior | Wide behavior |
| --- | --- | --- | --- |
| Identify a record, inspect it and compare others | [List–detail](https://m3.material.io/foundations/layout/canonical-examples/list-detail) | Navigate from list to detail. Back returns to the same selection and position. | List remains actionable next to detail. Make the current item clear even without hover. |
| Work on an object with optional assistance | [Supporting pane](https://m3.material.io/foundations/layout/canonical-examples/supporting-pane) | Provide an explicit entry to context, a separate destination or an appropriate sheet. Keep the primary task resumable. | Give the main task priority. A secondary pane can hold an inspector, reference or discussion. |
| Browse many independently useful items | [Feed](https://m3.material.io/foundations/layout/canonical-examples/feed) | Use one ordered stream with strong titles. | Add columns when items stay readable. Preserve logical order for keyboard and assistive technology. |
| Read, watch or edit one dense object | [Single pane](https://m3.material.io/foundations/layout/scaffold/panes) | Reflow actions and content. Keep controls within reach. | Cap prose or form width and center the work area. A canvas can use more room than a paragraph. |

Ask whether the leading surface is **navigation**, a **collection**, or **context**. A rail switches destinations. A list selects records. A toolbar operates on the visible object. A side sheet adds context. Combining two functions in one surface may save room, but keep the labels, selected state and focus order specific to each function. A search result is a record. A folder grant is an action. Neither needs its own top-level app mode.

See the [canonical examples](https://m3.material.io/foundations/layout/canonical-examples), [anatomy of layout](https://m3.material.io/foundations/layout/layout-overview/parts-of-layout) and [adaptive design](https://m3.material.io/foundations/layout/layout-overview/adaptive-design).

## Start with the Material window classes

Use the table as design defaults, then verify the minimum usable width of real content. Values are dp. Margins refer to leading and trailing layout edges. A component can have its own protected padding inside those margins. Avoid counting the same inset three times.

| Available width | Default starting geometry | Practical decision |
| --- | --- | --- |
| [Compact](https://m3.material.io/foundations/layout/breakpoints/compact), w < 600 | 16 outer margin | Prefer one pane. Use an appropriate compact destination switcher or navigation action. A search task can take the screen. |
| [Medium](https://m3.material.io/foundations/layout/breakpoints/medium), 600 ≤ w < 840 | 24 margin and gap | A rail and one work pane often suffice. For two equal panes, start with a centered split. Make a larger task reachable if the split becomes impractical. |
| [Expanded](https://m3.material.io/foundations/layout/breakpoints/expanded), 840 ≤ w < 1200 | 24 margin and gap, 360 fixed pane | Prefer two panes where the relationship helps. A split can center its separator, including leading navigation in the first half. |
| [Large](https://m3.material.io/foundations/layout/breakpoints/large-extra-large), 1200 ≤ w < 1600 | 24 margin and gap, 412 fixed pane | Give persistent context room while capping reading width. Consider an expanded rail. |
| [Extra large](https://m3.material.io/foundations/layout/breakpoints/large-extra-large), w ≥ 1600 | Same 24 and 412 starting values | Two panes still work. Add a third only for a meaningful supporting task. A standard side sheet has its own 400 default maximum. |

On Android also classify height separately. Compact is h < 480, medium is 480 ≤ h < 900 and expanded is h ≥ 900 dp. For Compose Adaptive 1.3.0 and later, [currentWindowAdaptiveInfoV2](https://developer.android.com/reference/kotlin/androidx/compose/material3/adaptive/currentWindowAdaptiveInfoV2.composable) includes large and extra-large by default. Use `currentWindowAdaptiveInfoV2().windowSizeClass`. On 1.2.x use [the earlier overload](https://developer.android.com/reference/kotlin/androidx/compose/material3/adaptive/currentWindowAdaptiveInfo.composable) with `currentWindowAdaptiveInfo(supportLargeAndXLargeWidth = true).windowSizeClass`. Its default omits the two largest classes and 1.3.0 deprecates it. [Android window classes](https://developer.android.com/develop/ui/compose/layouts/adaptive/use-window-size-classes)

**Wide and short.** An 840 × 420 window has expanded width and compact height. Reserve the actual bottom area for the keyboard and avoid tall fixed headers. Keep the primary action reachable. Make the detail scrollable. When the scaffold already owns a system inset, consume the padding appropriately so descendants can add only the remaining space. Test keyboard opening and closing, including when a text field sits at the very bottom. [Compose inset ownership](https://developer.android.com/develop/ui/compose/system/insets-ui#inset-consumption)

**Worked example.** At 1120, a 360 fixed collection, two 24 outer margins and a 24 gap leave 688 for the detail. At 840 they leave 408. If a standalone rail costs another 80 and the editor requires 400, that design fails at the smaller width. Combine the navigation actions with the collection, collapse secondary navigation or show one pane. Shrinking text until a row fits would undermine the user's size preference.

For adjustable panes, constrain the split by both minimums. Clamp the remembered split after a resize. Preserve the user's preferred split for the next window large enough to use it. With an occluding hinge, place the split in the physical gap when possible and keep the active control wholly on one side.

## Design the scaffold

- **[Bars](https://m3.material.io/foundations/layout/scaffold/bars)** orient the person and expose relevant actions. Keep platform window controls and a real draggable region on desktop. Never put a hit target over a resize edge or double-click maximize region.
- **[Rails](https://m3.material.io/foundations/layout/scaffold/rails)** provide persistent access at suitable widths. Keep their side stable across related views. Use a discoverable menu affordance to expand, and a distinct affordance to collapse. Preserve the current destination as the rail changes.
- **[Panes](https://m3.material.io/foundations/layout/scaffold/panes)** contain work. A pane can scroll independently. Keep the composer, selection, supporting controls and loading state aligned with the pane they affect.
- **[Spacing](https://m3.material.io/foundations/layout/grids-spacing/spacing)** communicates relationships. Keep a few consistent global alignment lines for title, body, actions and supporting information. A [grid](https://m3.material.io/foundations/layout/grids-spacing/grids) coordinates those lines. Allow photos and illustrations to break the rhythm deliberately.
- **[Density](https://m3.material.io/foundations/layout/grids-spacing/density)** changes what fits and how quickly it can be scanned. First remove duplicate metadata and low-value margins. Offer a deliberate density preference if needed. Avoid silently shrinking hit targets because a window is small.

### Resize without losing the task

Store the document state separately from the geometry. Use stable IDs across a compact screen and a wide pane. When a parent view changes, resolve the new layout from state, then reveal the existing selection.

```text
ViewState
  activeId, query, filter, highlightedId
  firstVisibleId, offsetWithinItem
  draftByConversation, caretRange, activeComposition
  focusOwner, returnFocusId, expanded, pendingOperationId

onWindowChange(width, height, insets, hinge)
  recompute usable regions and text metrics
  choose the smallest structure that serves the current task
  restore visible content by ID and item offset
  restore focus only if the previous target still exists and is visible
  if it disappeared, focus its nearest meaningful replacement
  keep pending work associated with its original scope
```

An item ID survives reordering and pagination. A row number often does not. A scroll percentage is particularly unreliable when reflow changes the heights of earlier messages. In a long answer, anchor the visible paragraph or message. Follow the newest content only when the person is already following it. During search navigation or manual scrolling, let them read.

**Short-height stress test.** Place the app in a wide, shallow window. Open the on-screen keyboard or increase text size. Preserve the input and the primary action. Give excess body content a scroll region and keep the last control reachable. Let the welcome illustration yield space before the title, label or buttons.

## Desktop adaptations

Use [desktop layout](https://m3.material.io/foundations/desktop/layout), [components](https://m3.material.io/foundations/desktop/components) and [interactions](https://m3.material.io/foundations/desktop/interaction) together.

| Desktop situation | Decision to prototype |
| --- | --- |
| A form in a large window | Constrain field measure. Keep ordinary buttons close to their intrinsic width. A full-width row is appropriate when the whole item selects a record. |
| Secondary actions for a row | Provide a trailing menu, context click and keyboard route. Avoid a bottom sheet that requires the pointer to cross the window. |
| Persistent inspector | Show a standard side sheet without a scrim when interacting with the underlying content remains useful. |
| Brief blocking decision | Use a compact dialog sized to its content. Place actions next to the consequence. A long settings surface needs its own navigation and scrolling. |
| Collections and canvases | Support selection, range extension and additive selection when applicable. Provide keyboard and pointer equivalents for drag, resize, zoom and refresh. |
| Multiple input devices | Keep requirements for focus visibility, target size, dismissal and reversible operation even with an attached mouse. |

## Direction, reading order and mixed content

Build geometry with `leading`, `trailing`, `start` and `end`. Mirror directional navigation, the order of aligned groups, appropriate disclosure arrows and forward motion for RTL. Check the actual locale. Media transport and the movement of an analog clock keep their familiar direction. Data visualizations and time indicators have language-specific conventions. For example, Hebrew retains LTR progression in cases where other RTL locales reverse it. See [bidirectionality and RTL](https://m3.material.io/foundations/layout/bidirectionality-rtl).

Let a bidi-aware engine handle glyph shaping and editing. Isolate technical identifiers, URLs, paths, keyboard combinations and mixed-language names. Copy the underlying logical text. Never reverse a string by hand. Test cursor movement, ranges, pasted punctuation, ellipsis, ordered lists, window commands and keyboard focus order separately. A mirrored screenshot alone cannot validate editing.

## When the device itself changes

| Surface | Transferable decisions | Platform-specific checks |
| --- | --- | --- |
| [Watches](https://m3.material.io/foundations/watches) | One clear next action, readable hierarchy and quick recovery | Review [hardware and ambient behavior](https://m3.material.io/foundations/watches/foundations), [round layouts](https://m3.material.io/foundations/watches/layout) and [watch type, haptics and motion](https://m3.material.io/foundations/watches/styles). Keep essential content clear of curved edges. Design for glance time, rotary input and power constraints. |
| [XR](https://m3.material.io/foundations/xr/design) | Keep actions connected to the content they affect. Preserve context across presentation changes. | [Spatial layout](https://m3.material.io/foundations/xr/design/layout), [multimodal interaction](https://m3.material.io/foundations/xr/design/interaction) and [accessibility](https://m3.material.io/foundations/xr/design/accessibility) matter independently. Allow comfortable reach, alternate input, stable placement, legibility against varying backgrounds and larger targets. Review [orbiter behavior](https://m3.material.io/foundations/xr/components/toolbars) before placing a toolbar in depth. |
| Terminal | Roles, task hierarchy, grouping and visible focus still matter. | Use character cells, available palette, grapheme widths and terminal key conventions. Kepik's [terminal contract](../../tui/TUI-DESIGN-SPEC.md) controls implementation. |

## Acceptance probes

Resize through 599/600, 839/840, 1199/1200 and 1599/1600 in both directions. Cross 479/480 and 899/900 in height. Open the keyboard in a short, wide window. Try an empty collection, one item, hundreds of items, duplicate titles, a long unbroken identifier and simultaneous streaming. Repeat at large text sizes, in another language, and with a short window. Capture the selected item, first visible item, draft and focus before and after each crossing. The visual transition can change. The person's work must survive.
