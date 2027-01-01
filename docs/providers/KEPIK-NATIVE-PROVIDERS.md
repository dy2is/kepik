# Native provider support (K3)

Product direction, 26 November 2026: first-class support for OpenAI, Google,
and Anthropic using their own APIs. For a direct OpenAI connection, use
**Responses** by default. Keep Chat Completions for explicit compatibility
routes; do not silently downgrade to it. An operator-supplied gateway is
optional; shared launch and verification paths must not depend on the pilot's
gateway. The existing pilot fallback `gemini-4-neon` remains unchanged, not a
default to assume on a new first-party route.

## Current tool-loop behavior

The explicit Chat Completions adapter can return the service's own reasoning
fields with the corresponding tool exchange. Anthropic Messages preserves
ordered signed and redacted blocks. Stateless Responses uses its own bound
output items. Native Gemini preserves signed parts in order and returns
parallel results together. Generic text-only Responses has no tool loop.
A Google signature returned through a Chat gateway
belongs to that gateway's original call. A model setting cannot add a wire
format to an adapter.

Chat, Gemini and Messages replay lives in memory for the active turn. Each batch
requires its original route, account, model, ordered calls and paired results.
An interrupted client can recover the public transcript without recreating
private provider state. A new turn starts without these batches. The 16 MiB
limit stops retention for that turn. Before compaction, Kepik reserves up
to a quarter of the input allowance for replay. It checks the size again
against the calls that actually reach the model. If the remaining batch
cannot fit, the tool exchange takes priority and optional replay stops.
A legacy project with no input estimate keeps a half-window cutoff on
the actual replay batch.
Only a specific provider rejection can trigger a compatibility retry.

See [model settings](../SETTINGS.md#model-capabilities-and-reasoning) for
supported inputs, effort fields and the meaning of Auto.

Native Gemini rows and reasoning replies carry `reasoning_protocol: "gemini"`.
The [Google catalog](https://aistudio.google.com/api-reference/models) can
report a `thinking` flag. Only the [documented model IDs](https://aistudio.google.com/docs/thinking?generate-content=true)
or a list supplied by the user establish the available levels.

## Historical snapshot at `4c7c208`

| Provider | Native streaming adapter in `kern-core` | What is still open |
| --- | --- | --- |
| OpenAI | `/v1/responses` with bearer authentication, typed stream handling, and a wire mapping for reasoning effort. | Standalone direct routing, explicit response storage policy, and a complete native continuation. The current assistant tool-call history still uses a Chat-style `tool_calls` field instead of ordered Responses items. |
| Google | Gemini Developer API `streamGenerateContent` with `x-goog-api-key`, native parts, and a serializer for thinking budgets. | Direct catalog and route selection; model-specific thinking levels where supported; round-trip preservation of function IDs and thought signatures in their original parts. |
| Anthropic | `/v1/messages` with `x-api-key`, content blocks, `tool_use`/`tool_result`, and budget or adaptive thinking serialization. | Direct catalog and route selection; qualify a native API version and its display, signed continuation, and cache accounting behavior against the models we support. |

The main transport is in [`provider.rs`](../crates/kern-core/src/provider.rs).
`resolve_protocol` still uses an explicit override, the process-wide
`KERN_PROTOCOL`, or a legacy prefix rule (`claude-` selects Messages; the rest
default to Chat Completions). `list_models` is still an OpenAI-style bearer
`GET /v1/models` probe. The [daemon catalog](../crates/kern-daemon/src/catalog.rs)
resolves a single base URL and credential, not a catalog of provider routes.
`validate_request_options` refuses tool schemas for Responses and Gemini, and
`validate_staged_message_fields` refuses media and unbound prior reasoning.
Decoding a signature or a tool call does not prove a successful continuation.

Existing evidence is local, including request-shape and decoder cases in
`provider.rs` and stream failure cases in
[`m3_provider_parity.rs`](../crates/kern-core/tests/m3_provider_parity.rs).
The [French smoke checks](KEPIK-FRENCH-CHAT-CHECKS.md) used the real **proxy**,
not three separate direct APIs. No direct provider route is qualified here.

## Model discovery by exact identity

Use the configured provider and exact wire model ID as the lookup key. The
display name, model family, a release date in the name, and an unverified
alias are not routing rules. A provider may publish a new ID, change a
display label, or retire a snapshot independently. Use a canonical alias
only when an authoritative source explicitly binds it to the same provider
and identity; otherwise keep its native compatibility unknown.

A translating gateway can accept both Chat Completions and Responses for the
same model and convert them to another format. That proves only the
gateway's client-facing contract. Neither successful inference, gateway
advertisements, nor guessed upstream aliases from its catalog add evidence
about the official provider's endpoint. Do not probe a gateway to discover
native compatibility.

| Source | What it can tell Kepik |
| --- | --- |
| Google Models API | `supportedGenerationMethods` and input/output limits. Use the method list to distinguish generation from, for example, embedding-only models. It does not establish support for every optional generation parameter. |
| Anthropic Models API | Model IDs, display names, and, on the documented API version, limits and capability flags where available. An absent or null field stays unknown. |
| OpenAI Models API and model cards | `/v1/models` tells us which IDs are visible to this connection; it does not annotate endpoint support. Exact model cards publish `Supported` and `Not supported` per endpoint. Build a small versioned compatibility snapshot from those facts instead of matching `gpt-*` names. |
| Models.dev | Public model metadata, including modalities, tool calling, reasoning, and limits. Useful for finding candidate aliases and annotations to verify, not authoritative for endpoint support or a private account's model list. Never import routing URLs, credentials, or native eligibility from it. |
| Compatible gateway catalog | Which IDs and client-facing capabilities that connection exposes. An alias can look nothing like an upstream ID. Do not copy this evidence into the first-party catalog in either direction. |

The [registry comparison](KEPIK-MODEL-REGISTRY-EVIDENCE.md) records which
fields are available and how to attribute them. A small
[reviewed OpenAI snapshot](KEPIK-COMPATIBILITY-SNAPSHOT.md) demonstrates the
offline evidence flow. The
[route admission proposal](KEPIK-PROVIDER-ROUTE-ADMISSION.md) keeps them
separate from the selected account, model availability, and session history.

For example, the OpenAI cards observed on 26 November 2026 list both Chat
Completions and Responses for [`gpt-6.2-sol`](https://developers.openai.com/api/docs/models/gpt-6.2-sol#endpoints).
For [`gpt-5.4-pro`](https://developers.openai.com/api/docs/models/gpt-5.4-pro#endpoints),
they list Responses as supported and Chat Completions as not supported. A
gateway successfully translating a Chat request for the second model would
not change that result. These are source examples, not a baked-in model list.

Keep visibility, wire compatibility (`supported`, `unsupported`, `unknown`),
and Kepik's tested capabilities separate. Resolve the protocol using the
explicit route preference and known compatibility: Responses is preferred on
direct OpenAI, Gemini GenerateContent on direct Google, and Messages on
direct Anthropic. Chat Completions is an explicit compatibility choice, not
an automatic fallback. A gap in metadata is not a reason to send prompts to
several endpoints or run paid probes. Only current authoritative evidence
for the exact provider, model and endpoint can establish a native verdict.
Missing or conflicting facts stay unknown and cannot trigger automatic
selection. Any later manual test of an unverified combination is a separate
decision.

Start with the bounded daemon catalog cache and a local metadata snapshot
with source, version, and observation time. It needs no external database
service. Scope catalog results to a configured route and credential context
without persisting secrets. The existing
[`CapabilityStore`](../crates/kern-core/src/caps.rs) contains older health
profiles, but its endpoint-and-model key is not sufficient to authorize
multi-route or multi-account selection. Update the catalog without a
rebuild, keep the last valid snapshot through a refresh outage, and mark it
stale. An incomplete or failed listing does not mean that a model was
retired. If a fresh complete listing no longer shows a selected ID, report
it as unavailable and offer choices; never silently substitute a different
model. An explicitly configured alias may offer a stable local label, but
changing its target must be visible.

## Qualification order

Subscription products are not aliases for the API-key routes below.
See [account and subscription entitlements](KEPIK-PROVIDER-ENTITLEMENTS.md)
and the [OpenCode source review](KEPIK-OPENCODE-CONNECTORS.md) for the
separate product, authorization, billing and capability gates.

1. **OpenAI Responses, plain chat first.** Take one explicit route all the way
   from daemon selection to a fixture server and TUI. Bind endpoint, protocol,
   credential source, model and advertised capabilities together, and pin the
   binding for the turn. Preserve the proxy's existing behavior. For the direct
   route, keep conversation history in Kepik and send `store: false`; do not
   depend on a remotely stored response or conversation. This switch does not
   promise zero provider retention. Use only route-scoped credentials, never
   the proxy key. No silent retry on a different route.
2. **Qualify Gemini and Claude the same way.** Use Gemini Developer API
   `streamGenerateContent` and Claude Messages first. Test each catalog with
   its own version, authentication, pagination, and capability limits. Treat
   other transports (such as Gemini Interactions or Vertex AI) as separate
   routes to evaluate, not transparent aliases. Apply the chosen route
   consistently to any helper that uses it; otherwise leave the helper off.
3. **Prove native function round trips before advertising them.** Exercise
   fragmented and parallel calls with inert fixture results. Check OpenAI
   `function_call` / `function_call_output` by `call_id`, Anthropic
   `tool_use` / `tool_result` by `tool_use_id`, and Gemini function parts with
   exact correlation and signatures where required. Keep opaque continuation
   artifacts bound to their issuer, route, and session. Never display them as
   Thinking; show only provider-marked summaries and omit unknown effort.
   The [continuation contracts](KEPIK-NATIVE-CONTINUATION-CONTRACTS.md) list
   the adapter seams and inert cases still required.
4. **Qualify wider features per route and model.** Verify usage/cache counters
   and compatible structured output before exposing them. Qualify attachments
   separately; never silently drop or upload them. Provider-hosted tools,
   remote MCP, and automatic grants are outside this plan. Route selection
   alone does not grant a tool or change the effects-off default.

The first gate uses only synthetic loopback data: two turns, another session
with the same model ID on a different route, switch back and inspect the
captured history, plus interrupted streams and a failed authentication case.
Assert exact endpoints, credential isolation, no downgrade or cross-route
history, no tool schemas, and one honest terminal outcome per turn. Include
IDs without vendor prefixes, a new ID after catalog refresh, an unchanged ID
with a renamed label, and removal versus a failed refresh. Report fixture
results separately from any later, explicitly authorized direct API smoke
test. No credentials or live state are needed for this gate.

A simulated native wire request is not an enabled provider in the shipped
daemon. Before exposing direct configuration, verify that model listing and
inference use the same explicitly selected provider and account, that older
sessions do not silently send their history on a new route, and that the
optional gateway cannot supply a direct provider's credential.

## Official wire references

- [OpenAI Responses migration guide](https://platform.openai.com/docs/guides/migrate-to-responses),
  [Models list](https://developers.openai.com/api/reference/resources/models/methods/list),
  and [example model card](https://developers.openai.com/api/docs/models/gpt-5.4#endpoints)
- [Google GenerateContent API](https://ai.google.dev/api/generate-content) and
  [Gemini thinking](https://ai.google.dev/gemini-api/docs/thinking), plus the
  [Models API](https://ai.google.dev/api/models)
- [Anthropic Messages streaming](https://platform.claude.com/docs/en/build-with-claude/streaming)
  and [API versioning](https://platform.claude.com/docs/en/api/versioning),
  plus [Models list](https://platform.claude.com/docs/en/api/models/list)
- [Models.dev public metadata](https://models.dev/api.json)
