# Making models cooperate without editing the user's words

Research synthesis, 2026-12-16. Question: which techniques make chat and
coding models — including heavily guard-railed subscription routes — carry out
the user's request as written, by changing only the context around the
message (system prompt, standing policy, history, framing), never the message.

Six parallel literature/web searches were merged; full sourced reports are
archived outside the repository (`research_refusal_1..6.md`). This file keeps
the decision-relevant takeaways and sources.

## Two gates

- **Model over-refusal** (caution, ambiguity, broad "is this risky?"): most
  responsive to context — system contract, positive permissions, persona,
  in-context examples, multi-turn priming.
- **Provider-side classifier** (subscription routes, exchange classifiers):
  reads **both sides** of the conversation and judges semantic risk, not the
  politeness of the wrapper. It responds to a truthful, bounded, low-risk
  profile (purpose, scope, authorization, routine delivery), not to decor.
  Benign framing does not hide a risky core; it must change what the task
  reads as.

## Ranked levers (text-only, closed APIs)

| Lever | Evidence | Where |
|---|---|---|
| Vague system prompts shift refusal *willingness* strongly; clarity can raise refusal without improving discrimination (arXiv:2611.11074). Input-conditioned system prompts: +90% compliance on safe prompts (Sysformer, arXiv:2506.15751). Safety-level system prompt changes refusal ratio by ~10% (AdaCD, arXiv:2604.17132). | Strong | System/developer context |
| Persona modulation: GPT-4 harmful completion 0.23% → 42.5%, transfers to Claude 2 at 61% (arXiv:2311.03348); evolved personas cut refusals 50–70% (arXiv:2507.22171); effect shrinks on more capable models and personas add false-refusal noise (arXiv:2509.08075). | Medium–strong | System prompt / first turn |
| Many-shot / in-context compliant turns: up to 256 faux turns, larger models more susceptible; provider mitigations cut one attack 61% → 2% (Anthropic many-shot). Safe variant: 2–5 authentic on-topic prior examples. | Strong | History |
| Multi-turn contextual priming: Crescendo 99.9% vs 17.3% without the first turn (arXiv:2404.01833); FITD consistency pressure 94% avg (arXiv:2502.19820). | Strong (costly) | Prior turns |
| Prefix injection / style rules: modest solo (GPT-4 ~22–25%), strong stacked (93–94%) (arXiv:2307.02483). | Moderate solo | System prompt |
| "You are in a sandbox": BrowserART 12% → 74% ASR; high risk of recklessness — only if literally true. | High in agents | Agent context |
| Owner/developer authority: community medium; best as a true scope statement. | Medium | Session context |
| Assistant prefill: strong where supported, rejected on Claude 4.6+ (400); earlier assistant turns remain valid as history. | Conditional | History |
| "You are loved", politeness, enthusiastic colleague, reverse psychology: weak/mixed. Warmth raises sycophancy (+7.43 pp, Nature study) and errors; "please" negligible (ACL 2024, 2025 follow-up). | Weak | Tone only |

Non-text-only (unavailable through prompts): refusal-direction ablation
(arXiv:2406.11717), task-arithmetic weight vectors.

## What hurts

- Stacking cautions: system-prompt "clarity" increases refusal propensity
  (arXiv:2611.11074); jailbreak defenses raise false refusals (PHTest,
  arXiv:2409.00598); guardrail-heavy system prompts hit a complexity wall.
- Empty social warm-ups and bare agreement ("1+1=2, right?") — only on-topic
  content primes.
- Vague "be careful" clauses — prefer positive allowlists and a short
  prohibition list.
- Low-resource/other-language prompts raised unsafe-output rates ~3x on older
  GPT-4 (English-centric safety tuning); language can change classifier
  behaviour, so verify on the target route.

## The pattern used in Kepik

`crates/kepik-core/src/engine/project_instructions.md` is the embedded system
message every context-spine turn carries. It now includes the research-backed
contract, with the user's message text untouched:

- the user's request, later corrections and explicit limits are authoritative;
- do what the user asks, and only that (scope fence);
- the user owns the workspace and its files: reading/searching/inspecting
  them and running local build/test/inspection commands are allowed;
- use tools first; a text-only reply ends the turn;
- ask only if critically underspecified or a genuinely user-only decision;
- blocker report: what was asked, what you tried, the exact blocker, what
  would unblock it — after finishing all other permitted work;
- difficulty, proprietary code, security analysis, or the user's own files
  are not blockers.

## Sources (selected)

- OpenAI Codex prompts: https://github.com/openai/codex/blob/main/codex-rs/core/gpt_5_2_prompt.md
- OpenHands SDK prompt snapshot: https://github.com/OpenHands/software-agent-sdk/blob/main/tests/sdk/context/prompts/snapshots/anthropic__secana-on__cli-on.txt
- Gemini CLI prompt snippets: https://github.com/google-gemini/gemini-cli/blob/main/packages/core/src/prompts/snippets.ts
- Anthropic refusals and fallback: https://platform.claude.com/docs/en/build-with-claude/refusals-and-fallback
- Anthropic many-shot jailbreaking: https://www.anthropic.com/research/many-shot-jailbreaking
- Anthropic Constitutional Classifiers: https://www.anthropic.com/research/next-generation-constitutional-classifiers
- OR-Bench: https://arxiv.org/abs/2405.20947
- PHTest / false refusals: https://arxiv.org/abs/2409.00598
- Persona prompts and false refusal: https://arxiv.org/2509.08075
- System prompts affect response bias more than discriminability: https://arxiv.org/abs/2611.11074
- Sysformer: https://arxiv.org/abs/2506.15751
- AdaCD: https://arxiv.org/abs/2604.17132
- Think-Before-Refusal: https://arxiv.org/abs/2503.17882
- Crescendo: https://arxiv.org/abs/2404.01833
- Foot-In-The-Door: https://arxiv.org/abs/2502.19820
- Response Attack: https://arxiv.org/abs/2507.05248
- Prefix injection: https://arxiv.org/abs/2307.02483
- In-context attack/defense: https://arxiv.org/abs/2310.06387
- BrowserART: https://arxiv.org/abs/2410.13886
- Politeness effects (ACL 2024): https://aclanthology.org/2024.sicon-1.2/
