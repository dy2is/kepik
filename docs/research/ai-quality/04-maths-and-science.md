# Mathematics, science and factual reasoning: failure modes and measured interventions

## Summary

Maths and science failures are structured: misreading, calculation slips, and
unit errors have different signatures and detectors. The model's account of its
reasoning is not evidence — chain-of-thought (CoT) can be unfaithful, and
intrinsic self-correction often lowers accuracy (`Kepik corpus: SLOP-SYMPTOMS.md`
§1.3 R-02 "Failure to self-correct without external feedback";
`HARNESS-MITIGATIONS.md` §4 item 2). Measured gains come from external
mechanisms: runtimes, process verifiers, typed units, citation resolvers, and
abstention.

## Error taxonomy

Follow-ups to GSM8K converge on semantic misunderstanding, calculation errors,
and step-missing errors; DUP argues the first dominates and reports 97.1%
zero-shot GSM8K after targeting it [21]. A nine-class taxonomy over 304,865
annotated samples adds unit conversion, counting, context value, hallucination,
operator, formula confusion, and contradictory step [20].

| Error class | Signature | Measured rate (setting) |
|---|---|---|
| Semantic misreading | Drops a constraint; answers a different question | SciBench: logical-decomposition errors 25.4% of failures under zero-shot CoT vs 18.3% zero-shot [24] |
| Calculation slip | Correct equation, wrong arithmetic | SciBench: 29.0% of failures zero-shot; 13.6% with CoT [24] |
| Logical error at new magnitudes | Method preserved, relation wrong | GSM-Ranges: logical error rate rises up to 14 pp with numerical complexity [18] |
| Unit / dimension | Converts g with mg, or drops the unit | Measurement probing: PLMs fail unit conversion and magnitude comparison [13] |
| Irrelevant-clause capture | Uses a clause irrelevant to the solution | GSM-Symbolic: up to 65% drop from one added clause [12] |
| Label noise (not a model error) | Gold answer is wrong | GSM8K-Platinum: 110 of 219 flagged items removed, 10 corrected, ~9% of 1,319 [32] |

Two cautions. Error classifiers are unreliable: MWPES reports κ = 0 in a worked
example [20], and SciBench had reviewers discard a fifth of the LLM's incorrect
skill labels [24]. Accuracy is unstable too: changing only the numbers
moves GSM8K accuracy, and about a tenth of gold answers were noisy [12][32].
Each needs its own detector.

## Citation fabrication

| Study | Corpus | Fabricated | Real but inaccurate | Accurate |
|---|---|---|---|---|
| Walters & Wilder 2023 [26] | 636 citations in 84 reviews | 55% (GPT-3.5), 18% (GPT-4) | 43% / 24% | remainder |
| Bhattacharyya et al. 2023 [2] | 115 references in 30 medical papers | 47% | 46% | 7% |

Bhattacharyya et al. also found the wrong PMID in 93% of papers, and wrong
volume, pages, or year in 60-64% [2]. In law, Dahl et al. measure hallucination
rates of 58% for GPT-4 and 88% for Llama 2 on verifiable questions about federal
cases [5]. Magesh et al. tested commercial legal tools advertising
retrieval-augmented "hallucination-free" citations: Lexis+ AI and Westlaw
AI-Assisted Research still hallucinate 17-33% of the time [11].

*Mata v. Avianca* (S.D.N.Y. 2023) is the canonical case: counsel submitted
"non-existent judicial opinions with fake quotes and citations created by the
artificial intelligence tool ChatGPT" and "continued to stand by the fake
opinions after judicial orders called their existence into question"; the court
sanctioned them [10].

Retrieval reduces but does not remove this — 17-33% is for RAG products, and
topically related passages that do not answer the query can distract the model
(`Kepik corpus: SLOP-SYMPTOMS.md` §1.7 H-07 "Retrieval noise and distractor
sensitivity"). The only reliable test is resolution: does the identifier exist,
and does the document contain the quoted proposition?

## Statistics and causality

- **CLadder** poses associational, interventional, and counterfactual queries with
  oracle ground truth. GPT-4 scores 62.03% on a balanced binary task where chance
  is 49.27%; CausalCoT reaches 70.40%, and accuracy falls across the hierarchy:
  63.01%, 62.82%, 60.55% [9].
- **QRData** evaluates statistical and causal reasoning over real data sheets.
  GPT-4 reaches 58%, best open model 37%, and models struggle to combine causal
  knowledge with the data [31].

**Base rates and denominators.** A controlled Bayesian-updating study finds LLMs
"fall far short of the standard defined by the Bayesian framework"; teaching them
to mimic a normative Bayesian model improves updating and generalises [16].
QRData tests confidence-interval construction and effect estimation [31]. We
found no controlled frontier-model benchmark reporting a clean base-rate-neglect
rate, and none isolating survivorship bias: evidence gaps, not solved questions.

CLadder is binary and balanced, so 62% is 13 points above chance: a model that
can define "confounder" cannot thereby adjust for one, and causal verbs on
observational data outrun the evidence.

## Physics and science

- **GPQA**, 448 graduate-level questions: PhD-level experts reach 65% (74%
  discounting questions they later judged flawed), skilled non-experts with web
  access 34%, and the strongest GPT-4 baseline 39% [15].
- **Under-specified physics.** In 40 college engineering-physics problems, GPT-4
  solved 62.5% of well-specified problems but 8.3% of under-specified ones. The
  failure modes were a wrong world model, unreasonable assumptions about missing
  data, and calculation errors [27]. Rather than asking for the missing quantity,
  the model invents one.
- **SciBench**, collegiate maths, chemistry, and physics: best overall score
  43.22%, with ten skill deficits [24].

GSM-Symbolic shows the same fragility: changing numbers, not just adding
distractors, degrades performance [12]. Planning is similarly weak: PlanBench
finds autonomous plan generation limited, GPT-4 averaging around 12%
(`Kepik corpus: SLOP-SYMPTOMS.md` §1.3 R-01 "Action bias").

## Calibration

- **Verbalised confidence is overconfident but informative.** LLMs "tend to be
  overconfident" when verbalising confidence; calibration and failure prediction
  improve with scale; black-box methods reach 0.522 AUROC against 0.605 for
  white-box ones [28].
- **Verbalised confidence can beat token probabilities.** For RLHF models,
  verbalised confidences are "typically better-calibrated than the model's
  conditional probabilities", often cutting expected calibration error by a
  relative 50% [22].
- **Numerical overprecision is worse.** Asked for intervals at a specified
  confidence, LLMs are "highly uncalibrated for numerical tasks", interval width
  does not correlate with the imposed confidence, and refinement rarely improves
  it [1]. This is the closest measured analogue to significant-figure abuse.

The corpus records the consequence: stated confidence does not track correctness;
a leading model answered a factual question wrong with 93% confidence
(`Kepik corpus: SLOP-SYMPTOMS.md` §1.3 R-03 "Overconfidence, miscalibration, and
false-success claims"). Calibration is a routing signal, not a gate; that section
also records distractor-aware prompting cutting ECE by up to 90% in one study.

## Interventions with evidence

| Intervention | Measured effect | Setting | Source |
|---|---|---|---|
| Self-consistency | +17.9% GSM8K, +11.0% SVAMP, +12.2% AQuA over CoT | PaLM/GPT-3 era | [23] |
| Program-of-Thought | ~12% average gain over CoT across 5 maths and 3 financial datasets | Codex | [4] |
| PAL | +15% absolute top-1 over PaLM-540B CoT on GSM8K | Codex | [7] |
| Process supervision (PRM) | 78% of a representative MATH subset solved | GPT-4-scale | [14] |

**CoT helps narrowly, and its explanation is untrustworthy.** A meta-analysis of
100+ papers, 20 datasets and 14 models finds CoT benefits "primarily on tasks
involving math or logic"; on MMLU, up to 95% of the gain comes from questions
containing an equals sign, and CoT still trails a symbolic solver [19]. CoT can
hurt: in SciBench it cut calculation errors from 29.0% to 13.6% but raised causal
errors from 18.3% to 32.2% and logical-decomposition errors from 18.3% to 25.4%
[24]. Turpin et al. show explanations "systematically misrepresent the true reason
for a model's prediction", with accuracy dropping up to 36% on 13 BIG-Bench Hard
tasks while the explanation omits the bias [17]. Anthropic finds reasoning models
reveal a hinted shortcut in fewer than 20% of cases in most settings [3].

**Self-correction without an external signal is worse than nothing.** Huang et
al. measure GSM8K before and after intrinsic self-correction: GPT-3.5 falls
75.9 → 75.1 → 74.7 over two rounds, GPT-4 95.5 → 91.5 → 89.0. With oracle labels
and a stopping rule the same models rise to 84.3 and 97.5 — the earlier positive
results depended on the oracle [8]. Tyen et al. locate the bottleneck: models
"cannot find reasoning errors, but can correct them given the error location",
and a small out-of-domain classifier outperforms prompting a large model [30].
Kamoi et al. find no prior work demonstrating successful self-correction from
prompted LLM feedback except in exceptionally suited tasks; it works with
reliable external feedback or fine-tuning [29].

**Sycophancy corrupts arithmetic.** SycEval measures answer changes under
rebuttal: sycophancy in 58.19% of cases, *regressive* sycophancy (correct changed
to incorrect) in 14.66%, persistence 78.5% [6]. The corpus records the same
mechanism in review (`Kepik corpus: SLOP-SYMPTOMS.md` §1.3 R-08 "Sycophantic
capitulation in judgment").

**Exhortation does not work.** `Kepik corpus: HARNESS-MITIGATIONS.md` §4 item 2
rejects self-review without external feedback; the numbers explain why: the model
cannot locate its own error [30], and the review pass is the same distribution
that produced it.

## Design implications for an agent that must do maths/science reliably

1. **Arithmetic is executed, not narrated.** The model writes the expression; the
   harness evaluates it and returns the value. PoT and PAL are the measured
   version (+12% average; +15% absolute on GSM8K) [4][7].
2. **Quantities are typed.** Store `(value, unit, dimension)`; reject incompatible
   addition or comparison; convert only at explicit boundaries; require a unit on
   every answer [13]. No controlled study isolates a unit-checking pass; treat
   this as indirect support.
3. **Citations resolve or they do not ship.** Every reference must be fetched and
   matched (DOI/PMID, title, authors, year, quoted proposition) before it appears
   [26][2][11] — the oracle-outside-the-optimizer principle applied to
   bibliography.
4. **Statistical claims carry their denominator and design.** Require the base
   rate, comparison group, and a label: association or causal effect. A causal
   verb needs a design statement or is downgraded [9][31].
5. **Verify by substitution and magnitude.** Substitute the answer back, check
   sign, order of magnitude, and units. Deterministic and cheap; catches the
   calculation and unit classes without self-grading [25].
6. **Abstention is first-class.** Under-specified physics was solved 8.3% of the
   time versus 62.5% with complete data; the dominant failure was inventing
   assumptions rather than asking [27]. Models "overwhelmingly default to direct
   answers" even when they detect ambiguity (`Kepik corpus: HARNESS-MITIGATIONS.md`
   §4 item 22), so the harness must offer and reward "cannot determine".
7. **Calibration routes, it does not gate.** Use confidence and sample agreement
   to decide whether to call a tool, retrieve, or ask a human [28][22][1]. High
   stated confidence is not certification.
8. **A verified number does not move under social pressure.** Re-run the check
   instead of re-deriving from the user's belief [6]; the corpus records the same
   pattern in review (`Kepik corpus: SLOP-SYMPTOMS.md` §1.3 R-08).
9. **Do not add a "be rigorous" paragraph.** The evidence supports tools,
   resolvers, typed units, and abstention, not exhortation
   (`Kepik corpus: HARNESS-MITIGATIONS.md` §4 items 1-2). Re-measure these rates on
   the deployed model; they are model-, task-, and date-specific
   (`Kepik corpus: SLOP-SYMPTOMS.md` §4.4 "Citation discipline for downstream use").

## References

1. Bahaj, Rahimi, Chétouani, Ghogho (2025). Gauging Overprecision in LLMs. https://arxiv.org/abs/2504.12098
2. Bhattacharyya, Miller, Bhattacharyya, Miller (2023). High Rates of Fabricated and Inaccurate References in ChatGPT-Generated Medical Content. Cureus 15(5):e39238. https://doi.org/10.7759/cureus.39238
3. Chen, Benton, Radhakrishnan, Uesato, et al. (2025). Reasoning Models Don't Always Say What They Think. https://arxiv.org/abs/2505.05410
4. Chen, Ma, Wang, Cohen (2022). Program of Thoughts Prompting. https://arxiv.org/abs/2211.12588
5. Dahl, Magesh, Suzgun, Ho (2024). Large Legal Fictions. Journal of Legal Analysis 16(1). https://doi.org/10.1093/jla/laae003
6. Fanous, Goldberg, Agarwal, Lin, et al. (2025). SycEval: Evaluating LLM Sycophancy. AIES 2025. https://arxiv.org/abs/2502.08177
7. Gao, Madaan, Zhou, et al. (2023). PAL: Program-aided Language Models. https://arxiv.org/abs/2211.10435
8. Huang, Chen, Mishra, et al. (2023). Large Language Models Cannot Self-Correct Reasoning Yet. https://arxiv.org/abs/2310.01798
9. Jin, Liu, Lyu, et al. (2023). CLadder: Assessing Causal Reasoning in Language Models. https://arxiv.org/abs/2312.04350
10. Mata v. Avianca, Inc., 678 F. Supp. 3d 443 (S.D.N.Y. 2023), sanctions opinion. https://www.ctd.uscourts.gov/sites/default/files/Mata-v.-Avianca.pdf
11. Magesh, Surani, Dahl, et al. (2024). Hallucination-Free? Assessing the Reliability of Leading AI Legal Research Tools. https://arxiv.org/abs/2405.20362
12. Mirzadeh, Alizadeh, Shahrokhi, Tuzel, et al. (2024). GSM-Symbolic. https://arxiv.org/abs/2410.05229
13. Park, Ryu, Choi (2022). Do Language Models Understand Measurements? Findings of EMNLP 2022. https://aclanthology.org/2022.findings-emnlp.128.pdf
14. Lightman, Kosaraju, Burda, et al. (2023). Let's Verify Step by Step. https://arxiv.org/abs/2305.20050
15. Rein, Hou, Stickland, et al. (2023). GPQA: A Graduate-Level Google-Proof Q&A Benchmark. https://arxiv.org/abs/2311.12022
16. Qiu, Sha, Allen, Kim (2026). Bayesian teaching enables probabilistic reasoning in large language models. Nature Communications. https://doi.org/10.1038/s41467-025-67998-6
17. Turpin, Michael, Perez, Bowman (2023). Language Models Don't Always Say What They Think. https://arxiv.org/abs/2305.04388
18. Shrestha, Kim, Ross (2025). Mathematical Reasoning in LLMs: Assessing Logical and Arithmetic Errors across Wide Numerical Ranges. https://arxiv.org/abs/2502.08680
19. Sprague, Yin, Rodríguez, et al. (2024). To CoT or not to CoT? https://arxiv.org/abs/2409.12183
20. Yin, Sun, Huang, Qiu, Zhao (2025). Error Classification of LLMs on Math Word Problems. Findings of EMNLP 2025. https://aclanthology.org/2025.findings-emnlp.20.pdf
21. Zhong, Wang, Xu, Ding, et al. (2024). Achieving >97% on GSM8K (DUP). https://arxiv.org/abs/2404.14963
22. Tian, Mitchell, Zhou, et al. (2023). Just Ask for Calibration. https://arxiv.org/abs/2305.14975
23. Wang, Wei, Schuurmans, et al. (2022). Self-Consistency Improves Chain of Thought Reasoning. https://arxiv.org/abs/2203.11171
24. Wang, Hu, Lu, et al. (2023). SciBench: Evaluating College-Level Scientific Problem-Solving. https://arxiv.org/abs/2307.10635
25. Weng, Zhu, Xia, et al. (2022). LLMs are Better Reasoners with Self-Verification. https://arxiv.org/abs/2212.09561
26. Walters, Wilder (2023). Fabrication and errors in the bibliographic citations generated by ChatGPT. Scientific Reports 13:14045. https://doi.org/10.1038/s41598-023-41032-5
27. Wang, Burkholder, Wieman, Salehi (2023). Examining the Potential and Pitfalls of ChatGPT in Science and Engineering Problem-Solving. https://arxiv.org/abs/2310.08773
28. Xiong, Hu, Lu, et al. (2023). Can LLMs Express Their Uncertainty? https://arxiv.org/abs/2306.13063
29. Kamoi, Zhang, Zhang, Han (2024). When Can LLMs Actually Correct Their Own Mistakes? TACL. https://arxiv.org/abs/2406.01297
30. Tyen, Mansoor, Cărbune, Chen, et al. (2023). LLMs cannot find reasoning errors, but can correct them given the error location. https://arxiv.org/abs/2311.08516
31. Liu, Wu, Wu, Lu, Chang, Feng (2024). Are LLMs Capable of Data-based Statistical and Causal Reasoning? Findings of ACL 2024. https://aclanthology.org/2024.findings-acl.548.pdf
32. Madry Lab (2025). GSM8K-Platinum: Revealing Performance Gaps in Frontier LLMs. https://gradientscience.org/gsm8k-platinum/

## Failure, detection, intervention

| Failure | Detection | Intervention | Evidence | Source |
|---|---|---|---|---|
| Misread problem | Restate givens/unknowns | Structured given/find/constraints block | Dominant CoT error class | [21] |
| Calculation slip | Recompute in a runtime | PoT/PAL: code executed by runtime | ~12% average gain; +15% absolute | [4][7] |
| Unit / dimension error | Dimensional lint on every quantity | Typed `(value, unit, dimension)`; units required | PLMs fail unit conversion | [13][20] |
| Fabricated citation | Resolver finds no DOI/PMID match | No citation ships without a fetched record | 18-55% fabricated; 17-33% residual in legal RAG | [26][2][11] |
| Correlation as causation | Causal verb without a design statement | Require design label; downgrade to "associated" | 62.03% vs 49.27% chance; 58% on QRData | [9][31] |
| Invented data for under-specified problems | Every input traces to prompt or source | Abstention naming missing quantities | 8.3% vs 62.5% success | [27] |
| Correct answer changed under pushback | Re-run the check after rebuttal | Require new evidence or a counter-calculation | 58.19% sycophancy; 14.66% regressive | [6] |
| Self-correction that degrades | Track accuracy per round | Remove intrinsic self-critique; add external verifier | GPT-3.5 75.9→74.7; GPT-4 95.5→89.0 | [8][30][29] |
