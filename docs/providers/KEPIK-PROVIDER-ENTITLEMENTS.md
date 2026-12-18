# Provider accounts and subscription entitlements

**Design and source review, 26 November 2026. No account sign-in,
subscription connector, or live qualification is enabled by this document.**

Kepik should support widely used API and subscription products when the
operator documents a third-party integration. Support is per product and
route, not a promise that every plan from a provider is usable. An OAuth
login proves neither inference entitlement nor a billing policy. An API key
can bill a plan, consume Console credits, or incur metered charges; its
presence alone does not tell Kepik which.

## Keep the decisions separate

1. **Product and route.** Identify the service operator, API contract,
   origin and API base, and any region or plan restriction. Same operator,
   origin, wire protocol, or model ID does not imply the same product.
   For example, OpenAI API key and ChatGPT plan usage are different profiles
   even if both use OpenAI Responses at `api.openai.com`.
2. **Credential and billing.** Identify the documented credential family
   and who pays, what allowance it can use, and whether the provider can
   charge after credits run out. Record unknowns rather than treating a
   paid plan as unlimited or a billing link as an allowance.
3. **Entitlement and visibility.** List exact model IDs on the selected
   account with the same authorized binding used for inference. Public
   documentation cannot answer what a particular workspace currently allows.
   A discovery catalogue provides neither account access nor permission to
   use a named-client plan from Kepik.
4. **Protocol and qualification.** Require documented endpoint support
   for the exact model and product, then separately prove Kepik's wire
   behavior. A plan-specific route may constrain fields or use a different
   catalogue schema even when it shares an endpoint with the API-key route.
   A gateway result never qualifies the underlying first-party API.

The proposed isolation rules are in
[provider route admission](KEPIK-PROVIDER-ROUTE-ADMISSION.md). The API-key
profile is the first loopback slice; no OAuth connector is needed to test
that admission boundary. The [OpenCode source review](KEPIK-OPENCODE-CONNECTORS.md)
separates reusable design from OpenCode-specific access. The
[external runtime review](KEPIK-EXTERNAL-RUNTIME-BOUNDARIES.md) tracks
subscriptions used through vendor agents rather than Kepik's inference client.

## Documented candidate routes

These are public product contracts, not current entitlements for any
particular account. The standard developer APIs remain separate candidates
for OpenAI, Anthropic, Gemini and other providers, even when a plan route
is unavailable. The [additional provider products](KEPIK-ADDITIONAL-PROVIDER-PRODUCTS.md)
and [Asian plan routes](KEPIK-ASIA-PLAN-ROUTES.md) extend this inventory by
operator and region. See [Poe's route note](KEPIK-POE-ROUTE.md) for its
specific point-spending and open questions.

| Product | Path for a third-party client | Entitlement and qualification limits |
| --- | --- | --- |
| **ChatGPT Plus / Pro** | [Sign in with ChatGPT](https://developers.openai.com/siwc/token-sharing-open-source), using the app's own OAuth registration for eligible local/open-source apps. [Same OAuth connection for model discovery and Responses](https://developers.openai.com/siwc/token-sharing-open-source/models-and-inference). | Eligible plan allowance or ChatGPT credits, subject to account and app limits. Identity-only sign-in grants no inference entitlement. Paid or hosted products have a separate approval path. A Platform key has separate billing, even if its organization received [promotional API credits](https://help.openai.com/en/articles/20001626-api-credits-benefit-for-eligible-chatgpt-subscriptions). |
| **GitHub Copilot** | [Official SDK with an app's own GitHub OAuth connection](https://docs.github.com/en/copilot/how-tos/copilot-sdk/setup/github-oauth). | Usage is on behalf of an entitled user's Copilot plan, subject to plan and organization limits. Not a portable inference token. [Empty SDK mode](https://docs.github.com/en/copilot/how-tos/copilot-sdk/setup/multi-tenancy#session-level-isolation-guarantees) is a starting point, not a no-effects proof; SDK tools, state and process ownership need a separate gate. |
| **Poe** | [Sign in with Poe](https://creator.poe.com/docs/external-applications/sign-in-with-poe) can issue a Poe API key on user consent, without manual copy/paste. The [compatible API](https://creator.poe.com/docs/external-applications/openai-compatible-api) offers Responses and Chat, with [Messages separately documented](https://creator.poe.com/docs/external-applications/anthropic-compatible-api). | Bills Poe points, including the subscriber's allowance, not upstream plans. Different bots can have different capabilities and costs; [Poe warns about access to the full point balance](https://creator.poe.com/docs/external-applications/external-application-guide). Start with exact reviewed models and a visible point-spending policy. |
| **OpenCode Go / Plus / Teams** | [Go route and Console API key](https://opencode.ai/docs/console/go/), with [documented external coding-harness support](https://opencode.ai/docs/console/harnesses/). | Plan-specific coding-agent traffic; not general chat. Personal and workspace key eligibility depends on the plan; Go Teams documents paid Extra Usage enabled initially. The [metered Console inference route](https://opencode.ai/docs/console/api/inference/) is separate. Its free chat tier is not for external clients. |
| **MiniMax M Plan** | [Dedicated plan key, documented generic compatible clients](https://platform.minimax.io/docs/m-plan/other-tools). International and mainland hosts are separate. | [FAQ](https://platform.minimax.io/docs/m-plan/faq) permits compatible AI tools in the plan's personal interactive scope. Included quota and eligible Credits are distinct; production workloads use the separate metered route. Verify the exact region, model and endpoint. |
| **Claude** | [Messages API with a Console key](https://platform.claude.com/docs/en/api/messages), or an explicitly labeled [unmodified Claude Code runtime integration](https://code.claude.com/docs/en/legal-and-compliance.md) within its terms. | The runtime can use its own user sign-in and billing. Neither that path nor Agent SDK metering authorizes a third-party Claude.ai login for Kepik's own Messages client. Eligible Max, Ultra and Team accounts can instead claim [separate Console API credits](https://support.claude.com/en/articles/17154008-monthly-api-credits-for-max-ultra-and-team-plans); not Pro, not unlimited. The [linked billing beta](https://support.claude.com/en/articles/18467148-use-your-claude-platform-account-in-a-third-party-app) delegates Console billing, not subscription access, and these monthly API credits do not cover its charges. |
| **Gemini / Google AI Pro and Ultra** | [Gemini Developer API key](https://aistudio.google.com/docs/api-key) or a separate [Cloud project/ADC route](https://docs.cloud.google.com/gemini-enterprise-agent-platform/models/start). | Consumer Antigravity quota is not portable through a third-party headless wrapper, per the [Antigravity FAQ](https://antigravity.google/docs/faq/#can-i-use-antigravity-cli-headless-mode-in-third-party-coding-agents-or-automate-account-switching). The documented [ACP editor route](https://antigravity.google/docs/ide/extensions/acp/) is a different integration. Eligible subscribers can claim [Cloud billing credits for paid API use](https://aistudio.google.com/docs/google-ai-plans.md); this is not the consumer quota and does not cap charges. |
| **Qwen / Alibaba Cloud Model Studio** | Standard developer key, [Coding Plan key](https://www.alibabacloud.com/help/en/model-studio/coding-plan), or [Token Plan key](https://www.alibabacloud.com/help/en/model-studio/more-tools), each scoped to its exact product and region. [Qwen Code account sign-in](https://qwenlm.github.io/qwen-code-docs/en/users/configuration/auth/) and its [documented daemon](https://qwenlm.github.io/qwen-code-docs/en/users/qwen-serve/) are a distinct runtime. | Plan scope is interactive; check tool authorization, especially where [the Token Plan FAQ](https://www.alibabacloud.com/help/en/model-studio/token-plan-faq) specifies designated tools. Neither endpoint compatibility nor a key prefix establishes permission or billing. Do not promise standalone or backend coverage for a plan. QwenCloud and mainland products have separate policies and keys. |
| **Kimi Code** | [Membership key](https://www.kimi.com/code/docs/en/) on the coding endpoint, not the metered Moonshot Open Platform key. | Third-party tools are documented, but confirm the [personal interactive scope](https://www.kimi.ai/help/kimi-code/community-guidelines) for a custom client and keep its real identity. [Extra Usage](https://www.kimi.com/code/docs/en/kimi-code/membership.html) can automatically bill beyond included quota when enabled. |
| **Z.AI / BigModel GLM Coding Plan** | Separate plan and standard keys; the [plan contract](https://docs.z.ai/devpack/tool/others) limits usage to supported tools. The [mainland terms](https://docs.bigmodel.cn/cn/terms/subscription-agreement) are distinct. | Do not enable an unapproved client for plan use. A standard key can incur metered charges even on a coding tool; [key and billing rules](https://docs.z.ai/devpack/notice/api-key-management) warn about legacy compatible keys. |
| **OpenRouter** | [Usage-billed gateway](https://openrouter.ai/docs/api/reference/authentication), optionally with [OAuth PKCE to issue its own app key](https://openrouter.ai/docs/guides/overview/auth/oauth). | OpenRouter credits and policy, not a transfer of ChatGPT, Copilot or Claude allowances. Separate from the official model APIs. |

### Native API-key candidate: OpenAI Platform Responses

Public prerequisites checked 2026-11-26 UTC. The Platform card for
[`gpt-6.2-sol`](https://developers.openai.com/api/docs/models/gpt-6.2-sol.md)
lists Responses and streaming as supported. Use the same selected
Platform project's [bearer API key](https://developers.openai.com/api/reference/overview#authentication)
for [`GET https://api.openai.com/v1/models`](https://developers.openai.com/api/reference/resources/models/methods/list)
and `POST https://api.openai.com/v1/responses`. The list uses `data[].id`;
it does not identify the calling project or prove permission to create a
response.

- [Platform RBAC](https://developers.openai.com/api/docs/guides/rbac) separates
  model-list permission (`api.model.read`) from inference permission
  (`api.model.request`). For a user key in a project, the key and the user's
  effective roles must permit the operation. The Project Viewer role
  grants list access but not Responses creation. The project's
  **Model usage** settings separately control which models it can use.
- The [project controls](https://help.openai.com/en/articles/9186755-managing-your-work-in-the-api-platform-with-projects)
  distinguish spend alerts from the optional **Enforce a hard limit**
  setting. Alerts do not stop requests, and the hard limit can slightly
  overshoot while enforcement takes effect. A budget value alone proves
  neither stop-on-exhaustion nor zero additional charges.
- The [data residency guide](https://developers.openai.com/api/docs/guides/data-residency)
  documents `https://eu.api.openai.com/v1` for eligible Platform projects
  and `gpt-6.2-sol` Responses with Standard or Fast processing there;
  Ultrafast residency for this model is US-only. The key must belong to
  an appropriate regional project or a Global project configured for
  per-request residency. The reviewed references do not establish
  same-binding model discovery on that regional host. Do not use a list
  from the global host to admit the regional route.

### First OAuth candidate: ChatGPT plan usage

The official preview uses `GET /v1/models` and `POST /v1/responses` at
`https://api.openai.com/v1`, but it is not the Platform-key contract. Its
catalogue has `models` rows with `slug`, `display_name` and `visibility`;
preserve order, show only `visibility: "list"` and send the exact `slug`.
Do not feed this into the Platform-key `data[].id` parser or share its
cache. `model_catalog::chatgpt_plan` is a bounded offline decoder, not
an enabled picker or an OAuth flow. On HTTP use `store: false`,
`stream: true` and local history in array `input`; omit
`previous_response_id` and the fields excluded by
[the preview](https://developers.openai.com/siwc/token-sharing-open-source/preview-limitations).
Only the successful terminal response proves completion; a limit can be
[reported after some text](https://developers.openai.com/siwc/token-sharing-open-source/errors-and-recovery).

The test-only HTTP body rehearsal adds developer instructions as a separate
input message and preserves ordered local user/assistant history, without
remote continuation. It refuses tools, media and reasoning options in this
plain-text subset. It does not send HTTP, bind a slug to an account, exercise
OAuth, or validate allowance, retention or billing.

Public prerequisites checked 2026-11-26 UTC. The
[issued client ID](https://developers.openai.com/siwc/token-sharing-open-source)
is bound to the selected ChatGPT user and workspace. The [sign-in contract](https://developers.openai.com/siwc/token-sharing-open-source/sign-in)
requires a validated identity and a returned `chatgpt.tokens.use.direct`
grant for plan use. Email, a host ID, and the validated subject alone are
not workspace identifiers. For discovery and inference, use the access
token for that registration, not its ID token. The [official example](https://developers.openai.com/siwc/token-sharing-open-source/models-and-inference.md)
uses `gpt-6.1-sol`; neither the example nor the Platform card for
`gpt-6.2-sol` supplies a slug entitlement for the selected account.
OpenCode/Models.dev entries, bundled Codex catalogues and gateway offers
cannot substitute for the same-account plan list. Codex app-server is a
separate integration, not a source of bearer tokens for this profile.

[Accounts and sessions](https://developers.openai.com/siwc/token-sharing-open-source/profiles-and-sessions)
documents a shared five-hour limit across Plus plan-sharing apps. Pro is
exempt from that limit, not necessarily from app-specific limits. OpenAI's
[credit guidance](https://help.openai.com/en/articles/12642688-using-credits-for-flexible-usage-in-chatgpt-freegopluspro-sora)
describes separate opt-in and credit-use controls for eligible partner
tools; review the actual app policy before claiming included-only usage.
France, for example, is on the [general access list](https://help.openai.com/en/articles/5347006-openai-api-supported-countries-and-territories),
but that list does not establish the plan route's permitted serving region.
[Recovery docs](https://developers.openai.com/siwc/token-sharing-open-source/errors-and-recovery)
distinguish a pre-stream `403` policy refusal (which can be regional)
from structured `subscription_sharing_user_not_eligible` (`403`) and
`subscription_sharing_usage_limit_exceeded` (`429`). Do not fall back to
a Platform key or alternate host on any of these. Actual region, workspace, model
availability and credit settings remain unverified.

### Responses failures during a tool turn

The [streaming protocol](https://developers.openai.com/api/docs/guides/streaming-responses)
distinguishes a completed response from an error event. Kepik keeps only
recognized diagnostic codes from the event or its nested error object.
It never copies the provider's raw error message into the conversation.
Older records without a recognized code cannot be classified retrospectively.

For a transient service error or rate limit, the engine can repeat the
current model request within the existing three-retry budget per turn.
It reuses the prepared input and prior tool results. The tool dispatcher
is outside that loop. Visible response text or a public summary, unsettled
calls, a known quota limit or an unclassified stream error stop automatic
retries. A numeric `Retry-After` sets the minimum delay. If the delay is
ambiguous or exceeds 15 seconds, the turn stops instead of retrying early.
Every retry consumes a request and may count toward usage. See the
[provider error guide](https://developers.openai.com/api/docs/guides/error-codes).

## Connection and billing behavior to qualify

- Show the product, destination, credential type, and billing basis before
  model selection. Do not label an unverified connection as included usage.
  If the route supports metered overage, show that separately. A provider
  whose charges are unknown or cannot be bounded does not qualify as
  subscription-only.
- Stay on the selected route. Expired/revoked authorization, empty or
  unavailable catalogues, missing model entitlement, and exhausted quota
  must be distinct from a successful turn. Never retry using another plan,
  API key, region, provider, model, or wire protocol. These rules prevent
  Kepik fallback; they do not disable overage in a provider's own account.
- Where OAuth is officially supported, use Kepik's documented registration
  and the system browser. Scope and store credentials only at the daemon's
  approved credential boundary. Do not read another application's tokens,
  impersonate a supported client, infer an account from a label, or expose
  raw authorization responses in logs, RPC, replay, or the TUI.
- Local conversations retain the provider route and model. Resolve the
  current login or key for that route at the start of each turn. Account
  identifiers and key fingerprints do not belong in session metadata.
  Changing the account in Settings applies to future sends in old conversations
  too, including the local history sent with them. A signed-out plan cannot
  borrow API credentials. Keep OAuth registration checks at sign-in.
- Do not inherit tools, a filesystem grant, or network authority from a
  plan or SDK. An official agent SDK may execute its own tools or maintain
  its own history; use such an integration only after proving the boundary,
  not as a fallback for a missing plain-chat API. Keep effects off for these
  proofs.

## Qualification order

1. Exercise one effects-off API-key profile with dummy credentials and
   one route for catalogue and inference. Prove admission with two fixture
   accounts at the same origin sharing a model ID. Denials must happen
   before history disclosure, turn acceptance or provider I/O.
2. Add a separate loopback contract for a documented plan. Prove distinct
   credential and catalogue shape, exact model listing, rejection of
   wrong-product usage, expiry and quota exhaustion, and zero fallback
   requests. Where login applies, test cancellation, scope, state, expiry,
   renewal/account continuity and sign-out using only synthetic data.
3. Before exposing a new connection, review official client permission,
   required registration, model scope, billing/overage and account-binding
   behavior. A real sign-in and inference smoke require separate operator
   approval. Test on the selected plan with a fresh session and no tools;
   report observed availability and billing separately from fixture coverage.

Unknown or contradictory documentation is a blocker, not a prompt to probe
an account. Neither provider availability nor these notes are a runtime
allowlist.
