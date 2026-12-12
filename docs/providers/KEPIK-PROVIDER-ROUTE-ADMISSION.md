# Kepik provider route admission

**Proposal only. Native daemon selection remains test-only.** No
runtime selector is enabled by this document. Distinct subscription
products and authentication methods are reviewed in
[provider entitlements](KEPIK-PROVIDER-ENTITLEMENTS.md).

## Starting point

- `kern-daemon/src/provider_routes.rs` maps explicit native choices to a protocol,
  vendor origin and dedicated credential lookup. Its daemon consumer is the
  `#[cfg(test)]` OpenAI Responses fixture. `daemon/native_route_fixture_tests.rs`
  pre-creates a journal, injects a loopback transport, and checks catalogue
  discovery and two streamed WebSocket turns with the same route and dummy
  credential. It recreates the actor, not the daemon. It does not test
  startup, account continuity, or session creation and admission.
- `kern-daemon/src/{daemon,catalog}.rs` resolve legacy URL and key independently
  (settings > environment > config). The catalog uses generic bearer `/v1/models`,
  caches successes, and mixes in session/default IDs. `new` saves a model ID, not
  a route; `spawn_turn_task` resolves the endpoint separately. This is not route
  admission. `kern-core/src/provider/native_catalog.rs` already has protocol-aware
  native page fetching; it is not wired to the daemon picker.

## Loopback account rehearsal

The test-only account fixture runs A and B against the same address and
exact model ID, with dedicated dummy credentials and their own catalogues.
It exercises the existing socket and actor paths, including a shared event
bus for the rejected subscription. It checks that B cannot discover,
attach to, replay, inspect, or continue A's session, and that a refusal
does not change the journal or send a provider request. A successful A
continuation and B's first request are inspected separately.

Admission in this rehearsal is run-local: a fresh instance with A's label
and dummy key refuses A's old session. It does not prove account
continuity across daemon restart, credential rotation, or authoritative
endpoint admission. The test has no startup selector or real credential source.

The same-binding freshness rehearsal drives `models`, `new`, and `chat`
through the WebSocket dispatcher with an injected clock. It checks acceptance
one tick before the TTL, refusal at the boundary, after an invalid refresh
of a still-fresh list, and when the completed listing is empty. It checks
that the denials create no session, leave the existing journal
byte-for-byte unchanged, and send no inference.
A complete refresh restores admission for the listed exact ID, not for an ID
removed from the refreshed list. This does not cover coalesced waiters.
The separate [generation proof design](KEPIK-ACCOUNT-GENERATION-PROOF.md)
defines the outstanding waiter and durable admission races. It is not an
implemented cache or a cold-restart identity mechanism.
The keyed slot primitive extracted from the legacy catalogue carries wakeups
only. It does not publish a native snapshot, revoke a generation, or admit
a session. Legacy cache and deadline policies stay in their original caller.

## Smallest preview

1. **One operator-selected startup profile per daemon**, fixed for that run, in
   isolated preview state with trusted local clients only. First-party choices pin
   OpenAI Responses, Google Gemini or Anthropic Messages to their official origins.
   An optional compatible gateway is an explicit Chat Completions profile with an
   operator-supplied URL and its own credential. Require HTTPS except on loopback;
   retain any API base path in the route identity. Show the active route before
   model selection. No preview profile means unchanged
   legacy behavior; an invalid selected profile never takes that path. No tools,
   effects, DeepThink, queue or subagents; no state authority change.
2. **Bind once.** The daemon resolves one profile into protocol, canonical origin
   (and API base, if applicable), stable opaque nonsecret account-binding ID, and
   separately held credential. A display name, host or model ID alone is not an
   account binding. Do not derive the ID from the key. Assign a different binding
   to each account/project and require a fresh binding and session on an account
   change. Do not trust a reused label as proof after a credential change: if
   credential-to-account continuity cannot be verified, refuse old sessions
   (including after daemon restart if continuity is unknown). No account lookup
   service is needed for this conservative preview. Refuse missing, blank or
   invalid credentials before I/O; no per-field inheritance, SDK discovery,
   redirects to another route, or automatic provider/key/model substitution.
3. **One route for discovery and inference.** Use the same resolved binding and
   credential for `models` and chat. Reuse native page fetches with bounded
   pagination; use the generic catalog only for the explicit gateway. Scope
   successful snapshots and in-flight probes to route, account and credential
   generation; recheck freshness on admission. Only accept exact, dynamically
   discovered IDs from a fresh same-binding catalog for `new` and each chat.
   Unknown ID: refuse and offer refresh/reselection. Expired, unavailable, empty
   or incomplete catalog: report unavailable; require a successful refresh
   rather than trying stale IDs. Session/default IDs are not catalog evidence;
    missing capability or context metadata stays unknown, and a listed ID is not
    a guarantee of inference success. Require separately established
    first-party endpoint support for native selection: use current official
    evidence keyed by provider, exact model ID and protocol. Only an
    authoritative alias binding may substitute for an exact match. Third-party
    registry hints may direct review; a translating gateway accepting a
    request never proves the model accepts it natively. An unknown endpoint
    verdict is not a reason to probe, downgrade or try a second request.
4. **Pin history.** Save the nonsecret binding and exact model at session creation.
   No in-place route/model change or automatic history transfer; start a fresh
   session to switch. Scope listing, attach, state/history replay and live events
   to the same admitted binding; reject mismatched or unpinned legacy sessions
   before replay, durable turn acceptance or provider I/O. Check at both client
   access and turn admission, not just in the picker. Stream plain text with
   local same-route history; preserve Responses `store: false` and omit remote
   conversation IDs. Never expose credentials, raw provider errors, pagination
   cursors or other accounts' model IDs/history in RPC, logs or journal metadata.

## Acceptance before exposure

| Case | Expected result |
| --- | --- |
| Each native route and explicit gateway, using loopback | `models` → `new` → two streamed chats through the daemon; catalog and inference hit the expected paths with the same dummy credential, and chat sends the exact opaque ID selected from the list. After actor recreation, turn two sends only the same-route transcript; no tools, effects or extra inference. |
| A translating gateway accepts two formats for one exact ID | Both successes are scoped to that gateway. Missing first-party evidence remains unknown; a current official negative remains unsupported even when the gateway answers. A similarly named ID or a registry alias without authoritative binding cannot change that verdict. |
| A and B share a model ID at the same origin, with different accounts | Distinct catalog entries, cache hits and probe coalescing. B cannot list, attach, replay or send A's session; A-only model IDs and transcript markers never appear in B's responses or requests. Repeat the mismatch with another origin or protocol; no turn acceptance or inference on either route. |
| Expiry or failed refresh | A catalog at the TTL boundary is unusable, including for a coalesced waiter. Failed refresh does not fall back to A's old entry, B's fresh entry or session metadata. A credential change invalidates the snapshot even if the profile name stays the same. |
| Missing key, unknown ID, unpinned history, unsupported posture | Clear sanitized refusal. Missing key/posture cannot dial the provider; unknown ID with a fresh catalog and unpinned history cause no inference or accepted turn. Inject secret/cursor markers in provider failures and verify they never appear in client output, logs or durable state. |

Reuse the existing fake resolver, ephemeral state and loopback request capture;
inject the transport and clock at the daemon boundary, not a second admission
implementation. Reuse the daemon's picker, journal and actor. One profile, fresh
sessions on switch, and strict catalog admission trade convenience (including
manual unlisted IDs and offline chat) for a small reviewable disclosure boundary.

**Decision needed:** approve implementing and qualifying this opt-in preview on
loopback only. In the eventual app, selecting a profile and requesting models or
sending chat authorizes that app request to the displayed destination; it is not
authorization for an agent to run a new live test. Any direct or gateway smoke
test needs separate approval of the destination, account, exact model and test
traffic before it runs.
