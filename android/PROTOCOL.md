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
{"req_id":"43","method":"attach","session_id":"s_...","since_event_n":12}
```

`req_id` (or `id`) is echoed on the response. Use a monotonically increasing
string; correlate by exact value, not by order.

## Responses

```json
{"req_id":"42","result":{...}}
{"req_id":"43","error":{"code":"attach","message":"..."}}
```

`result` is absent on failure. `error.code` is the method name or a stable
failure code; `error.message` is human-readable and must be shown verbatim.

## Events

Events are flat objects. `event` is the kind; the payload fields are siblings,
not nested.

```json
{"session":"s_...","event":"assistant","event_n":17,"text":"..."}
{"session":"s_...","event":"tool_call","event_n":18,"call_id":"c1","tool":"read","arguments":{"path":"a.rs"}}
```

Common fields: `session`, `event`, `event_n` (live sequence), `journal_n`
(durable sequence, present on replay), `turn_id`, `event_id`.

### Event kinds the app must render

| `event` | Payload the app uses |
|---|---|
| `user`, `user_accepted` | `text` and optional `attachments` descriptors |
| `assistant`, `assistant_committed` | `text` (replace the streaming bubble) |
| `assistant_delta`, `text` | `text` (append to the streaming bubble) |
| `thinking`, `thinking_delta` | `summary: true`, `text` (optional; collapsed by default) |
| `tool_call`, `action`, `tool` | `call_id`, `tool` or `name`, `arguments` (object; `path` when present) |
| `tool_result`, `result` | `call_id`, `status`, `executed`, `text` (bounded output) |
| `turn_start` | `turn_id`, optional `context_boundary_n` |
| `turn_end` | `turn_id`, `stop_reason` |
| `phase` | `phase` (generation state) |
| `error` | `text` or `message`, `stage` |
| `meta` | `model`, `cwd`, optional `context_boundary_n` |
| `approve_request` | `gate_id`, `description`, `preview`, `gate_kind: "approval"` |
| `approve_response` | `gate_id`, `decision` |
| `ask_request` | `gate_id`, `description`, `options`, `multiple`, `gate_kind: "ask"` |
| `ask_response` | `gate_id`, `answer` or `decision` |
| `queue_state`, `queue_cancelled` | queue snapshot fields |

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
characters of UTF-8 text per document. Other binaries are referenced by path.

### `attach`

Params: `session_id`, optional `since_event_n`.
Result: `SessionSnapshot`:

- `session`: `SessionSummary`
- `recovery_required`: bool
- `replay`: event array (durable history)
- `live_tail`: event array (in-flight tail)
- `queue`: queued message array
- `pending_gates`: `PendingGate` array
- `attached_clients`: number
- `attach_revision`: number
- `context`: optional provider context

`PendingGate`: `gate_id`, `session_id`, `gate_kind` (`approval`|`ask`),
`description`, `call_id?`, `fingerprint?`, `preview?`, `options[]`, `multiple`.

Deduplicate replay + live by `event_id`, or by `(event, call_id, journal_n)` for
gates. `since_event_n` lets a reconnect receive only the tail.

### `history`

Params: `session_id`, optional `start`, `limit`.
Result: `{session_id, events, total, turns, total_turns}`.

Use `attach` for the live view; `history` is for pagination and search.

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

### `ping` / `version`

`ping` returns `{"ok":true}`. `version` returns `protocol`, `schema_version`,
`features`, and the running version. Use `ping` for keepalive; use `version` to
show the daemon build in settings.

## Connection lifecycle

1. Open the socket.
2. Send `sessions` (or `attach` directly).
3. On `attach`, render `replay`, then `live_tail`, then live events.
4. On disconnect, reconnect with backoff and re-attach with `since_event_n` set
   to the last seen live `event_n`.
5. A `turn_end` for a turn the app is showing triggers the completion
   notification (foreground service).

## Failure rules

- A request that returns `error` must show the message; never retry a mutation
  blindly.
- A malformed event must not kill the socket loop.
- A 401/403 does not exist today; a connection failure is a transport failure,
  not an auth failure.
