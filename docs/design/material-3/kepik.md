# Adapting Material 3 Expressive to Kepik

[Guide](README.md) · [Conversation patterns](conversations.md) · [Component finder](components/README.md) · [Verification](review.md)

This chapter records **product decisions**. Each decision has a code owner and a way to challenge it. Start with [the constitution](../../../CLAUDE.md) and [the desktop behavior](../../DESKTOP.md). For an unrelated product, use the questions and substitute its own owners, user tasks and limits.

## Start with the conversation

The question a person is writing is the most valuable state on the screen. A window can have a draft, an attached conversation and an authorized directory. Each can exist independently. Keep one composer. Preserve text while the person connects a model, searches, attaches a folder, changes the size of the window or cancels an action.

| Decision | Visible contract | Owner |
| --- | --- | --- |
| Start | A question, the composer and a single illustration. A person can type before connecting a provider. No folder picker at launch. An explicit directory argument can open a project. | [Startup and requests](../../../crates/kepik-desktop/src/main.rs) · [Workspace](../../../crates/kepik-desktop/src/workspace.rs) |
| Write or edit | The same draft can grow, expand and collapse. Keep its identity stable. Reserve Enter for line breaks in the expanded editor. Each draft gets a key, including conversations without a saved ID. Reconcile an interrupted edit using the [saved local prompt](../../../crates/kepik-desktop/src/edit_recovery.rs). | [Editor](../../../crates/kepik-desktop/src/editor.rs) · [Draft handoff](../../../crates/kepik-desktop/src/scope.rs) |
| Ask | Use one send action. If no provider is available, show the next useful step. Transfer the first send only to a new, empty, writable conversation. Keep the text until receipt of a matching durable acceptance. An uncertain reply leaves the words available for review. | [Receipt](../../../crates/kepik-desktop/src/conversation/delivery.rs) · [Transport](../../../crates/kepik-desktop/src/bridge.rs) |
| Add a folder | Show the folder name, full path, what can change, and what happens to the current thread. Make Cancel easy. A search result or a model response can suggest a location. Only a user decision grants it. | [Grant dialog](../../../crates/kepik-desktop/src/scope/dialog.rs) · [Scope state](../../../crates/kepik-desktop/src/scope.rs) |
| Continue | A staged daemon verifies the requested scope. For a saved folderless thread the completed conversation continues in a new project journal. Keep the original accessible, carry the unsent draft and wait for an explicit send. A switch between different projects starts separately. | [Settings operations](../../../crates/kepik-daemon/src/daemon/settings.rs) · [Folderless checks](../../../crates/kepik-daemon/src/daemon/settings/folderless_tests.rs) |
| Read | Show the message and answer first. Tool rows describe reported operations. Let the reader inspect details. A provider summary is optional. A response can arrive as one block. | [Transcript projection](../../../crates/kepik-desktop/src/conversation.rs) · [Rendering](../../../crates/kepik-desktop/src/conversation/render.rs) |
| Recover a conversation | The global library can find an old phrase, project, date group, local title or draft. Keep the reason for a match visible. Use **Back to results** to restore the query and selected identity. Reconcile a changed turn against fresh history. Offer a retry on incomplete reads without changing the filters. | [Library](../../../crates/kepik-desktop/src/library.rs) · [Search results](../../../crates/kepik-desktop/src/library/results.rs) · [Server search](../../../crates/kepik-daemon/src/daemon/settings/library.rs) |
| Organize | Pin the few frequently used threads. A rename is local. Archive removes clutter and offers Undo. A continuation inherits applicable marks once, then has its own life. | [Marks](../../../crates/kepik-desktop/src/library/marks.rs) · [Organization](../../../crates/kepik-desktop/src/library/organize.rs) · [Archive feedback](../../../crates/kepik-desktop/src/library/organize/archive.rs) |

**Where permission comes from.** In a folderless chat the model can receive the submitted text through a configured provider. It has no project tools. The paired desktop can separately request local conversation metadata and search. In project scope read the actual capabilities. File access is rooted in the confirmed directory. A reference inserts a path. Copying history to a project, branching or editing a prompt leaves earlier filesystem changes in place. Never promise that a transcript action undoes a file operation. Check [the effects decision](../../decisions/001-project-effects.md), [engine](../../../crates/kepik-core/src/engine.rs) and [daemon](../../../crates/kepik-daemon/src/daemon.rs).

### Worked handoff

A person asks which keyboard shortcut returns to today, writes a follow-up, and selects `Almanach`.

1. Keep the visible thread and follow-up. Explain that Kepik can read and change files inside the selected folder without asking for each edit. Show the path in a selectable field, including the final folder name.
2. On Cancel, restore the previous context and focus. On confirmation, stage the new connection. Keep the old one until the new session, scope and replay are validated. A stale response from the previous connection cannot settle a new operation.
3. On success, the prior answer remains visible. The folder control takes its active shape, name and icon. A file reference action becomes available. The unsent follow-up is still in the composer. Retain the selected connection contract and surface errors if it changed.
4. On failure, keep the old conversation usable. Tell the person what happened. If a durable continuation may already exist, refresh history without repeating the request. Verify both histories and the absence of an automatic send.
5. Search for a word from the answer. Show a short excerpt and scope. Check where Enter lands. With two folders named `Almanach`, preserve enough parent path to tell them apart. Archiving only the original later should leave the project continuation available.

## Layout and reading order

Kepik uses egui logical points. The values below are product breakpoints that respond to zoom and window size. A physical screenshot alone cannot establish the logical size.

| Condition | Arrangement | Watch for |
| --- | --- | --- |
| No history | Give the conversation the available canvas. Keep access to search and settings in the strip. | A saved draft or first saved turn may make navigation useful. Reflow without recreating the editor. |
| Compact, below 600 | One working pane. Put search and settings in the strip. Full-size selection panels can fill the window. Keep small consequential questions compact. | At 460 × 530, keep window controls, the model and send action accessible. When the composer keeps only the folder symbol, preserve the project name in the title strip and the complete path in the accessible description. |
| 600 to 839 | An action rail can appear when history exists. The library stays a deliberate destination. | Keyboard focus and search text must survive 599 ↔ 600. |
| 840 and above | An optional list and a reading pane. Keep recent and pinned conversations findable. A collapsed list yields a narrow rail. | At 839 ↔ 840, do not discard the current message, selection or draft. Give the reader an unobstructed column at large widths. |
| Expanded draft | Use the same text field across the workspace. Return to the normal density on collapse. | Enter changes meaning. Keep the shortcut visible or available from Help. |

[Window chrome](../../../crates/kepik-desktop/src/chrome.rs) · [List and rail](../../../crates/kepik-desktop/src/library/sidebar.rs) · [Panels](../../../crates/kepik-desktop/src/panels.rs) · [Bindings](../../../crates/kepik-desktop/src/keys.rs)

The search field owns the arrow keys while focused. Distinguish the conversation already on screen from the result that Enter will open. An active response temporarily prevents a switch. Leave the search available and explain the restriction. Use a message for an incomplete scan or a failed lookup. Zero matches is a successful, empty result. Local marks, cross-project search and scratch drafts have different persistence and privacy properties. See [the worked retrieval model](conversations.md).

## Build a new control in this repository

1. **Find a reusable control.** Start in [shared design](../../../crates/kepik-desktop/src/design.rs), [settings controls](../../../crates/kepik-desktop/src/preferences/controls.rs) or the relevant panel. Prefer the existing allocation, input, focus and accessible behavior. Use a single allocated target for a combined icon and label. Keep optional extra actions separate.
2. **Resolve roles together.** `Theme::with_sources` in [color](../../../crates/kepik-desktop/src/design/color.rs) resolves raw scheme colors and product contrast corrections. `accent` means secondary container. Pair it with `on_accent`. Reserve `outline` for decoration and `control_outline` for necessary boundaries. Never use `tint` as a guessed foreground. Add coverage to both the role test and the painted control where a new pair is used.
3. **Choose the type role before measuring.** See [typefaces and roles](../../../crates/kepik-desktop/src/design/type.rs), [symbol table](../../../crates/kepik-desktop/src/design/icons.rs) and [asset provenance](../../../crates/kepik-desktop/assets/README.md). Use a filled symbol and a second signal such as a marker for persistent selection. Measure both English and French. Keep names and paths intact for assistive access. A user font is an input to layout.
4. **Allocate once.** Keep the interaction rectangle stable as the paint changes. Give repeats an ID based on object identity. Use `Interaction::sample` and a single state layer, including the inset focus indicator. `shape::list` handles the ends and the 2-point seam of a group. `shape::connected` changes the interior corners of a single-choice group. See [shapes](../../../crates/kepik-desktop/src/design/shape.rs).
5. **Connect movement to a change.** A pressed action can change shape in place. A panel moves along the relationship between two views. A real percentage must track the value reported by the task. Avoid repeating a welcome entrance during text input. Bind optional cues to `Theme.motion`. See [sampler](../../../crates/kepik-desktop/src/design/motion.rs) and [transcript movement](../../../crates/kepik-desktop/src/conversation/render/motion.rs).
6. **Expose the result.** A translated label, action, role, selection or range value should be available on the frame where it changes. Do not rely on a painted glyph, hover tooltip or color alone. Reconcile requests by identity. If the owner rejects the action, keep the old selection and the user's input.
7. **Finish the vertical slice.** Wire the feature into the same dispatch used by shortcuts, menus and clicks. Add English and French copy to [locale](../../../crates/kepik-desktop/src/preferences/locale.rs). Make visibility depend on the real daemon capability. Include a compact render, a keyboard path, a refusal and a reduced-motion test.

### A control with a real disabled state

This Rust fragment illustrates a single action in a panel. It assumes the shared `design` module, the desktop translation function and an egui `Ui`. The caller supplies the real capability and handles the returned intent.

```rust
fn add_folder(ui: &mut egui::Ui, t: design::Theme, available: bool) -> bool {
    ui.add_enabled_ui(available, |ui| {
        design::control(
            ui, t, design::icons::ADD_FOLDER, tr("Add folder"),
            design::Kind::Plain, egui::vec2(188., 48.),
        )
    }).inner.clicked()
}
```

The caller still checks availability after a picker returns. In the actual composer the width is negotiated with the model, reasoning effort and file actions. On a constrained row, keep a descriptive accessible name even when only the symbol fits. Supply an explanation for a temporarily blocked action where it can be read with a keyboard.

### A palette preview that remains truthful

For each style resolve `(seed, optional second seed, appearance, contrast, style)` with the same code used to paint the window. Preview primary, secondary and tertiary. Put the check on a verified contrasting foreground. Change one input and invalidate the cached samples. A selected preview is allowed to resemble a neighbor. In [the picker](../../../crates/kepik-desktop/src/preferences/palette.rs), one key holds the inputs for the full set of ten. Repainting an idle picker reuses the set.

Follow [Color](color.md) before implementing another platform. A choice of the Expressive scheme affects palette generation. The interaction model, type, icons, emphasis, spacing and motion still belong to Material 3 Expressive when the person chooses Monochrome. The hedgehog and original provider marks are artwork. The error role remains distinct.

### Motion inventory

| Owner | Intended perception | Check |
| --- | --- | --- |
| [Welcome illustration](../../../crates/kepik-desktop/src/illustration.rs) | A small response to pointer proximity. The eye and quills belong to this character. | No mandatory loop. The pose remains meaningful at rest. It stays still with reduced motion. |
| [Composer](../../../crates/kepik-desktop/src/workspace.rs) | The same writing surface settles below the first exchange. Focus changes the upper corners and boundary. | Keep an active selection, a pasted paragraph and a narrow window usable throughout. |
| [History](../../../crates/kepik-desktop/src/library/sidebar.rs) | A selected conversation retains its ink and marker. Clicking another row directs attention to a new location. | Test rapid changes, names that repeat, offscreen results and the first frame after a resize. |
| [Dialogs](../../../crates/kepik-desktop/src/panels.rs) | Depth distinguishes a blocking choice. Direction explains a move into settings and back. | A closing surface keeps the previous text during exit and loses input immediately. Reopening must not inherit stale content. |
| [Tool and answer feedback](../../../crates/kepik-desktop/src/conversation/render/motion.rs) | A changing indicator communicates ongoing work. Incoming text settles into a readable answer. | A reported failure, stop or disconnection ends the corresponding activity. Never animate a fabricated percentage. |

## Other surfaces and boundaries

**Native setup.** [Installer UI](../../../crates/kepik-setup/src/ui.rs) shares typography, roles, icons, component states and geometry with Desktop. Keep account, chat, history and project state outside the installer. Preserve the selected update channel, report the observed progress and offer recovery on failure. A setup review uses fixtures. Installing or updating a user's application is a distinct action.

**Terminal.** Use the [terminal specification](../../tui/TUI-DESIGN-SPEC.md) and [theme source](../../../crates/kepik-tui/src/theme.rs). Keep Matugen role precedence, discrete cell width, keyboard navigation, terminal contrast and rank tests intact. Text hierarchy can come from row placement, foreground contrast and emphasis. Do not assume a particular font, continuous radii or a mouse. The terminal client remains daemon-only.

**After a handoff.** Read the issue and the [short restart path](README.md) first. Check the live implementation of the owning module, inspect a refusal alongside the normal path and record evidence using [Review](review.md). If a change affects permissions, include a real service test with a temporary home. If it affects geometry, include a render at the boundary. If it affects motion, inspect the transition itself.
