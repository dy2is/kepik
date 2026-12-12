# Kepik model registry evidence

Public catalogue and documentation GETs checked on 2026-11-26 at 08:47 UTC
(the three main feeds returned HTTP 200). No inference requests or provider API
probes. A translating proxy can accept several wire formats for the same model.
Success there establishes only what worked on that route, not which APIs the
model's lab serves.

## What the catalogues can tell us

| Source | Useful hints | Scope and limits |
| --- | --- | --- |
| Models.dev [v1 feed](https://models.dev/api.json) | Exact provider/model keys; `canonical_model_id` where present; `modalities`, `limit`, `cost`, `tool_call`, `structured_output`, `reasoning_options`. The separate [model-only feed](https://models.dev/models.json) holds lab/model metadata. | v1 has no per-model API-family matrix on the sampled rows. Provider `npm`, `api`, `doc` and `env` describe integration metadata. Capability flags don't identify a request schema. For example, `temperature` is `true` on the OpenAI GPT-5.4 row and `false` on the OpenRouter row. |
| Models.dev [experimental v2 feed](https://models.dev/experimental/v2.0/api.json) | Offering-level `api` keys and per-API `capabilities` are useful leads for document review; `canonical_id` links to the underlying model. The [pinned source README](https://github.com/anomalyco/models.dev/blob/5267124fbd7665693c3375422215717210078d34/README.md) explains the split between model facts and provider offerings. | This is community data under an experimental schema. `recommended_api` is the catalogue maintainer's preference, not Kepik policy. E.g. Google `gemini-3.1-pro-preview` lists `generate-content`, `chat-completions` and `interactions`, and recommends `interactions`. OpenRouter's Claude row lists `chat-completions`, `responses` and `messages`, all on OpenRouter. |
| LiteLLM [model map](https://github.com/BerriAI/litellm/blob/1a1b924a6ff40bf3f8e28babe9083503fe834cc7/model_prices_and_context_window.json) | Map key plus `litellm_provider` (or an explicit `alias_of` link); token and cost fields; `supports_*`, `supported_modalities` and optional `supported_endpoints` as integration leads. | `mode: "chat"` is a LiteLLM task class: `gpt-5.4` has that mode and lists both `/v1/chat/completions` and `/v1/responses` among its endpoints. The `gemini` row for `gemini/gemini-3.1-pro-preview` lists OpenAI-style paths, while [LiteLLM's Gemini docs](https://docs.litellm.ai/docs/providers/gemini) show translation to `generateContent`. Missing `supported_endpoints` (e.g. on `claude-sonnet-4-6`) is unknown. A row's `source` can be a pricing page; it doesn't substantiate each flag or endpoint. |
| OpenRouter [catalogue](https://openrouter.ai/api/v1/models) and [model API reference](https://openrouter.ai/docs/api/api-reference/models/get-models) | Gateway `id` and `canonical_slug`; `architecture` modalities, `context_length`, `pricing`, `top_provider`, `supported_parameters`, and `endpoints`. The [public Claude endpoint listing](https://openrouter.ai/api/v1/models/anthropic/claude-4.6-sonnet-20260217/endpoints) adds route tags, per-route limits and parameters. | GPT-5.4, Claude Sonnet 4.6, and Gemini 3.1 Pro Preview all list OpenRouter `/api/v1/{chat/completions,completions,messages,responses}`. These are gateway entry points. Model-level parameters don't promise support on every routed provider; [routing docs](https://openrouter.ai/docs/guides/routing/provider-selection) describe `require_parameters`, which defaults to `false`. `top_provider`, prices, and limits are gateway observations. |

Do not interchange numeric fields: Models.dev reports `limit.context = 1050000`
and `limit.input = 922000` for OpenAI GPT-5.4; the LiteLLM row reports
`max_input_tokens = 1050000`. Check the field definitions and first-party limits
before using a hint for truncation or budgeting.

**Provenance.** The LiteLLM `main` payload matched the pinned file byte for byte.
The linked Models.dev revision is a source reference, not proof of the deployed
feed revision. Its v1 and v2 feeds returned weak ETags
`W/"0a93fa52761a70bc4f96eaea50586c3e"` and
`W/"ae5b646d765280da6e98751312d3fe03"` respectively. OpenRouter returned no
ETag on the catalogue GET. Record the source URL, retrieval time, schema/feed
variant, and exact row and field; retain a reviewed payload digest or a proven
matching revision when reproducibility matters. An ETag is a cache validator,
not a signature. `release_date`, `last_updated`, OpenRouter `created`, and
dates embedded in slugs are not catalogue versions.

## Route identity and evidence order

Key lookups by the exact `(source namespace, provider/route, model ID)` and
record the API family separately. Keep the configured wire ID unchanged. Use
reviewed links to group offerings for display, not to rewrite requests:

- Models.dev `(openrouter, anthropic/claude-sonnet-4.6)` links to
  `anthropic/claude-sonnet-4-6` in both feeds. The first-party offering is the
  separate tuple `(anthropic, claude-sonnet-4-6)`. OpenRouter's own
  `canonical_slug` is `anthropic/claude-4.6-sonnet-20260217`, in OpenRouter's
  namespace only.
- In LiteLLM, `gemini/gemini-3.1-pro-preview` belongs to `gemini`,
  `vertex_ai/gemini-3.1-pro-preview` belongs to `vertex_ai`, and the bare
  `gemini-3.1-pro-preview` belongs to `vertex_ai-language-models`. The common
  suffix doesn't make the offerings interchangeable. Treat `alias_of` as
  local to the map: `bedrock/claude-opus-latest` points to the exact key
  `global.anthropic.claude-opus-5-5`, not to a key made by prefix substitution.

1. For native API support, use current first-party per-model endpoint
   documentation or documented first-party model metadata for the exact
   service, model/version and API family. Keep explicit support, explicit
   non-support, and unknown distinct. A documented compatibility surface
   remains a compatibility surface. Public support does not guarantee account
   or region access.
2. For a selected gateway or proxy, use its documentation and operator
   configuration for that route only. Do not promote its protocols, aliases,
   feature claims or success to first-party evidence.
3. Use third-party entries to find sources and annotate candidates. Prefer
   an exact offering and an API-specific field with traceable provenance over
   a generic flag, name similarity, or an apparent consensus. Leave gaps or
   conflicts unresolved until reviewed; do not guess from names or prefixes.

Only reviewed local policy and explicit configuration can select a route.
Do not adopt registry URLs, SDKs, environment settings, request overrides, or
aliases as executable configuration, or follow embedded links automatically.
Use loopback fixtures to validate adapter behavior; do not run paid probes
to resolve metadata gaps.

See [cross-provider coverage](KEPIK-CROSS-PROVIDER-CATALOGS.md) for the
measured breadth, regional distinctions, alternative indexes and official
Chinese-provider references.
