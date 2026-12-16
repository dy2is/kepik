# Grouping and temporary surfaces

[Component finder](README.md) · [Layout](../layout.md) · [Shape and elevation](../shape.md) · [Motion](../motion.md)

Decide which pieces belong together, what needs its own reading edge and what should temporarily take precedence. Start with one surface. Add another where it clarifies grouping, comparison or ownership. In a long transcript, alignment, spacing, typography and one distinct message treatment can do more than repeated outlined cards.

## Lists

[Variants and measurements](https://m3.material.io/components/lists/specs) · [Content and behavior](https://m3.material.io/components/lists/guidelines) · [Accessible items](https://m3.material.io/components/lists/accessibility)

Use lists for repeated, comparable objects. Put the best recognition cue on the headline line, the next most useful detail below it and a consistent supporting cue at the same edge across rows. Separate a trailing command such as More from the primary row hit area. If the whole row toggles a checkbox, it and its label operate as one action.

| Layout | Start with | Preserve under pressure |
| --- | --- | --- |
| One line | Short title, optional icon and trailing action | A complete name or distinguishing part and a target large enough to hit |
| Two lines | Title plus project, date, sender or status | Primary line and a meaningful disambiguator |
| Three lines | Title, matching excerpt and metadata | Top alignment of leading content, at least 88dp at normal scale and room to grow |
| Grouped | A small section heading with a set of related rows | Consistent label edge, appropriate first, interior, last and single-item corners |
| Selectable | Persistent marker and selected container | Separate visible keyboard focus, readable foreground, selection exposed to assistive technology |

A common classic baseline is 56, 72 and 88dp tall for one, two and three lines. Check the exact Expressive configuration and density before applying it. For the grouped treatment use a narrow gap, typically 2dp, with small inner corners around 4dp and 16dp outer or selected corners. Interaction may soften the seam. Keep text and pointer targets anchored. An isolated row has four outside corners.

**Worked geometry.** Within 420dp, reserve 50dp for the initial inset and leading icon, 48dp for the trailing action and 4dp clearance. This leaves 318dp for the styled excerpt. Shape the entire matching substring in its emphasized face before measuring. Expand context around the hit, fall back to grapheme boundaries for long identifiers and use an ellipsis to indicate omissions. If title and snippet happen to match, ensure the selected background and the match background remain distinguishable in all schemes.

**Large collections.** Key rows and focus by stable object identity. Keep order stable during partial updates or stage pages until a coherent result is ready. Do only the drawing and text layout needed by visible items. A virtualized collection still needs keyboard access to offscreen rows and an intentional plan for assistive navigation. Test item removal above the viewport, a renamed pinned row, and deleting the currently focused item.

## Divider

[Inset choices](https://m3.material.io/components/divider/specs) · [Use](https://m3.material.io/components/divider/guidelines) · [Accessibility](https://m3.material.io/components/divider/accessibility)

Try spacing or a section label first. A full-width divider suits a major boundary. An inset divider can group related content by lining up with text after a leading icon. A middle-inset divider can separate sections within a contained surface. Vertical dividers can distinguish toolbar groups. Check contrast against the real surface. An essential interactive boundary needs more contrast than a redundant decorative line. Hide decorative separators from the focus order. If a separator is a draggable split handle, give it an interactive role, label, value and keyboard controls.

## Cards

[Tokens](https://m3.material.io/components/cards/specs) · [Composition](https://m3.material.io/components/cards/guidelines) · [Focus](https://m3.material.io/components/cards/accessibility)

A card is one subject with a distinct identity and optional related actions. Choose a list when the real task is scanning many similar objects. Choose a card when a subject benefits from richer content, media or independent actions. Keep related cards consistent.

| Treatment | Good starting situation | Watch for |
| --- | --- | --- |
| Filled | Clear tonal grouping on a contrasting surface | Adjacent surfaces collapsing together in low-chroma schemes |
| Outlined | A boundary is needed without a stronger fill | Repeated nested outlines obscuring which object is interactive |
| Elevated | A surface needs depth or sits over varied content | Shadows competing with stronger surfaces and dialogs |

The common reference uses a 12dp corner and 16dp content insets. Keep text and media alignment deliberate. An edge-to-edge image can follow the outer corners while the text aligns to the content gutter. Crop to preserve the subject. Decorative media should not duplicate the spoken headline.

If the surface itself opens details, ensure the separate favorite, overflow and contextual actions never trigger that navigation. Give each genuine action a predictable focus stop. Keep decorative content out of the tour. Avoid internal scroll regions on mobile cards. Show a meaningful summary and let details open in the correct context. Test long translated titles, no image, slow image, dark mode and a raised text size.

## Carousel

[Layouts](https://m3.material.io/components/carousel/specs) · [Scroll behavior](https://m3.material.io/components/carousel/guidelines) · [Accessible browsing](https://m3.material.io/components/carousel/accessibility)

Choose for visual comparison and discovery. Keep routine critical actions reachable without lateral scanning. Use the same ordered collection for the strip and a complete list.

- A multi-browse layout can reveal several items, with small glimpses indicating overflow. A hero layout makes one item dominant. A full-screen layout puts nearly all attention on the current item. An uncontained strip is useful when item widths vary and people can scroll naturally.
- In the multi-aspect treatment, small previews can occupy 40–56dp of width. Their masks can change while media retains its proportions. Do not squeeze faces, text or diagrams into the changing bounds.
- Preserve the selected item when content is inserted or the window resizes. Use snapping when it helps people move item by item. Keep ordinary scrolling for a freely browsable uncontained set.
- Provide arrow or button operation, an accessible collection label, position context and a visible route to every item, such as **Show all**. Test keyboard traversal and reduced motion. Avoid automatic advancement while someone is reading or operating a control.

**Failure check.** Hide partially visible previews and disable dragging. If someone cannot still reach the final item, complete the alternative navigation.

## Dialogs

[Configurations](https://m3.material.io/components/dialogs/specs) · [Choices](https://m3.material.io/components/dialogs/guidelines) · [Access](https://m3.material.io/components/dialogs/accessibility)

Use a basic dialog for a short blocking decision and a full-screen treatment for a task with its own hierarchy, navigation or substantial input. Start with a clear title, just enough context and the exact consequences of each action. Favor a named action over “OK” when the outcome matters.

For a basic dialog, the familiar reference is 280–560dp width, 28dp corners and 24dp content insets. Allow the height to follow content. Constrain the scrolling region when necessary and keep actions reachable. Use a single scrim for the blocked surface, often the scrim role at 32% opacity. Recheck the actual component and platform. Let localized actions stack instead of cutting them off.

### Permission example

```text
Add this folder?
Calendar
D:/Personal/Calendar

Kepik can read and change files inside this folder
without asking for each edit.

Keep this conversation and your draft.
The original stays in your history.

[Cancel]   [Add folder]
```

A confirmation is useful only if it corresponds to an enforceable boundary. The chosen folder and the consequences must be available before activation. In the product, the path can wrap, be selected and be inspected in full. An inaccessible or changed folder leaves the old conversation usable. No text is sent by confirming a folder.

**Focus lifecycle.** Name the dialog. Move focus inside deliberately. Use a non-destructive initial action for risky choices or focus a heading when reading comes first. The background stops accepting keyboard and pointer input. Cancel, Escape and Back should have predictable effects. Restore focus to the invoker or a surviving logical neighbor. On exit, freeze the outgoing content visually, deactivate its controls and prevent a click from passing through. A transition that leaves a blank card floating during the fade has lost its content too early.

## Bottom sheets

[Sheet geometry](https://m3.material.io/components/bottom-sheets/specs) · [Standard and modal](https://m3.material.io/components/bottom-sheets/guidelines) · [Drag alternatives](https://m3.material.io/components/bottom-sheets/accessibility)

A standard sheet accompanies primary content, for instance playback controls under a queue. A modal sheet takes temporary priority, for instance a mobile list of share actions with descriptions. Choose the modality before drawing the backdrop. A standard sheet cannot block controls that the task requires people to use.

Start from the full compact width, with a reference cap of 640dp. Review the 56dp side and top margins specified for wider windows and consider a side treatment when horizontal space is plentiful. Respect insets, the on-screen keyboard and content scrolling. If multiple heights are supported, define each meaningful settling position. A scroll within the content should not accidentally dismiss the surface.

Give a drag handle a name and a way to expand or collapse using an explicit control. Provide an accessible dismissal route. Keep focus inside a modal presentation. Test rapid reversal at the threshold, short windows, a keyboard covering the last row, and dismissing while the data is still loading.

## Side sheets

[Parts](https://m3.material.io/components/side-sheets/specs) · [Placement](https://m3.material.io/components/side-sheets/guidelines) · [Focus](https://m3.material.io/components/side-sheets/accessibility)

Place complementary content at the edge, usually trailing when navigation already uses the leading side. A small inset such as 16dp can preserve the edge relationship. Use a standard sheet for tools operated alongside the main work and a modal sheet for a bounded auxiliary task. Respect the selected object and keep the main task readable. A permanent second surface essential to the workflow is often better modeled as a supporting pane.

**Example.** An inspector showing the active document’s typography can remain open on a desktop. The same edits can move into a temporary sheet on a narrow device. Keep the chosen property, partially entered value, pending validation and original editing selection. When closed, focus returns to the inspector trigger or edited object. Test the behavior with a long script, a right-to-left layout and a narrower window during editing.
