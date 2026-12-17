# Material 3 Expressive field guide

A working reference for people and agents designing an interface. Start here after a handoff or a lost context window. Each chapter can travel with the project as plain Markdown. No model-specific commands, credentials, design software or internet connection are required to use it.

**Edition 2026-12-16.** This is an independent synthesis of [Material 3](https://m3.material.io/), including the [Expressive update](https://m3.material.io/blog/building-with-m3-expressive) and [adaptive layout work](https://m3.material.io/blog/whats-new-at-io26). It is written for products with real users and state. For Kepik, read the [project constitution](../../../CLAUDE.md) first. Use the existing [terminal specification](../../tui/TUI-DESIGN-SPEC.md) for cell-based constraints.

## Resume in one minute

1. **Name the person, the goal and the next decision.** Write what they can see, what they can change and what could go wrong. Confirm the real state in the owning code. A queued request, a completed request and a durable change are three different things.
2. **Choose the spatial relationship.** Repeatable objects and a selected object suggest list–detail. Optional help suggests a supporting pane. A consequential choice that prevents safe progress can justify a dialog. Preserve the selected item, draft, scroll and focus when the window changes size.
3. **Choose the hierarchy.** Sketch the screen in grayscale. Identify the first thing to notice, the next useful action and the quiet background. Make size, location, shape and color agree. Use an expressive moment where it helps orientation or establishes identity. Let routine reading be calm.
4. **Build from roles.** Choose a scheme, resolve tonal surface levels and matched foregrounds, then choose type roles and icon states. Use the spacing scale for groups, with smaller internal gaps. Pick a component family for its behavior. Map rest, hover, keyboard focus, pressed, selected, disabled, busy and error explicitly.
5. **Connect states.** Use spatial motion for changing geometry, effects motion for opacity and color. Interruption continues from the current state. Reduced motion preserves the result, context and explanation. Nothing important depends on waiting for animation.
6. **Try to break it.** Test compact and expanded windows, light and dark, increased contrast, a long translation, keyboard alone, assistive activation, large text, failure, cancellation, stale replies and rapid reversal. Read the actual screen and inspect recorded transitions. Record the evidence and any unverified cases.

## Pick the shortest useful reading path

| What you need to decide | Read |
| --- | --- |
| What deserves expressive emphasis, what to remove, how to structure tokens | [Design decisions and tokens](foundations.md) |
| Pane count, rails, desktop density, folding, resizing, RTL, platform differences | [Adaptive layout](layout.md) |
| Seed to theme, palette variants, foregrounds, scrims, contrast and tests | [Color](color.md) |
| Font choice, the type ramp, readable text, optical size and icons | [Typography and symbols](typography.md) |
| Recognizable subagents, feature spacing and small-scale tests | [Kepik portraits](portraits.md) |
| Geometry, negative space, seams, surface depth, shape changes | [Shape, spacing and elevation](shape.md) |
| Springs, timing, interruption and frame review | [Motion](motion.md) |
| Input, focus, selection, gestures, assistive technology and targets | [Interaction and access](interaction.md) |
| Labels, errors, international writing, images, alerts and large text | [Content](content.md) |
| Choose a widget and implement its interaction contract | [Component finder](components/README.md) |
| A single conversation from a question to project work, with retrieval | [Conversational workflows](conversations.md) |
| Work through a complete native example beyond conversations | [A document library in Compose](example.md) |
| Translate guidance into this repository, inspect code, extend components | [Kepik implementation map](kepik.md) |
| Evaluate prototypes, review a change, verify a release | [Review and validation](review.md) |
| Check a version, exception, individual token or another platform | [Official source index](sources.md) |

## Worked choice

A person remembers a phrase from an answer. They might also recognize a project name. Their current message is unfinished.

- Put one recognizable search entry within reach. Give it a name and a shortcut. Keep the current composer in place. Focus the field and retain the query when returning from a result.
- Present a matching title, enough of the matching text to recognize it, and an optional project cue. Use spacing and type to keep the rows scannable. A visible selection and focus ring have distinct meanings.
- Move to the matching turn. Mark it briefly and leave it readable after the mark disappears. Preserve the original draft. A project name in a result grants no file permissions.
- Test the same sequence with keyboard only, an archived conversation, two projects with the same short name, a stale reply, a missing folder and reduced motion. A beautiful empty search box proves little about these tasks.

## How to read and maintain this guide

**Material guidance** describes the design system and its defaults. **Product decisions** describe a particular implementation or a reasoned adaptation. **Examples** are worked starting points, including proposed behavior. For verified shipping behavior check [Desktop](../../DESKTOP.md), the source and the evidence for the build in question.

When a platform API, an experimental feature, a token table or an exception matters, follow the direct link beside the decision. Confirm the version supported by the actual dependency. Update the smallest relevant chapter, its example and its verification step together. Avoid copying a web page into the repository. Keep one owner for each table.

A useful handoff fits on five lines.

```text
Task and primary decision
Observed state and authority
Components, role pairs, adaptation and interaction states
Evidence collected, command or recording, and any unverified case
Next change and the chapter that explains it
```
