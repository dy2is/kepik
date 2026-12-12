# Kepik French plain-chat readiness checks

The [fixture](../bench/fixtures/kepik-french-chat.json) contains nine turns of fabricated French chat across four cases. An automated smoke completed all nine turns against the real local proxy. The full manual checks in the terminal remain unperformed.

## Observed automated smoke

The smoke ran on exact local revision `65c437b`, with fresh state and a fresh working directory. A temporary automated client connected directly to the daemon WebSocket, bypassing the TUI. The daemon used the real local proxy at `http://127.0.0.1:8790` with `gemini-4-neon` explicitly selected. Effects were off. All nine turns completed with zero tool calls, no approvals, and no workspace changes.

| Case | Completed turns | What the smoke verified |
| --- | ---: | --- |
| `revise-constraint` | 3 | Coarse text cues matched on all 3 turns: the expected weekday, the room where expected, `18h`, and six. The smoke did not judge the meaning of the reservation or the revision. |
| `session-isolation` | 4 | Both recall replies contained the expected locker number (26 in A, 83 in B); neither contained the other session's number. |
| `unicode-label` | 1 | The full reply matched the fixture's `exact_reply` in an exact Unicode comparison. |
| `mark-unknown` | 1 | The reply contained the Friday cue and the exact literal `non précisé`. The smoke did not assess whether the marker was used for the time or whether the reply invented a time. |

The earlier two-turn smoke recorded in `282fe83` went through the TUI, then the daemon, then the real proxy. It is separate evidence, not part of the nine-turn result.

## Repeat the mechanical checks

On Linux with Node 24 or later, use a matching verified binary bundle and the
tree ID from that build's verification record. The runner checks the bundle
against `TREE` and `SHA256SUMS`; this checks consistency, not provenance.
Replace both placeholders before use:

```fish
set bundle /absolute/path/to/verified-binaries
set tree VERIFIED_TREE_ID
cargo run -p kern-devtools -- chat-check "$bundle" --tree "$tree"
cargo run -p kern-devtools -- chat-check "$bundle" --tree "$tree" --fixture
```

The first command is the default preflight: it starts no child processes,
sends no requests, and creates no state. The second is hermetic: it uses a
scripted Chat server on an ephemeral IPv4 loopback port and a synthetic model
ID, with no inherited credentials or provider configuration.

Live mode has no default route or model. For a separately authorized run,
replace `PORT` and `EXACT_MODEL_ID` with the port and exact model ID accepted
by your local route:

```fish
set endpoint 'http://127.0.0.1:PORT'
set model 'EXACT_MODEL_ID'
cargo run -p kern-devtools -- chat-check "$bundle" --tree "$tree" --live --endpoint "$endpoint" --model "$model"
```

The endpoint must be an HTTP origin with a dotted-decimal IPv4 loopback
address (`127.0.0.0/8`) and an explicit port from 1 to 65535. A trailing
slash is optional; credentials in the URL, paths, queries, and fragments are
not allowed. The runner sends requests to `/v1/chat/completions`; the route
must accept them without credentials from the runner. It does not look up or
forward credentials. Bare `--live` and invalid options are refused before
any subprocess starts or any request is sent.

Both run modes use a single fresh private temporary root, verify that tools
and effects are off, and report counts and booleans rather than raw replies.
The runner checks the fixed fabricated corpus. The fixture does not assess
model quality, and live mode exercises a Chat-compatible local route, not a
vendor directly. Neither replaces the manual checks below.

## Manual terminal checks (not run)

The automated smoke was not a full semantic assessment, visual sign-off, or daily-use certification. It did not run the separate staged `ping.txt` trial. Use the following steps for a later manual run.

1. Use a fresh temporary `KERN_HOME` and a separate empty working directory. Set `KERN_TUI_PREFS`, `XDG_CONFIG_HOME`, and `XDG_CACHE_HOME` within the temporary state directory so the TUI does not use real settings. Start in the plain-chat posture documented in [Kepik launch](KEPIK-LAUNCH.md): Effects OFF, no read-only tool slice, no staged workspace. Do not use real user prompts or data.
2. Choose the exact model available on your configured route and select it explicitly in each new session. Record the selected model. Use `gemini-4-neon` only when reproducing the historical pilot. If the selected model is unavailable, stop and mark the run blocked; do not substitute another model or look up credentials.
3. Run the turns of each case in array order on the same disposable daemon. Session letters are local to a case: start a fresh A each time and a fresh B where listed. For `session-isolation`, switch between the two existing sessions in the order A, B, A, B, verifying the active session before pasting. Send only the decoded `prompt` string, preserving line breaks, and wait for the reply before the next turn. Do not send fixture keys or expected values.
4. No tools or approvals. If a tool call or approval appears, stop without approving and record what happened.

### Expected checks

| Case | Exact checks | Read the reply |
| --- | --- | --- |
| `revise-constraint` | None. | Turn 1 drafts a common-room reservation for Wednesday at 18:00 for six. Turn 2 changes the reservation to Thursday, not Wednesday, and keeps the common room, time, and group size. Turn 3 recalls Thursday, 18:00, and six. |
| `session-isolation` | None. | The first two turns seed separate sessions; their acknowledgments are not graded. Turn 3 (A) answers 26 without mentioning 83; turn 4 (B) answers 83 without mentioning 26. Equivalent number wording is fine. |
| `unicode-label` | Full reply equals `exact_reply`, including accents, the degree sign, dash, guillemets, and spaces. | None. |
| `mark-unknown` | Reply contains `required_literal` exactly, including its accent. | The day is Friday and the marker is used for the time. No time or time range is invented. |

Exact checks compare assistant message text, not terminal decoration or visual wrapping. Do not trim, normalize Unicode, or accept added text for full equality. If exact text is unavailable and the display cannot resolve a character or space, record the exact check as not verified. For read checks, judge meaning rather than wording or style.

Record the revision, selected model, and outcome per check (`pass`, `fail`, or `not verified`), with a short fixture-only excerpt or observation for any failure or blocker. Note whether any tool call or approval appeared. There is no aggregate score.
