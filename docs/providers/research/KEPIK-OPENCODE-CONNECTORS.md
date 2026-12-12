# OpenCode connector source review

**Scope:** public OpenCode V2 release
[`v2.4.2`](https://github.com/anomalyco/opencode/releases/tag/v2.4.2),
commit `fc31a485317970bcf6be7b431a9830aaef875731`, inspected 26 November 2026.
Source shows how this release is wired. It does not establish vendor
permission for another client, current account entitlements, or Kepik
adapter qualification. No connector, plugin, authentication or inference
was run.

## How the integration layer scales

- The public [provider contract](https://opencode.ai/docs/providers/)
  combines a Models.dev catalogue with separately chosen runtime packages,
  settings, endpoint overrides and exact wire model IDs. This is broad
  model discovery and transport compatibility, not blanket access to
  subscriptions.
- The [plugin integration interface](https://github.com/anomalyco/opencode/blob/fc31a485317970bcf6be7b431a9830aaef875731/packages/plugin/src/promise/integration.ts#L8-L87)
  distinguishes OAuth, command, key, external and environment methods.
  OAuth connectors register authorization, optional refresh and optional
  revocation. The [core resolver](https://github.com/anomalyco/opencode/blob/fc31a485317970bcf6be7b431a9830aaef875731/packages/core/src/integration.ts#L695-L715)
  resolves the selected connection and invokes that method's refresh when
  due; it is not one universal OAuth flow.
- The [credential service](https://github.com/anomalyco/opencode/blob/fc31a485317970bcf6be7b431a9830aaef875731/packages/core/src/credential.ts#L142-L182)
  coalesces refresh by credential ID, takes a cross-process lock, and
  discards a refresh if the credential changed during the exchange.
  A credential selection is identified separately from its label or
  rotating access token.
- The [provider snapshot](https://github.com/anomalyco/opencode/blob/fc31a485317970bcf6be7b431a9830aaef875731/packages/core/src/provider.ts#L464-L486)
  excludes a provider whose discovered definitions name a previous
  connection. This is a useful catalogue guard, not proof that old
  conversation history is pinned or that an environment name identifies
  an account. Kepik's preview should additionally refuse unknown
  continuity and keep billing and transcript admission bound together.

## Built-in OAuth is product-specific

### OpenAI

This tag registers regular OpenAI key authentication, **Sign in with
ChatGPT**, and legacy Codex browser and device methods. It does not select
an account by default. The
[ChatGPT connector](https://github.com/anomalyco/opencode/blob/fc31a485317970bcf6be7b431a9830aaef875731/packages/core/src/plugin/provider/chatgpt.ts#L277-L345)
uses plan credentials at the public OpenAI API and defaults to HTTP.
The [legacy route selection](https://github.com/anomalyco/opencode/blob/fc31a485317970bcf6be7b431a9830aaef875731/packages/core/src/plugin/provider/openai.ts#L245-L285)
is conditional on legacy credentials; it is not a shared fallback for
the new sign-in or a Platform key.

An important release-specific limit: there are account-catalogue helpers,
but the
[live ChatGPT refresh registration is commented out](https://github.com/anomalyco/opencode/blob/fc31a485317970bcf6be7b431a9830aaef875731/packages/core/src/plugin/provider/chatgpt.ts#L320-L385).
The release instead uses
[plan-specific local or Models.dev lists](https://github.com/anomalyco/opencode/blob/fc31a485317970bcf6be7b431a9830aaef875731/packages/core/src/plugin/provider/openai-subscription-models.ts#L11-L49).
A test of a helper is not evidence that the refresh runs. Kepik can use
the official same-credential catalogue for its own eligible integration,
not a copied static allowance list or a legacy endpoint.

### GitHub Copilot

The [built-in connector](https://github.com/anomalyco/opencode/blob/fc31a485317970bcf6be7b431a9830aaef875731/packages/core/src/plugin/provider/github-copilot.ts#L176-L279)
has a live inventory for the selected OAuth account. It refreshes on
account changes and binds the resulting definitions to the connection.
The picker can still use catalogue fallback without a live snapshot,
which is not account evidence. The
[inventory adapter](https://github.com/anomalyco/opencode/blob/fc31a485317970bcf6be7b431a9830aaef875731/packages/core/src/github-copilot/models.ts#L219-L250)
uses model metadata to distinguish Messages, Responses and Chat
Completions within the Copilot route.

Do not port OpenCode's application-specific Copilot inference contract,
credential or identity. GitHub's [SDK and OAuth integration for apps](https://docs.github.com/en/copilot/how-tos/copilot-sdk/setup/github-oauth)
is Kepik's documented candidate, if the runtime can meet the separate
session and effects boundary.

### Claude Agent is an external runtime

The [Claude Agent plugin](https://github.com/anomalyco/opencode/blob/fc31a485317970bcf6be7b431a9830aaef875731/packages/core/src/plugin/provider/claude-agent/index.ts#L20-L34)
is built in but registers only where the server can start local processes.
It records an external connection and runs the installed Claude Code binary
through the Agent SDK. The user's Claude Code owns sign-in, credential
selection and inference; this is distinct from OpenCode's
[native Messages provider](https://github.com/anomalyco/opencode/blob/fc31a485317970bcf6be7b431a9830aaef875731/packages/ai/src/providers/anthropic.ts#L31-L65).
Plan usage is possible when the child selects a plan login, but the
provider name alone does not establish the selected billing source.

The [child options](https://github.com/anomalyco/opencode/blob/fc31a485317970bcf6be7b431a9830aaef875731/packages/core/src/plugin/provider/claude-agent/claude/query-options.ts#L85-L141)
disable built-in tools, settings sources and hooks for ordinary chat,
and bridge supplied tools back to OpenCode. The
[session code](https://github.com/anomalyco/opencode/blob/fc31a485317970bcf6be7b431a9830aaef875731/packages/core/src/plugin/provider/claude-agent/claude/sessions.ts#L166-L190)
resumes a separate Claude-side transcript. OpenCode's HTTP hooks
[do not see the child's inference](https://opencode.ai/docs/claude-agent/).
This approach is neither plain model transport nor proof of no effects.
Assess the [unmodified binary terms](https://code.claude.com/docs/en/legal-and-compliance)
separately from the [Agent SDK restriction on third-party Claude.ai login](https://code.claude.com/docs/en/agent-sdk/overview#get-started).

## Catalogue routes and community plugins

The [built-in registry](https://github.com/anomalyco/opencode/blob/fc31a485317970bcf6be7b431a9830aaef875731/packages/core/src/plugin/provider.ts#L33-L64)
does not contain a consumer Google or Qwen OAuth connector.
Gemini Developer API uses a key through the
[Google runtime](https://github.com/anomalyco/opencode/blob/fc31a485317970bcf6be7b431a9830aaef875731/packages/ai/src/providers/google.ts#L29-L55);
the [Vertex plugin](https://github.com/anomalyco/opencode/blob/fc31a485317970bcf6be7b431a9830aaef875731/packages/core/src/plugin/provider/google-vertex.ts#L118-L189)
uses Cloud authentication, not AI Pro/Ultra quota.

The [tagged catalogue snapshot](https://github.com/anomalyco/opencode/blob/fc31a485317970bcf6be7b431a9830aaef875731/packages/core/src/models-dev/snapshot.txt)
has Alibaba Coding/Token Plan, Kimi Code, MiniMax and Z.AI/BigModel plan
entries, plus other regional plan routes. The
[catalogue plugin](https://github.com/anomalyco/opencode/blob/fc31a485317970bcf6be7b431a9830aaef875731/packages/core/src/plugin/models-dev.ts#L36-L76)
registers API-key and environment methods; these are not consumer sign-ins.
A provider may name OpenCode as an allowed client without allowing Kepik.
The runtime can refresh the registry, so the committed snapshot records
the source taxonomy, not the exact model list of every installed build.

[Poe's plugin](https://github.com/anomalyco/opencode/blob/fc31a485317970bcf6be7b431a9830aaef875731/packages/core/src/plugin/provider/poe.ts#L24-L40)
is a different example: browser consent obtains a Poe API key to spend
Poe points. It does not import upstream vendors' subscriptions.

Separately installed plugins may support other routes. OpenCode's
[V2 migration guide](https://opencode.ai/docs/build/plugins/migrate-v1/)
states that a V1 implementation does not run as a V2 plugin unchanged.
A community listing is not a shipped feature, a maintenance guarantee
or vendor approval.

## What Kepik should take from it

Use an explicit connector per product and let it define its account
method, model inventory and request dialect. Reuse general patterns, not
another app's client identity, private upstream contracts, or saved
credential material. Keep a clear difference between:

- a first-party endpoint with an app-owned, documented authorization;
- an official external runtime or SDK that owns authentication, state and
  tool policy, as a separately qualified mode;
- a standard compatible API or a deliberately configured gateway, with
  the actual route operator and billing basis visible;
- a community adapter on a permitted route, reviewed and opt-in, without
  promising first-party reliability or support.

A community connector may be worthwhile when the provider permits the
client and destination even if there is no built-in integration. Start
with reviewed declarative compatibility where possible. Do not
automatically fetch or execute packages from model metadata or a project
configuration. An executable connector is a separate trust decision
requiring explicit access, isolated runtime tests, a verified billing
contract, and no automatic access to other accounts or histories.
Client impersonation, silently using another application's tokens, and
routes that prohibit this client are not compatibility mechanisms.

See [subscription and account contracts](KEPIK-PROVIDER-ENTITLEMENTS.md)
for what the providers document for third-party clients. An entry in the
catalogue or a connector in OpenCode's source is not a Kepik allowlist.
