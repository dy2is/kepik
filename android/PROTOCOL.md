# Kepik daemon wire protocol — client notes for the Android app

This is a client-facing summary of the protocol implemented by
`crates/kepik-daemon` and `crates/kepik-types`. The Rust types are the source of
truth; this file exists so the Android client does not guess.

## Transport

- One WebSocket connection, one JSON object per text frame.
- Default daemon endpoint: `ws://127.0.0.1:8791` (`KEPIK_DAEMON_BIND`).
- The daemon refuses a non-loopback bind. Remote access is expected through
  Tailscale Serve on the PC, which proxies the loopback port into the tailnet.
- There is no token auth in the daemon. Tailscale device identity is the v1
  boundary; do not expose the port outside the tailnet.

## Requests

A request is a flat JSON object. Params may be flattened or nested under
`params`; flattened is the native shape.

```json
{"req_id":"42","method":"sessions"}
{"req_id":"43","method":"attach","session_id":"s_...","since_event_n":12,"reply_parts":true}
```

`req_id` (or `id`) is echoed on the response. Use a monotonically increasing
string; correlate by exact value, not by order.

## Responses

```json
{"req_id":"42","result":{...}}
{"req_id":"43","error":{"code":"attach","message":"..."}}
```

`result` is absent on failure. `error.code` is the method name or a stable
failure code. Show `error.message` unless a localized message is available
for that code, as for `reply_too_large`.

Android sends `reply_parts: true` on `attach`, both forms of `history`, and
`subagent_thread`. Ordinary replies still work. For a large result the daemon
may send several replies with matching IDs. Each `result` then contains
`_kepik_part` (UTF-8 byte offset from zero), `total_bytes` and `data` (a
slice of the JSON for the result object). Each part holds 1 byte to 4 MiB.
The entire result can hold up to 256 MiB. Keep one assembly per socket.
Accept unrelated replies and events in between. Resolve the request only
after parsing the complete object. Disconnect on a broken sequence.

## Events

Events are flat objects. `event` is the kind; the payload fields are siblings,
not nested.

```json
{"session":"s_...","event":"assistant","event_n":17,"text":"..."}
{"session":"s_...","event":"tool_call","event_n":18,"call_id":"c1","tool":"read","arguments":{"path":"a.rs"}}
```

Common fields include `session`, `event`, `turn_id` and `event_id`.

- `journal_n` is the durable position within a session. A replay row has
  `event_id = e_journal_<session>_<n>` and can echo its position in `event_n`.
- Live frames use the transport sequence `event_n` and typically have
  `event_id = e_<session>_<n>`. A daemon restart can reuse these numbers.
  An accepted user message shares its journal identity with replay and
  carries `accepted_event_n` plus a separate live counter.

### Event kinds the app must render

| `event` | Payload the app uses |
|---|---|
| `user`, `user_accepted` | `text` and optional `attachments` descriptors |
| `assistant` | `text`, optional `request_id`. One durable reply segment for the current model request. |
| `assistant_committed` | `text`. A live commit with a turn ID and no journal position covers all reply segments in that turn. |
| `assistant_delta`, `text` | `text` (append to the streaming bubble) |
| `thinking`, `thinking_delta` | String `text` and a JSON boolean `summary`. Show a summary when true. When false, also require `reasoning: "raw"`. Optional `response_id` and `elapsed_ms`. |
| `tool_call`, `action`, `tool` | `call_id`, `tool` or `name`, `arguments` (object; `path` when present) |
| `tool_result`, `result` | `call_id`, `status`, `executed`, `text` (bounded output) |
| `turn_start` | `turn_id`, optional `context_boundary_n` |
| `provider_request` | `turn_id`, `request_id`, `context_n` (live) or `journal_n` (replay), optional `omitted_input_media_n` and `input_image_omission` |
| `provider_done` | Completion of one request. Match its `turn_id`, `request_id` and `context_n` with the open attempt. |
| `turn_end` | `turn_id`, `stop_reason` |
| `phase` | `phase` (generation state) |
| `provider_retry` | `turn_id`, `attempt`, `delay_ms` of at least 1000, optional `status` and `class` (`timeout`, `server`, `rate_limit`, `transport`). The wait ends with the next `provider_request`. |
| `error` | `text` or `message`, optional `stage`, `classification`, `provider_code`, `http_status` and `terminal`. A stream error with `terminal: false` leaves the turn and any pending retry open. |
| `meta` | `model`, `cwd`, optional `context_boundary_n`, `reasoning` and `composer.inputs` |
| `approve_request` | `gate_id`, `description`, `preview`, `gate_kind: "approval"` |
| `approve_response` | `gate_id`, `decision` |
| `ask_request` | `gate_id`, `description`, `options`, `multiple`, `gate_kind: "ask"` |
| `ask_response` | `gate_id`, `answer` or `decision` |
| `queue_state`, `queue_cancelled` | queue snapshot fields |

A tool batch separates assistant segments. Reconcile a cumulative commit with
the segments already shown around tool receipts. Preserve deliberate repeats
and do not concatenate the entire commit onto the last bubble. A reconnect
can include both a durable reply and its live deltas. Replay durable rows
first. Ignore answered deltas, and account for partial overlap when a single
`live_tail` event contains multiple chunks already seen on the socket.

An interrupted provider call can be followed by a new request in the same
turn without an intervening error frame. Replace only the draft owned by the
unfinished attempt. Keep confirmed text before a tool result. Use the durable
request position when reopening mid-stream. Ignore older requests and
completion frames for another attempt. A live `assistant_committed` with an
explicitly empty string can remove an unfinished draft in the same turn.
Absent text, replayed commits and stale frames cannot clear it.

A queued message injected at the end of an answer (`steer: true`) separates two
answers of the same turn. Later prose always belongs to a new bubble.

Journal copies of `thinking` group consecutive fragments and reuse the live ID
of the last one. Compare each group with the fragments already shown for that
session, `response_id` and kind (raw or summary), and add only the missing
part. Ignore missing or malformed markers, signatures and encrypted items.
Only the designated `text` field belongs to the disclosure. Exclude it from
copied answers and search. Treat `elapsed_ms` as cumulative for that request.
The first answer text, a tool call, request completion, cancellation, error
or the end of the turn closes live reasoning. Android opens live reasoning
automatically unless the reader prefers open or folded cards. A manual fold
or expansion takes precedence. The phone retains up to 400 such choices by
message ID, without the body text.

Notes and `subagent_message` rows
are journaled before their live copy, which does not name the row. Match equal
text within the turn, one row for each live copy.

A `spawn` result with `meta.launched: true` only says that the agent started.
Follow `meta.subagent_handle` through `subagent_spawn`, `subagent_progress` and
`subagent_finish`. No agent and no tool stays "running" after its turn ended or
in a session that is not running, but a later finish still gives the final
state. After a daemon crash, the recovery writes an `aborted` finish for each
lost agent.

The text of a `wait_agent` result is a JSON object with `state` (`ready`,
`timeout`, `user_message` or `cancelled`), `reports` (`id`, optional `name`,
`status`, `text`), `pending` and, when some finished reports did not fit,
`more` (their IDs). Show the reports, never the JSON. A
`subagent_message` with `source: "collected"` has `ids` and `names` and no
text. Show one short line. Older journals have `from_name: "wait_agent"` and the
same JSON in `text` instead.

Unknown kinds must be rendered as a small generic row, never dropped silently
and never crash the transcript.

## Methods used by the app

### `sessions`

Params: optional `cwd`.
Result: `{"sessions":[SessionSummary...]}`.

`SessionSummary`: `session_id`, `cwd`, `title`, `model`, `owner` (nullable),
`view_only`, `running`, `last_event_n`, optional `managed_space`.

### `new` and `providers`

Omit `cwd` to create a conversation with a private folder on a standalone
daemon. The PC allocates it and returns `managed_space: true`. Exclude these
paths from recent projects. A daemon bound to a specific launch folder
requires that folder and cannot silently switch projects.

On the PC, start the standalone daemon with `KEPIK_MOBILE_PROVIDERS=1` to
share the PC provider vault with Android. Only enable this for a trusted
endpoint. Any client with access to that endpoint can use saved accounts
and change connections. A paired desktop daemon still requires its launcher
control token. Without the opt-in, use the standard `models` and `new` methods.

The `providers` RPC takes an `op`. Use `status` for the provider list and
`connect` for a provider's catalog. The empty provider ID selects the
default connection. Choose a model before `start` or `switch_model`.
After `start`, send `attach` and await its reply before sending a message.
The `provider` field in the attach result distinguishes identical model IDs
on different connections. Browser sign-in takes place on the PC.

#### Per-model choices

`connect` and `preview_provider` can return `vision`, `video`, `audio`, `file`,
`tools` and `reasoning` on each model. Missing values are unknown. The effective
row can also have `reasoning_levels`, `reasoning_default`, `reasoning_origin`
and `reasoning_field`. Read `overrides` for the person's choices and
`reported` for the service values beneath them. A row's `reasoning_configurable`
takes precedence over the connection value. When false, the reasoning fields
are read-only. This leaves the other facts editable.

Use the exact provider ID and model ID, including any model namespace.
For example, the following patch allows images, resets audio to Auto and
leaves the other keys unchanged.

```json
{"method":"providers","op":"set_model_override","session_id":"s_...","provider":"custom-...","model":"org/model","override":{"vision":true,"audio":null}}
```

Send a nonempty `reasoning_levels` array for explicit levels and
`reasoning_field` for a custom request field. A JSON null restores Auto for
that key. The result includes account status, the provider, the model and
an updated `row` if loaded. An optional `session_id` lets the daemon return
the current `reasoning` and `composer` for that session's active model.
Otherwise refresh with `reasoning`. `status.overrides` groups saved choices
by provider and model ID. The launch endpoint uses the `compatible` slot.
When adding a connection, `save_provider` accepts
`overrides` keyed directly by model ID.

Choosing a request field that cannot carry the manual levels returns them to
Auto in the same patch. Both `thinking` and
`enable_thinking` accept only `none` and `on`. The string field
`reasoning_effort` cannot carry `on`. The object field `reasoning` can carry
all the listed levels. Leave the field on Auto to let the daemon choose.

The daemon can send `"reasoning_protocol":"gemini"` on a model row or in
session reasoning even when no levels are known. This protocol has a fixed
request field. Offer only `minimal`, `low`, `medium`, `high` and `xhigh` for
manual levels. Omit `reasoning_field` and keep the empty provider ID for
the default connection. Never infer the protocol from a model name.

### `upload_attachment` and `attachment_preview`

Upload one file per request with `name`, `media_type`, and `data_base64`.
Supply `session_id` only when attached. A draft uploaded before session creation
has a `staged_id`. Send that ID and the name with the first message. For an
existing session, use the returned `relative_path`. Never send a local URI
or file bytes in a queue item. The daemon accepts up to 16 files, including
up to 6 images, per message. Images are limited to 8 MiB each and other
files to 12 MiB each. Android limits selection to 10 MiB per file.

The live and replayed user rows contain the original message and file
descriptors. Request a preview with `session_id` and the final `relative_path`
from the row. The response includes image data or a UTF-8 preview when
available. The provider receives supported image data and up to 4,000
characters of UTF-8 text per supported text document.

When available, `composer.inputs` maps each of `vision`, `video`, `audio`
and `file` to a nullable `value`, a `source` (`person`, `service` or null)
and `sendable` for the connection's encoder. A personal No refuses image
input. A service No warns the user and leaves image submission available.
Audio, video and PDF require both a true value and a matching encoder.
Show a metadata-only notice for unsupported binary input. A manual Yes
cannot make the service accept the content. No input metadata on an older
daemon means no local prediction. Never carry predictions across a change
of provider or model.

If images exceed the available context, the first provider request can carry
`omitted_input_media_n`. The number identifies the accepted user row. Show
one notice for a matching image message in the same session and turn. A
retry cannot add the notice retroactively. Keep the original attachments.

On live and replayed requests, an optional sibling `input_image_omission`
can describe a verified leading sequence of omitted images. For example,
`{"omitted":2,"total":4}` means the first two of four images were left out.
Both counts must be JSON integers with `1 <= omitted <= total`. Use the
generic notice if the detail is absent or invalid. Ignore counts without
a matching `omitted_input_media_n`. Never insert the notice into copied text.

### `attach`

Params: `session_id`, optional `since_event_n`.
Result: `SessionSnapshot`:

- `session`: `SessionSummary`
- `recovery_required`: bool
- `replay`: event array (durable history)
- `history_replay`: optional bool advertising backwards transcript pagination
- `live_tail`: event array (in-flight tail)
- `active_retry` is optional. Its fields match `provider_retry`, with the remaining wait in `delay_ms`. Restore it only for the matching open turn. Journal `retry` rows never start a wait.
- `queue`: queued message array
- `pending_gates`: `PendingGate` array
- `attached_clients`: number
- `attach_revision`: number
- `context`: optional provider context

`PendingGate`: `gate_id`, `session_id`, `gate_kind` (`approval`|`ask`),
`description`, `call_id?`, `fingerprint?`, `preview?`, `options[]`, `multiple`.

Deduplicate the journal and live sequences separately. The live tail can
repeat a streamed frame with its original live ID and a journal position.
Match these copies within the same turn. Reattaching on the same socket
preserves the live sequence and stale-frame cutoff.

If `session.last_event_n` is lower than a position already shown, another client
removed turns with `undo`, `rewind` or an edit. New rows reuse those positions,
so discard the transcript and attach again from the tail.

### `history`

The original search form accepts `session_id`, optional `start` and `limit`.
It returns `{session_id, events, total, turns, total_turns}`. These events
are raw journal records. Never feed them to a transcript reducer.

When `attach` advertises `history_replay: true`, request a transcript page
without changing the attachment or the live sequence.

```json
{"req_id":"47","method":"history","session_id":"s_...","projection":"replay","before_event_n":600,"limit":200,"reply_parts":true}
```

The daemon returns `session_id`, `before_event_n`, `start_event_n`,
`has_earlier` and `replay` in chronological order. The interval includes
`start_event_n` and excludes `before_event_n`. The limit counts journal
rows before filtering, defaults to 200 and cannot exceed 200. Journal
positions may have gaps. The same visibility and receipt rules apply as
in `attach.replay`. Check the session and cursors. Use the returned start
for the next request even on an empty page. Stop when `has_earlier` is
false. Do not mix `start` with the replay form.

Android defers an incomplete leading turn until it has the preceding
page. It prepends complete turns without replacing the live tail, current
gates, draft or reconnect watermark. With older peers, use `attach` and
keep only the missing range. Omit `since_event_n` to include row zero.

### `queue`

Params: `session_id`, `text`, optional `attachments`, optional `mode`, optional `cqid`.
Queues a user message. The session actor starts a turn when idle and queues it
when busy. A file-only message may omit the text. Messages with files wait
for their own turn. Check the returned delivery state before clearing the draft.

### `interrupt`

Params: `session_id`, optional `mode`.

### `approve`

Params: `session_id`, `approval_id` (the gate id), `decision`:
`allow` | `allow_similar` | `allow_family` | `deny` | `deny_family`.

### `answer`

Params: `session_id`, `ask_id` (the gate id), `answer` (string; for multiple
choice, the selected option label or a JSON array of labels).

### `model`

Params: `session_id`, `model`. Changes the model for the next turn.

### `models`

Params: `session_id`. Returns the model catalog for the picker.

### `reasoning`

Send `session_id` to read the setting. Add `effort` to choose a level. The
reply and `attach.reasoning` describe the active model's `levels`, `supported`,
`effort`, `override` and, on newer daemons, `choices`, `origin`, `default`,
`field`, `configurable`, `provider` and `model`. A read may include a cached
model `row` and `composer.inputs`. Show `choices` in order and select by
`override` even if `effort` resolves to a different value. When `override` is
`default` and `effort` holds a level, Kepik sends that level: say so. For older peers
without `choices`, keep the legacy level list. Both `default` and legacy
`off` leave the decision to the model. Only `none` explicitly turns off
reasoning. Offer model details when no levels are known and the connection
is configurable.

### `ping` / `version`

`ping` returns `{"ok":true}`. `version` returns `protocol`, `schema_version`,
`features`, and the running version. Use `ping` for keepalive; use `version` to
show the daemon build in settings.

## Connection lifecycle

1. Open the socket.
2. Send `sessions` (or `attach` directly).
3. On `attach`, render `replay`, then `live_tail`, then live events.
4. On reconnect, reset live counters and scope new live IDs by turn or socket.
   Keep the journal history. Re-attach with `since_event_n` set to the last
   observed `journal_n`, or omit the cursor if no journal position is known.
5. While the app is in the background, `turn_end`, `approve_request` and
   `ask_request` show a notification that names the conversation. An answer, or
   a snapshot without the request, removes it. There is no foreground service:
   this works for the conversation attached last, and only while Android keeps
   the process and the socket alive.

## Failure rules

- A request that returns `error` must show the message; never retry a mutation
  blindly.
- A malformed event must not kill the socket loop.
- A 401/403 does not exist today; a connection failure is a transport failure,
  not an auth failure.
