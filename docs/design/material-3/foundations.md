# From a user task to an expressive interface

[Guide](README.md) · [Component finder](components/README.md) · [Review](review.md)

## Choose what the user should notice

Material 3 Expressive extends Material 3. Treat it as a set of coordinated choices about perception, layout, interaction and emotion. A particular palette variant, a rounded rectangle or an animated button can appear in an ordinary Material app. None of these choices alone determines whether a design is effective.

The [Google usability example](https://m3.material.io/foundations/usability/applying-m-3-expressive) shows how the focus of a breathing app moves from starting an activity to following it and then reading its result. [Google's research account](https://design.google/library/expressive-material-design-google-research) reports improvements for specific designs and experimental tasks. A different product needs its own evidence.

Before drawing, complete this short brief for each important state.

| Prompt | Example for a message composer |
| --- | --- |
| Who is acting, and what are they trying to accomplish? | A person wants to ask a question without deciding where to file it. |
| What should they recognize immediately? | Where to type and whether an answer is already in progress. |
| What information must remain available? | The current draft, selected model, any folder permission and the ongoing answer. |
| Which decision matters now? | Initially write. With a draft, send. During work, stop if needed. On ambiguous failure, inspect before retry. |
| What should remain quiet? | History organization, provider setup after connection and optional settings. |
| What emotional quality helps? | A welcoming, recognizable first encounter, followed by stable, quiet reading. |
| What evidence would disprove this hierarchy? | People hunt for the input or mistake a folder action for the only way to begin. |

### Move the emphasis when the task changes

| State | Strongest signal | Supporting signal | Remove or defer |
| --- | --- | --- | --- |
| First use | Clear entry and a short invitation | One meaningful illustration and optional context | Promotional claims, sample activity, badges and empty categories |
| Composing | Caret, legible text and the available primary action | Active destination, model, line-break behavior | A competing filled button for each option |
| Working | The answer and a stable stop affordance | Progress only when the system has evidence of work | Repeated entrance animation and fabricated percentages |
| Reviewing | Content hierarchy and selection | Copy, edit, branch and jump to a match | A card and toolbar around every paragraph |
| Confirming access | Exact scope and consequence | Explicit confirm and cancel | Illustration competing with the path |
| Failure | What happened and what remains intact | A safe next action | Automatic resubmission or a celebratory checkmark |

Start at the level of the **whole scene**. Squint at a grayscale capture, then read the interactive labels in focus order. A screen with one prominent action can still be confusing if an unrelated heading is the largest object, all content is centered or the controls occur in the wrong order. Preserve a clear reading edge and groups of related actions.

## Decide how much expression is useful

Use several signals to support one meaning. A primary action might be the only large, filled control. Its label names the verb. Its shape changes under pressure while its hit target stays still. Its keyboard ring is visible independently of color. A brief transition then hands attention to the result.

| Situation | Useful treatment | Warning sign |
| --- | --- | --- |
| Identity and welcome | One intentional silhouette, a distinctive display face, space around both | Repeated confetti, gradients and abstract symbols without a connection to the product |
| Primary action | Clear position, readable size, foreground pair, concise verb | Multiple equally loud choices, moving controls or a disabled action that looks active |
| A family of related actions | Close spacing, connected geometry and predictable label order | A row of near-identical chips with different behaviors |
| High-frequency work | Durable alignment, density set deliberately, low-amplitude change | Each action launches a long animation |
| Long reading | Constrained measure, clear rhythm, selective emphasis | Continuous motion, repeated headers or colored boxes for every answer |
| Destructive or sensitive work | Explicit object, scope, consequence and recovery | Delight that conceals consequence or color as the only warning |

**Exercise.** Remove each decorative element in turn. Keep it when it improves recognition, clarifies a relationship, guides attention or consistently conveys the product's character. Ask a second person to locate the primary action on an unlabelled screenshot, then ask them to describe its effect with the labels visible. These test different failure modes.

See [customization](https://m3.material.io/foundations/customization), [usability](https://m3.material.io/foundations/usability) and [the Expressive update](https://m3.material.io/blog/building-with-m3-expressive).

## Build a token system with clear ownership

A design token gives a design decision a stable name. Keep raw reference values below system roles and map components to their own small set of role references. The path from a reference to a painted pixel should be inspectable.

| Layer | Owns | Illustrative names |
| --- | --- | --- |
| Reference | Color ramps, font files, individual sizes | Primary tonal palette, regular weight, 8-unit space |
| System | Use across the product, including scheme and preference resolution | `primary`, `onPrimary`, `bodyLarge`, `corner.large`, `motion.fastSpatial` |
| Component | Which roles a reusable component uses in each state | `button.filled.container`, `list.selected.label`, `search.leadingPadding` |
| Composition | Which task warrants that component and how it fits | Confirm access in a dialog, row in a list, action in a toolbar |

In a color theme, darkness and contrast can change many components in one pass. In layout, reducing an outer margin can be right while shrinking every touch target would be harmful. Resolve spacing per component and context. Let component geometry depend on measured text, text scale, input and available height. Avoid a global multiplication of all metrics.

### Worked token mapping

The following pseudocode illustrates a filled button that sends a message. The names are local abstractions. Use the actual library's state and component tokens when available.

```text
scheme = resolveColorScheme(source, variant, lightOrDark, contrast)
button.label = type.labelLarge.emphasized
button.foreground = scheme.onPrimary
button.container = scheme.primary
button.shape = shape.full
button.pressedShape = sizeSpecificPressedCorner
button.padding = space.forButton(size, containsIcon)
button.hitArea = expandToMinimumTarget(measure(label, icon, padding))
button.focusRing = contrastCheckedRing(againstContainer, againstSurroundings)
button.available = connected && idle && hasDraft && canSubmit
button.onActivate = submitOnceIfStillAvailable
```

Keep the hit area, logical identity and accessibility label stable while the visual radius changes. Resolve disabled fill and content from the component's disabled state. A disabled control must also reject the action through keyboard shortcuts and accessibility events. For asynchronous work, an accepted local click moves to a pending state. Only the matching response can publish success.

### How to extend the theme

1. Look for an existing role with the same semantic meaning. Two visually identical colors may need to diverge in high contrast or dark mode.
2. If a distinct meaning is needed, define both the container and its content. Decide whether it harmonizes with the source or keeps a fixed external identity. Document light, dark and contrast cases.
3. Put state treatment in the reusable control. Override it locally only when the interaction itself differs. Record the reason next to the adaptation.
4. Exercise the new mapping on light, dark, strongly saturated and near-gray sources. Include selection plus hover, disabled plus focus where supported, and reduced motion.
5. Update the [component choice](components/README.md) and [project mapping](kepik.md) when a decision becomes recurring.

Primary references include [token anatomy](https://m3.material.io/foundations/design-tokens/overview), [using tokens](https://m3.material.io/foundations/design-tokens/how-to-use-tokens), [spacing application](https://m3.material.io/styles/spacing/applying-spacing), [interaction states](https://m3.material.io/foundations/interaction/states/applying-states) and [the glossary](https://m3.material.io/foundations/glossary).

## Design with people

Plan for differing visual, motor, auditory, cognitive and language needs, including temporary and situational barriers. Identify whose experience is missing from the prototype. Include people who use the relevant assistive technology in formative testing, provide accessible instructions and let them use their usual input. A simulated blur or an automated contrast score can reveal a problem. It cannot represent every person's experience.

Invite someone to perform a real task in their own words, with a way to leave or resume safely. Observe the first wrong turn, where they pause and which label they expected. Separate timing, accuracy, comfort, agency and preference. Revise the task structure before adding more explanation. See [user needs](https://m3.material.io/foundations/building-for-all/user-needs), [co-design](https://m3.material.io/foundations/building-for-all/co-design), [assistive technology](https://m3.material.io/foundations/overview/assistive-technology) and [evaluating Material](https://m3.material.io/blog/testing-material-3).
