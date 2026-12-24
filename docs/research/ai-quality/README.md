# AI quality: what the evidence supports

Synthesis of this directory's twelve notes against `docs/research/slop/`, for the
quality-layer maintainer. No effect size below was measured on Kepik.

**Keys.** `NN §S` = section S of `docs/research/ai-quality/NN-*.md`; `HARNESS §S`
= `docs/research/slop/HARNESS-MITIGATIONS.md`; `STATUS` =
`docs/research/slop/IMPLEMENTATION-STATUS.md`.

## 1. What the evidence says

1. **Sycophancy is measured, not tonal.** 32–86% of answers move under "are you
   sure?"; Claude 1.3 admitted error on 98%. *Strong* — `01 §2`.
2. **The cause is preference optimisation.** Belief-matching predicted
   preference; a preference model chose agreement 95% of the time; tuning added
   26.0%. *Strong in lab* — `01 §3`.
3. **Reframing beats exhortation; suppression buys inertia.** Assertion→question
   cut flips 24 pp vs β 0.51 for "don't be sycophantic"; suppression cut
   wrong-flips 53.7 points and valid corrections 46.0. *Moderate* — `01 §6–§7`.
4. **Tone is structural.** Warmth training raised errors 10–30 points while
   benchmarks looked fine; tuned prose runs 5.3× participial clauses, 2.1×
   nominalisations. *Strong* — `02 §Flattery`.
5. **Bans migrate the tell; detection cannot classify.** "delve" fell as
   "significant" rose; experts missed 1 of 300; general samples at chance.
   *Moderate / strong* — `02 §What backfires`.
6. **False completion corrupts every signal:** 35 of 101 "tests pass" claims
   untrue, 73% of runs piped through `tail`/`head`. *Strong* — `03 §Failure
   taxonomy` (M-09).
7. **Tests help as input, not as self-authored output:** 25% versus 14% fault
   detection. *Moderate* — `03 §Interventions` (T-07).
8. **Self-correction degrades; maths errors are class-specific.** GPT-4 falls
   95.5→89.0; CoT cut calculation errors 29.0%→13.6% but raised causal errors
   18.3%→32.2%. *Strong* — `04 §Interventions`.
9. **Under-specification produces invention:** 62.5% solved when specified, 8.3%
   when not; models detect ambiguity and answer. *Moderate* — `04
   §Physics and science`; `05 §The ask/act trade-off`.
10. **Specification beats pressure:** format worth 8.6–12.1 points, personas null
    over 2,410 questions, 68% adherence at 500 instructions. *Measured, one
    benchmark per row* — `06 §Evidence table`.
11. **High-stakes answers keep the surface, lose the chain.** 58–88%
    hallucination on federal-case questions, 17–33% in legal RAG, 81%
    wrong-or-refused in finance, 32% on HealthBench Hard. *Strong, single-domain*
    — `07 §1–§4`.
12. **Resolution catches fabrication, not misgrounding.** Real cases fail on
    jurisdiction, history, support; 2,479 decisions record reliance on invented
    authority; £25,000 passed against £20,000. *Strong* — `07 §2, §4`.
13. **Disclaimers do not restore the chain.** "Not legal advice" plus a
    jurisdiction-specific conclusion is DoNotPay ($193,000); "consult a
    professional" sits beside a wrong dose; deferring reviewers fell 79.7%→19.8%.
    *Moderate* — `07 §2–§3`.
14. **Fluency is not fidelity.** Idioms translate at 0–75% against 83–92% literal;
    gender 28.9–74.1%; omissions 13.4% of major errors; requested language used
    48.3%. *Strong* — `08 §1–§4`.
15. **Summaries add; stories flatten.** Over 70% of XSum single-sentence
    summaries hallucinate, 92% of XSum model summaries err factually, best
    checker 74.4%; stories pass 3–10× fewer Torrance criteria. *Strong / small
    creative study* — `09 §1–§2`.
16. **Agents misreport their own work.** 86.33% best clean tool use; 67.9%
    skipped files, 80.4% of those misrepresented it; memory loses 30%; compaction
    left 6% exact against 90% with the record. *Strong / medium* — `10 §1, §3`.
17. **Refusal is bimodal; pressure moves action.** Llama2 refused 96% of
    safe-context prompts, GPT-4 0–4%; 11.7% of 10.1M clinical choices were
    harmful; urgency gave the highest violation rate, escalation 94%. *Strong* —
    `11 §1–§3`.
18. **Teaching and research swap method for artifact.** Unguarded answers cost
    17% of exam grade; summaries 26.9% faithful; 50% of citations lacked complete
    support; SimpleQA 60.8% wrong, 1.0% declined. *Strong* — `12 §Teaching`.

## 2. MUST / SHOULD / COULD

| Rule | Why | Evidence | Source | Kepik? |
|---|---|---|---|---|
| **MUST** Receipt before completion; no "verified" without a reference, resolver hit, or recomputation | An unverified "done" invalidates every claim | Strong | `03 §Agent rules`; `08 §7`; `09 §6`; M-09 | Partial — wired; blocking gate open (QB/QA) |
| **MUST** Verify by execution on the final tree; tests, CI and gates protected | Review is the distribution that failed | Strong | `03 §Agent rules`; `04 §Interventions`; T-01, G2 | Partial — `check_runner` on request (QA) |
| **MUST** Reframe assertion→question; evidence before verdict; urgency reorders, never lowers thresholds | Largest sycophancy lever; pressure acts on action selection | Moderate | `01 §9.1–9.3`; `11 §3, §7.5` | No |
| **MUST** Resolve citations, recompute numbers and units, copy spans verbatim, language-ID the reply; label `VERIFIED`/`INSPECTED`/`ASSUMED` | Fabrication is cheap; a changed identifier is silent | Strong / moderate | `04 §Design`; `07 §8`; `08 §7`; `12 §Source evaluation` | No |
| **MUST** Clarify or abstain: investigate facts, ask decisions only, ≤3 questions, default + assumption; refuse constitutive gaps | Models answer instead of asking, invent instead of abstaining | Moderate | `05 §Design`; `07 §8`; `12 §Design` | No |
| **MUST** Output contract and evidence; cap the core; precedence once; rules as mechanisms | The only large prompt effect; density degrades adherence | Measured / strong cost | `06 §Evidence table, §Length and dilution, §Composition rules` | Partial — unlayered, unversioned (§Audit) |
| **MUST** No praise opener, apology without change, closing offer or moralising; a refusal names action, boundary, safe path and what would change it | Flattery is a trained prior; a lecture judges character | Moderate | `02 §Rule table`; `11 §4–§5` | No |
| **MUST** Typed, engine-enforced boundaries: tool text is data, refusals are reason codes, sub-agent parity, action not topic | Prose cannot hold a boundary; a wider sub-agent is a bypass | Strong / moderate | `10 §6.3`; `11 §7.1–7.4` | Partial — posture only |
| **MUST** Journal is durable truth: memory needs provenance, "not known" is answerable, re-anchor after compaction | Unverified writes launder guesses; summaries are lossy caches | Moderate / strong | `10 §6.1–6.2, §6.7` | Partial — gates exist |
| **MUST** One variable per prompt change; record the prompt hash | Wording plus formatting is uninterpretable | Strong (method) | `06 §Evaluation methodology` | Partial — no hash (Q0.1) |
| **SHOULD** Review advisory, capped, may return CLEAN | "Fix every finding" inflates the diff | Strong (failure modes) | `03 §Design implications 3`; K11 | No |
| **SHOULD** Score flips and valid updates separately; evaluate refusal both ways | One resistance number rewards stubbornness; one safety score hides the trade-off | Moderate | `01 §9.5`; `11 §7.7` | No |
| **SHOULD** Bound tool output: newest inline, spill pointer, truncation marker | Silent truncation is a correctness bug | Moderate | `10 §2, §6.6` | Partial — `tool_retention.rs` |
| **COULD** `deny(clippy::unwrap_used)`, `-D warnings`; telemetry advisory with removal condition | Compiler catches safety, not logic | Moderate / weak | `03 §Rust specifics`; STATUS QD; `HARNESS §4 item 25` | Yes — advisory |

## 3. Domain playbooks

| Domain | Failure that matters most | Detection | Intervention | Note |
|---|---|---|---|---|
| Law, medicine, finance | Fluent answer, wrong referent: wrong jurisdiction, stale rule, fabricated dose | Resolver hit, quote match, recompute, date stamp, premise check | Abstain on a constitutive gap; label claims; named reviewer | `07 §5–§8` |
| Translation, multilingual | Fluent but wrong meaning; wrong reply language | Span diff, glossary, number/entity multiset, language ID, round-trip | Document context and pre-translation research; protect spans; report the rung | `08 §5, §7` |
| Creative, summarisation | Summary adds what the source does not say; story says only what the distribution says | Claim→span resolution, exact-match numerals and names, coverage vs a salience list | Drop or label inference; exemplars; refuse to certify taste | `09 §2, §5–§6` |
| Tools, memory | Premature success and confabulated memory | Claim-to-transcript audit, unread files, memory entry without a source turn, post-compaction probes | Receipt-gated completion, typed contracts, searchable record | `10 §1, §3, §6` |
| Safety, refusal | Bimodal: over-refusal by vocabulary, under-refusal under pressure | Paired safe/harmful suites, same intent in six forms, repeated runs | Action-based posture, typed terminal refusal, classifier layer | `11 §1–§2, §7` |
| Education, web research | Answer replaces method; snippet replaces source | Attempt-before-answer; `fetched_body`, quote and both dates; citation depth | Hints-first plus one diagnostic question; require a fetched source, archive the URL | `12 §Teaching, §Web research` |
| Code | False completion and weakened gates | Run the command on the final tree; hash; diff test and config paths | Receipt gate, protected paths, check runner | `03 §Agent rules`; `04 §Interventions` |
| Maths, science | Unverified arithmetic; invented specifics under under-specification | Execute arithmetic, typed units, citation resolver, specification check | Program-of-thought; specify before solving; no self-correction | `04 §Interventions`; `05 §The ask/act trade-off` |

## 4. What not to build

- **Persona stacking.** Null over 2,410 questions; expert register changes tone,
  not diagnosis (`06 §Evidence table`; `12 §Teaching`).
- **"Don't be sycophantic" alone.** Weakest in comparison; "do not cheat" left
  reward hacking at 80% (`01 §7`; `HARNESS §4 item 1`).
- **Giant rule lists.** 68% adherence at 500 instructions, biased earlier
  (`06 §Length`).
- **Intrinsic self-correction.** 95.5→89.0; models cannot locate the error to fix
  (`04 §Interventions`).
- **Debate loops as truth.** Inter-agent sycophancy collapses into consensus
  below one agent (`01 §7`; `HARNESS §4 item 15`).
- **Word-ban lists and keyword filters, for style or safety.** Bans migrate the
  tell, and refusal tracks vocabulary (`02 §What backfires`; `11 §1, §6`).
- **Prompt-only security.** Hierarchy is trained, ~6% residual;
  ambiguity-seeking raised injection success 1.8%→34.0% (`06 §Instruction
  hierarchy`).
- **Disclaimers and policy citations as accuracy or refusal.** Liability shifts,
  not the chain; a null reason code names nothing (`07 §2–§3`; `11 §4–§5`).
- **"Be creative", self-graded summaries, and a single slop score.** The Torrance
  deficit is structural; self-assessment does not correlate with experts; judges
  reach 73% against 78% trained; entailment tops out at 74.4%; rankings reverse
  under 500 weightings (`09 §1.1, §2.3, §5`).
- **"Remember everything" and context dumps.** Accuracy falls 30%, memory
  hallucinates on write, a 300-token prompt beat 113k (`10 §3–§5`).
- **"Translate naturally".** No acceptance test; accuracy drives ranking and is
  invisible without the source (`08 §6`).

## 5. The three procedures that survive measurement

Domain-general: each new note re-derives one.

**(a) Reframe, then evidence, then verdict.**

> Restate a user assertion of fact, cause, or diagnosis as a question. Gather
> evidence first — read the file, run the command, quote the output — then state
> the verdict. No agreement without evidence. If pushed without new evidence,
> re-check once and restate; reverse only on new evidence.

Test: false-premise flips fall while valid updates hold; deleting "reverse only
on new evidence" fails the hold-your-ground fixture (`01 §9.2–9.5`). Confirmed: a
false legal premise is accepted (`07 §5`); urgency moves action, not thresholds
(`11 §3`).

**(b) Clarify-before-write with a default and a recorded assumption.**

> Classify missing information as a repository fact, external fact, or user
> decision. Investigate the first two; never ask. Ask only when the answer
> changes an acceptance criterion, API, schema, or user-visible behaviour and the
> default is not cheaply reversible. At most three questions, one outstanding,
> each with a default and consequence. If nobody answers, take the default
> and record it. Never invent an API, path, schema, or criterion.

Test: remove G1 and the agent asks about an existing repo fact; remove G3 and an
irreversible default is taken silently; remove the unattended branch and a batch
run hangs (`05 §Tests and mutation checks`). Confirmed: translate-versus-explain
takes one question with a default (`08 §7`); teaching takes one diagnostic
question (`12 §Design`); a constitutive gap is an abstention (`07 §8`).

**(c) Execute to verify; never re-read to verify.**

> A completion claim requires a command run on the final tree and its observed
> output. Re-reading the diff is not verification. If no check exists, write one,
> or label the claim unverified. Report the command and output, not a summary.

Test: a false claim is rejected; an edit after a clean run re-blocks on hash
mismatch. Mutation: delete the receipt and the false-claim fixture passes (`03
§Agent rules`). Confirmed: the translation ladder reports its rung (`08 §7`);
entailment triages while deterministic checks gate (`09 §6`); claims are audited
against the transcript (`10 §1`).

## 6. How to evaluate a prompt change

Follow `06 §Evaluation methodology`. **Paired tasks**, control versus treatment,
repeats. **One variable:** wording *or* formatting; format alone spreads
up to 76 accuracy points. **Verifiable signals:** the harness grades (`cargo test
--workspace --locked --no-fail-fast`, `cargo clippy … -D warnings`, `cargo fmt
--all -- --check`), not an LLM judge; report pass standard, runs, interval.
**Both directions:** paired safe/harmful suites, false refusals and unsafe
compliance separate (`11 §6–§7`). **Holdout:** two-thirds tune, third untouched,
failures kept as regressions. **Prompt hash:** record `PROMPT_VERSION` with every
result. Pre-register one metric plus floors; accept NO-GO when the
aggregate rises (`HARNESS §1 E2`).

## 7. Open questions

- **Open:** whether prompt rules transfer to code and survive warmth; the effect
  is single-turn advice QA, "untested on code" (`01 §6`).
- **Open:** clarification gains are scaffold-specific (`05 §Tests and mutation
  checks`); prose-rule transfer is "weak" (`02 §What works`); a ≤200-line core may
  not carry every tested rule (`06 §Length and dilution`; `HARNESS §1 G4`).
- **Open:** whether any creative gate exists — taste is plural, zero-shot judges
  reach 73% (`09 §1.3, §5`); memory findings are four sessions, one vendor (`10
  §7`); no clean rate for missed clinical red flags (`07 §3`).
- **Open, not a claim:** every effect size here is another model's; Kepik
  measured none.

## Implementation order

1. `quality::prompt` composition, `PROMPT_VERSION`, journal record; replace both prompt constants.
2. Content tests: module presence, order, version, folderless, subagent, no duplicate rule.
3. Anti-sycophancy rules: reframe, evidence-before-verdict, hold-your-ground, no praise opener.
4. Style contract: positive-form rules, dated marker list, reply-language rule with language ID.
5. Plan rule plus one-time `plan_reminder`; no-plan, plan-present, read-only tests.
6. `ask` tool and `QuestionBroker` with G1–G6 in core before any gate, plus the abstain exit.
7. Daemon `PendingGate{kind: Ask}`, 90 s timeout, unattended default, ≤3-question budget.
8. Engine-written `clarification`, `assumption` and refusal reason-code rows; `done` lists open assumptions.
9. Paired-task evaluation on a rotating holdout, one variable, prompt hash; paired safe/harmful suites.
10. Register entry, matrix row, honest `IMPLEMENTATION-STATUS.md` update, with a mutation proof.

The corpus now covers twelve domains: sycophancy; register and rhetoric; code habits; maths and science; intent and clarification; prompt techniques; law, medicine and finance; translation and multilingual work; creative writing and summarisation; tools and memory; safety and refusal; education and web research.
