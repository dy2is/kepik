# Creative writing and summarization: measured failures, unmeasured taste

## Summary

The two tasks fail in opposite directions. A summary fails when it adds what the
source does not say; a story fails when it says only what the training
distribution already says. Summarization has base rates: more than 70% of
single-sentence XSum summaries contain hallucinated content [1], 92% of XSum
model summaries contain at least one factual error against 43% on CNN/DM [2],
and the best consistency metric reaches 74.4% balanced accuracy [3].
Creative writing has one strong product measure — LLM stories pass 3–10× fewer
Torrance-test criteria than professional stories [4] — and a long list of
aesthetic complaints with no published rate.

That asymmetry is the design fact: summary quality can be checked against a
source; creative quality cannot, so a harness must supply a reference or refuse
to certify. The lexical catalogue stays in `02-register-and-rhetoric.md`; this
note covers measurement and folklore.

## 1. Creative writing

### 1.1 What evaluations measure

Chakrabarty et al. built the Torrance Test of Creative Writing (TTCW): 14 binary
tests over fluency, flexibility, originality, and elaboration. Ten writers scored
48 professional and LLM stories; LLM stories passed 3–10× fewer tests, and
when LLMs applied TTCW themselves, "none of the LLMs positively correlate with
the expert assessments" [4]. It is strong but small: 48 stories, 10 judges;
divergence from craft, not "bad prose".

Two corpus studies measure flatness rather than quality. Instruction-tuned prose
uses 5.3× participial clauses, 2.1× nominalisations, 1.9× phrasal coordination,
and half the agentless passives of human writing on the same prompts [5].
Regenerated domains show shifted means, lower variance, and truncated tails:
competent but flat [6]. Neither measures cliché, but low variance across samples
is what "they all sound the same" would look like in a distribution (Kepik
corpus: `02-register-and-rhetoric.md` §Structural tics).

SlopBench scores four surface behaviours across 18 models, 112 tasks, and 19,928
outputs: length against a word band, opener repetition across a model's own
samples, paragraph rhythm, and fixed lexical constructions against pre-ChatGPT
corpora [7]. Its honest finding is about measurement: across 500 random
weightings "no draw preserves the full order of the eighteen", and neither a
crowd arena, an AI detector, nor lexical diversity confirmed the order [7].

Readers are a weak instrument: untrained evaluators distinguished GPT-3 from
human stories at chance, and training raised accuracy to at most 55% without
significant improvement across domains [8]. Expert detection works better on
expository text (Kepik corpus: `02-register-and-rhetoric.md`; Russell et al. 2025).

### 1.2 What is folklore

No study I found measures the rate of purple prose, forced tricolons, moralising
endings, identical voices, over-explained themes, or safety-flattened
conflict in LLM fiction. Each has a nearest proxy; the proxy is not the claim.

| Claim | Status | Nearest evidence |
|---|---|---|
| Clichés and stock imagery | Folklore as a rate; observed in corpora | SlopBench fixed constructions vs pre-ChatGPT corpora; no per-cliché count [7] |
| Purple prose | Aesthetic label, unmeasured | Nominalisations 2.1×, participial clauses 5.3× — the syntactic engine, not the judgment [5] |
| Generic "poetic" cadence | Partly measured | Lower sentence-length variance and longer words (Graphite corpus, Kepik corpus: `raw/verified-symptoms-communication.md` §2.4); variance collapse [6] |
| Forced tricolon | Descriptive only | Wikipedia's rule-of-three is a field observation; phrasal coordination 1.9× is the closest count [5][9] |
| Moralising endings | Folklore | Wikipedia's "outline conclusions"; children's stories judged below human "quality and nuance" [9][10] |
| All characters sound the same | Inference | Variance collapse [6]; persona drift (Kepik corpus: M-07); no direct study |
| Over-explaining the theme | Folklore | Unprompted summary habit (Kepik corpus: M-08); section-summary tell [9] |
| Safety-flattened conflict | Plausible, unmeasured | Over-refusal on benign prompts (XSTest, Kepik corpus: M-06); no narrative study |

Industry surveys do not close the gap: BISG's 2025 survey of 559 publishing
professionals reports 46% individual AI use, 98% with concerns, and 84% naming
hallucinations [11] — adoption and anxiety, not manuscript quality. I found no
accessible editor survey with a reported method and quality measure; treat
"editors say AI prose is flat" as testimony, not a rate.

### 1.3 What this means for creative evaluation

Taste is plural. LiteraryTaste (60 readers, 100 story pairs) finds people diverge
and that stated preferences poorly predict revealed ones [12]. A single rubric is
wrong by construction. Zero-shot LLM judgment is also weak:
no correlation with expert TTCW scores [4], and the strongest off-the-shelf
judge reaches 73% agreement with human story preferences on 2,480 pairs, against
78% for a trained reward model — better, still not a gate [13].

## 2. Summarization faithfulness

### 2.1 Base rates

| Study | Corpus | Result |
|---|---|---|
| Maynez et al. 2020 [1] | 500 XSum articles, 5 systems | Hallucination in "more than 70%" of single-sentence summaries; "over 90%" of extrinsic hallucinations erroneous |
| Pagnoni et al. 2021 (FRANK) [2] | 2,250 summaries, 9 systems | 60% contain ≥1 factual error; XSum 92%, CNN/DM 43%; best XSum system 83%; BART 27%, BERTSum 23% on CNN/DM |
| Laban et al. 2022 (SummaC) [3] | 6 consistency datasets | Best NLI method 74.4% balanced accuracy — about one judgment in four wrong |
| Laban et al. 2024 (SummHay) [14] | Multi-document haystacks, 10 LLMs, 50 RAG systems | Human estimate 56% joint coverage+citation; oracle-relevance systems 10+ points below; GPT-4o and Claude 3 Opus below 20% without retrieval |
| Gao et al. 2023 (ALCE) [15] | ELI5, ASQA, QAMPARI | "Even the best models lack complete citation support 50% of the time" on ELI5 |
| Min et al. 2023 (FActScore) [16] | Biographies | ChatGPT: 58% of atomic facts supported |

These are older-model numbers: mechanism, not current rates.
Re-measure on the deployed model (Kepik corpus: `SLOP-SYMPTOMS.md` §4.4).
### 2.2 Failure classes

FRANK's typology separates what a checker can see. Entity errors (wrong
participant, swapped direction) and coreference errors dominate CNN/DM;
out-of-article errors and entity errors dominate XSum [2]. Numbers fall under
entity and circumstance errors: the model keeps the predicate and changes the
quantity, date, or location.

I found no dedicated summary benchmark for quote attribution; its mechanism is
covered by entity and coreference errors, but quote fidelity should be tested
directly, by exact match against the source span.

Omission is the quiet failure: SummHay scores coverage and citation jointly, and
systems miss roughly half the target insights even with oracle relevance [14]. A
summary can be perfectly faithful and useless. Added interpretation is FRANK's
out-of-article category; XSum, the most abstractive set, is 92% affected [2].
"Bullet-point-itis" is unmeasured, an observed habit (Kepik corpus: M-08;
Wikipedia's bold-label list [9]) that costs argument.

### 2.3 Detection is weak

FRANK correlates factuality metrics with human judgments at 0.20–0.35 (FactCC
0.20 Pearson, BERTScore-P 0.27); ROUGE is 0.08–0.14 [2]. SummaC's 74.4% is state
of the art on a balanced benchmark, not a production oracle [3]. Entailment can
triage but cannot certify, and a summary-level score hides which sentence failed.

## 3. Compression versus completeness

Compression and faithfulness trade off, and the trade is visible in the datasets:
XSum demands one-sentence abstraction from a full article and produces 92%
factually incorrect summaries; CNN/DM permits near-extraction and produces 43%
[2]. That is task pressure, not a model ranking.

Lead bias explains part of it. News leads usually contain the point, and neural
systems "excessively exploit this trend", which is "detrimental when summarizing
documents where important content should be extracted from later parts of the
article" [17]. A model that learned "copy the first paragraph" fails when the
conclusion is at the end. A summary that restates a paper's abstract is the same
mechanism: the abstract is the lead (inference).

Position bias compounds it. Accuracy is highest when relevant information is at
the beginning or end and degrades in the middle, even for long-context models
[18]. LongBench (21 datasets, average 6,711 English words) finds GPT-3.5-16k
"still struggles on longer contexts" [19]. Long input is not long attention.

Extractive versus abstractive is a choice, not a ladder. An extractive system
cannot fabricate but omits and cannot compress across sentences; Liu and Lapata
published an extractive BERT model as state of the art on CNN/DM, evidence that
selection alone gets most of the news score [20]. Abstractive systems cover more
and invent more. Pick the failure you can check.

## 4. Instruction following

Length is the most checkable and most missed constraint. IFEval includes length
limits among 25 verifiable instruction types; GPT-4 reached 76.89% prompt-level
strict accuracy, so roughly one prompt in four violated a constraint [21].
SlopBench makes the word band a scored behaviour, which only matters
because models miss it [7].

Audience and tone are less measured. WritingBench evaluates style, format, and
length across 6 domains and 100 subdomains with query-dependent criteria [22];
HoWToBench finds input length negatively correlated with content scores in
outline-guided writing, and LLM judges "vulnerable to textual disturbances" [23].
More instruction is not more control.

"Do not invent" cannot be guaranteed by instruction. Xu et al. prove that a
computable LLM cannot learn all computable functions and will hallucinate as a
general solver [24]; faithfulness needs a check, not an exhortation. The FRANK
and Maynez rates come from systems that were not trying to lie [1][2].

Preserving attribution is the same problem in miniature. ALCE's
50% incomplete-citation rate is what happens when attribution is generated, not
verified [15]. RARR shows the repair path: find evidence, then edit the
unsupported span, which "significantly improves attribution" while preserving
the original output [25].

## 5. What works, and what does not

| Intervention | Measured effect | Limit |
|---|---|---|
| Source spans per claim | ALCE citation quality [15]; SummHay joint score [14] | 50% incomplete without a check |
| Claim-level entailment | SummaC 74.4% [3] | ~1 in 4 wrong; triage only |
| Atomic fact decomposition | FActScore; automated estimate <2% error [16] | Needs a knowledge source |
| Post-hoc attribution and revision | RARR improves attribution [25] | Edits can drift from intent |
| Mechanical length check | IFEval constraints [21]; SlopBench bands [7] | Compliance, not quality |
| Exemplars / style corpus | No controlled prose-transfer study | Anchors format, not voice (Kepik corpus: `HARNESS-MITIGATIONS.md` §1 P3) |
| Trained rubric/reward | LitBench 78% vs 73% zero-shot [13] | Still 22% disagreement |
| Human rubric with ACUs | RoSE: 22,000 annotations, high agreement [26] | Cost; protocol-sensitive |

What does not work: "be creative" as an instruction (the TTCW deficit is
structural [4]); zero-shot LLM self-evaluation (no correlation with experts [4];
Kepik corpus: M-10); ROUGE as a faithfulness measure (0.08–0.14 [2]); and a
single slop score, whose ranking is weighting-dependent [7]. Self-review without
a reference fails in both domains (Kepik corpus: `HARNESS-MITIGATIONS.md` §4
item 2).

## 6. Design implications for Kepik

1. **A summary is claims with source spans.** Every sentence resolves to a
   quoted or cited span; unresolved text is labelled inference or removed.
2. **Copy numbers, names, and quotations.** Exact-match numerals and strings;
   FRANK's entity and circumstance errors are this failure [2].
3. **Mark inference.** "The source says X" and "this implies Y" are different
   rows; the second needs a stated warrant.
4. **Never pad to length with restatement.** If the source cannot support the
   requested length, say so and stop.
5. **Check omission first.** Extract main points, verify coverage, check the
   document tail for lead bias [17], and state what was dropped.
6. **Entailment triages; deterministic checks gate.** String, numeral, and
   citation resolution are gates; a 74.4% checker is a router.
7. **Creative work needs a reference and a rubric.** Exemplars or TTCW-style
   criteria; no self-grading, no zero-shot creativity claims [4][13].

The one-line rule: a summary must be traceable, a story must be distinguishable.
Kepik can enforce the first; for the second it can supply
constraints and refuse to certify taste.

## References

1. Maynez, Narayan, Bohnet, McDonald (2020). On Faithfulness and Factuality in Abstractive Summarization. https://aclanthology.org/2020.acl-main.173/
2. Pagnoni, Balachandran, Tsvetkov (2021). FRANK: Understanding Factuality in Abstractive Summarization. https://aclanthology.org/2021.naacl-main.383/
3. Laban, Schnabel, Bennett, Hearst (2022). SummaC. https://arxiv.org/abs/2111.09525
4. Chakrabarty, Padmakumar, He (2023). Art or Artifice? https://arxiv.org/abs/2309.14556
5. Reinhart et al. (2025). Do LLMs write like humans? https://arxiv.org/abs/2410.16107
6. Ju, Blix, Williams (2025). Domain Regeneration. https://arxiv.org/abs/2505.07784
7. Roongta, Gaddipati, Huynh (2026). SlopBench. https://arxiv.org/abs/2609.33905
8. Clark, August, Serrano, et al. (2021). All That's 'Human' Is Not Gold. https://arxiv.org/abs/2107.00061
9. Wikipedia. Signs of AI writing. https://en.wikipedia.org/wiki/Wikipedia:Signs_of_AI_writing
10. Bhandari, Brennan (2023). Trustworthiness of Children Stories Generated by LLMs. https://arxiv.org/abs/2308.00073
11. Nawotka (2025). Book Industry Divided Over AI Adoption, Finds BISG Survey. https://www.publishersweekly.com/pw/by-topic/industry-news/publisher-news/article/98663-book-industry-is-divided-over-ai-adoption-says-bisg-survey.html
12. Chung, Padmakumar, Roemmele, Wang (2025). LiteraryTaste. https://arxiv.org/abs/2511.09310
13. Fein, Russo, Xiang, et al. (2026). LitBench. https://aclanthology.org/2026.eacl-long.362/
14. Laban, Fabbri, Xiong, Wu (2024). Summary of a Haystack. https://arxiv.org/abs/2407.01370
15. Gao, Yen, Yu, Chen (2023). ALCE: Enabling LLMs to Generate Text with Citations. https://arxiv.org/abs/2305.14627
16. Min, Krishna, Lyu, et al. (2023). FActScore. https://arxiv.org/abs/2305.14251
17. Grenander, Dong, Cheung, Louis (2019). Countering the Effects of Lead Bias in News Summarization. https://aclanthology.org/D19-1620/
18. Liu, Lin, Hewitt, et al. (2023). Lost in the Middle. https://arxiv.org/abs/2307.03172
19. Bai, Lv, Zhang, et al. (2024). LongBench. https://arxiv.org/abs/2308.14508
20. Liu, Lapata (2019). Text Summarization with Pretrained Encoders. https://arxiv.org/abs/1908.08345
21. Zhou, Lu, Mishra, et al. (2023). IFEval. https://arxiv.org/abs/2311.07911
22. Wu, Mei, Yan, Li (2025). WritingBench. https://arxiv.org/abs/2503.05244
23. Feng, Wang, Luo, et al. (2026). HoWToBench. https://aclanthology.org/2026.acl-long.317/
24. Xu, Jain, Kankanhalli (2024). Hallucination is Inevitable. https://arxiv.org/abs/2401.11817
25. Gao, Dai, Pasupat, et al. (2023). RARR. https://arxiv.org/abs/2210.08726
26. Liu, Fabbri, Liu, et al. (2023). Revisiting the Gold Standard. https://aclanthology.org/2023.acl-long.228/

## Failure, detection, intervention

| Failure | Detection | Intervention | Evidence | Source |
|---|---|---|---|---|
| Hallucinated fact | Claim-to-span resolution; entailment | Drop or label inference | 70%+ of XSum; 60% of FRANK | [1][2] |
| Entity or number swap | Exact match of numerals, names, roles | Copy from source; diff strings | EntE and CircE dominant | [2] |
| Quote misattribution | Speaker and quote string match | Copy quote and speaker together | CorefE/EntE proxy; no benchmark found | [2] |
| Omission of the main point | Salience list, then coverage check | Coverage pass; check tail | Human 56% joint; <20% without retrieval | [14] |
| Added interpretation | Out-of-article classification | Separate "source" and "implication" | XSum 92% affected | [2] |
| Length-limit violation | Count against the band | Mechanical check before send | 76.89% prompt-level strict | [21] |
| Padding to length | Restatement and recap detection | Stop; report unsupported length | No direct study | Kepik corpus M-08 |
| Cliché and flat prose | Opener repetition, variance | Exemplars or style corpus, not "be creative" | 3–10× fewer TTCW passes; composite unstable | [4][7] |
| Zero-shot creative judge | Agreement against human pairs | Trained rubric or reward | 73% vs 78% | [13] |
| Self-certified quality | Independent verifier | External check; no self-grading | No correlation with expert TTCW | [4] |
