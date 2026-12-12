# Kepik native function continuation contracts

W128 · Design and offline acceptance criteria, not route admission. This covers
the hop from a completed provider function-call batch to the next native
request, including reconstruction after restart. It does not repeat W120/W121
plain-chat qualification. Keep native tool schemas and effects off in this lane.
The examples below are ordered wire fragments, not complete sendable requests.

## Wire contracts and owning adapters

**OpenAI Responses (`/v1/responses`).** For explicit history, pack prior input,
then the previous `response.output` items in their original order (including
returned reasoning and message items), then one `function_call_output` per
call. For example: `[reasoning, function_call(A), message, function_call(B)]`
stays in that order before `[function_call_output(A), function_call_output(B)]`.
The function item has `type:"function_call"`, `call_id`, `name` and `arguments`
(a JSON **string**); keep the provider item `id` where applicable. A result is
`{"type":"function_call_output","call_id":"call_A","output":"fixture A"}`.
`call_id` is from the call item, not its `id`, the response ID, the output index,
or Kepik's journal ID. Results are ordered by call order in Kepik, not by
completion time. `previous_response_id` is a separate server-managed option,
not a fallback for missing history in the explicit-history design.

In `crates/kern-core/src/provider.rs`, `ResponsesSseDecoder` already associates
argument deltas and `done` by `item_id`, orders calls by `output_index`, and
waits for successful `response.completed`. It needs to retain the finalized
ordered output items, including function items currently excluded from the
generic `response.output_item.done` artifact path. Validate consistent
`item_id`/`output_index`/`call_id` and a complete batch against final items
before making it replayable; don't reconstruct the original `arguments`
string from normalized or repaired JSON. `stream_openai_responses` (also
used by the projected path) must replace assistant `tool_calls` with ordered
Responses items and resolve outputs to original `call_id`s.

**Anthropic Messages (`/v1/messages`).** Keep the original assistant `content`
array, including any pre-call text and thinking/redacted-thinking blocks in
their original positions. Each `{"type":"tool_use","id":"toolu_A","name":"f","input":{}}`
gets a `{"type":"tool_result","tool_use_id":"toolu_A","content":"fixture A"}` in
the **immediately following user message**. Group parallel results in that one
message. All result blocks come first; any steering text follows them, never
between the assistant and the results. `is_error:true` is for a known error,
not a substitute for a missing or uncertain receipt. Return thinking blocks
for that tool exchange complete and unmodified, including their signatures
and any `redacted_thinking` blocks.

`AnthropicSseDecoder` already buffers `input_json_delta.partial_json` by block
index, closes calls on `content_block_stop`, and releases candidates on
`message_stop`. Assemble **all** ordered blocks by index, including
`thinking_delta` and `signature_delta` on their originating block; validate
the full block lifecycle and `tool_use` stop reason before publishing a
call batch. Both `stream_anthropic` and `stream_anthropic_projected` already
merge consecutive result messages via `append_anthropic_user`, but rebuild
assistant blocks from flat text/calls and use local IDs. Use a shared native
batch packer for exact blocks, provider IDs, and result-first placement. The
projected packer must not modify a signed block when applying cache markers.

**Gemini GenerateContent (`:streamGenerateContent`, not Interactions).** Replay
the ordered `role:"model"` content with each original `functionCall` part,
then `role:"user"` content containing the grouped `functionResponse` parts
in call order. No interleaving calls and responses within a parallel batch.
The result's `name` is the call's name, `response` is a JSON object, and
`functionResponse.id` echoes `functionCall.id` if present. The REST ID is
optional. Keep absence distinct from a local ID; for the first exact-replay
gate, refuse ambiguous ID-less batches (including same-name siblings) rather
than guessing. Any supported ID-less matching rule needs its own fixture.
`thoughtSignature` is opaque and belongs to the **same Part**, including on
a function call, non-thought text, or an empty part. Never move, merge, copy,
invent, or render it. Google documents strict current-turn validation for
Gemini 3/4 function calling: only the first call in a parallel batch is
signed; each sequential step has its own signed call.
Retain all returned signatures; do not assume Gemini 2.5 has the same rule.

`GeminiSseDecoder` takes the first candidate, queues each observed call part,
and emits the queued calls on `finishReason:"STOP"`. It reads
the optional call ID but only extracts signatures on thought-marked text.
Assemble the selected candidate's ordered `Content` across chunks, preserving
part boundaries and signature-only parts; don't treat every observed fragment
as a new call or concatenate by function name. No incremental argument-delta
merge for this route without a documented wire shape. `stream_gemini` and
`stream_gemini_projected` currently omit IDs and signatures, send one user
content per result, and can fall back to an ID as the name. Replace that
continuation path with shared, grouped native packing; remove the name
fallback for exact replay.

## History, recovery, and display

- `engine.rs::run_turn_loop` saves `provider_id` before rewriting `ToolCall.id`
  for receipts, but live `ChatToolCall` and journal `project_messages` flatten
  history to local IDs and normalized arguments. `engine/context_pipeline.rs`
  maps that flattened form; `memory/context_assembly.rs::repair_view` can
  rewrite IDs and synthesize placeholders. Give native packers a separate,
  validated batch plus a local-receipt-to-provider-call mapping on both paths.
  Pin an active batch and its required prefix; compact only outside that
  boundary or refuse exact replay. Never use repaired compatibility history as
  native input.
- `provider_artifact_envelope` currently records `NotRetained`/`Never`, a digest,
  no binding, and no raw data. The `kern-types` artifact shapes do not make a
  restart implementation. Exact restart would require separately approved,
  protected retention of the replay payload, bound to issuer/route, model,
  session/turn/attempt and response, prefix, schema, and item/block/part
  coordinates. Refuse missing, expired, altered, or mismatched payloads;
  no cross-route replay, rendering, or reconstruction from a digest or display
  text. Audit `FinishMetadata`, `daemon/wire.rs`, live spools, and journal replay
  before any opaque payload is admitted: the current paths can carry raw
  metadata and a display-level signature scalar.
- Discard partial/failed/cancelled provider batches. For durable batches,
  require exactly one verified terminal result per call; an uncertain effect,
  orphan, conflicting receipt, or unresolved sibling invalidates the **whole
  exchange** for native replay. Refuse the active continuation; omit an old
  invalid exchange as a unit only if the remaining history needs no dropped
  prefix, otherwise refuse. Keep durable evidence and operator uncertainty;
  never rerun an effect or manufacture a wire result. `engine/resume.rs`
  already refuses `finalized_tool_call_pending` but permits view-only
  uncertainty for a dangling action. That compatibility placeholder is not
  a native result.
- Display Thinking only from explicit provider text markers: Responses
  `response.reasoning_summary_text.delta`, Anthropic `thinking_delta` on a
  thinking block, Gemini text with `thought:true`. Keep it separate from
  answers and function data. No markup heuristics, signature-only display,
  encrypted content, redacted blocks, or raw artifacts in Thinking.

## Required offline evidence

1. **Decoder:** Split SSE frames across byte chunks (including UTF-8), split
   OpenAI/Anthropic argument strings, and split Gemini complete parts across
   chunks. Interleave two same-name calls with distinct IDs; reverse result
   arrival in the packer test. Assert exactly one committed ordered batch at
   the successful terminal, none on error, truncation, cancellation, duplicate
   or conflicting identity, or abnormal stop. Include a multi-step batch.
2. **Packer:** Compare full ordered request bodies for both engine layouts.
   Pin OpenAI item ID versus `call_id`, original argument strings and reasoning
   order; Anthropic signed/redacted blocks and one immediately adjacent
   result-first user message; Gemini IDs present/absent, first-only parallel
   signature, signature on non-thought or empty part, and signatures on
   sequential steps. Reject missing or moved signatures and malformed pairs.
3. **History/restart:** Compare the uninterrupted request with one reconstructed
   after the batch commit and verified receipt commit, using synthetic
   receipts only. Crash before each commit, after just one parallel receipt,
   and after action without a verified result. Assert no execution, no
   synthetic native result, and no continuation with an invalid exchange.
   Test prefix compaction, stale/wrong attempt or route, lost protected
   payload, and provider-marked-only display on live and replay.
4. **Disabled posture:** In the eventual offline harness, use a no-dispatch
   host and synthetic provider data; assert no advertised schemas, effect
   calls, state authority change, or provider credentials. Keep existing
   Responses/Gemini schema refusals in `validate_request_options` and staged
   reasoning/signature refusals in `validate_staged_message_fields`. Anthropic
   has a schema serializer already; that is not approval to use it here.

## W150: Responses result correlation before transport

At `6a5d13e`, `responses_interleaved_calls_keep_item_identity_and_commit_once`
checks incoming call identity, not outgoing result correlation.
`empty_tool_result_survives_to_a_wire_block_on_every_projected_route` checks
that a matching `call_9` result reaches the wire, not that a mismatch is
refused. `chat_continuation_replays_assistant_before_tool_result_on_wire`
exercises Chat Completions, not Responses.

The smallest fixture is two synthetic `ChatMessage` rows:

| Role | Fixture fields |
| --- | --- |
| `assistant` | `content: ""`, one `ChatToolCall` with `id: "call_A"`, `name: "fixture_fn"`, `arguments: {}` |
| `tool` | `tool_call_id: Some("call_B")`, `content: "inert result"` |

With all other fields unset and no schemas, neither Responses entrypoint at
that revision validates the pair. Both enter `stream_openai_responses`, which
maps the assistant row to Chat-style `tool_calls` and independently serializes
the tool row as
`{"type":"function_call_output","call_id":"call_B","output":"inert result"}`.
This is a source counterexample, not a captured request or evidence that a
real provider would accept it.

Both Responses entrypoints now share a local check before invoking the
serializer. A result must consume one exact ID from the active assistant
call batch. A non-result message closes that batch. The check refuses
orphan, missing, empty or blank, unmatched, and duplicate result IDs, as
well as duplicate call IDs declared within one batch. It does not rename
IDs, repair history, require a complete batch, or change serialization when
the check passes. Other routes are unchanged.

The staged `responses_invalid_function_correlation_is_refused_before_http`
fixture exercises those refusals through `stream_chat_with_protocol_options`
and `stream_chat_projected`, including an old result after the batch closes.
It uses `RequestOptions::default()` (no schemas), the no-proxy fixture client,
and a bound nonblocking loopback listener. Each bounded call must return a
typed, non-retryable configuration error without echoing the IDs or result,
and `accept()` must report `WouldBlock`. It never calls an engine or
dispatcher. Tests were not run. This does not prove a native function round
trip, opaque artifact replay, or cold replay.

## Evidence limits

Tracked source read at `e98115f32d22aff0b914929ad0e66891ba973897`
(tree `18ee787e7b6756f8a63266b9df744eea0ed627fe`). Public sources checked:
OpenAI [function calling], [Responses stream events], [reasoning];
Anthropic [handling calls], [streaming], [thinking]; Google
[GenerateContent reference], [GenerateContent functions], [GenerateContent signatures] (the
unqualified guide URLs currently default to Interactions). These establish
documented shapes, not exact-model acceptance, gateway equivalence, runtime
behavior, or protected restart support. No provider API requests, credentials,
state inspection, function execution, fixtures run, or Cargo checks.

[function calling]: https://developers.openai.com/api/docs/guides/function-calling
[Responses stream events]: https://developers.openai.com/api/reference/resources/responses/streaming-events
[reasoning]: https://developers.openai.com/api/docs/guides/reasoning
[handling calls]: https://platform.claude.com/docs/en/agents-and-tools/tool-use/handle-tool-calls
[streaming]: https://platform.claude.com/docs/en/build-with-claude/streaming
[thinking]: https://platform.claude.com/docs/en/build-with-claude/thinking
[GenerateContent reference]: https://aistudio.google.com/api-reference/generate-content
[GenerateContent functions]: https://aistudio.google.com/docs/function-calling?generate-content=true
[GenerateContent signatures]: https://aistudio.google.com/docs/thought-signatures?generate-content=true
