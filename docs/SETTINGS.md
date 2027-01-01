# Settings and provider accounts

In Desktop, press **F2** for Settings or **Ctrl+M** for the model picker.
See [Desktop file and command access](#desktop-file-and-command-access)
for per-chat permissions.

In the terminal, run `kepik` from the project directory. Press **F2** or enter `/settings`.
Click a tab or press Tab and Shift-Tab. Click anywhere on a row, or use the
arrow keys and Enter. Esc goes back. When space permits, click the settings hint at the bottom of the terminal.

- **Appearance** controls the light, dark or automatic theme, reduced motion,
  terminal bell, reasoning cards, tool details and verbosity. Preferences
  live in `$XDG_CONFIG_HOME/kepik/tui.json` or `~/.config/kepik/tui.json`.
- **Agent** adjusts the step limit for subsequent turns in this daemon.
  The presets span 20 to 500. For another limit or a persistent default,
  set `KEPIK_MAX_STEPS` before launch. A single step can call several tools.
  Workspace permissions and child budgets stay unchanged.
- **Accounts** also opens with `/connect`. Type to filter providers or models.
  Backspace edits the filter. Esc clears it. Select a provider to manage
  its accounts or choose a model for a new conversation. The previous chat
  remains available through the session picker. Clear any draft first.

## Desktop file and command access

Choose a standard default under **Settings → Project and tools → Permissions**.
Expand the selector under the composer to change one conversation. With
keyboard focus on the selector, press Enter, use the arrows to move and
Space to select. Escape closes it.

**Checking access with Kepik…** means the daemon still needs to confirm
the mode before sending. In a new chat, the first send triggers this check
if you chose a different mode. If confirmation fails, the folded selector
shows **Check access** even after you dismiss the error. Reopen it, select
a mode again and send the draft when ready. You can retry the same mode.
If saving global defaults fails, a chat that already has its own confirmed
mode (or active Admin access) stays usable with that mode while drafts that
follow the default stay blocked; any selector choice retries the refused
default.

| Mode | Project files | Commands |
| --- | --- | --- |
| Ask | Read and search. Confirm each write or edit. | Off |
| Auto | Read and change files inside the project. | Project sandbox when available. Choose network access under **Advanced**. |
| Full access | Also use absolute paths in eligible local folders. | Direct Windows commands with the account's current rights and network access. On Linux, commands stay in the project sandbox. |

A managed conversation has its own folder. A folderless conversation has no
local file tools. A read-only connection cannot run commands or edit files.
Sharing a reference folder adds only read access. Provider connections and
integrations have separate settings.

On Windows, **Full access** starts PowerShell directly in the project
directory, outside the sandbox. **Auto** requires the Windows MXC sandbox
even with network access enabled. If MXC is unavailable, project commands
stay off. File tools can still work.

For custom Windows launches, direct execution requires all three grants
(`KEPIK_EFFECTS=machine`, `KEPIK_EXEC_ROOT=machine` and `KEPIK_EXEC_NET=full`).
With isolated networking (`KEPIK_EXEC_NET=isolated`) or project command
scope, commands still require MXC. In a tool-enabled workspace, an explicit
chat mode takes precedence over the standard default.

On Windows, absolute paths in file tools such as `read` and `list_dir`
require a verified local fixed drive. Optical drives, including mounted
ISO images, are outside this grant. Admin uses the same file-tool limits.
Windows commands have their own permissions.

Full access does not make Kepik an administrator. For example, Windows
requires administrator rights even to [list the boot configuration](https://learn.microsoft.com/en-us/windows-hardware/drivers/devtest/bcdedit--enum).
When a command reports access denied, keep the results of completed checks
and investigate the specific resource. Approving the same command again
does not change Windows permissions.

High-risk operations still need a separate decision. Review the full command
in the approval card, including the last operation in a pipeline. Sensitive
values may be redacted. These one-time decisions cannot become a rule for
the rest of the conversation. See the [technical boundaries](decisions/006-workspace-access.md).

### Windows administrator access for one chat

When Desktop runs normally on Windows, **Admin** is available for chats
with a project or private workspace and a connection that supports tools.
The direct Gemini API supports workspace tools, including when selected
through `KEPIK_PROVIDER=google`. The workspace permissions still apply.

**Admin** gives one chat Full access with Windows administrator rights.
Commands can change protected files and security settings for everyone on
the PC. Use this only with trusted content. High-risk actions still require
separate approval.

- **Existing chat.** Choose **Admin** under the composer once the current
  reply finishes. Confirm the warning the first time in this window. A
  command that reports a Windows permission error can offer **Request
  administrator access** in its details. The error alone never opens a
  dialog. The draft stays unsent and failed commands are never replayed.
- **New chat.** Select **Admin** before sending. **Admin on send** means
  the first send will request access. Reconnecting to the same unsent
  draft keeps the selection. Kepik sends the unchanged draft only after
  Windows grants access and Kepik verifies the chat and its empty history.
  Cancelling keeps your draft and previous permissions.
- **Default for new chats.** Under **Settings → Project and tools → Windows
  administrator**, enable **Offer Admin for new chats** and confirm
  **Use for new chats**. The first send in each new chat with workspace
  tools goes straight to Windows consent. Select a standard mode before
  sending to skip the prompt. Desktop starts normally.

Desktop stays open while switching to a dedicated administrator daemon.
**Admin** in the folded selector indicates active access. Changing models
or providers, reloading the catalog, editing a message, setting the step
limit and choosing a reference folder keep Admin active. Account changes
and global defaults use an on-demand standard worker without a project,
tools or an attached chat.
Launch settings take effect on the next standard connection. A branch opens
in standard mode. A failed handoff keeps the original chat and draft.

Windows controls the [User Account Control (UAC) prompt](https://learn.microsoft.com/en-us/windows/security/application-security/application-control/user-account-control/how-it-works)
each time Kepik starts an administrator daemon. The daemon must run under
the same Windows account as Desktop. Kepik saves the preference only.
It never stores Windows credentials or reuses consent for another chat.

To end access, choose **Ask**, **Auto** or **Full access**, switch chats
or close the window. Turning off the new-chat preference leaves the current
chat unchanged. If you launched Desktop itself as administrator, close it
and reopen it normally to return to standard Windows permissions.

### Reading a Windows command failure

Direct commands look for `pwsh.exe` on PATH and in the PowerShell 7
installation folder, then fall back to Windows PowerShell. MXC uses
Windows PowerShell. Check the shell version when a command depends on
newer syntax or native argument handling.

When the Windows host omits [`PATHEXT`](https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.core/about/about_command_precedence?view=powershell-7.6)
or leaves it empty, the child shell receives `.COM;.EXE;.BAT;.CMD`.
Kepik preserves custom extension lists and leaves the parent environment alone.

In a batch, a normal failed process can still be followed by read-only tools.
The first operation that could change state stops the rest of the batch.
Any shell command counts as a potential change, even if its stated goal is
inspection. Run independent shell checks in separate batches. An explicit
stop or a loss of supervision can also stop reads.

An invalid `cited_paths` entry prevents launch. Declare only files expected
to change and omit the list for read-only checks.

`NOT_RUN` means the call never started. Its command has no exit code.
An uncertain result can mean a process started and some work took place.
Play carries failure references across linked turns. The references describe
individual commands, not the current status of the whole task.

When a command prints a table followed by text, Kepik finishes formatting
the table so that the later lines remain visible. A receipt that says
**No visible console output** still includes the exit code. This means
the captured streams contained no visible text. Check the command's
intended effects before deciding whether to run it again.

Some programs send UTF-16LE through a PowerShell text pipeline. Kepik
recognizes split line endings and preserves the replacement character
`�` where the earlier conversion already lost a character.
For readable native output, keep standard output and standard error separate
when possible. [PowerShell treats merged streams as text](https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.core/about/about_redirection?view=powershell-7.5#example-7-redirecting-binary-data-from-a-native-command).

An unhandled native failure can stop the script before later commands run.
Check the reported line and exit code. An assignment can capture diagnostics
and `Out-Null` can discard them. Kepik explains these cases without printing
the captured values. After `--%`, put the next statement on a new line.

To handle a native failure, check
[`$LASTEXITCODE`](https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.core/about/about_automatic_variables?view=powershell-7.5#lastexitcode)
immediately. Printing or saving it leaves its value intact. If you recover,
use an explicit `exit 0` to report success. A later optional cmdlet such as
`Get-Item -ErrorAction Ignore` can leave the earlier code visible. With
`& $tool`, Kepik tracks the invoked command even if an argument changes
`$tool`. A second native failure with the same code still counts.

`$?` reports PowerShell success in the scope where you check it. After
`& { ... }` or `. { ... }`, the block can succeed even when a program
inside it returned a nonzero code. With `2>&1`, a native program can emit
a warning and exit successfully. A later pipeline stage can still fail.
Check `$?` immediately for the pipeline and `$LASTEXITCODE` for the program.

An `if` that tests the captured output right after the command also counts as
a check, for example `$path = where.exe tool; if (!$path) { ... }`. The script
continues. End it with `exit 0` if the missing tool is not a failure.

A program that writes warnings while its error output is redirected keeps
running, in any part of the script. Errors from cmdlets, missing commands and
exceptions still stop the script. When a script redirects errors, an error
that one of its own advanced functions reports without throwing is displayed
and the script continues, as in a plain PowerShell window. A script that sets `$ErrorActionPreference`
gets the standard PowerShell behavior for the value it chose.

#### Reading the first few rows

`Select-Object -First` can stop a native producer before its exit code is
available. PowerShell then records `-1`, which Kepik does not treat as a
failure of the program. If Kepik warns that the code may be stale, use
[`Select-Object -First 10 -Wait`](https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.utility/select-object?view=powershell-5.1)
only for finite output. It displays up to ten items and lets the producer
finish, so an error after the tenth item can still reach the receipt.

Kepik adds this behavior automatically for a few literal commands piped
directly to the built-in `Select-Object` or `select`. They must resolve to
the Windows system executables. Examples include `tar -tf archive.zip` for
a regular archive in the current local directory, `bcdedit /enum` and
`cmd.exe /d /c "echo ready"`. A variable archive name, an intervening
pipeline stage or a function shadowing either command disables automatic
waiting. Kepik respects an explicit `-Wait:$false`.

## Connecting

| Option | How to connect | Usage |
| --- | --- | --- |
| [ChatGPT](https://developers.openai.com/siwc/token-sharing-open-source) | Sign in with ChatGPT in your browser and grant plan usage | Eligible plan allowance through the Responses API. Manage usage opens ChatGPT settings. |
| [OpenRouter](https://openrouter.ai/docs/guides/overview/auth/oauth) | Authorize a key in the browser. Review the budget and expiration before agreeing. | OpenRouter credits |
| OpenAI API | Add a key or set `OPENAI_API_KEY` | Separate API billing |
| Google Gemini API | Add a key or set `GEMINI_API_KEY` or `GOOGLE_API_KEY` | Gemini API with native tools and thinking summaries |
| Anthropic API | Add a key or set `ANTHROPIC_API_KEY` | API billing. [Claude subscription credentials are restricted](https://code.claude.com/docs/en/legal-and-compliance). |
| [Subscription presets](PLANS.md) | Select the service and region and enter a dedicated plan key | Check plan limits and overage settings before use. |
| Compatible API | Set `KEPIK_BASE_URL` and optionally `KEPIK_API_KEY` before launch. Daemon settings take precedence. | Configured OpenAI Chat Completions server, including local services |
| Custom provider | Enter a name, API base and optional key, then preview and save. | Separate Chat Completions destinations with their own model lists and account choices |

For a key-based provider, click **Add key** or press **F3** on its row.
Paste a single key into the masked field, then click **Save** or press Enter.
Only enter keys in this field. Each new key becomes a separate active entry.
Select an individual entry to remove it. Environment variables remain
available when no saved keys remain. A saved key takes priority.

### Custom providers

Open **Accounts & models → Add custom provider** in Desktop or **/connect →
Add custom provider** in the terminal. Give each service a distinct name.
Enter its complete Chat Completions API base, such as
`https://gateway.example/team/v1`. A bare origin defaults to `/v1`.
Keep custom prefixes such as `/gateway/v4`. Leave off `/models` and
`/chat/completions`. Use HTTPS for remote servers. Local services may use
HTTP on a loopback address. Put credentials only in the masked key field.

Choose the catalog format that matches the server.

| Format | Requests made during discovery |
| --- | --- |
| Standard | Reads `GET {base}/models`, including supported cursor pages. On [OpenRouter](https://openrouter.ai/docs/guides/overview/models#output_modalities) it requests all output modalities. |
| Ollama | With a base such as `http://localhost:11434/v1`, reads [tags](https://docs.ollama.com/api/tags) and [model details](https://docs.ollama.com/api-reference/show-model-details). The open picker can reuse details for unchanged digests. |
| LM Studio | With a base such as `http://localhost:1234/v1`, reads [the local catalog](https://lmstudio.ai/docs/developer/rest/list) at `/api/v1/models`. |

In Standard mode, Kepik can automatically read up to 24 additional
[model cards](https://docs.mistral.ai/api/endpoint/models) per check via
`GET {base}/models/{id}` when context or input details are missing.
It accepts a response only for the exact ID and keeps explicit list values.
Automatic checks can reuse previous details. Reload manually to request
fresh details.

**Preview models** sends the entered key to the selected server if supplied.
Discovery never sends a prompt. Add up to 64 comma-separated manual model IDs
when the list is incomplete or unavailable. Access denials still require a valid
key. Manual entries have no verified capabilities.

Select a row in the preview to inspect input and output formats, context
window, input and output token limits, vision, video, audio, tools,
reasoning, streaming and structured output. An absent value stays unknown.
These are provider declarations. The shared context window, input limit
and output limit can differ. The smaller of the shared and input limits
constrains the prompt when both are known.
Models explicitly marked as incompatible with text chat are for inspection
only. In the preview, turn off **Show in model picker** to hide an ID.
New IDs appear by default. Choose **Save provider** after review. Leaving
the form without saving keeps the previous configuration.

To change it later, open the provider and choose **Edit provider**.
Renaming keeps its keys. Replacing the destination or catalog format requires
another preview and explicit confirmation. No saved key is sent to the new
destination. Replacement retires the old connection, so previous chats
require an explicit model change. Removal also clears that provider's local
keys. In **Compatible API**, **Set up saved accounts** copies the configured
address into a new form. Enter the key separately.

### Model capabilities and reasoning

Review a model when adding a connection or reopen its details later. **Auto**
uses the latest available service information. **Yes** and **No** override
one field for that connection and exact model ID. Resetting one field keeps
the others. The saved choices live in `model-overrides.json` in Kepik's
state directory. They contain no credentials. A positive override cannot add
a feature to the service.

- Images are sent unless you choose **No**. A negative service declaration
  is advisory because some catalogs are incomplete. To prevent sending an
  image, remove it from the draft or choose **No**.
- Audio, video and PDF input need both an affirmative setting or declaration
  and a compatible encoder. Check the composer notice before sending.
  A file name and size alone do not let the model inspect the contents.
  Text excerpts and workspace file tools follow their own rules.
- **No** for tools disables the workspace tool loop on the next turn.
  **Yes** cannot grant file permissions or enable a tool on a route that
  cannot use it.
- Compatible Chat Completions connections can report reasoning levels or
  just support for reasoning. With only a support flag, Kepik offers
  standard choices as a starting point. The service may reject them.
  The advanced field controls the request format. Choose it only if the
  service documents a different format. Native connections use Kepik's
  verified controls.

In the terminal, use `/effort` for the current conversation and F6 for
model details in Accounts. Alt+W toggles the nearest reasoning card.
Ctrl+W changes the overall display preference.

On a compatible connection, **Default** omits the effort field. **No
reasoning** requests `none` or the service's equivalent. A missing field
leaves the decision to the service. A provider can accept an option and
ignore it. Effort is a conversation choice. Capability edits apply across
conversations using the same model on the same connection.

Reasoning cards display a provider summary or reasoning text explicitly
marked for display. Content may be sensitive and remains part of the local
session. Display preferences do not change what the service returns.
Kepik keeps protocol signatures and encrypted items out of the cards.

### Model catalog refresh

Opening a custom model list queries the server. In **Accounts & models**,
Desktop can check again once a minute while the list is visible and the
window has focus. It marks new IDs. Use **Reload** in Desktop or **F5** in
the terminal for an immediate check. **F6** shows details in the terminal.
The confirmation preview stays fixed. Refresh never selects a model for you.

In the Desktop model picker, **Reload** preserves the search. An incomplete
catalog can lack models or details. On a failed refresh, the picker labels
a previous list when the daemon can verify its source. Otherwise it shows
the error so you can retry.

- For a saved custom provider, the previous list must be less than five
  minutes old and match the provider configuration and active account.
  A failed retry does not extend that period. If a detail request fails
  temporarily, Kepik can use the previous context limit for the same ID
  within that period to plan a turn.
- The default compatible connection can reuse a catalog for 30 seconds.
  **Reload** bypasses this cache and can show a previous list for the
  same endpoint and credentials after a temporary outage. When the server
  rejects a credential, the picker shows no choices and checks again on
  reopen. A later outage can bring back the previous list, marked as such.
  When the initial lookup fails, IDs from conversation history
  may appear. A configured or historical ID alone cannot establish
  that the current account has access.

### Multiple accounts

Open **ChatGPT plan** for **Manage usage**, **Add account**, model selection
and individual account actions. OpenRouter also uses the browser. Each new
login becomes active. Choose a saved account to change the selection. Its
number remains stable when another account is removed, even when two
registrations have the same email address. Signing out of ChatGPT keeps the
registration for reconnection. **Remove** forgets a signed-out registration.
If you remove the active account, select another before sending a message.

**Auto-switch accounts** in the terminal and **Switch accounts automatically**
in Desktop are off by default. Choose an active account and connect at least
two accounts on the same provider to enable this option. It authorizes
Kepik to send the prompt, conversation history and public tool observations
to another saved account for that provider. Usage is charged to that account
under its own terms. Only enable this for accounts authorized for the same
work. The [ChatGPT plan](https://developers.openai.com/siwc/token-sharing-open-source/profiles-and-sessions)
and OpenAI API remain separate. Environment keys stay outside the pool.
For a configured compatible endpoint, create a saved custom provider from
its address, then add each key to that provider.

Kepik recognizes an explicit credit balance refusal, an
[OpenRouter credit refusal](https://openrouter.ai/blog/tutorials/llm-api-rate-limits/)
or a [ChatGPT usage limit](https://developers.openai.com/siwc/token-sharing-open-source/errors-and-recovery)
on the selected registration. This last signal can be specific to the app.
It does not establish a remaining balance or reset time. Check
[ChatGPT usage](https://chatgpt.com/settings/usage) before resuming the account.
Generic 402 or 429 responses, temporary rate limits, authentication errors
and [key, project or organization spending caps](https://developers.openai.com/api/docs/guides/error-codes)
do not switch accounts. A provider with no precise signal requires manual
selection.

For compatible APIs, the exact `credit_balance_exhausted` code is a
recognized signal. The built-in checks also distinguish
[Mistral wallet depletion](https://docs.mistral.ai/resources/error-glossary)
from billing caps, [Gemini prepayment depletion](https://discuss.ai.google.dev/t/api-update-depleted-prepay-credits-now-return-http-402-instead-of-429/183654)
from throttling, and specific balance errors on
[DeepSeek](https://api-docs.deepseek.com/quick_start/error_codes) and
[MiniMax](https://platform.minimax.io/docs/api-reference/errorcode).
Vendor-specific codes are accepted only on their documented origins.

Before any output from the refused request, and only after all prior tools
have settled, Kepik can retry that request using the next eligible account in
list order. It keeps the same model, provider, conversation and turn budgets.
A note identifies the old and new account numbers. Completed tools stay
completed. Private Responses replay items stay with their issuing account.
Enabling automatic switching keeps the current account's verified model
limits. After a switch, the old window size is only a planning estimate.
The replacement uses your configured response allowance where supported,
subject to its own provider limits.
The replacement stays active for future turns on that provider. Paused
accounts remain out of rotation until explicitly selected again. If no
eligible account remains, the turn stops and queued work stays on hold.

For compatible servers without a model catalog, press **F4** on the
provider row and enter the exact model ID supplied by the provider. This
also works with the presets below. Selecting an ID does not verify
access or tool support. Providers can restrict clients, models, regions or
tools. Check your plan and billing settings, including any paid overage
option, before sending a prompt.

## Additional Chat Completions presets

The daemon ships a fixed list of endpoints based on [Models.dev](https://models.dev/)
and provider documentation. Depending on the provider, it shows local model
suggestions or retrieves a remote catalog on request.
Each preset takes a separate key. Use a plan key for a plan endpoint.
Check [subscription connections](PLANS.md) for key formats, regional limits,
OpenCode Go balance usage and MiniMax Credits. [Z.ai restricts Coding Plan](https://docs.z.ai/devpack/tool/others)
to listed tools. You can remove an old key. Z.ai API requires a separate
connection with pay-as-you-go billing.
These presets cover the Chat Completions protocol. Being listed does not
guarantee that every account or model supports Kepik's requests.

| Provider | Optional environment variable | API base |
| --- | --- | --- |
| OpenCode Go | `OPENCODE_GO_API_KEY` | `https://opencode.ai/inference/go/openai/v1` |
| MiniMax M Plan (Token / Coding Plan) | `MINIMAX_PLAN_API_KEY` | `https://api.minimax.io/v1` |
| Kimi Code Plan (China) | `KIMI_CODING_CN_KEY` | `https://api.kimi.com/coding/v1` |
| Kimi Code Plan | `KIMI_CODING_KEY` | `https://api.kimi.ai/coding/v1` |
| Alibaba Coding Plan | `ALIBABA_CODING_PLAN_API_KEY` | `https://coding-intl.dashscope.aliyuncs.com/v1` |
| QwenCloud Token Plan | `ALIBABA_TOKEN_PLAN_API_KEY` | `https://token-plan.maas.qwencloudapi.com/compatible-mode/v1` |
| StepFun Step Plan | `STEPFUN_PLAN_API_KEY` | `https://api.stepfun.ai/step_plan/v1` |
| Xiaomi Token Plan (EU) | `XIAOMI_PLAN_API_KEY` | `https://token-plan-ams.xiaomimimo.com/v1` |
| Umans (prepaid) | `UMANS_AI_CODING_PLAN_API_KEY` | `https://api.code.umans.ai/v1` |
| SCNet Token Plan | `SCNET_TOKEN_PLAN_API_KEY` | `https://api.scnet.cn/api/llm/v1` |
| Ollama Cloud | `OLLAMA_API_KEY` | `https://ollama.com/v1` |
| Poe | `POE_API_KEY` | `https://api.poe.com/v1` |
| OpenCode Console | `OPENCODE_API_KEY` | `https://opencode.ai/inference/openai/v1` |
| MiniMax API (pay as you go) | `MINIMAX_API_KEY` | `https://api.minimax.io/v1` |
| Z.ai API (pay as you go) | `ZAI_API_KEY` | `https://api.z.ai/api/paas/v4` |
| DeepSeek | `DEEPSEEK_API_KEY` | `https://api.deepseek.com/v1` |
| Mistral AI | `MISTRAL_API_KEY` | `https://api.mistral.ai/v1` |
| xAI | `XAI_API_KEY` | `https://api.x.ai/v1` |
| Moonshot AI | `MOONSHOT_API_KEY` | `https://api.moonshot.ai/v1` |
| Groq | `GROQ_API_KEY` | `https://api.groq.com/openai/v1` |
| NVIDIA | `NVIDIA_API_KEY` | `https://integrate.api.nvidia.com/v1` |
| Hugging Face | `HF_TOKEN` | `https://router.huggingface.co/v1` |
| Together AI | `TOGETHER_API_KEY` | `https://api.together.xyz/v1` |
| Cerebras | `CEREBRAS_API_KEY` | `https://api.cerebras.ai/v1` |
| Fireworks AI | `FIREWORKS_API_KEY` | `https://api.fireworks.ai/inference/v1` |
| Alibaba Cloud | `DASHSCOPE_API_KEY` | `https://dashscope-intl.aliyuncs.com/compatible-mode/v1` |
| Scaleway | `SCALEWAY_API_KEY` | `https://api.scaleway.ai/v1` |
| Xiaomi MiMo | `XIAOMI_API_KEY` | `https://api.xiaomimimo.com/v1` |
| StepFun | `STEPFUN_API_KEY` | `https://api.stepfun.ai/v1` |
| SambaNova | `SAMBANOVA_API_KEY` | `https://api.sambanova.ai/v1` |
| Nebius | `NEBIUS_API_KEY` | `https://api.tokenfactory.nebius.com/v1` |
| SiliconFlow | `SILICONFLOW_API_KEY` | `https://api.siliconflow.com/v1` |
| Chutes | `CHUTES_API_KEY` | `https://llm.chutes.ai/v1` |
| Helicone | `HELICONE_API_KEY` | `https://ai-gateway.helicone.ai/v1` |
| DigitalOcean | `DIGITALOCEAN_ACCESS_TOKEN` | `https://inference.do-ai.run/v1` |
| Baseten | `BASETEN_API_KEY` | `https://inference.baseten.co/v1` |
| Weights & Biases | `WANDB_API_KEY` | `https://api.inference.wandb.ai/v1` |
| Prime Intellect | `PRIME_API_KEY` | `https://api.pinference.ai/v1` |
| Friendli | `FRIENDLI_TOKEN` | `https://api.friendli.ai/serverless/v1` |
| Featherless AI | `FEATHERLESS_API_KEY` | `https://api.featherless.ai/v1` |

## Long conversations

When a conversation outgrows the model, Kepik keeps recent exchanges whole
and shortens older ones. In Desktop, **Settings → Conversation → Long
conversations → Summarize earlier messages with the model** also lets the
active model choose which earlier exchanges stay visible. It starts on.

The model reads excerpts from the journal, can ask for a longer passage and
ranks what to carry forward. If it writes a note, the note must quote text it
was shown and pass a second check. Kepik copies the chosen passages from the
original messages. The journal keeps everything. Kepik reuses the choice after
a restart and asks again only after six more completed turns with new content.
Until then, long replies the model has not reviewed share the room with its
choices, newest first.

Each review uses one to three requests to the active model, counts toward the
limits of the turn and appears in **Token usage**. It ends after 45 seconds or
when you press **Stop**. If you send a message, Kepik lets the request in
progress finish, then drops the review. If it fails, Kepik keeps
its local selection and answers normally. Sub-agents never start a review.

For the terminal or a standalone daemon, model compaction starts off; set
`KEPIK_MODEL_COMPACTION=1` (or `true`/`on`) before launch to enable it (invalid
values fail daemon startup). In Desktop, it starts on unless you turn it off
in Settings or set `KEPIK_MODEL_COMPACTION=0`, `false` or `off` before saving
a Desktop choice; a saved choice takes precedence over the environment variable.

To see what a conversation used, open its **…** menu while it is on screen and
choose **Token usage**. Totals include reviews and sub-agents. They are marked
as partial when a provider did not report every number.

## Storage and session boundaries

The paired launcher authorizes settings operations for its TUI. A standalone
TUI can change local appearance. Use `kepik launch` for account management.
Browser authorization uses a temporary loopback listener and PKCE. The
browser must be able to reach the daemon's loopback address.

On Windows and WSL with Windows interop, the daemon encrypts browser grants
and keys entered in Settings using Windows DPAPI for the current Windows
user. On Windows the daemon calls [CryptProtectData](https://learn.microsoft.com/en-us/windows/win32/api/dpapi/nf-dpapi-cryptprotectdata)
and [CryptUnprotectData](https://learn.microsoft.com/en-us/windows/win32/api/dpapi/nf-dpapi-cryptunprotectdata)
in process. WSL uses a private pipe to Windows PowerShell for DPAPI calls.
The encrypted files live under `KEPIK_HOME` and are bound to that directory
and their original slot. Windows and WSL normally have separate state roots. Other software
running as the same Windows user can also use DPAPI. A public ChatGPT
registration file retains the installation UUID. Older files may also
contain a public client ID and account digest. New client bindings live
inside the protected account list. Older single-account vaults are read
in place and upgraded on the first update to that slot, including a token
refresh. Binary rollback leaves account storage untouched. Older builds
cannot read upgraded slots. Use the updated launcher and daemon together
before editing saved credentials.

If protection is unavailable, the UI warns and new credentials can be used
only in memory. Expiry, revocation or a changed profile can require sign-in
again. ChatGPT grants refresh in the background. Sign out attempts remote
revocation and clears the local grant. Disconnecting OpenRouter removes the local
copy. Revoke the key separately in [OpenRouter](https://openrouter.ai/settings/keys).

Each session keeps its provider and model. The selected account applies to
subsequent requests on that provider. A denied ChatGPT grant
does not switch to billed API usage. Kepik never imports browser cookies,
Codex credentials or ChatGPT conversations. The [ChatGPT preview](https://developers.openai.com/siwc/token-sharing-open-source/preview-limitations)
uses streaming requests with storage disabled. Exact Responses tool batches
stay in memory, up to 16 MiB per session. A restart or fork loses that
continuation data. If a conversation requires a missing batch, use
`/connect` to start another conversation. The account can remain connected.
