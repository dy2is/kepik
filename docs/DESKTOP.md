# Kepik Desktop preview

See the [Windows release review](../release/README.md) before sharing binaries. The application starts its sibling daemon when you open a project.

Open a project with `kepik-desktop .` or pass a folder path. Without an argument the application asks the system for a folder. Under WSLg, pass the path directly if the Linux desktop portal is unavailable. Build both siblings with `cargo build --locked --release -p kepik-daemon -p kepik-desktop`. Keep them together and update them together. The terminal launcher still opens the TUI.

## Working in a project

The selected directory is the boundary for automatic file changes. Inspect **Settings → Project and tools** before sending a request. One composer handles questions, file work and follow-ups. A file reference inserts a project-relative path into the draft. It does not upload the file. The model can ask the daemon to read it. Sending a request can transmit the prompt and tool results to the selected provider.

Open **Settings** with F2. **Accounts & models** distinguishes subscription access from separately billed API connections. Provider availability depends on the daemon and the account. The model button beside the paperclip shows connected catalogs, recent models and search. On the default connection you can change the model in place. Selecting a bound account or leaving one starts a new conversation and carries your draft. A new conversation from a selected connection checks the previous account binding. If it changed, choose the connection again in Settings. Model names and local [Lobe Icons](https://github.com/lobehub/lobe-icons) marks are presentation hints. The exact catalog ID determines the request. The [license](../crates/kepik-desktop/assets/marks/LICENSE) accompanies the icons from `@lobehub/icons-static-png` 2.13.0.

Choose system language, French or English, select light or dark appearance, reduce motion, collapse the sidebar, change text face and scale, or require Ctrl+Enter to send. DM Sans remains the default. Windows also offers Segoe UI and Georgia when installed. Linux offers DejaVu Sans and Serif. [Segoe UI Emoji](https://learn.microsoft.com/en-us/typography/font-list/segoe-ui-emoji) supplies color glyphs on supported systems. Unsupported sequences fall back to ordinary text. Technical errors and provider output can retain their original language.

Desktop preferences live in the Kepik config directory in `desktop.json`. The daemon handles connection storage separately. The step limit applies to subsequent turns for the current daemon lifetime. One step can issue multiple tool calls.

## Message actions

Hover over a message or tab to its controls. **Copy** keeps the original Markdown.

- **Edit** moves your prompt back into the composer in the same conversation. Kepik archives that turn and all later turns locally. Edit the text and send it when ready. Save or clear any existing draft first.
- **Branch** under a final reply starts a separate conversation including that reply. The original conversation and its draft stay available.

Both actions leave project files as they are. Neither rolls back commands or file changes. After restarting Desktop, completed tool exchanges in Responses conversations are carried forward as quoted context. Kepik never resubmits a failed message automatically.

During a turn or while disconnected, you can still copy text. Editing and branching require a completed turn and a matching daemon.

## Settings, shortcuts and reasoning

Open the question mark in the title strip or press **F1** for a searchable reference. **Edit shortcuts** opens the same editor as Settings. Each of the six configurable actions accepts Ctrl with a letter, optionally Shift, or F2 through F9. Editing keys, F1, Escape, zoom and Enter behavior remain separate. Press Escape to cancel recording. Duplicate assignments leave the old mapping intact. Reset shortcuts affects only those six actions. The design separates discovery as in [Slack](https://slack.com/help/articles/201374536-Slack-keyboard-shortcuts1) from remapping as in [VS Code](https://code.visualstudio.com/docs/configure/keybindings).

Settings has five sections. The two frequent switches are also on its first page.

- **Accounts & models** filters all providers, plans or connected accounts. In the model picker, Back returns to sources and **Add connection** opens accounts directly. See [subscription setup and billing](PLANS.md).
- **Appearance** controls language, palette, sidebar, zoom, typography, preview and reduced motion. Menus use directional slide and fade inspired by [Material shared axis](https://developer.android.com/reference/com/google/android/material/transition/platform/MaterialSharedAxis).
- **Conversation** controls shortcut hints, sending, incoming text animation and visibility of provider summaries. The progress trace animates while the daemon is working. Turning off animation still shows text as it arrives. Providers that buffer their replies can still produce a single update.
- **Project and tools** shows the current directory and actual daemon permissions beside controls for opening a different directory, displaying its path on the welcome screen, expanding tool details and changing the step budget. These controls do not grant or revoke filesystem permission.
- **Edit shortcuts** captures and saves actual key combinations. The shortcut reference reflects changes and the current editor mode.

For supported conversations, the brain icon beside the model opens **Reasoning effort**. The daemon reports supported levels, rejects changes during a turn and stores the choice on the current session. Changing models clears the override. Default follows Kepik's process policy. Model controlled omits the explicit effort and summary request. Higher effort may cost more. Only explicitly marked public summaries can be expanded. Some models supply none. On the terminal, `/thinking` and Ctrl+W save the display choice. Use `/focus` to return to the transcript if focus mode is hiding it.

## Long drafts

Wrapped lines grow the composer up to 46% of usable height or 310 logical pixels, whichever is smaller, subject to the minimum control height. Further input scrolls inside it. Use the diagonal arrows to edit across the window. The same text field retains its draft and selection. Expanded editing always uses Enter for line breaks and Ctrl+Enter to send. Collapse restores your usual shortcut. Drafts remain editable text even after a large paste. Provider context limits still apply.

[ChatGPT release notes](https://help.openai.com/en/articles/6825453-chatgpt-release-notes) describe automatic conversion of large pastes to attachments. A [full-window editor request](https://community.openai.com/t/feature-request-full-screen-prompt-editor-for-new-and-existing-chats/1404655) and [Claude users discussing lost reading space](https://www.reddit.com/r/ClaudeAI/comments/1w2jv7e/how_do_you_manage_limited_vertical_screen_space/) informed the expandable field. These are individual reports. Test both a new draft and a follow-up that refers to a visible response.

| Default shortcut or action | Result |
|---|---|
| Enter / Shift+Enter | Send / insert a line break with default inline settings |
| Ctrl+Shift+E | Expand or collapse the editor |
| Ctrl+Enter | Send when expanded or when enabled in Settings |
| Ctrl+M | Change model |
| F1 / F2 | Shortcut reference / Settings |
| Ctrl+Plus / Ctrl+Minus / Ctrl+0 | Zoom in, zoom out or restore 100% |
| Ctrl+N | Start another conversation |
| Ctrl+K | Search conversations within the project |
| Ctrl+O | Choose another project after finishing work and clearing drafts |
| Escape | Back out of a panel or collapse the expanded editor |
| Stop | Request interruption and wait for the daemon's result |

Unsent drafts stay in memory while switching conversations. Closing with drafts or active work requires confirmation. The history list uses an existing title or a short first-line preview of the first accepted prompt. It orders by recent activity and stays local to the paired project view. Avoid sharing screenshots of private projects. There is no model request to generate titles.

Assistant text supports headings, emphasis, lists, task markers, quotes, inline and fenced code and locally scrolling tables. Links and remote images stay inert. Copying code preserves the original lines. Recovery of a write with an uncertain outcome still requires the TUI. A refused edit with evidence that nothing was published can be retried after reading the current lines. An older unresolved receipt remains unresolved until explicitly settled. See [settlement](decisions/002-in-doubt-settlement.md).

## Design review

For this project, *AI slop* describes work that looks plausible on initial inspection and costs the user time, clarity or trust in use. A particular font, hue or corner radius is weak evidence. Test a decision by removing it, replacing its content with real data or forcing it to fail. The [Microsoft Research analysis of homogenization](https://www.microsoft.com/en-us/research/publication/interrogating-design-homogenization-in-web-vibe-coding/) describes how defaults can persist throughout generation. It is a risk analysis of web design. The judgments below come from reviewing Kepik's own windows and workflows.

| Failure pattern | How to expose it | Decision for Kepik |
|---|---|---|
| The product becomes a list of its features | Open an empty folder. Count the choices between intent and typing. Try removing prompts, the second mascot and provider navigation. | Start in the composer with the real project name. Defer the empty drawer. Show account controls inside Settings. Show a setup route when there is a draft and no model. |
| Decorative hierarchy replaces task hierarchy | Look away from the words. Which action attracts attention? Does that action work right now? | Reserve the strongest action for the current state. Remove repeated signifiers of AI, keep one hand-drawn hedgehog on the empty canvas, retire the illustration when work starts. |
| A theme name stands in for platform integration | Change the source hue, test dark and light, compare the raw swatch and the readable roles. | Use the Windows system accent as the seed. Display the source swatch in Settings. Use a tonal palette to keep long reading surfaces quiet. |
| The demo only fits one frame | Try a narrow window, a long path, a large catalog, scaling and keyboard navigation. Count usable rows. | At 125% scaling the initial dialog exposed one provider at a time. Allocate the panel height before laying out its scroll area. Below 920 logical pixels, move history to a panel. |
| A mock history looks useful until the second visit | Make several real sessions without assigned titles. Restart and try to find the smallest recent task. | Derive the preview from an accepted prompt. Sort by time, since a long old journal would dominate an event-count sort. Keep drafts accessible without writing them to journals. |
| Successful-looking text substitutes for an outcome | Send duplicate events, an ambiguous edit, a missing receipt or an interrupt during streaming. Reopen the session. | Reconcile event identities, keep receipts inspectable and preserve unresolved outcomes. One failed precondition must not strand a project when the daemon can prove no publication. |
| An agent's local improvement worsens the whole | Review adjacent surfaces together. A local account picker, another in the drawer and a third in the composer each seem convenient in isolation. | Assign one owner to each decision. Settings owns connections, the composer owns sending, the transcript owns results and the daemon owns execution. |

### Applying Material 3 Expressive

[Google's design research](https://design.google/library/expressive-material-design-google-research) ties expression to attention and comprehension. [Dynamic color](https://developer.android.com/develop/ui/compose/designsystems/material3) separates input colors from roles. Kepik implements these ideas in Rust with custom egui controls. It has no certification or equivalence claim to Google's native component library.

* Use the 2025 Tonal Spot scheme for reading surfaces and Vibrant for primary actions. Keep the unmodified accent on the active history marker and the disk behind the hedgehog. Test foreground/background contrast for each role used for text across both appearances. A swatch matching the OS byte-for-byte can still be unreadable behind a label.
* On Windows, observe [UISettings colors](https://learn.microsoft.com/en-us/windows/apps/desktop/modernize/ui/apply-windows-themes) off the paint thread. WSL samples Windows once at startup when interop works. Other environments fall back to the window appearance and Kepik seed.
* Distinguish the user's prompt, a block of related tool calls and plain reading text by containment and shape. Keep code selectable and copyable. Pair status colors with words. Treat press feedback, switch movement and reduced motion as behaviors to verify.
* Keep the folder and permission review reachable when space shrinks. Preserve one reading column. Review the minimum size separately from a resized screenshot of a wide window.

### Motion and feedback

The desktop shares a small set of springs in `design/motion.rs`. The [Material motion guide](https://m3.material.io/blog/m3-expressive-motion-theming) distinguishes movement from effects. The parameters follow [AndroidX ExpressiveMotionTokens](https://github.com/androidx/androidx/blob/androidx-main/compose/material3/material3/src/commonMain/kotlin/androidx/compose/material3/tokens/ExpressiveMotionTokens.kt). On reversal the spring keeps its velocity. A missed frame advances the same trajectory. A hidden control returns in its current state.

* The composer moves from the welcome screen to the bottom on the first exchange. Expanding the editor, resizing and pasting take effect immediately. In the transcript, the chevron turns while the full result is already available.
* The sidebar slides at a fixed internal width. Settings pages move toward or away from the previous level under a stationary header. The selected label and its color roles change together. Button shape, hover and focus stay inside the original hit target.
* **Reduce motion** snaps these changes to their destination and clears their velocity. The waiting shape and progress wave remain visible and still. The separate incoming text preference only controls a brief color change on new text. Neither setting delays, rewrites or hides received text.

### Review protocol for agents

1. Before coding, state the user's next action, what information it needs, who owns that state and what would make the action unsafe or unavailable. For each new control, identify the existing interaction it would replace.
2. Give the implementer a real project and the reviewer a task to complete without the implementer's narrative. Ask the reviewer to record the first wrong inference, the click that caused it and the resulting state. [Anthropic's harness experiments](https://www.anthropic.com/research/harness-design-long-running-apps) motivate separating generation from evaluation.
3. Review at least the empty, populated, narrow, disconnected and interrupted states. Try long filenames, duplicate titles, large outputs and changing a provider with an unsent draft. Inspect both the window and the underlying outcome. [Microsoft HAX](https://www.microsoft.com/en-us/haxtoolkit/guideline/make-clear-what-the-system-can-do/) is useful for detecting misleading capability cues.
4. Distinguish a visual fixture, an actual transport test and a provider-backed model run. For file work, inspect resulting bytes, compile the changed project and repeat after daemon restart. Remove a critical guard in an isolated copy and require its check to fail. [Agent evaluation guidance](https://www.anthropic.com/research/demystifying-evals-for-ai-agents) explains why the final environment matters.
5. Keep evidence outside the checkout's tracked files. Report the exact commands, failures and unsupported scenarios. Do not convert a subjective style preference into a blocking CI rule without measuring it.

## Focused checks

```bash
cargo test --locked -p kepik-desktop
cargo build --locked -p kepik-daemon
KEPIK_DESKTOP_TEST_DAEMON="$PWD/target/debug/kepik-daemon" cargo test --locked -p kepik-desktop -- --ignored bridge::tests::owned_daemon
cargo test --locked -p kepik-daemon --lib daemon::settings::tests
cargo test --locked -p kepik-core --lib -- tools::runtime::tests tools::fs::tests
```
