# W119: Poe plan route contract

**Staged only.** Poe is a distinct provider route using an OpenAI-compatible
Responses dialect. It does not confer first-party OpenAI, Anthropic, Google, or
other upstream plan access, even when Poe hosts a model from that vendor.

## Account, authentication, and spending

- [Sign in with Poe][oauth] is an official app-owned OAuth 2.0 authorization
  code flow. The app registers its own client ID and callback URIs (Poe documents
  a `localhost` exception for local development). The user approves the request
  at `https://poe.com/oauth/authorize`. The documented scope is `apikey:create`,
  with mandatory S256 PKCE instead of a client secret. Poe marks `state` optional;
  a Kepik implementation would require and validate it.
- The short-lived, single-use code is exchanged by form POST to
  `https://api.poe.com/token`. The documented result is `api_key` and
  `api_key_expires_in` (seconds or `null` for no expiry), not an upstream token.
  Poe documents an optional expiry at consent and a key-management page for
  the user; the flow does not document refresh tokens. Inference sends that
  Poe key as a bearer credential to `https://api.poe.com` over HTTPS. Users can
  also supply a Poe key directly, as described in the [External Application
  Guide][external]. Neither path is implemented here.
- Requests spend the points of the Poe account that owns the key. Poe documents
  that existing plan points work across Poe chat and the API, and paid models
  (points cost greater than zero) require an active Poe subscription or add-on
  points. A free account without add-on points cannot call paid models via the
  API. A subscription does not imply unlimited points or eligibility for a
  particular model. The external guide warns that the **entire key owner's
  point balance** is available to a queried bot. `apikey:create` is not a
  model allowlist, a spending cap, or a read-only inference scope.
- Poe separately documents bearer-authenticated [balance][balance] and [points
  history][history] endpoints. Balance aggregates plan and add-on points;
  history reports `cost_points`, including usage types beyond API chat.
  Neither supplies model entitlements or enforces a budget. The Responses
  reference documents `402 insufficient_credits` for a balance of zero or
  less. Token usage in a Responses stream is not a point debit or receipt.

## Discovery and dialect limits

- [List Models][models] documents `GET https://api.poe.com/v1/models`, no
  query or path parameters, and `object: "list"` with `data[].id` as the
  exact model identifier. It explicitly calls the list public and says
  authentication is not required, despite a generic Authentication section
  and bearer examples. Sending a key is not evidence of account filtering.
  Optional modalities and pricing are public metadata; permission is typically
  empty, and `pricing: null` can mean free **or** request-based pricing. A name
  in this list does not establish current account access, zero cost, or support
  for a particular feature. The [compatibility guide][compat] excludes private
  bots and the App-Creator and Script-Bot-Creator bots.
- The existing core OpenAI-dialect catalog can read the documented public
  `data[].id` shape, but its native fetch requires a key and its parser
  preserves IDs, not Poe pricing, modalities, or permissions. The missing
  contract is **account-qualified discovery**, not a documented public URL or
  an incompatible list envelope. These references give no account-scoped
  model list or entitlement field. Do not treat public discovery or a balance
  lookup as an eligibility check, guess a private endpoint, or probe inference
  to populate a picker. No catalog code or mock entitlement was added.
- [Create Response][responses] documents `POST /v1/responses` with `model`,
  string or item-array `input`, `stream`, and optional `store`. The
  `response.output_text.delta` and `response.completed` frames are documented.
  The reference also lists `metadata`, `service_tier`, `text`, and
  `previous_response_id`; the compatibility guide shows structured output via
  `text.format`. This does not qualify any of those options for Kepik, or
  prove that `store: false` prevents retention outside the documented
  response-storage control.
- Do not transfer Chat Completions claims to Responses. For Chat Completions,
  Poe lists `store`, `metadata`, `service_tier`, `response_format`, and
  top-level `reasoning_effort` as ignored, says function `strict` is ignored and
  audio input stripped, and requires `n` to be `1`. Chat `response_format`
  being ignored is distinct from advertised Responses `text.format` support.
  The Chat support table marks `parallel_tool_calls` fully supported (and the
  [Chat reference][chat] lists it), yet the migration checklist says to remove
  it. The Chat reference also says custom parameters require the Poe Python SDK;
  the compatibility guide instead documents using OpenAI SDK `extra_body` and
  calls forwarding best-effort. The fixture relies on none of these fields or
  feature claims.

## Loopback evidence and remaining gates

`crates/kern-core/tests/w119_poe_plan_contract.rs` specifies one synthetic
turn using `ProviderClient::with_direct_protocol` and explicit
`OpenAiResponses`. That client disables ambient proxies and redirects. The test
expects one loopback `POST /v1/responses`, a dummy Poe bearer header, the exact
documented example ID `Claude-Sonnet-4.5`, one text input item, `stream: true`
and `store: false`. Whole-body equality excludes tools, reasoning, remote
continuation IDs, and other options. The synthetic SSE checks text deltas,
token usage, completion metadata, normal stop, and `Done`. No account, real
credential, catalog, OAuth request, Poe API call, or point debit participates.
This is a wire fixture, not proof of live acceptance or retention behavior.
It was staged without running Cargo build or tests.

Before exposure: resolve how Poe can meet the account-qualified admission
requirement (or explicitly revise that requirement); qualify opt-in daemon
route/session binding, cache isolation, exact ID selection and sanitized
failures without fallback. Any OAuth integration needs separate approval and
review of callback/state validation, key custody, expiry/revocation, and clear
point-spending consent; no per-key cap is established here. Run the loopback
suite before qualification. Any live smoke requires separate approval of the
account, endpoint, exact model, and points at risk. Tools, remote continuation,
and runtime activation are outside this lane.

[oauth]: https://creator.poe.com/docs/external-applications/sign-in-with-poe
[external]: https://creator.poe.com/docs/external-applications/external-application-guide
[compat]: https://creator.poe.com/docs/external-applications/openai-compatible-api
[responses]: https://creator.poe.com/api-reference/createResponse
[chat]: https://creator.poe.com/api-reference/createChatCompletion
[models]: https://creator.poe.com/api-reference/listModels
[balance]: https://creator.poe.com/api-reference/getCurrentBalance
[history]: https://creator.poe.com/api-reference/getPointsHistory
