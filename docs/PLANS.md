# Subscription connections

Open **Settings → Accounts & models** on desktop or **/connect** in the terminal.
Select the exact service and region, paste the key issued for that plan, then
choose a model. In the terminal, F3 edits a key, F4 accepts an exact model ID,
and Delete removes saved access. A model change starts a fresh conversation.
Use the paired interactive client for personal coding sessions only. Check the
provider's terms before using any plan with team accounts or automation.

The account picker keeps subscriptions separate from pay-as-you-go access.
It never switches endpoints, credentials, regions or models when a quota runs
out. Some **providers** can spend additional credits under their own rules.

| Connection | Optional environment variable | Key and billing |
| --- | --- | --- |
| [MiniMax M Plan](https://platform.minimax.io/docs/m-plan/other-tools) (`minimax-plan`, formerly Token / Coding Plan) | `MINIMAX_PLAN_API_KEY` | Get a [plan key](https://platform.minimax.io/console/plan) beginning with `sk-cp-`. [MiniMax can use remaining Credits after the included quota](https://platform.minimax.io/docs/m-plan/faq). |
| [Kimi Code](https://www.kimi.com/code/docs/en/) (`kimi`, international) | `KIMI_CODING_KEY` | Use a Kimi Code membership key. Available models and high-speed access depend on tier. |
| [Kimi Code China](https://www.kimi.com/code/docs/en/) (`kimi-cn`) | `KIMI_CODING_CN_KEY` | Select this region explicitly for the China coding endpoint. |
| [Alibaba Coding Plan](https://www.alibabacloud.com/help/en/model-studio/coding-plan) (`alibaba-plan`) | `ALIBABA_CODING_PLAN_API_KEY` | Dedicated `sk-sp-` key. [The subscription stops at its limit](https://www.alibabacloud.com/help/en/model-studio/coding-plan-faq). |
| [QwenCloud Token Plan](https://docs.qwencloud.com/token-plan/overview) (`qwen-plan`) | `ALIBABA_TOKEN_PLAN_API_KEY` | Dedicated `sk-sp-` key, Singapore. Plan and Credit Pack quotas apply. |
| [OpenCode Go](https://opencode.ai/docs/console/go/) (`go`) | `OPENCODE_GO_API_KEY` | Check **Use balance** in Console. When enabled, overage can spend funds. Go Teams may have this enabled by default. |
| [SCNet Token Plan](https://www.scnet.cn/help/docs/mainsite/maas/plans/faq.html) (`scnet`) | `SCNET_TOKEN_PLAN_API_KEY` | Dedicated `sk-tp-` key for interactive development. |

The existing [StepFun](https://platform.stepfun.ai/) `step-plan` and
[Xiaomi](https://platform.xiaomimimo.com/) `mimo-plan` (EU) presets use
`STEPFUN_PLAN_API_KEY` and `XIAOMI_PLAN_API_KEY` respectively. Confirm regional
availability, key type and overage settings in the provider console. Their
current plan terms and live availability have not been independently verified.

## What the picker checks

The daemon pins the destination and checks documented key prefixes before
saving or using a key at shared origins. Prefix checks cannot verify a
subscription. MiniMax M Plan, Kimi Code, Alibaba and QwenCloud offer local
model suggestions so the picker also works without a model-list endpoint.
Selecting a suggestion does not make an inference request. The provider
decides access on the first request. For OpenCode Go, Kepik retrieves the
public model catalog without the key. It sends its own user agent and a stable
opaque session identifier to Go for inference.

During a tool loop Kepik can return the provider's own reasoning fields with
the assistant message that requested the tools. It keeps these items tied to
the original model, account and turn. A new user turn starts without the
preceding turn's reasoning. Some providers return only a summary or an
opaque item. Kepik cannot recover content that a provider does not send.
See [model settings](SETTINGS.md#model-capabilities-and-reasoning) for the
difference between effort, display and request history.

## Credentials and older connections

Saved keys use the existing protected account vault. If protection is
unavailable, the client reports temporary access. Removing a local key does
not revoke it at the provider or clear an environment variable. Saved entries
take precedence over environment variables. The plan picker no longer reads
generic `KIMI_API_KEY` or `SCNET_API_KEY` values. Enter the dedicated plan key
in Settings or use the variables listed above.

[Z.ai limits Coding Plan to approved tools](https://docs.z.ai/devpack/tool/others).
Kepik is outside that list. Existing journal data remains accessible and
saved Coding Plan keys can be removed. No request or key is migrated to
[Z.ai API](https://docs.z.ai/api-reference/llm/chat-completion) (`zai-api`,
`ZAI_API_KEY`). That connection and MiniMax API (`minimax`, `MINIMAX_API_KEY`)
are separate pay-as-you-go choices. [Umans](https://app.umans.ai/offers/code/docs)
uses prepaid credit.
