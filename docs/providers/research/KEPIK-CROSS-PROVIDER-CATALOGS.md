# Cross-provider model catalogue coverage

Public JSON responses sampled on 26 November 2026 around 09:16 UTC. Counts
refer to the observed feeds, not unique labs, models, inference endpoints,
or availability for any particular account. No inference was requested.

| Source | Measured coverage | Use in Kepik |
| --- | --- | --- |
| [Models.dev v1](https://models.dev/api.json) | 326 provider keys with model maps, totaling 10,049 model-offering rows. Region and plan variants have separate keys. | Broad discovery catalogue. Store the exact key of the offering and preserve source scope. |
| [Models.dev model-only index](https://models.dev/models.json) | 647 canonical model record keys in the observed flat feed. | Group matching offerings for display without rewriting their wire IDs or inferring account availability. |
| [Models.dev experimental v2](https://models.dev/experimental/v2.0/api.json) | 330 provider keys. The sampled offerings include `canonical_id`, API availability hints, and `recommended_api` under the experimental schema. | Optional enrichment or a pointer to evidence. Do not make the experimental feed or its recommendations a requirement for inference. |
| [LiteLLM raw model map](https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json) | 7,081 entries tagged with 162 `litellm_provider` values, excluding `sample_spec`; 2,621 have a `supported_endpoints` array. | Secondary cross-check, especially for pricing and integration hints. A tag is not necessarily a lab, an endpoint is not necessarily first-party, and a missing field is not a negative finding. |
| [OpenRouter public catalogue](https://openrouter.ai/api/v1/models) | 474 listed offerings. Includes Claude and items with `baidu`, `bytedance-seed`, `deepseek`, `minimax`, `moonshotai`, `qwen`, `stepfun`, `tencent`, `xiaomi`, and `z-ai` ID namespaces. | Relevant if the operator selects this gateway. Its endpoints and availability describe OpenRouter, not the upstream API. |

The [Models.dev repository](https://github.com/anomalyco/models.dev) declares
an MIT license; that does not grant a license to any listed model weights or
API account. Save the source, time, schema and reviewed content revision
when turning any hint into an operator-maintained datum.

## Direct and hosted offers must not be conflated

Models.dev v1 contained exact provider keys for Anthropic, DeepSeek, Alibaba
(`alibaba` and `alibaba-cn`), Moonshot (`moonshotai` and `moonshotai-cn`),
Z.AI and Zhipu AI, MiniMax, StepFun, Xiaomi, Tencent TokenHub, Volcengine Ark
and BytePlus ModelArk. Some are regional or hosted services, not separate
model creators. The sampled v1 feed had no directly identified Baidu or
Qianfan provider key, although `baidu/ernie-5.5-flash-preview:free` and
`baidu/ernie-light-dt-1.0-intl` were represented by the OpenRouter catalogue.
This is a coverage gap in the observed feeds, not a conclusion about other
feeds or future versions.

In v2, an OpenRouter `anthropic/claude-haiku-5.5` offering links to a
`anthropic/claude-haiku-5-5` canonical identity and lists `chat-completions`,
`responses`, and `messages` as OpenRouter client APIs. That relationship is
useful for discovery, not permission to send the gateway's ID or API shape
to Anthropic. Alibaba International and China and Moonshot Global and China
are likewise distinct offerings even when a canonical model matches.

## Recommendation

Use Models.dev as a broad, versioned index, with a bounded local cache and
manual addition of missing routes. Treat LiteLLM and other public
catalogues as secondary evidence; do not merge their names, URLs, SDKs, or
credentials into an executable profile. Keep the following separate:

1. A candidate's model identity, aliases, specifications, and offering.
2. Availability from the chosen provider and account's catalogue.
3. Native API support established from that exact provider's official
   per-model documentation or documented metadata.
4. Kepik's own adapter qualification, measured separately on fixtures and
   any explicitly authorized live tests.

The offline `community_index` parser accepts caller-supplied v1 JSON. It
keeps exact route and model IDs, display labels and canonical hints, but
does not produce native support facts or executable settings. It does not
fetch or activate a catalogue. A cache and a provider picker still need
separate wiring.

Neither a missing entry nor new deployment region should silently select
another route. More catalogue coverage is not a promise that Kepik can
run every listed API. See [registry evidence](KEPIK-MODEL-REGISTRY-EVIDENCE.md)
for the evidence hierarchy and provenance rules, the
[alternative catalogue audit](KEPIK-ALTERNATIVE-MODEL-CATALOGS.md) for other
available indexes, and the [Chinese first-party sources](KEPIK-CHINA-DIRECT-SOURCES.md)
for exact service, model, and protocol examples.
