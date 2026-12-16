# Input and selection

[Component finder](README.md) · [Interaction](../interaction.md) · [Content](../content.md) · [Adaptive layout](../layout.md)

Establish who owns the value, when it takes effect, what the old value was, how it can be corrected and what will happen if saving fails. Two controls can share a shape yet carry different expectations. In a long form, make the commit boundary obvious. In a live preference, reflect the change immediately and report failure truthfully.

## Text fields

[Anatomy](https://m3.material.io/components/text-fields/specs) · [Label and validation](https://m3.material.io/components/text-fields/guidelines) · [Accessible description](https://m3.material.io/components/text-fields/accessibility)

Filled fields use a tonal area and an active indicator. Outlined fields define a boundary where visible structure matters. Choose one treatment within a form. A common single-line baseline is 56dp high, with 16dp horizontal content padding in a field without icons. Respect the separate inset rules around leading and trailing icons. Supporting text participates in layout.

| Situation | Visual and interaction contract |
| --- | --- |
| Empty | Keep the purpose visible. A placeholder can demonstrate format. A programmatic name and a durable label must survive typing. |
| Focused | Show a caret, visible active boundary and keyboard focus. Preserve selection when controls rearrange. |
| Filled | Retain a readable label, sensible input type, formatting, selection and copy behavior. Provide a clear action where useful. |
| Editing with IME | Preserve composition. Do not send a message or rewrite a date when Enter confirms a candidate. |
| Invalid | Associate an error with the field, explain a correction and keep the user’s value. Include an error symbol or text in addition to color. |
| Read-only | Keep useful selectable text and its label. Make the constraint clear. |
| Disabled | Explain the missing prerequisite nearby if users might need to act. A disabled field must not silently accept paste or shortcuts. |

Expose the visible name, then relevant instructions, then error information. Label trailing buttons separately. A counter should use the rule the service actually enforces. Avoid splitting a composed grapheme when truncating for display. If a form error is only known at submission, focus the first useful correction or give a linked summary.

**Multiline example.** A message composer can grow to a height cap and then scroll internally. A larger editor retains the text, insertion point, undo history and scope. Show the correct keyboard instructions after expansion. Keep sends unavailable until required setup is complete. A failed send preserves the draft. A model reply must never steal the caret from the next paragraph.

## Chips

[Parts and target bounds](https://m3.material.io/components/chips/specs) · [When to choose each type](https://m3.material.io/components/chips/guidelines) · [Removal](https://m3.material.io/components/chips/accessibility)

| Type | Meaning | Example |
| --- | --- | --- |
| Assist | Execute a contextual helper | Open the file location |
| Filter | Constrain visible content, retaining the state | Archived conversations |
| Input | A discrete entity supplied by the user | A selected recipient with a remove action |
| Suggestion | Offer a relevant next step | Complete an address from a real match |

A typical compact chip paints at 32dp with 8dp corners and an 18dp icon. A chip and its independently actionable remove icon still need usable, separate touch targets. Maintain 48dp target dimensions for touch. If the required target union no longer fits, choose a larger control, a wrapping layout or a management list. Avoid packing many multi-action chips into a narrow horizontal strip.

Keep selection visible with a persistent marker. A filter may open a menu with a current value. The leading icon and label need a coherent accessible name. The remove action is a second action, named with the affected entity. After deletion, focus the nearest meaningful survivor. Support keyboard removal of a focused input chip. Make hidden filters discoverable and clearable. Repeating unrelated suggested prompts below every answer spends the reader’s attention and increases accidental submissions.

## Checkbox

[States](https://m3.material.io/components/checkbox/specs) · [Groups](https://m3.material.io/components/checkbox/guidelines) · [Labels](https://m3.material.io/components/checkbox/accessibility)

Use independent selections for a set that can contain several members. A reference checkbox paints an 18dp box with a 40dp state layer inside a 48dp target. Associate the entire adjacent label. Avoid nested targets that trigger the item twice. Space changes the active box. Make the group name and each selected state available to assistive technology.

A parent may be checked, unchecked or mixed. Derive mixed from the children. Define whether activating mixed selects all eligible children or restores a previous subset. Spell out whether “Select all” affects this page, filtered results or every item in storage. Confirm that selection survives filtering only when that is the intended behavior.

## Radio button

[Geometry](https://m3.material.io/components/radio-button/specs) · [Selection](https://m3.material.io/components/radio-button/guidelines) · [Keyboard](https://m3.material.io/components/radio-button/accessibility)

Use for one choice from a short visible set. Google suggests five or fewer as a useful starting point. The reference has a 20dp visual control, a 40dp state layer and a 48dp target. Label each option and name the group. Make the row activate the option, keep the selected option easy to locate and follow host arrow-key behavior. Deselecting the last choice requires an explicit alternative when a value is mandatory.

**Adaptation.** A ten-style palette picker benefits from seeing actual swatches together. Use a labeled choice grid with one selected item, a non-color checkmark, stable order and arrow movement appropriate to its columns. Keep one-column fallbacks and release unused width when the window narrows. Verify high contrast and that a screen reader can distinguish the styles without seeing the samples.

## Switch

[Track and thumb](https://m3.material.io/components/switch/specs) · [When changes take effect](https://m3.material.io/components/switch/guidelines) · [Access](https://m3.material.io/components/switch/accessibility)

Use for a single immediate preference. Label the setting affirmatively, for example “Reduce motion”. Keep the label steady while the control exposes its state. Text and switch form one complete activation target. If a different command opens details, separate its target. A pending form of related choices is usually clearer with checkboxes.

The standard visual track is 52 × 32dp. Thumb diameter changes from 16dp off without an icon to 24dp on, with a larger 28dp pressed state. Account for the icon variant. Anchor the thumb inside the outline even on reversal. Let position, size, a meaningful icon and accessibility state communicate the result. Test toggling using the label, Space, a pointer and accessibility action, then close and reopen settings to verify persistence.

## Sliders

[Five sizes](https://m3.material.io/components/sliders/specs) · [Continuous, stepped and range](https://m3.material.io/components/sliders/guidelines) · [Value access](https://m3.material.io/components/sliders/accessibility)

Use when approximate movement and immediate comparison help. A continuous scale has many values. A stepped scale has a meaningful finite interval. A range uses two named ends. Show the current value and unit. Offer a numeric field or step controls when precision is important, and a reset when the original setting matters.

| Track | XS | S | M | L | XL |
| --- | ---: | ---: | ---: | ---: | ---: |
| Height in dp | 16 | 24 | 40 | 56 | 96 |
| Corner radius in dp | 8 | 8 | 12 | 16 | 28 |
| Inset icon size in dp | — | — | 24 | 24 | 32 |

Keep value and handle position synchronized. Reserve space for the handle gap and the label near the window edge. Test keyboard increments, endpoints, step rounding, RTL meaning, two-handle collision, minimum range and an accessible path independent of dragging. Avoid issuing an expensive remote operation for every pointer sample. A live local preview can commit once on release if that distinction is clear.

## Scroll fields

[Overview](https://m3.material.io/components/scroll-fields) · [Measurements](https://m3.material.io/components/scroll-fields/specs) · [Usage](https://m3.material.io/components/scroll-fields/guidelines) · [Manual entry](https://m3.material.io/components/scroll-fields/accessibility)

Use for ordered values with meaningful neighbors, often numbers and units. Delineate the selected row clearly. Inactive values also need targets at least 48dp high. Make each column understandable on its own. Offer a nearby path to direct text input. Going back and forth must preserve the value, focus and units.

Decide whether each domain wraps, clamps or affects another column. Test the final day of a month, a unit change, an out-of-range entry and a fast fling interrupted by a tap. Name the affected field and provide an actionable explanation below the group on failure. A wheel must not be required for exact entry.

## Date pickers

[Variants](https://m3.material.io/components/date-pickers/specs) · [Range and form factor](https://m3.material.io/components/date-pickers/guidelines) · [Typing and formatting](https://m3.material.io/components/date-pickers/accessibility)

Use a docked picker for quick adjacent edits when there is room. Use a modal picker for focused work or a range. Compact date ranges can justify a full-screen treatment. A direct date input is useful for known or distant dates. Distinguish today, selected dates, range edges, unavailable days and keyboard focus.

Use the actual locale’s calendar conventions, day order and week start. State the expected format. Accept a keyboard alternative and format on completion or blur. Inserting literal separators while typing can disrupt a screen reader and caret editing. Validate leap days, reversed endpoints and changes to allowed dates. Return an explicit calendar date where the user chose a day, avoiding accidental midnight time-zone conversions.

## Time pickers

[Anatomy](https://m3.material.io/components/time-pickers/specs) · [Clock preference](https://m3.material.io/components/time-pickers/guidelines) · [Input alternatives](https://m3.material.io/components/time-pickers/accessibility)

Pick the dial, direct input or a supported scroll treatment for the available space and expected precision. Respect the user’s 12- or 24-hour convention. In 24-hour mode remove the period selector. Identify each field and unit. Provide manual entry and a way to confirm or cancel without losing the previous value. Keep the time zone explicit for appointments that cross locations.

Test noon, midnight, a one-digit hour, 59 minutes, a missing or repeated local hour during a clock change, switching input methods, and keyboard focus after an invalid value. A local wall-clock selection may require a separate zone or ambiguity decision before it becomes an instant.

## A practical selection audit

For each value, try its label, its visible control, keyboard operation and assistive activation. Check that each path changes the same owner once and announces the same state. Then interrupt the write, change language, increase text size, switch to monochrome, move across a breakpoint and reload. The displayed value should always be explainable from the saved or pending state.
