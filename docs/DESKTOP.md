# Kepik Desktop preview

Start `kepik-desktop` to work in a private conversation folder. Check the saved access level before sending a message. You can type immediately. If no model is connected, **Choose a model** opens the connection flow and keeps your draft. There is one composer for questions, project work and follow-ups.

Each window pairs with a local daemon. A fresh private workspace gets a unique directory under `%LOCALAPPDATA%\Kepik\Conversations` on Windows or `$XDG_DATA_HOME/Kepik/Conversations` on Linux (default `~/.local/share`). The daemon can offer project tools and subagents from the first message. The selected connection, configured integrations and existing permission rules still apply. A storage error at startup can leave the chat without file access.

**Ctrl+N** starts a separate chat. When a standard daemon is still working in the current folder, the new chat shares that folder so the first task can continue. Otherwise Desktop creates a fresh private workspace. **Ctrl+O** offers access to an existing project after confirmation. A legacy chat with no workspace can use **+ → Continue with tools** to continue its eligible history in a local copy. The original remains in history. Automatic chat directories are omitted from project filters and reopen with the conversation. Other projects require a grant when switching.

An explicit directory argument such as `kepik-desktop .` opens that project directly. The process working directory alone grants nothing. Under WSLg you may need an explicit argument if the Linux desktop portal is unavailable. Build both siblings with `cargo build --locked --release -p kepik-daemon -p kepik-desktop`. Keep them together and update them together. The terminal launcher still opens the TUI. See the [Windows release review](../release/README.md) before sharing binaries.

## Attachments

Use **+ → Attach files** or **Attach folders** and review the copies in the composer. You can attach items to a follow-up or an active Admin chat. Desktop copies them with its own Windows permissions. Copies persist independently of the originals in the conversation folder or project, where version control can see them. Use **+ → Copy path** to locate the folder.

- A Desktop message accepts up to 12 items, including up to six images of 8 MiB each. Other individual files can be up to 12 MiB each.
- A folder counts as one item. Each copy batch is limited to 10,000 entries and 1 GiB. Check for sensitive or hidden files first. Linked paths and Kepik state are excluded.

On send, the provider can receive images, supported audio clips, videos and PDFs, file paths and up to 4,000 characters from each attached UTF-8 text file in the workspace. A file kept in session uploads outside the project can contribute up to 16,000 characters. Attaching a folder supplies its path. Reading its contents requires file tools. A connection without those tools may still accept image input or text excerpts. In a project, **+ → Insert a file reference** adds just a path to the draft.

If a batch is too large for the model's estimated input allowance, Kepik can leave out the oldest images. When it can identify the exact selection, the message shows how many of the first images were left out. This notice stays beside the original submission if you add a clarification. You can still open the originals. To focus on one omitted image, attach it alone in a new message.

## Follow-ups and Stop

During a reply, type a clarification or attach a file. Choose **Send without stopping** beside **Stop** or use your usual send shortcut. The daemon can pick up the message at the next model request or queue it for the next turn. Use **Remove queued message** before the daemon claims it.

If a queued message expires or fails to start, use **Restore draft** in the same chat with an empty composer. Review the full text and attachments, then send when ready. Remove or replace any missing copy. **Dismiss** hides the failed item.

**Stop** requests interruption of the current turn and leaves your unsent draft in place. Wait for the daemon's result. A running tool may already have changed files.

## Find a conversation

Open **Conversations** with **Ctrl+K** or the search icon. Results include conversations in the same local Kepik home, including chats without a folder. The search can expose private titles, paths and excerpts on screen. Avoid sharing screenshots of private projects.

- Type remembered words from a title, an accepted message or a completed answer. Quote a phrase to retain its order. Search folds case, common Latin accents and ligatures. It also checks local titles and drafts from this window. A matching message can take you directly to its turn.
- Use the scope filter to narrow the results to a folder or to conversations without a folder. A scope filter changes the results, never the active file grant. Use **Archived** for archived threads. A matching archived conversation can also appear in a text search.
- Use the arrows in the field and press Enter to open the highlighted item. Use **Conversation options**, right-click or Shift+F10 on a focused saved row to pin, rename, archive or restore. Clear a title to use the default preview. **Undo** restores the latest archived conversation.
- Choose **Conversation options → Copy conversation ID** in the sidebar or search results to copy the saved conversation’s full ID without opening it. For the attached conversation, **Conversation options → Token usage** shows its recorded request and token totals, including context reviews and sub-agents.
- Use **Back to results** after following a match to return to the same words, filters and highlighted conversation, even after the list changes order.
- A failure or partial scan has its own message. **Try again** keeps the search and the draft. Every outgoing page is checked for changes, including originals used to group continuations. A stale query is retried once. The service publishes up to 65,536 results. Narrow the terms when a broad query reaches the limit.

The search runs against a local, bounded in-memory index. It does not send the query to a model. Saved names, pins and archive decisions live in `desktop-library.json` beside `desktop.json`. These settings do not rename, move or delete the underlying journals. Desktop keeps draft text, attachments and editor state in memory for each chat, including unnamed drafts. Search for the first filename to find an attachment-only draft. Closing the window discards those drafts after confirmation.

## If a reply stops unexpectedly

If Kepik cannot confirm delivery, check the conversation before sending the draft again. A delayed response may still arrive.

When the latest turn ends with a stop, interruption, error or exhausted budget, an empty composer can show **Play** (**Resume this turn**). This asks the current model to continue under the chat's current permissions without adding a user message. Check the last tool results first. Play does not automatically repeat failed commands.

If a provider retries a reply, unfinished words may disappear as the replacement arrives. Completed passages and tool results stay in their original positions. A connection loss can delay the correction until the chat reopens.

If the turn is still open, use **Reload** to check whether another window finished the reply. In a folderless chat, choose **Review reply** and confirm **Mark as interrupted**. Unfinished output can disappear. Kepik keeps your draft and does not send it again. A running turn, changed history or pending decision can prevent this recovery.

In a project, **Resume** can open a review for an interrupted turn. Check the actual files. For every uncertain edit or write, choose **Applied**, **Not applied** or **Unknown**. The decision closes the interrupted turn without replaying the tools. For unsupported cases, use the terminal recovery flow.

## Working in a project

Open **Settings → Project and tools → Permissions** to set [default file and command access](SETTINGS.md#desktop-file-and-command-access). Use the selector under the composer to change one chat. If it shows **Check access**, reopen it and select a mode to retry confirmation. Your draft stays unsent. Sending a request can transmit the prompt and tool results to the selected provider.

If you edit a draft or change its attachments while Desktop is confirming access, press **Send** again after reviewing your changes. Restarting a connection clears the old confirmation and keeps the draft.

On Windows, choose [**Admin** under the composer](SETTINGS.md#windows-administrator-access-for-one-chat) when an idle chat needs administrator rights. Kepik remembers the warning acknowledgement for this window. Windows controls consent for each new administrator daemon. Switch models or manage accounts without leaving the chat. Account changes and permission defaults use a standard worker with no workspace. Switching chats, opening a branch or choosing a standard mode ends the grant. If you started Desktop itself as administrator, close it and reopen it normally. You can preselect **Admin on send** under **Project and tools**. The first message waits for Windows authorization.

After a [Windows command failure](SETTINGS.md#reading-a-windows-command-failure), check the exit code and any partial results before retrying. Changing permissions never replays a failed command.

In an authorized project, Desktop enables native delegation by default on connections that support tools. The dedicated Windows administrator daemon disables delegation. Each accepted `spawn` call starts one bounded subagent within the parent's permissions and can consume additional provider tokens. Turn off **Allow sub-agents** under **Project and tools** to disable delegation. If you never saved that choice, `KEPIK_SUBAGENTS=off` set before starting Desktop does the same. The terminal launcher and standalone daemon still require explicit opt-in. Use the disclosure next to a conversation or select an active subagent to read its progress. Return to the parent to continue writing. The parent keeps its draft.

On a narrow screen, the subagent view takes the place of the main conversation. If the same subagent resumes work while you have it open, its progress updates in place. Switching folders while another chat is working opens a confirmation. Cancel to leave the work running, or stop it and switch folders.

In **Project folder** mode, use **Share a folder read-only** to let conversations in this project window search and read text in one other folder from the next turn. Pick only a directory whose contents you are willing to share. File references there use a temporary `@ref-…` name. The grant does not add a writable directory or extend command access. **Stop sharing** revokes future reads. Closing the window or changing daemon launch settings also ends the grant. Already returned content can remain in conversation history.

## Models and accounts

Press **F2** and open **Accounts & models** to manage subscriptions and separately billed API connections. Use **Ctrl+M** or the model button to search connected catalogs. Once a reply finishes, you can switch models or providers in the same Desktop chat, including in Admin. Your draft stays in place. The next request can share the conversation history with the newly selected provider.

A conversation stores its model. When you select a provider explicitly, the conversation retains that provider and uses its active account. The default connection follows the current default configuration. Check your connection before sending a saved conversation to a different endpoint. Open **ChatGPT plan** once to manage usage, add accounts, select the active one or sign out of a single account. For other providers, open their entry to add a key or connect another account. The selected account receives subsequent messages and their history across conversations on that provider. For a compatible connection, the current server URL also applies.

With two connected accounts, **Switch accounts automatically** lets the same model continue on the next authorized account if the provider refuses a request for lack of credit before any output. This option starts off. A manual account change during a turn can stop further requests on the old account. Signing out of a plan never switches the conversation to a separately billed API. See [account selection and usage limits](SETTINGS.md#multiple-accounts).

Model names and local [Lobe Icons](https://github.com/lobehub/lobe-icons) marks are presentation hints. The exact model ID determines the request. A recent or manually entered ID may be unavailable on this account. **Reload** keeps the search and requests a fresh catalog. Check the picker for a [partial or previous list](SETTINGS.md#model-catalog-refresh). The [license](../crates/kepik-desktop/assets/marks/LICENSE) accompanies the icons from `@lobehub/icons-static-png` 2.13.0.

## Desktop preferences

Choose system language, French or English, select light or dark appearance, reduce motion, collapse the sidebar, change text face and scale, or require Ctrl+Enter to send. Google Sans Flex is the default. DM Sans remains available. The [embedded assets](../crates/kepik-desktop/assets/README.md) include Material Symbols Rounded and local license notices. Windows also offers Segoe UI and Georgia when installed. Linux offers DejaVu Sans and Serif. [Segoe UI Emoji](https://learn.microsoft.com/en-us/typography/font-list/segoe-ui-emoji) supplies color glyphs on supported systems. Unsupported sequences fall back to ordinary text. Technical errors and provider output can retain their original language.

Desktop preferences live in the Kepik config directory in `desktop.json`. The daemon handles connection storage separately. The step limit applies to subsequent turns for the current daemon lifetime. One step can issue multiple tool calls.

## Message actions

Hover over a message or tab to its controls. Reply actions stay below the reply and scroll with it. Prompt actions sit beside the bubble when space permits and below it on narrow displays. **Copy** keeps the original Markdown.

When reading earlier messages, choose **Latest** below the transcript to return to the end.

- **Edit** moves your prompt back into the composer in the same conversation. Kepik archives that turn and all later turns locally. Edit the text and send it when ready. Save or clear any existing draft first. If the connection drops before the edit is confirmed, review the reloaded history. The selected text stays in this window. A reload never repeats the edit.
- **Branch** under a final reply starts a separate conversation including that reply. The original conversation and its draft stay available.

Both actions leave project files as they are. Neither rolls back commands or file changes. After restarting Desktop, completed tool exchanges in Responses conversations are carried forward as quoted context. Kepik never resubmits a failed message automatically.

During a turn or while disconnected, you can still copy text. Editing and branching require a completed turn and a matching daemon.

The **⋯** menu on the last assistant reply of the latest closed turn lets you ask again or add an operator note. Sending the note starts one new turn. A long turn can make several model requests. During tool work the progress line counts distinct tool calls and model requests, including retries. A call can be refused, skipped or unsuccessful. Check its result before assuming anything changed.

If delivery is uncertain, keep your draft and choose **Reload**. This reloads the conversation without resending the message. Check the latest user entry before deciding whether to send again. If a turn stops after tools without recording an answer, the transcript shows a local activity count.

If Kepik reports a usage limit, check usage on the active account. For a ChatGPT plan limit, **Manage ChatGPT usage** opens [Usage](https://chatgpt.com/settings/usage). The [provider's limit code](https://developers.openai.com/siwc/token-sharing-open-source/errors-and-recovery) can apply to one app and does not specify a reset time. When access returns, send a normal message to continue. Pending queue entries remain available through a failed quota retry. A subsequent ordinary completion resumes the queue in order.

## Settings, shortcuts and reasoning

Open the question mark in the title strip or press **F1** for a searchable reference. **Edit shortcuts** opens the same editor as Settings. Each of the six configurable actions accepts Ctrl with a letter, optionally Shift, or F2 through F9. Editing keys, F1, Escape, zoom and Enter behavior remain separate. Press Escape to cancel recording. Duplicate assignments leave the old mapping intact. Reset shortcuts affects only those six actions. The design separates discovery as in [Slack](https://slack.com/help/articles/201374536-Slack-keyboard-shortcuts1) from remapping as in [VS Code](https://code.visualstudio.com/docs/configure/keybindings).

Settings has five sections. The two frequent switches are also on its first page.

- **Accounts & models** filters all providers, plans or connected accounts. In the model picker, Back returns to sources and **Add connection** opens accounts directly. See [subscription setup and billing](PLANS.md).
- **Appearance** controls language, source color, scheme, contrast, light or dark appearance, sidebar, zoom, typography, preview and reduced motion. The ten [color variants](design/material-3/color.md) include Expressive, Tonal Spot, Vibrant, Neutral, Rainbow, Fruit Salad, Fidelity, Content, Monochrome and CMF. The three-swatch previews use actual roles for the current seed, contrast and appearance. CMF allows an optional second source. Monochrome retains error color and original brand artwork. Menus use directional slide and fade inspired by [Material shared axis](https://developer.android.com/reference/com/google/android/material/transition/platform/MaterialSharedAxis).
- **Conversation** controls shortcut hints, sending, incoming text animation, visibility of provider summaries and **Long conversations → Summarize earlier messages with the model** (enabled by default; see [Long conversations](SETTINGS.md#long-conversations)). The progress trace animates while the daemon is working. Turning off animation still shows text as it arrives. Providers that buffer their replies can still produce a single update.
- **Reduce motion** takes effect immediately. If Windows disables animation effects, Desktop shows the effective setting and keeps your local choice. Re-enabling effects in Windows restores the saved choice. Windows versions without change notifications and WSL may need a restart to see the new preference.
- **Project and tools** shows the current directory and daemon permissions. Use it to share or revoke a reference folder, open a different project, display its path on the welcome screen, expand tool details or change the step budget.
- **Edit shortcuts** captures and saves actual key combinations. The shortcut reference reflects changes and the current editor mode.

Open **Reasoning effort** beside the model to choose a level for the current conversation. Finish any running turn first. Switching models resets the selection. Higher effort may use more tokens. On a compatible connection, missing levels can be set in the model's details. See [model capabilities and reasoning](SETTINGS.md#model-capabilities-and-reasoning).

Expand a reasoning card to read what the service made visible. A summary is labelled separately. In automatic mode the card opens while the model reasons and folds when the answer or a tool starts. You can keep cards open, keep them folded or hide them. A manual choice for a message takes priority over automatic folding. Hiding a card does not erase the local conversation or change the provider's request format.

## Long conversations

Changing to a smaller model can reduce what it sees. The local transcript stays intact. By default, **Settings → Conversation → Long conversations → Summarize earlier messages with the model** lets the active model choose which earlier exchanges stay visible; turning it off uses only local shortening ([details](SETTINGS.md#long-conversations)). Kepik keeps complete exchanges where possible and labels excerpts from earlier messages. Recent instructions take precedence. Individual facts can still be missing. Ask for the original passage if a number or exact phrase matters.

To revisit an older topic, include its exact name or reference number in your question. When a reference is distinctive and there is room, Kepik can restore the earlier message along with the next user message. This helps when the follow-up corrected a detail without repeating the name.

A project conversation can search and read its archived exchanges. For a chat without a folder, refer to a pasted document by the filename in its heading. Kepik can bring back the full paste when the reference is unambiguous and the document fits. The same name on multiple revisions is ambiguous.

Before switching to another folder, check the confirmation for other replies that would stop. Cancel to leave them running. Changes to startup options such as subagents take effect on the next launch if the worker is busy in another chat.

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
| Ctrl+N | Start a chat, keeping the current folder while a standard daemon is working |
| Ctrl+K | Search local conversations across projects and folderless chats |
| Ctrl+O | Choose a folder and review its permissions |
| Escape | Back out of a panel or collapse the expanded editor |
| Stop | Request interruption and wait for the daemon's result |

Closing with drafts or active work requires confirmation. The history list uses a local title or a short preview of the first accepted prompt. There is no model request to generate titles.

Assistant text supports headings, emphasis, lists, task markers, quotes, inline and fenced code and locally scrolling tables. Links and remote images stay inert. Copying code preserves the original lines. Use the project review dialog for eligible uncertain writes. If the dialog is unavailable, inspect the interrupted turn in the TUI. A refused edit with evidence that nothing was published can be retried after reading the current lines. An older unresolved receipt remains unresolved until explicitly settled. See [settlement](decisions/002-in-doubt-settlement.md).

## Design review

For this project, *AI slop* describes work that looks plausible on initial inspection and costs the user time, clarity or trust in use. A particular font, hue or corner radius is weak evidence. Test a decision by removing it, replacing its content with real data or forcing it to fail. The [Microsoft Research analysis of homogenization](https://www.microsoft.com/en-us/research/publication/interrogating-design-homogenization-in-web-vibe-coding/) describes how defaults can persist throughout generation. It is a risk analysis of web design. The judgments below come from reviewing Kepik's own windows and workflows.

| Failure pattern | How to expose it | Decision for Kepik |
|---|---|---|
| The product becomes a list of its features | Open with no folder, then an empty project. Count the choices between intent and typing. Try removing prompts, the second mascot and provider navigation. | Start in the composer and show the actual project name only when attached. Defer the empty drawer. Show account controls inside Settings. Show a setup route when there is a draft and no model. |
| Decorative hierarchy replaces task hierarchy | Look away from the words. Which action attracts attention? Does that action work right now? | Reserve the strongest action for the current state. Remove repeated signifiers of AI, keep one hand-drawn hedgehog on the empty canvas, retire the illustration when work starts. |
| A theme name stands in for platform integration | Change the source hue, test dark and light, compare the raw swatch and the readable roles. | Use the Windows system accent as the seed. Display the source swatch in Settings. Use a tonal palette to keep long reading surfaces quiet. |
| The demo only fits one frame | Try a narrow window, a long path, a large catalog, scaling and keyboard navigation. Count usable rows. | At 125% scaling the initial dialog exposed one provider at a time. Allocate the panel height before laying out its scroll area. Below 840 logical points, use a compact rail or top-bar controls and show history on demand. |
| A mock history looks useful until the second visit | Make several real sessions without assigned titles. Restart and try to find the smallest recent task. | Derive the preview from an accepted prompt. Sort by time, since a long old journal would dominate an event-count sort. Keep drafts accessible without writing them to journals. |
| Successful-looking text substitutes for an outcome | Send duplicate events, an ambiguous edit, a missing receipt or an interrupt during streaming. Reopen the session. | Reconcile event identities, keep receipts inspectable and preserve unresolved outcomes. One failed precondition must not strand a project when the daemon can prove no publication. |
| An agent's local improvement worsens the whole | Review adjacent surfaces together. A local account picker, another in the drawer and a third in the composer each seem convenient in isolation. | Assign one owner to each decision. Settings owns connections, the composer owns sending, the transcript owns results and the daemon owns execution. |

### Applying Material 3 Expressive

[Google's design research](https://design.google/library/expressive-material-design-google-research) ties expression to attention and comprehension. [Dynamic color](https://developer.android.com/develop/ui/compose/designsystems/material3) separates input colors from roles. Kepik implements these ideas in Rust with custom egui controls. It has no certification or equivalence claim to Google's native component library.

* Resolve the full theme from one variant and use the matching on-colors. Expressive is the default. The variant determines the applicable specification. Resolve accent and surface roles together and check text and interaction layers under all contrast settings. See the [portable Material 3 Expressive guide](design/material-3/README.md).
* On Windows, observe [UISettings colors](https://learn.microsoft.com/en-us/windows/apps/desktop/modernize/ui/apply-windows-themes) and [animations](https://learn.microsoft.com/en-us/uwp/api/windows.ui.viewmanagement.uisettings.animationsenabled) off the paint thread. The listener [activates the class](https://learn.microsoft.com/en-us/windows/win32/api/roapi/nf-roapi-roactivateinstance) for its own WinRT apartment. WSL samples Windows once at startup when interop works. Other environments fall back to the window appearance and Kepik seed.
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
KEPIK_DESKTOP_TEST_DAEMON="$PWD/target/debug/kepik-daemon" cargo test --locked -p kepik-desktop owned_daemon -- --ignored --nocapture
cargo test --locked -p kepik-daemon --lib daemon::settings::library::tests
cargo test --locked -p kepik-daemon --lib folderless
cargo test --locked -p kepik-core --lib folderless
cargo test --locked -p kepik-daemon --lib daemon::settings::tests
cargo test --locked -p kepik-core --lib -- tools::runtime::tests tools::fs::tests
```
