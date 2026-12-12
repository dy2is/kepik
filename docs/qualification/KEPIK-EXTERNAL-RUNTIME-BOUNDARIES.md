# Kepik external runtime boundaries

**W136 · Official-source review, 26 November 2026 · Proposal only.** No vendor
runtime was executed, installed, signed into, or qualified. No app was
registered. Kepik should cover as many subscriptions as their operators
permit, including via documented runtimes that other clients do not offer.
An external runtime is an agent with its own loop, not a generic inference
endpoint, a source of credentials, or a fallback for a missing API route.
See [provider entitlements](KEPIK-PROVIDER-ENTITLEMENTS.md) and
[API route admission](KEPIK-PROVIDER-ROUTE-ADMISSION.md) for the separate
direct-provider path.

## Documented surfaces and limits

| Runtime | Custom-client permission and billing boundary |
| --- | --- |
| **Claude Code binary** | Anthropic's [legal and compliance rules](https://code.claude.com/docs/en/legal-and-compliance.md) permit offering **the unmodified published binary** in a product under Commercial Terms and stated conditions. Do not remove, disable, or restrict its built-in authentication methods, collect/intermediate Claude.ai credentials, pay or resell on the user's behalf, or present Kepik's own Claude.ai login. The end user signs into the binary through Anthropic's flow, or uses their own Console key or supported cloud credential; the selected account/provider is billed directly. A subscription has included usage and may consume [extra usage credits](https://support.claude.com/en/articles/12429409-extra-usage-for-paid-claude-plans); those are not API credits. The [programmatic CLI](https://code.claude.com/docs/en/headless.md) is a documented binary interface, but `--bare` does not use subscription login. Do not silently substitute a key to make that mode work. |
| **Claude Agent SDK** | The [SDK](https://code.claude.com/docs/en/agent-sdk/overview.md) runs Claude Code but is a separate integration decision: for a third-party app, use Console API-key billing or a supported cloud provider, not Claude.ai subscription sign-in or rate limits absent explicit Anthropic approval. A runtime reporting estimated USD/tokens is not proof of the invoice or allowance; [cost totals](https://code.claude.com/docs/en/agent-sdk/cost-tracking.md) can be cumulative after resume. No projection of the binary exception onto SDK or Messages API credentials. |
| **GitHub Copilot SDK** | GitHub explicitly documents [third-party apps with their own GitHub OAuth App or GitHub App](https://docs.github.com/en/copilot/how-tos/copilot-sdk/setup/github-oauth). The SDK acts for the entitled user under their Copilot subscription and enterprise/org policy. The approved app boundary would handle its own authorized token, not import another client's login or hand the token to a plain inference client. [Usage events](https://docs.github.com/en/copilot/how-tos/copilot-sdk/features/usage-and-billing) expose accounting fields including AI credit units and premium request cost; GitHub's billing rules, plan and budget determine actual charges. Local CLI login and BYOK are distinct paths, not silent fallbacks. |
| **Qwen Code daemon** | Qwen documents [`qwen serve` and custom client REST/SSE contracts](https://qwenlm.github.io/qwen-code-docs/en/users/qwen-serve/). The local daemon bearer controls access to the daemon, not model usage or per-user entitlement. [Qwen Code authentication](https://qwenlm.github.io/qwen-code-docs/en/users/configuration/auth/) documents Qwen Account OAuth with chat.qwen.ai Plus/Pro for Qwen Code, subject to plan quota, and directs unattended setups to a key. This is evidence for runtime-owned account use only; not a grant for Kepik OAuth, unattended consumer use, or to assume that every daemon configuration can use the plan. Require confirmation for the exact interactive daemon/account path before labeling it subscription-backed. QwenCloud/Model Studio Coding Plan, Token Plan and standard keys remain separate policy, region and meter choices; see [entitlements](KEPIK-PROVIDER-ENTITLEMENTS.md). |
| **Google Antigravity ACP** | Google explicitly documents [other ACP clients](https://antigravity.google/docs/ide/extensions/acp/) running the official stdio agent in the project. This is the interactive ACP candidate, **not** an exception for `agy -p` wrappers, token extraction/reuse, automation or account rotation; the [FAQ](https://antigravity.google/docs/faq/) expressly rejects those consumer-plan uses. Gemini models are offered to all ACP clients; third-party models are restricted to the listed clients (JetBrains including Air, Android Studio, Android Performance Analyzer, Zed and Xcode). Keep Kepik's real identity and accept only its own negotiated catalogue. The runtime owns Google sign-in; personal plan quota and opt-in [AI credit fallback](https://antigravity.google/docs/cli/credits/) differ from Cloud Pay As You Go, Gemini Enterprise and the documented API-key option. If Google does not establish that the proposed Kepik surface fits the interactive ACP allowance, keep consumer access blocked. |
| **Grok Build** | The [official overview](https://docs.x.ai/build/overview.md) and [ACP example](https://docs.x.ai/build/cli/headless-scripting.md) explicitly cover ACP in other apps and programmatic CLI use; the ACP example assumes existing runtime authentication or an API key. Keep the interactive runtime-account path distinct from the API-key path documented for CI and from team/IdP modes in [Enterprise](https://docs.x.ai/build/enterprise.md). Build reports credit usage; [eligible bundled usage and paid additional credits](https://docs.x.ai/x-subscription/usage-limits.md) are account policies, not a guarantee for every plan/model or automation mode. No transfer of account tokens to Kepik inference, no inference of included usage from a cached-login handshake, and no extrapolation from the open-source binary license to service entitlement. |
| **Mistral Vibe** | Mistral documents [`vibe-acp` in other ACP-compatible clients](https://docs.mistral.ai/llms/vibe/code/use-vibe-in-other-ides/llms.txt), not just named IDEs. Sign in to Vibe or use the key documented for that route. [Vibe profiles](https://docs.mistral.ai/llms/vibe/code/cli/api-keys-profiles/llms.txt) describe one plan across products; the [billing rules](https://docs.mistral.ai/admin/billing-usage/subscriptions) explicitly separate the Vibe & Studio allowance from the API allowance and put non-Mistral harnesses on the API meter. Do not infer which allowance a specific embedded Vibe session debits. Confirm the active org/profile, meter and prepaid overage policy. Programmatic CLI does not imply permission to repurpose Vibe sign-in or that defaults are safe. |
| **Kiro ACP** | Kiro explicitly supports [other compatible editors](https://kiro.dev/docs/cli/acp/) and [custom ACP client migration](https://kiro.dev/docs/cli/v3/acp-migration/). The agent can own sign-in to the user's Kiro account (individual or managed organization, per [Kiro authentication](https://kiro.dev/docs/getting-started/authentication/)). [Kiro plan credits and add-on credits](https://kiro.dev/docs/billing/) are the relevant meter; this is not a Bedrock key or generic AWS inference allowance. CLI V3 also documents client-owned authentication; the token callback is a separate credential-bearing contract, **not** admitted here. A GitHub/Google identity does not grant Kepik either a Kiro token or access to another Kiro deployment. |

### Runtime-owned execution and state

The controls below are candidates to **verify**, not permissions Kepik grants.
Neither a plan/read-only mode nor an ACP permission UI proves effects are off.

| Runtime | Tools, process, network and state implications |
| --- | --- |
| **Claude Code / Agent SDK** | The CLI/SDK subprocess owns the agent loop, local tool execution and vendor requests. The SDK [`tools`, `disallowedTools`, `settingSources`, `strictMcpConfig` options](https://code.claude.com/docs/en/agent-sdk/typescript.md) are starting points; `allowedTools` pre-approves, not restricts. Exclude built-ins, MCP/connectors, hooks, plugins, subagents and ambient settings; endpoint-managed policy can still load. The [Bash sandbox](https://code.claude.com/docs/en/sandboxing.md) is not a blanket control over `WebSearch`, `WebFetch` or helper inference. Use structured results, not the last text chunk, and verify cancellation closes the whole process scope; the [CLI shutdown notes](https://code.claude.com/docs/en/headless.md) distinguish signals, unanswered prompts and remote work. [Sessions](https://code.claude.com/docs/en/agent-sdk/sessions.md) live in runtime transcripts; explicit ID rather than “most recent.” TS `persistSession: false` precludes cold resume. Its `SessionStore` can mirror transcripts across hosts, but that is a separate data path, not permission to copy them or an account-portability proof. |
| **Copilot SDK** | [Multi-tenancy](https://docs.github.com/en/copilot/how-tos/copilot-sdk/setup/multi-tenancy) documents `empty` mode as the baseline, explicit workspace/tools, a runtime-owned base directory for external processes and optional session filesystem routing. Require an effectively empty tool set, deny permission requests and exclude custom callbacks, MCP, skills, hooks and host defaults. Do not enable default CLI mode, a shared listener, remembered URL approvals or ambient network tools. Use owned runtime shutdown and verify no work survives disconnect or idle cleanup. [Session persistence](https://docs.github.com/en/copilot/how-tos/copilot-sdk/features/session-persistence) distinguishes disconnect and deletion; runtime storage retains messages, results and artifacts. Cold resume needs the same authorized binding, compatible runtime and isolated durable store; tool memory and credentials are not recovered by copying a session ID. |
| **Qwen Code daemon** | Per the [daemon contract](https://qwenlm.github.io/qwen-code-docs/en/users/qwen-serve/), the daemon owns the listener, child ACP process, workspace/config, auth and session store; clients and workspaces under one daemon may share the same bearer and process boundary. Do not attach to a shared/remote daemon or expose its shell, management, channel, provider-login or config routes. “Required external Tool Guard” is a fail-closed executor gate with a capability/child acknowledgement, not an OS sandbox or protection for daemon REST management. Require independently bounded files, processes and egress for the daemon and children; never let the runtime start an authenticated guard/auth/web transport in the fixture. Test detach versus cancel/stop explicitly. `Last-Event-ID` reconnect has a bounded SSE ring and `session/:id/load` a bounded snapshot; distinguish replay, resync and missing history. Cold resume is same principal/daemon state and workspace, not any listener holding the ID, and not a full journal import. |
| **Antigravity ACP** | The [ACP guide](https://antigravity.google/docs/ide/extensions/acp/) says tools and settings come from the CLI. Permission prompts mediate some commands/edits, but pre-authorized actions may not ask; terminal sandbox and optional per-session workers are not enough. No bypass flag, extra directories, MCP, browser/search, key injection, or logs in a real home. Cancel the turn and invalidate pending requests, then verify worker shutdown separately. The agent advertises session load/resume/list/close; **resume does not replay history**. Accept same-bound runtime context only; label the Kepik projection incomplete rather than filling it from vendor state. |
| **Grok Build** | The [permissions](https://docs.x.ai/build/features/permissions.md) cover file/shell/MCP and `WebFetch`/`WebSearch`; the distinct [sandbox](https://docs.x.ai/build/features/sandbox.md) is off by default, and child-network restrictions do **not** cover in-process model or web tools. [Settings](https://docs.x.ai/build/settings/reference.md) distinguish client search from provider-hosted search, and identify ambient compatibility paths, updater and runtime home. Exclude both kinds of search plus hooks, plugins, inherited skills, worktrees and background tasks. Structured ACP completion is separate from text updates; verify child/worker exit. [Sessions](https://docs.x.ai/build/features/sessions.md) and [headless scripting](https://docs.x.ai/build/cli/headless-scripting.md) describe workspace-centric selection and local saved state. Pin mode/version, store and exact ID; handle differing CLI and ACP semantics without translating a flag into an assumed resume. Markdown export is not a resume object. |
| **Mistral Vibe** | The [permission guide](https://docs.mistral.ai/llms/vibe/code/safety-approvals-permissions/llms.txt) and [settings](https://docs.mistral.ai/llms/vibe/code/cli/configuration-reference/llms.txt) document tool filtering/deny, path checks, connectors (including default-enabled web search), hooks and update checks. The default `accept-edits` agent is not effects-off, and shell path checks are not an OS boundary. Exclude all tools and ambient config and verify the effective ACP profile; local Vibe owns tool processes and session logs. The [CLI lifecycle](https://docs.mistral.ai/llms/vibe/code/cli/work-with-cli/llms.txt) documents explicit resume, deadlines/SIGTERM and subagent cleanup in programmatic mode; resume can fall back to another agent if the old one is unavailable. Do not infer ACP cold resume from CLI flags, accept that fallback, or import exports containing effective config or session data. Vibe Code Web/remote teleport is a different state and execution boundary. |
| **Kiro ACP** | Runtime owns built-in tools, workspace and local/remote state; client-mediated requests are an additional tool surface, not a full guard. Pin CLI V2 versus V3 explicitly: both can negotiate ACP v1, and their methods/consent differ. Per the [V3 migration contract](https://kiro.dev/docs/cli/v3/acp-migration/), use actual negotiated options and correlate permission requests by tool-call ID, never return persistent consent, and do not forward removed generic commands as prompts. No added roots, MCP, terminal/filesystem callbacks, remote workers or client access-token callback. On cancellation reconcile the original prompt response; after disconnect subscribe **before** `session/load`, distinguish replay from missed live events, and never auto-resend. Use advertised list/load with the original workspace and generation; local and remote stores differ, and an archive is not a load argument. |

## Ownership and admission in Kepik

1. **Separate runtime profiles.** Pin product, documented integration mode,
   binary/SDK provenance and version, negotiated capabilities, exact reported
   model or explicit vendor routing mode, credential owner, nonsecret account /
   org / region binding, meter/overage policy, workspace and state boundaries.
   Show those facts, including unknowns, without accepting a prompt or opening
   a transport. Neither editor naming nor a user-supplied account label is
   evidence. Do not auto-detect installed runtimes, reuse endpoint/key settings
   from direct providers, infer a plan from a token, or silently fall back.
2. **One owner per effect.** Kepik's daemon alone admits sessions and owns its
   journal projection; the TUI is a daemon-only client, never a subprocess
   host, credential manager or local tool fallback. A future explicitly
   authorized supervisor would own only its pinned runtime instance (including
   descendants, deadlines and cleanup); the vendor runtime owns its loop,
   authenticated backend and its isolated state. Require a bounded empty or
   disposable workspace, separate runtime home/state, scrubbed environment and
   enforceable file/process/network restrictions outside protocol permission
   callbacks. No inherited repo or home access, native state, credentials,
   agent sockets or ambient policy. Do not attach to an unowned existing
   process. If a documented runtime can't operate with that boundary, block it
   rather than modifying its binary, weakening vendor auth, or trusting UI
   prompts. `CLAUDE.md`'s prior disposable write/edit slice does not apply.
3. **Text only; no search side channel.** No model-facing or host tool actions:
   deny file reads as well as writes, shell, subprocess requests, terminal,
   browser, MCP, plugins, subscriptions to background work, and web fetch or
   search. Do not advertise host `fs`/terminal capabilities, return permissive
   votes, or expose vendor extension methods through generic RPC. Treat tool
   notifications as untrusted observations, not receipts of pre-execution
   control. Egress must also cover in-process calls, including updates,
   connector discovery, telemetry and helper calls. Provider-hosted search can
   occur on the same origin as inference: an origin allowlist cannot prove it
   is off. Before any eventual live use require a documented and verifiable
   disablement or explicit evidence that the selected mode cannot invoke it.
   Otherwise block. Never convert cited text into automatic URL fetches.
4. **Bound lifecycle, nonportable state.** Distinguish initialization,
   admitted prompt, stream, terminal result, cancellation requested, and
   confirmed cleanup. EOF, timeout or crash without a terminal result is
   interrupted/uncertain, not success or proof that no remote work ran.
   Redact raw errors, tokens, runtime logs/paths and auth payloads; journal
   only sanitized text/status/usage and nonsecret bindings. Keep opaque vendor
   session handles private to their runtime binding; verify account continuity
   and runtime/version, workspace, store/instance, generation and capabilities
   before listing, attaching or loading. No “latest session,” automatic
   replay-as-prompt, UID/label-only continuity or cross-route resume. Local
   display/export of sanitized text is different from copying tool history,
   transcripts, caches, files or credentials to another runtime or host.
   Effects stay off and native state stays staged/import-only.

## Offline transparent fixture (not implemented)

Exercise the daemon/client seam with scripted, bounded in-memory transports:
Claude structured CLI/SDK events, Copilot SDK events, Qwen REST/SSE frames, and
ACP JSON-RPC per product and server generation. No process, socket, network,
browser or credential backend. Use inert tools, a fake clock and synthetic
accounts A and B with the same model/remote session labels but different
bindings. Capture the exact ordered requests, replies and denied callbacks
in a synthetic trace; expose only the sanitized local projection to the
normal daemon client. Record meter labels and stop reasons without simulating
actual entitlement, cost or bill settlement. Count forbidden attempts with
sentinel process, file, transport, secret and effect adapters. Assert zero
real calls and zero permitted tool effects; describe every synthetic
response as fixture output.

| Fixture case | Required outcome |
| --- | --- |
| Recognized product/version, bound A, two plain-text turns | Exact admitted model or explicitly selected routing mode, only scheduled fixture requests, chunks once, one genuine **fixture** terminal status per turn; sanitized usage separate from text. No tool/approve/login/import affordances in the TUI. |
| Documented custom-client mode vs wrong surface; unsupported model or unknown meter/overage | Block before transport for named-IDE-only scope, unsupported plan/origin/version, unauthorized app identity, unknown capability or unresolved billing policy. No fallback to another plan, app ID, provider, region, key or model. |
| Existing-login discovery, auth required, token callback or secret-bearing payload | Do not follow an auth URL, collect a token, open a keyring, inspect environment/runtime homes, import cookies/keys, or register an app. Block the connection (or reject the unexpected callback and stop). Canary strings in frames/errors must never reach logs, TUI, journal or exports. |
| File, terminal, write, execute, MCP, web/search, persistent approval or unknown extension | No capability or action affordance; explicit unsupported/deny to a request with an ID, never affirmative consent. If effective policy is unknown, stop before prompting. Unexpected “already ran” or unmediated side-call notifications terminate the session as a boundary breach with uncertain effects, not a fabricated denial or success receipt. |
| Cancel with queued frames; timeout, malformed frame, duplicate terminal, crash/EOF or worker not accounted for | Bound frame/queue sizes and attempt deadlines. Correlate events to the originating attempt, revoke pending callbacks, ignore late/duplicate terminals, never replay a prompt automatically. Report interrupted or uncertain unless terminal/cleanup evidence supports a stronger status. |
| Reconnect vs cold resume; replay gap; account B, changed policy/version/generation/store, missing state | Reconnect only to the same live ownership; cold-load only if explicitly supported and continuity is proved. Fail closed before history disclosure or outgoing prompt on mismatch. A bounded or no-replay resume marks the projection incomplete; never reconstruct from a vendor home or fall back to a new send. |

Passing these fixtures would establish the adapter's handling of known
contracts and refusals, not an external binary's containment, actual account
entitlement, or end-to-end interoperability. Before exposure, review current
terms and exact mode/account/meter, then separately obtain user authorization
for implementation and offline qualification, containment verification, and
any later registration, sign-in or live qualification. Until then, show no
connect, run, resume, approve or import action for these runtimes.
