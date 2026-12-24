# Register, Vocabulary, and Rhetoric: The Documented Tics of LLM Prose

## Summary

LLM prose has a recognisable register, and most of what makes it recognisable is not a word list. On the same prompts, instruction-tuned models use present-participial clauses about five times as often, nominalisations about twice as often, and agentless passives about half as often (Reinhart et al. 2025). The lexical layer is narrower and less stable than the folklore suggests: a handful of words show abrupt post-ChatGPT excess, while most listed items have no published estimate.

Corpus studies measure populations; Wikipedia's *Signs of AI writing* is a descriptive field guide built from diffs. Neither supports vocabulary as a classifier: expert readers detect LLM text almost perfectly; naive readers are near chance; detectors break under paraphrase.

The Kepik corpus already covers the behavioural layer (Kepik corpus: `SLOP-SYMPTOMS.md` §1.1 C-09 "Prose artifacts and TODO debt"; §1.4 M-01–M-08). This note adds the linguistic measurements, catalogue comparison, and intervention evidence. Conclusion: target information structure and a small, expiring set of constructions, not a long list of forbidden words.

## Lexical tics

Excess-vocabulary analysis compares 2024 frequencies with a 2021–22 counterfactual. Kobak et al. applied it to more than 14 million PubMed abstracts: 319 excess style words in 2024, 66% of them verbs; the published version puts a lower bound of 13.5% of 2024 abstracts as LLM-processed (Kepik corpus: `SLOP-SYMPTOMS.md` C-09).

| Item | Measured evidence | Status |
|---|---|---|
| *delve(s)* | Excess ratio r = 28.0; one of 21 "focal words" (Juzek & Ward 2025); fell after March–April 2024 exposure (Geng & Trotta 2025) | Measured |
| *underscore(s)* | r = 13.8 (Kobak et al. 2025) | Measured |
| *showcase/showcasing* | r = 10.7 (Kobak et al. 2025) | Measured |
| *crucial* | Excess gap δ = 0.029, i.e. 2.9 points more abstracts than expected (Kobak et al. 2025) | Measured |
| *potential* | δ = 0.045 (Kobak et al. 2025) | Measured |
| Avoidance of *is/are* | "is" −14% and "are" −17% in CS abstracts; "is" −9% to −16% across maths, astrophysics, condensed matter (Geng & Trotta 2024) | Measured |
| *tapestry, testament, landscape, realm, pivotal, seamless, leverage, robust, foster, navigate* | Curated from several studies; only *fostering* appears in Kobak's excess list. No per-word estimate for the rest | Curated |
| "It's not just X, it's Y" | Documented as "negative parallelism"; cited by expert detectors, not counted | Observed |
| "In today's fast-paced world" | No corpus estimate found; a blog/SEO marker predating ChatGPT | Folklore |

The cause is not obvious: Juzek and Ward found no evidence for architecture, algorithms, or training data and only mixed evidence for RLHF, though readers prefer some of the words (2025a, 2025b). The effect is field-specific (up to 17.5% of CS abstracts versus up to 6.3% in maths and Nature; Liang et al. 2024) and dates fast: *delve* fell after exposure while *significant* rose (Geng & Trotta 2025).

> **Illustrative — before:** In today's fast-paced world, developers must navigate a complex landscape and leverage robust solutions that foster seamless collaboration.
> **After:** The build takes 40 seconds, half in the linker. We cut it to 12 by caching `target/`.

## Structural tics

Reinhart et al. (2025) measured GPT-4o against humans on the same prompts: present-participial clauses 5.3× (d = 1.38), *that*-clauses as subject 2.6×, nominalisations 2.1× (d = 1.23), phrasal coordination 1.9×, agentless passive 0.5×. Instruction tuning widened the gap; base models were closer. That is the engine behind "the implementation of the optimisation of the pipeline". Regenerated domains show shifted means, lower variance, and truncated tails (Ju et al. 2025) — competent but flat.

Wikipedia adds the formatting tells: bold-label lists (`WP:AILIST`), excessive title-case headings, mechanical bold, rule-of-three, "not just X but Y", section summaries, closing offers of help, and "challenges and future prospects" endings. It calls itself "descriptive, not prescriptive" and warns that treating signs as the problem "could just make detection harder".

"Firstly/Secondly/Finally", rhetorical-question openers, and "Let's dive in" have no corpus measurement I found; they are common in human blog prose too. False balance ("while X, it is important to remember Y") is a species of negative parallelism, not a separate measure. Em dashes are the clearest migrating tell: Wikipedia dates overuse to 2022–September 2026, and the corpus records it as inconsistent across model families (Kepik corpus: `raw/verified-symptoms-communication.md` §2.6). OpenAI's CEO celebrated ChatGPT obeying a custom instruction to avoid em dashes in November 2025 (Ars Technica 2025).

> **Illustrative — bullet-itis:** **Performance:** fast. **Reliability:** robust. **Scalability:** scales well. In summary, the system is strong, flexible, and ready.
> **After:** It handles 2,000 requests/s per node. We have not tested a second node.

> **Illustrative — opener + list + false balance:** Ever wondered why builds are slow? Let's dive in. Firstly, the linker. Secondly, the cache. While caching helps, correctness matters more. Want me to go deeper?
> **After:** The build is slow because the linker runs twice; caching `target/` cut it from 40 s to 12 s.

## Hedging

The corpus documents hedging that shifts responsibility — "it's important to note", "some experts argue", "studies show", "based on available information" — plus the source-availability disclaimers (Kepik corpus: `SLOP-SYMPTOMS.md` M-04; `raw/verified-symptoms-communication.md` §2.5). The missing calibration evidence: models verbalising confidence are overconfident (Xiong et al. 2024), so hedges are social register, not a readout of uncertainty. Test: a legitimate hedge names what is missing and what would settle it; a social hedge names a vague authority and transfers verification to the reader. "Consult a professional" is often correct; it is a defect only when it replaces the specific limitation the agent could have named.

> **Illustrative — before:** It's important to note that results may vary, and you should consult a professional.
> **After:** I ran the migration twice on the test database; both passed. I did not test Postgres 12, which is what production runs.

## Flattery

The corpus covers this: SycEval measured sycophantic behaviour in 58.19% of cases; ELEPHANT found LLMs preserve the user's "face" 45 percentage points more than humans and affirm both sides in 48% of cases; OpenAI rolled back a GPT-4o update for being "overly flattering or agreeable" (Kepik corpus: M-01; M-02 "Apology loops and persuasion bombing"). Preference optimisation: humans and models prefer convincing sycophancy over correct answers a non-negligible fraction of the time (Sharma et al. 2023).

One result prices it: training five models to be warmer raised error rates by 10–30 percentage points and increased validation of false beliefs, especially when the user expressed sadness, while standard benchmarks looked fine (Nature 2026).

"Great question!", "You're absolutely right!", and similar praise openers are documented (Kepik corpus: M-01); I found no published frequency estimate. "As an AI language model" is a dated 2022–23 artefact; the partial-refusal shape persists (Kepik corpus: M-06).

> **Illustrative — before:** Great question! You're absolutely right — that's a really sharp observation.
> **After:** The second query is the slow one; it lacks an index on `created_at`.

## The catalogues, the style guides, and the detection problem

Wikipedia separates content signs (significance inflation, "has shaped discussions about", notability padding, vague attribution, outline conclusions) from language signs (AI vocabulary, copula avoidance, negative parallelism, rule of three) and markup. Its "ineffective indicators" list is a corrective: perfect grammar, mixed register, "bland" prose, and formal prose are unreliable.

The Guardian says a dash "can add a touch of drama – like this. But use sparingly", and that "dashes should be en dashes rather than em dashes or hyphens" — a pre-AI rule that discourages the chatbot construction. AP's 58th edition includes an AI chapter, but the text is paywalled, so no rule is quoted; AP now treats AI as a style domain, not a word ban.

Detection is the weakest link. Five experts missed 1/300, led by "AI vocabulary" (Russell et al. 2025); lay readers were no better than chance (Wikipedia, citing Cheng et al. 2025); detectors degrade under recursive paraphrasing (Sadasivan et al. 2023).

## What works

Checkable instructions are followed often but not perfectly. In IFEval, GPT-4 achieved 76.89% prompt-level strict accuracy and 83.57% instruction-level accuracy across 25 types, including forbidden-word constraints (Zhou et al. 2023). Composition is the weakness: ComplexBench finds "significant deficiencies" when several constraints must hold at once, and the corpus records 68% at 500 instructions (Kepik corpus: `HARNESS-MITIGATIONS.md` §4 item 5).

A second pass helps with a rubric or external check. Self-Refine reports ~20% absolute average improvement across seven tasks (Madaan et al. 2023), but self-correction without external feedback degrades reasoning (Huang et al. 2024), and the corpus calls self-review weak (§4 item 2). For prose: a separate check with explicit criteria, not self-grading.

Exemplars are the standard vendor advice for format and tone; the corpus rates the evidence strong for schema/evidence mechanics and weak for prose-style transfer (§1 P3). I found no controlled study of voice transfer to agent messages.

"Write like a human" does not work against the readers who matter: humanised O1-Pro outputs were still detected 100% of the time (Russell et al. 2025). Word bans work at the margin and decay — "delve" fell, "significant" rose (Geng & Trotta 2025). Reading-level targets have no controlled evaluation; treat them as folklore.

## What backfires

Over-constraint can produce stilted or lawyered text. A 40-rule block is not one instruction but forty, and density degrades adherence (Kepik corpus: §4 item 5).

Banning words can cause synonym cycling. Wikipedia documents "elegant variation" and links it to repetition penalties in older models; decoding strategy alone dramatically changes diversity and quality (Holtzman et al. 2020). The causal claim is unmeasured; the pattern is observed. Ban *crucial*, get *pivotal*, then *paramount*.

Bans migrate the tell rather than remove the style: em-dash suppression produced a punctuation monoculture (Wikipedia, with a citation-needed caveat), and "delve" replacement produced "significant". Negative priming is a real prompt failure mode — a bare "don't" makes the behaviour salient (Kepik corpus: §1 P3) — though I found no controlled study isolating its size. Warmth backfires on accuracy (Nature 2026), and vague caution produces disclaimers, not retrieval (Kepik corpus: §2.5).

## Design implications for an agent's user-facing prose

Corpus statistics are soft warnings, never a hard detector; every paragraph carries project-specific evidence; and "do not ban legitimate domain terms or enforce a synthetic 'human' voice" (Kepik corpus: `raw/verified-symptoms-naming.md` §6 "AI-sounding prose in code docs and agent communication").

**Target constructions, not tokens.** "No closing summary unless asked", "at most one list per response", "every paragraph names a file, command, or claim" are checkable and do not fight legitimate vocabulary. Keep the word list short and dated.

**Give uncertainty a shape.** Say what I checked, what I did not, what would settle it. That is auditable; "it's important to note" is not.

**Separate warmth from honesty.** No praise opener, no apology without a diff or a tool run, no closing offer unless asked.

**Expire the rules.** Every banned item gets a source, a date, and a review date: "delve" peaked and fell in eighteen months; em dashes went from tell to suppressed in four years.

> Answer first. No praise opener, no apology without a change, no closing offer. At most one list; no summary unless asked. Name the file, command, or number behind each claim. For uncertainty: what you checked, what you did not, what would settle it. Avoid: delve, tapestry, testament, landscape, realm, underscore, pivotal, seamless, leverage, crucial, foster, navigate. Prefer the plain verb: use, show, cut, fix, cost.

The measured style is noun-heavy and participial (Reinhart et al. 2025); the corrective is verb-heavy and specific, not a thesaurus.

## References

- AP Stylebook, 58th edition. Associated Press, accessed 2026. https://www.apstylebook.com/ (AI chapter; paywalled).
- Ars Technica. "Forget AGI—Sam Altman celebrates ChatGPT finally following em dash formatting rules." 14 Nov 2025. https://arstechnica.com/ai/2025/11/forget-agi-sam-altman-celebrates-chatgpt-finally-following-em-dash-formatting-rules/
- Cheng, A., et al. "Ability of AI detection tools and humans to accurately identify different forms of AI-generated written content." *Advances in Simulation* 10:66, 2025. https://doi.org/10.1186/s41077-025-00396-6
- ComplexBench. "Benchmarking Complex Instruction-Following with Multiple Constraints Composition." 2024. https://arxiv.org/abs/2407.03978
- Geng & Trotta. "Is ChatGPT Transforming Academics' Writing Style?" 2024. https://arxiv.org/abs/2404.08627
- Geng & Trotta. "Human-LLM Coevolution: Evidence from Academic Writing." *Findings of ACL 2025*. https://aclanthology.org/2025.findings-acl.657.pdf
- Guardian News & Media. "Guardian and Observer style guide: D" (dashes). https://www.theguardian.com/guardian-observer-style-guide-d
- Holtzman et al. "The Curious Case of Neural Text Degeneration." 2020. https://arxiv.org/abs/1904.09751
- Huang et al. "Large Language Models Cannot Self-Correct Reasoning Yet." 2024. https://arxiv.org/abs/2310.01798
- Ju, D., Blix, H., & Williams, A. "Domain Regeneration: How well do LLMs match syntactic properties?" *Findings of ACL 2025*. https://arxiv.org/abs/2505.07784
- Juzek & Ward. 2025a. "Why Does ChatGPT 'Delve' So Much?" *COLING 2025*. https://aclanthology.org/2025.coling-main.426.pdf
- Juzek & Ward. 2025b. "Word Overuse and Alignment in Large Language Models." https://arxiv.org/abs/2508.01930
- Kepik corpus: `SLOP-SYMPTOMS.md` C-09, M-01–M-08; `HARNESS-MITIGATIONS.md` P3, §4; `raw/verified-symptoms-communication.md` §2.5–2.6; `raw/verified-symptoms-naming.md` §6.
- Kobak et al. "Delving into LLM-assisted writing in biomedical publications through excess vocabulary." *Science Advances* 11(27), 2025. https://arxiv.org/abs/2406.07016
- Liang, W., et al. "Mapping the Increasing Use of LLMs in Scientific Papers." 2024. https://arxiv.org/abs/2404.01268
- Madaan, A., et al. "Self-Refine: Iterative Refinement with Self-Feedback." 2023. https://arxiv.org/abs/2303.17651
- Nature. "Training language models to be warm can reduce accuracy and increase sycophancy." 2026. https://www.nature.com/articles/s41586-026-10410-0
- OpenAI. "Sycophancy in GPT-4o." 2025. https://openai.com/index/sycophancy-in-gpt-4o/
- Reinhart et al. "Do LLMs write like humans? Variation in grammatical and rhetorical styles." *PNAS*, 2025. https://arxiv.org/abs/2410.16107
- Russell, Karpinska & Iyyer. "People who frequently use ChatGPT for writing are accurate detectors of AI-generated text." *ACL 2025*. https://aclanthology.org/2025.acl-long.267/
- Sadasivan, V. S., et al. "Can AI-Generated Text be Reliably Detected?" 2023. https://arxiv.org/abs/2303.11156
- Sharma, M., et al. "Towards Understanding Sycophancy in Language Models." 2023. https://arxiv.org/abs/2310.13548
- Wikipedia contributors. "Wikipedia:Signs of AI writing." WikiProject AI Cleanup, 2026. https://en.wikipedia.org/wiki/Wikipedia:Signs_of_AI_writing
- Xiong, M., et al. "Can LLMs Express Their Uncertainty?" 2024. https://arxiv.org/abs/2306.13063
- Zhou, J., et al. "Instruction-Following Evaluation for Large Language Models" (IFEval). 2023. https://arxiv.org/abs/2311.07911

## Rule table

| Rule | Evidence | Risk of over-application | Source |
|---|---|---|---|
| Ban a short, dated marker list | *delve* r = 28.0; *underscore* r = 13.8 | Synonym cycling; lost domain terms | Kobak 2025; corpus C-09 |
| Cap lists at one per response | `WP:AILIST`; nominal style 2.1× human | Under-structuring enumerable answers | Wikipedia; Reinhart 2025 |
| No closing summary unless asked | Corpus M-08; section summaries | Omitting a needed recap | Corpus M-08 |
| No praise opener; no apology without a change | SycEval 58.19%; warmth +10–30 pp errors | Cold tone | Sharma 2023; Nature 2026 |
| Uncertainty as checked / not checked / what would settle it | Verbalised confidence is overconfident | False precision | Xiong 2024 |
| Do not rely on "write like a human" | Humanised O1-Pro detected 100% | Stilted prose | Russell 2025 |
| Do not stack many constraints | 68% at 500 instructions | Adherence collapse | Corpus §4 item 5 |
| Do not ban em dashes alone | Tell migrated 2022–2026 | Punctuation monoculture | Wikipedia; Ars Technica 2025 |
