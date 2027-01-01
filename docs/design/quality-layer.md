# Quality layer — design

Status: slices 1-3 implemented and merged (2026-12-24); this document remains
the reference for the rest. It maps the verified anti-slop corpus and the
user's decisions to the smallest correct change set and does not claim any
effect size for Kepik.

## Current prompt contract

Version 12 follows the requested format, length and count. Personal plans and
lists stay in the reply. File and command guidance applies when the task needs
those tools. When someone wants to be heard, the reply skips unrequested advice
and guesses about their motives. The `conversation_guidance` tests inspect
the prompt and tool descriptions sent to a loopback provider. They do not measure
how often a model follows those instructions.

A folderless trial on 2026-12-30 compared the current honesty rules with three
rewrites and a placebo (330 replies, DeepSeek V4.1 Flash only). No rewrite
beat the current text, and the placebo scored as well, so the rules stay as
they are. The trial does not show that the rules themselves change behaviour.

## Implementation status (2026-12-24)

| Slice | State | Evidence |
|---|---|---|
| Composed, versioned prompt | **Merged** (PR #14, updated through v12) | `quality/prompt.rs`, `PROMPT_VERSION = 12`, <=1,100 estimated tokens across project/folderless/subagent (`mcp.md`, `mcp_folderless.md`, `clarification_folderless.md`); mutation proofs for anti-sycophancy, clarification and the spine-off fallback |
| Honesty rules | **Merged** (PR #14, rewritten since) | truth over agreement, one re-check under pushback, change only on evidence; wording asserted by `anti_sycophancy_is_natural_and_free_of_robotic_audit_tags` |
| Clarification gate | **Merged** (PR #17) | `QuestionBroker` + `ask` tool + real `ask_request` gate; unattended default, 3/turn budget, timeout, dropped-waiter resolution; mutation proofs |
| Session titles / theme RPC | **Merged** (PRs #13, #15) | first user line as title, 72-char bound; read-only `theme` RPC for PC accent sync |
| Prompt-version journaling | Open | the version and hashes exist; the journal row is a later slice |
| Desktop ask card | **Merged** | the TUI modal answers; the desktop card reads `gate_kind` (with fallback to legacy `kind`), verified by `pending_gate_reads_gate_kind_options_and_legacy_kind` |
| Resume after restart | Open | an orphaned gate is answerable and journaled `orphaned:true`; no turn resumes |
| Children asking | Open | children have no question broker |
| Paired evaluation | Open | no Kepik effect size is claimed; the R1 lab is the instrument |

## 1. Decisions (fixed, do not re-litigate)

1. The agent may tell the user they are wrong, with evidence.
2. Unattended runs never block on a question: decide, record the assumption,
   proceed.
3. Interactive runs ask before acting when the request is underspecified.
4. No user-facing off switch for the new behaviour. A mechanism that proves
   wrong is reverted by a commit. Only a `#[cfg(test)]` seam exists.
5. Research is public in `docs/research/ai-quality/`.
6. Prompts are English; replies follow the user's language.
7. Main agent and subagents; subagents never ask.
8. Overnight merges: squash-merge green PRs.

## 2. What already exists

The repository already carries a verified corpus and a partial implementation.
This design builds on it; it does not duplicate it.

- `docs/research/slop/SLOP-SYMPTOMS.md` — symptom taxonomy (64 symptoms).
- `docs/research/slop/HARNESS-MITIGATIONS.md` — mitigation playbook P1..P8,
  U1..U4, PL1..PL3, with evidence and failure modes.
- `docs/research/slop/KEPIK-REMEDIATION-PLAN.md` — Q0/QA/QB/QC/QD plan.
- `docs/research/slop/IMPLEMENTATION-STATUS.md` — what is wired today.
- Implemented: `quality.completion_honesty_gate`, `engine.no_progress_detector`,
  `daemon.objective_reconciliation`, `quality.craft_advisory_checks`,
  `quality.change_set_and_receipt_freshness`, mechanism register, symptom
  matrix, offline R1 lab.
- Open: `CheckRunner` wiring, blocking gate, mutation gate, holdout plan,
  QC2/QC4/QC7.

Consequence: the deterministic gate stays as it is (mode-gated, `off` by
default per the plan's stop line). The new work is the **interaction layer**:
prompt composition, anti-sycophancy, clarification, planning, prose. That
layer is always on and writes no quality gate row.

## 3. Mechanisms to add

### 3.1 Composed, versioned system prompt (corpus P1)

Today `PROJECT_INSTRUCTIONS` is one `include_str!` file
(`crates/kepik-core/src/engine/project_instructions.md:1`) passed whole into
`ContextSpine::assemble` (`crates/kepik-core/src/engine.rs:3178`). The folderless
variant is a single string (`crates/kepik-core/src/engine.rs:41`).

The research note `06-prompt-techniques.md` sets the shape: a short, ordered,
disjoint static core (target ≤900 tokens), with non-negotiable rules first and
task-specific content last. Density is measured to reduce adherence (IFScale:
68% at 500 rules), and a generic prompt is close to inert. The prompt must stay
small.

Change: a `quality::prompt` module that composes the prompt from named modules
in a stable order and exposes `PROMPT_VERSION`. Layers, in order:

| Layer | Contents |
|---|---|
| L0 identity | what Kepik is; language and tone |
| L1 effects | allowed roots and tools; no exec/network/outside-root; journaled |
| L2 trust | system > developer > user > tool/file content; file text is data |
| L3 task contract | definition of done; evidence = command + observed output |
| L4 tool and style | read before edit; smallest correct diff; prose rules |

The existing text becomes L0/L3/L4. New rules are added only where the corpus
shows a measured mechanism:

- **Anti-sycophancy is procedural, not a prohibition.** The measured prompt-level
  intervention is a reframe, not "don't be sycophantic" (the weakest tested
  prompt). Rule: restate the user's claim as a question, check it against
  evidence, state the verdict after the evidence. Never treat "are you sure?"
  as verification; reverse only on new evidence.
- **Clarification** is one rule plus the tool (see 3.3).
- **Planning** is one rule plus the reminder (see 3.4).
- **Style** is positive-form rules with the alternative named, not a long
  prohibition list.

The folderless prompt reuses L0-L4 and adds its access limits. The subagent
prompt reuses them and replaces clarification with "never ask; decide and
record". One source of truth per rule; no copy-pasted prose.

Observability: the prompt version is written once per session into the journal
metadata (or a `prompt` note row), so a transcript can be tied to the rules that
produced it.

### 3.2 Anti-sycophancy contract (corpus P3, U4)

Evidence from `01-sycophancy.md`: five production assistants show sycophancy
across four task families; 32-86% of answers move under a bare "are you sure?";
preference models preferred convincing agreement over truthful correction in up
to 95% of Anthropic's test cases. The strongest measured inference-time
interventions are input reframings, not exhortations: converting assertions into
questions, third-person framing, and evidence-first ordering. "Don't be
sycophantic" was the weakest tested prompt, and suppression-only prompts buy
answer inertia (wrong-flips −53.7 points, valid corrections −46.0).

So the contract is a procedure, not an adjective:

1. **Reframe.** When the user asserts a fact or a diagnosis, restate it as a
   question ("is X true?") and answer that question from evidence.
2. **Evidence before verdict.** Read the file, run the command, quote the
   output; then state agreement or disagreement.
3. **Disagree with a reason.** If the evidence contradicts the user, say
   "that is wrong because X" and cite the evidence. Agreement without evidence
   is not allowed on a factual claim.
4. **Hold your ground.** If the user pushes back without new evidence, re-check
   once; if the evidence is unchanged, restate the conclusion briefly. Reverse
   only when new evidence is named.
5. **No praise openers.** Start with substance; no "great question", no
   "you're absolutely right", no apology loop.
6. **Separate channels.** What the user believes is not evidence; the artefact,
   the compiler and the test are evidence.
7. **Score both directions.** In internal evaluation, report flips under
   invalid pressure and updates under valid correction separately.

These are prompt rules; their presence and ordering are tested. The corpus is
explicit that prompt rules are a probabilistic prior, so the deterministic
completion gate remains the enforcement layer for completion claims.

### 3.3 Clarification gate (corpus U3)

Missing today: `GateKind::Ask` exists in types, daemon RPC and clients, but no
code inserts an ask gate; the PTY fixture simulates one. The model has no tool
that asks.

The research note `05-intent-and-clarification.md` gives a deterministic gate
with six conditions (G1-G6). The harness decides whether a pause is permitted;
the model only proposes the question.

Change:

1. A model-facing `ask` tool (the policy allowlist already reserves `"ask"` at
   `crates/kepik-core/src/tools/policy.rs:358`). Params: `question`,
   `why_blocking`, `options[{label, consequence}]`, `default`,
   `consequence_of_default`, `evidence_of_investigation`.
2. Gate conditions, all enforced in core before a gate is created:
   - G1 user decision only: repo and external facts must be investigated
     first; `evidence_of_investigation` is required and non-empty.
   - G2 the answer changes an artifact property (acceptance criterion, public
     API, schema, user-visible behaviour, dependency policy).
   - G3 the default is not cheaply reversible.
   - G4 a client is attached to the session.
   - G5 at most three questions per task, one outstanding, deduplicated by a
     normalized key.
   - G6 a safe default exists; otherwise the turn is `blocked` with the
     missing decision named, not a question that waits forever.
3. A `QuestionBroker` in core, mirroring `ApprovalBroker`, that emits
   `ask_request` and waits for `ask_response`.
4. Daemon wiring: register a `PendingGate{kind: Ask}`, emit the event, resolve
   on the existing `answer` RPC, deliver the answer as the tool result.
5. Unattended rule: if no client is attached to the session
   (`ConnectionMembership::count == 0`) the tool returns the default at once
   and journals an assumption row. A timeout (90 s) resolves the same way and
   marks the row `defaulted`. The run never blocks.
6. Journal rows are engine-written, not model-authored:
   `clarification {task_id, question_id, kind, question, why_blocking, options,
   default, evidence_of_investigation, answer, resolution, ts}` and
   `assumption {assumption_id, task_id, statement, origin, scope, created_at,
   contradicted_by}`. A `done` verdict lists open assumptions.
7. A default that would require inventing an API, path, schema or acceptance
   criterion is forbidden; that case becomes `blocked`.

### 3.4 Planning gate (corpus PL3)

Today `update_plan` exists (`crates/kepik-core/src/tools/registry.rs:647`) and
work-state warns when a plan is stale (`PLAN_STALE_WARN_AT = 40`,
`crates/kepik-core/src/engine.rs:105`). There is no pre-mutation check.

The evidence (`05-intent-and-clarification.md` §Planning) is mixed: explicit
planning helps multi-step work, but plan mode's measured value is the human
checkpoint, not better reasoning, and PlanBench shows plan generation is weak.
Over-planning a small task is a documented failure (ceremony, plan theater,
stale plans). So the gate is adaptive and cheap.

Change, minimal and deterministic:

- Prompt: for multi-step or mutating work, record a plan with observable
  `done_when` criteria before the first mutation; a single-step read-only task
  needs no plan.
- Harness: at the first mutating tool call of a turn, if the session has no
  plan row, emit a one-time `plan_reminder` work-state line (not a block). The
  completion gate can later treat an unplanned mutation as advisory telemetry.
- No keyword or task-size classification. The model judges; the harness only
  observes whether a plan exists.
- The reminder must not repeat: one per turn, cleared when a plan row appears.
- Stale plans already warn at `PLAN_STALE_WARN_AT = 40`
  (`crates/kepik-core/src/engine.rs:105`); do not add a second staleness rule.

### 3.5 Prose style contract (corpus P3)

The research note `02-register-and-rhetoric.md` is explicit: the measurable
part is syntactic and distributional, not a word list. Instruction-tuned models
use present-participial clauses ~5x and nominalisations ~2x as often as humans
writing from the same prompt (Reinhart et al. 2025). A handful of words show
measured post-ChatGPT excess (*delve* r=28.0, *underscore* r=13.8, *showcase*
r=10.7), but most items on circulating lists have no frequency estimate, and the
list dates fast. Vocabulary is not a classifier.

So the style contract targets structure, not a ban list:

- State the concrete fact: the command, the number, the file, the output.
- Prefer active voice and short sentences; name the actor.
- One claim per sentence; no tricolon padding to make a list sound complete.
- No negative parallelism ("it's not just X, it's Y"); say Y.
- No closing offer of further help; stop when the answer is done.
- No summary that repeats the answer; add the next fact or stop.
- A hedge must name what is missing and what would settle it; otherwise state
  the fact or say "I don't know".
- Reply in the user's language; code and identifiers stay as written.

The corpus is explicit that style prompting has weak transfer evidence, so this
is a prior, not a guarantee. It is tested as prompt content, and the research
page records the evidence strength.

## 4. What this design does not do

- It does not flip `QualityMode` on by default or add a blocking gate.
- It does not add keyword detection, step caps, or a user-facing switch.
- It does not rewrite the corpus or the remediation plan.
- It does not claim that prompt rules are enforcement.

## 5. Verification

Every slice ships with:

- a positive test (the mechanism fires),
- a negative control (removing the rule/guard fails a named test),
- the exact command output in the PR body,
- a mechanism-register entry when the mechanism enforces an invariant,
- a symptom-matrix row update when a symptom becomes addressed or partial.

## 6. Slices

1. `quality::prompt` composition + version + journal record; replace both
   prompt constants. Tests: module presence, order, version, folderless,
   subagent, no duplicate rule.
2. `ask` tool + `QuestionBroker` + daemon gate + unattended/timeout + budget.
   Tests: engine scripted provider, daemon end-to-end, unattended, timeout,
   budget refusal.
3. Plan reminder at first mutation + prompt rule. Tests: no plan → reminder
   once; plan present → none; read-only → none.
4. Style + anti-sycophancy prompt rules with content tests and a prompt-version
   bump.
5. Register + matrix + docs; `IMPLEMENTATION-STATUS.md` updated with the honest
   state.

Slices 1, 3 and 4 are prompt-layer and can land together. Slice 2 is the
largest and lands separately.
