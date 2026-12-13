# Settings and provider accounts

Run `kepik` from the project directory. Press **F2** or enter `/settings`.
Click a tab or press Tab and Shift-Tab. Click anywhere on a row, or use the
arrow keys and Enter. Esc goes back. When space permits, click the settings hint at the bottom of the terminal.

- **Appearance** controls the light, dark or automatic theme, reduced motion,
  terminal bell, thinking summaries, tool details and verbosity. Preferences
  live in `$XDG_CONFIG_HOME/kepik/tui.json` or `~/.config/kepik/tui.json`.
- **Agent** adjusts the step limit for subsequent turns in this daemon.
  The presets span 20 to 500. For another limit or a persistent default,
  set `KEPIK_MAX_STEPS` before launch. A single step can call several tools.
  Workspace permissions and child budgets stay unchanged.
- **Accounts** also opens with `/connect`. Type to filter providers or models.
  Backspace edits the filter. Esc clears it. Select a provider, then select
  a model to start a new conversation in this project. The previous chat
  remains available through the session picker. Clear any draft first.

## Connecting

| Option | How to connect | Usage |
| --- | --- | --- |
| [ChatGPT](https://developers.openai.com/siwc/token-sharing-open-source) | Sign in with ChatGPT in your browser and grant plan usage | Eligible plan allowance through the Responses API. Manage usage opens ChatGPT settings. |
| [OpenRouter](https://openrouter.ai/docs/guides/overview/auth/oauth) | Authorize a key in the browser. Review the budget and expiration before agreeing. | OpenRouter credits |
| OpenAI API | Add a key or set `OPENAI_API_KEY` | Separate API billing |
| Google Gemini API | Add a key or set `GEMINI_API_KEY` or `GOOGLE_API_KEY` | Gemini API, text only |
| Anthropic API | Add a key or set `ANTHROPIC_API_KEY` | API billing. [Claude subscription credentials are restricted](https://code.claude.com/docs/en/legal-and-compliance). |
| [Subscription presets](PLANS.md) | Select the service and region and enter a dedicated plan key | Check plan limits and overage settings before use. |
| Compatible API | Set `KEPIK_BASE_URL` and optionally `KEPIK_API_KEY` before launch. Daemon settings take precedence. | Configured OpenAI Chat Completions server, including local services |

For a key-based provider, click **Add key** or press **F3** on its row.
Paste a single key into the masked field, then click **Save** or press Enter.
Only enter keys in this field. Select the row again to load models. Press
**Delete** on a saved row to forget its local key. Environment variables
remain available. A saved key takes priority over an environment key.

For compatible servers without a model catalog, press **F4** on the
provider row and enter the exact model ID supplied by the provider. This
also works with the presets below. Selecting an ID does not verify
access or tool support. Providers can restrict clients, models, regions or
tools. Check your plan and billing settings, including any paid overage
option, before sending a prompt.

## Additional Chat Completions presets

The daemon ships a fixed list of endpoints based on [Models.dev](https://models.dev/)
and provider documentation. Depending on the provider, it shows local model
suggestions or retrieves a remote catalog on request.
Each preset takes a separate key. Use a plan key for a plan endpoint.
Check [subscription connections](PLANS.md) for key formats, regional limits,
OpenCode Go balance usage and MiniMax Credits. [Z.ai restricts Coding Plan](https://docs.z.ai/devpack/tool/others)
to listed tools. You can remove an old key. Z.ai API requires a separate
connection with pay-as-you-go billing.
These presets cover the Chat Completions protocol. Being listed does not
guarantee that every account or model supports Kepik's requests.

| Provider | Optional environment variable | API base |
| --- | --- | --- |
| OpenCode Go | `OPENCODE_GO_API_KEY` | `https://opencode.ai/inference/go/openai/v1` |
| MiniMax M Plan (Token / Coding Plan) | `MINIMAX_PLAN_API_KEY` | `https://api.minimax.io/v1` |
| Kimi Code Plan (China) | `KIMI_CODING_CN_KEY` | `https://api.kimi.com/coding/v1` |
| Kimi Code Plan | `KIMI_CODING_KEY` | `https://api.kimi.ai/coding/v1` |
| Alibaba Coding Plan | `ALIBABA_CODING_PLAN_API_KEY` | `https://coding-intl.dashscope.aliyuncs.com/v1` |
| QwenCloud Token Plan | `ALIBABA_TOKEN_PLAN_API_KEY` | `https://token-plan.maas.qwencloudapi.com/compatible-mode/v1` |
| StepFun Step Plan | `STEPFUN_PLAN_API_KEY` | `https://api.stepfun.ai/step_plan/v1` |
| Xiaomi Token Plan (EU) | `XIAOMI_PLAN_API_KEY` | `https://token-plan-ams.xiaomimimo.com/v1` |
| Umans (prepaid) | `UMANS_AI_CODING_PLAN_API_KEY` | `https://api.code.umans.ai/v1` |
| SCNet Token Plan | `SCNET_TOKEN_PLAN_API_KEY` | `https://api.scnet.cn/api/llm/v1` |
| Ollama Cloud | `OLLAMA_API_KEY` | `https://ollama.com/v1` |
| Poe | `POE_API_KEY` | `https://api.poe.com/v1` |
| OpenCode Console | `OPENCODE_API_KEY` | `https://opencode.ai/inference/openai/v1` |
| MiniMax API (pay as you go) | `MINIMAX_API_KEY` | `https://api.minimax.io/v1` |
| Z.ai API (pay as you go) | `ZAI_API_KEY` | `https://api.z.ai/api/paas/v4` |
| DeepSeek | `DEEPSEEK_API_KEY` | `https://api.deepseek.com/v1` |
| Mistral AI | `MISTRAL_API_KEY` | `https://api.mistral.ai/v1` |
| xAI | `XAI_API_KEY` | `https://api.x.ai/v1` |
| Moonshot AI | `MOONSHOT_API_KEY` | `https://api.moonshot.ai/v1` |
| Groq | `GROQ_API_KEY` | `https://api.groq.com/openai/v1` |
| NVIDIA | `NVIDIA_API_KEY` | `https://integrate.api.nvidia.com/v1` |
| Hugging Face | `HF_TOKEN` | `https://router.huggingface.co/v1` |
| Together AI | `TOGETHER_API_KEY` | `https://api.together.xyz/v1` |
| Cerebras | `CEREBRAS_API_KEY` | `https://api.cerebras.ai/v1` |
| Fireworks AI | `FIREWORKS_API_KEY` | `https://api.fireworks.ai/inference/v1` |
| Alibaba Cloud | `DASHSCOPE_API_KEY` | `https://dashscope-intl.aliyuncs.com/compatible-mode/v1` |
| Scaleway | `SCALEWAY_API_KEY` | `https://api.scaleway.ai/v1` |
| Xiaomi MiMo | `XIAOMI_API_KEY` | `https://api.xiaomimimo.com/v1` |
| StepFun | `STEPFUN_API_KEY` | `https://api.stepfun.ai/v1` |
| SambaNova | `SAMBANOVA_API_KEY` | `https://api.sambanova.ai/v1` |
| Nebius | `NEBIUS_API_KEY` | `https://api.tokenfactory.nebius.com/v1` |
| SiliconFlow | `SILICONFLOW_API_KEY` | `https://api.siliconflow.com/v1` |
| Chutes | `CHUTES_API_KEY` | `https://llm.chutes.ai/v1` |
| Helicone | `HELICONE_API_KEY` | `https://ai-gateway.helicone.ai/v1` |
| DigitalOcean | `DIGITALOCEAN_ACCESS_TOKEN` | `https://inference.do-ai.run/v1` |
| Baseten | `BASETEN_API_KEY` | `https://inference.baseten.co/v1` |
| Weights & Biases | `WANDB_API_KEY` | `https://api.inference.wandb.ai/v1` |
| Prime Intellect | `PRIME_API_KEY` | `https://api.pinference.ai/v1` |
| Friendli | `FRIENDLI_TOKEN` | `https://api.friendli.ai/serverless/v1` |
| Featherless AI | `FEATHERLESS_API_KEY` | `https://api.featherless.ai/v1` |

## Storage and session boundaries

The paired launcher authorizes settings operations for its TUI. A standalone
TUI can change local appearance. Use `kepik launch` for account management.
Browser authorization uses a temporary loopback listener and PKCE. The
browser must be able to reach the daemon's loopback address.

On Windows and WSL with Windows interop, the daemon encrypts browser grants
and keys entered in Settings using Windows DPAPI for the current Windows
user. The encrypted files live under `KEPIK_HOME` and are bound to that
directory. Windows and WSL normally have separate state roots. Other software
running as the same Windows user can also use DPAPI. The public ChatGPT
registration contains a host UUID, public client ID and an account digest.
If protection is unavailable, the UI warns and new credentials can be used
only in memory. Expiry, revocation or a changed profile can require sign-in
again. ChatGPT grants refresh in the background. Sign out removes the local
grant and requests revocation. Disconnecting OpenRouter removes the local
copy. Revoke the key separately in [OpenRouter](https://openrouter.ai/settings/keys).

Each chosen provider and model belongs to the new session. Changes of
credential or endpoint can require a new session. A denied ChatGPT grant
does not switch to billed API usage. Kepik never imports browser cookies,
Codex credentials or ChatGPT conversations. The [ChatGPT preview](https://developers.openai.com/siwc/token-sharing-open-source/preview-limitations)
uses streaming requests with storage disabled. Exact Responses tool batches
stay in memory, up to 16 MiB per session. A restart or fork loses that
continuation data. If a conversation requires a missing batch, use
`/connect` to start another conversation. The account can remain connected.
