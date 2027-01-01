# ADR-007 — Command lifetime and provider retries

A user should be able to tell what ran, what is still available and what
might have changed. The same distinction must reach the next model request.
The [workspace access decision](006-workspace-access.md) still owns grants.

## How a command runs

Every project command starts in a fresh shell in the project directory.
Use a project-relative file for work shared between commands and the file
tools. A change to the working directory or a shell variable ends with that
invocation.

| Resource | Lifetime | Boundary |
| --- | --- | --- |
| Relative project file | Until changed or removed | The project, including a conversation's private project |
| Tool HOME | Across commands in the same project and OS | `.kepik-home-windows` or `.kepik-home-linux` |
| Windows AppData | Same as tool HOME | Local and Roaming below that home |
| TEMP, TMP, TMPDIR, sandbox /tmp | One command | Scratch is disposable |
| Windows ProgramData and ALLUSERSPROFILE | One command | A private machine configuration directory below command scratch |

Tool data in the project is workspace data. Do not treat it as a credential
store. A different project has its own home. Worker and MCP profiles retain
their existing lifetime. Never construct a host path from a sandbox variable.

Windows uses an explicit environment. MXC starts with disposable package
directories. After parsing, the shell creates the tool directories one level
at a time and rejects junctions before creating children. Native tools can
look up machine defaults without reading the host's configuration. Python
pipes use UTF-8. File codecs remain the program's decision. A network grant
does not guarantee access to management services or the user's SSH keys.

PowerShell 5.1 can turn redirected native stderr into a terminating shell
error. The embedded runner uses syntax tree boundaries. It scopes the
preference to the resolved executable, keeps merged diagnostics as text
unless the script sorts error records itself, and checks status after the
pipeline. It treats an immediately following
status check as a handler. It leaves deferred script blocks and functions
under the author's control. It does not interpret arbitrary output or
guarantee that a script returning zero achieved its objective. Validate
file contents or check the target service directly.

## Interpreting a receipt

The configured deadline is in milliseconds. Omitting it gives 120,000 ms.
The maximum is 300,000 ms. Preparation and process creation have their own
measurements. The supervision measurement includes cleanup. A timed-out
process can have made changes before termination. The OS termination code
stays in diagnostics. The user and model see the deadline and a prompt to
check the target before repeating the command. An incomplete supervisor
cannot establish a settled process exit during recovery.

An independent reader may run after a failed read. A skipped writer has a
receipt but has never crossed the dispatch boundary. Chat Completions
gateways can reuse a numbered slot such as `write_1` in a later response.
Each occurrence receives a fresh engine ID. The engine retains dispatched
intents for that slot, including A followed by B followed by A. Duplicate
siblings, unsettled work and opaque IDs remain protected. A skipped call
requires a new proposal and the ordinary authorization checks.

A successful edit can justify rerunning a check. The engine tracks command
text by digest across edits for sparse advice at 3, 6, 12 and subsequent
doublings of the batch count. It makes no claim that outputs match. A new
user instruction resets the advice. The separate effect guard uses the
full canonical intent and retains its own budget.

## Provider decisions

| Evidence at stream setup | Action |
| --- | --- |
| Recognized hard usage limit | Apply the existing explicit account policy or stop |
| 429 without a delay or a recognized transient signal | One retry on a fresh request after one second, none after tool work or an earlier retry |
| A single valid Retry-After up to 15 seconds | For an otherwise eligible retry, wait at least the advertised duration and the local backoff |
| Longer, malformed or repeated Retry-After | Stop automatic retries |
| A Gemini 429 without the header, with a `RetryInfo` delay in its error details | Same rules as Retry-After, unless a quota ID names a daily limit |
| Previously visible output or unsettled actions | Keep existing replay barriers |

Both delta seconds and HTTP dates are accepted. An absolute date uses the
server's Date when available to reduce clock skew. Free-form messages never
authorize an account change. Cancellation interrupts backoff. A retry of
a follow-up request keeps the existing tool results. The engine never
lengthens a command deadline automatically or changes the chosen model.

## Resuming a stopped stream

An immediate stop can arrive alongside an already buffered provider frame.
Check the immediate stop first during both setup and streaming, using
[Tokio's explicit polling order](https://docs.rs/tokio/1.53.3/tokio/macro.select.html#fairness).
A stop at a message boundary keeps its existing behavior.

The journal can retain partial provider facts even when a stream produced
no answer. A turn boundary still separates a call from a late receipt.
Pair exchanges first. Once display fields have been removed, exclude an
assistant without any payload before computing history costs and cache
breakpoints. Keep tool calls and empty tool results. The final projection
still rejects an invalid breakpoint. Play uses the same history on existing
sessions without rewriting the journal or replaying effects.

A terminal error has one identity in a live stream and on replay. A second
Play attempt creates its own turn. When it fails identically before a model
request and adds no other content, the desktop can show one notice with
an attempt count. The technical diagnostic stays available for copying.
Play continues from the most recent closed turn.

## Design references

* [Codex shell environment policy](https://developers.openai.com/codex/config-reference/) separates baseline inheritance, filters and explicit values. Kepik uses a fixed allowlist in MXC.
* [Claude Code shell lifetime](https://code.claude.com/docs/en/tools-reference#what-persists-between-commands) and [Windows streams](https://code.claude.com/docs/en/tools-reference#windows-encoding-and-exit-codes) make persistence and encoding explicit. Kepik anchors every call to its project.
* [Gemini CLI retries](https://github.com/google-gemini/gemini-cli/blob/main/packages/core/src/utils/retry.ts) distinguish terminal quota errors from transient failures. Kepik keeps retry eligibility, replay safety and account selection separate.
* [RFC 9110 section 10.2.3](https://www.rfc-editor.org/rfc/rfc9110.html#section-10.2.3) defines the two forms of Retry-After. [httpdate](https://docs.rs/httpdate/latest/httpdate/fn.parse_http_date.html) handles HTTP date formats.
* [Windows OpenSSH configuration](https://learn.microsoft.com/en-us/windows-server/administration/openssh/openssh-server-configuration), [PowerShell automatic variables](https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.core/about/about_automatic_variables?view=powershell-5.1) and [Python stream encoding](https://docs.python.org/3/using/cmdline.html#envvar-PYTHONIOENCODING) describe the platform contracts.

The [mechanism register](../research/slop/mechanism-register.json) lists
the owner, regression tests and removal criteria for each decision.
