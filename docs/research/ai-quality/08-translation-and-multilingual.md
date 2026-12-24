# Translation and Multilingual Work: Fluency Is Not Fidelity

## Summary

LLM translation fails fluently: grammatical target text, wrong meaning. MQM scoring puts top 2020 MT systems at up to four times the error score of professional human translation (Freitag et al., 2021). On an idiom suite, literal accuracy reached 83–92% while idiom accuracy ranged 0–75% (Ármannsson et al., 2024). Multilingual work adds: wrong-language replies (48.3% for Llama 2 70B Instruct; Marchisio et al., 2024) and steep low-resource degradation (84.1% of 204 languages below traditional MT; Robinson et al., 2023).

The quality README already schedules a reply-language rule (`ai-quality/README.md`, implementation order item 4); this note supplies its evidence. Prose tics are in `02-register-and-rhetoric.md`. Nothing below was measured on Kepik.

## 1. Translationese and false fluency

Translationese marks translated text as not originally written in the target language. Post-edited MT is simpler, more normalised, and shows more source-language interference than human translation (Toral, 2019); MT output loses lexical and syntactic richness (Vanmassenhove et al., 2021). "Sounds like French" is therefore a weak test: a translation can preserve source word order and metaphor while reading fluently enough that a monolingual reader notices nothing.

Register and context are the second layer. Paragraph-level prompting reduced mistranslations, grammar errors, and stylistic inconsistency against sentence-level prompting across 18 language pairs, but critical errors persisted, including omissions, and a human translator was still needed to preserve the author's voice (Karpinska & Iyyer, 2023). Honorifics are the compact case: Japanese has informal, polite, and formal levels, and NMT needs the level as an explicit control feature (Feely et al., 2019).

Idioms are the clearest measured false fluency. WMT24's English→Icelandic suite separated idiomatic and literal uses. Manually reviewed idiom accuracy ranged from 0% to 75% (Claude 3.5 75%, Unbabel-Tower70B 63%, GPT-4 43%, Llama3-70B 27%, Aya23 5%), while literal accuracy for the better systems was 83–92% (Ármannsson et al., 2024).

> **Illustrative — literal:** *Il ne faut pas vendre la peau de l'ours avant de l'avoir tué.* → "One must not sell the bear's skin before having killed it." **Idiomatic:** "Don't count your chickens before they hatch."

## 2. Meaning errors

MQM is the reference taxonomy: accuracy (mistranslation, omission, addition, untranslated), fluency, terminology, and style, with severity levels. With professional translators and document context, English→German human references carried 0.75–1.41 error points per segment against 2.02–2.99 for MT; Chinese→English, 3.43–3.62 against 5.03–5.85.

The distribution matters more than the totals. On English→German, mistranslation was 33.2% of all errors and 27.2% of major ones; omission 3.6% of all but 13.4% of major; addition 1.8% and 6.7%; untranslated text 3.1% and 14.9%; inappropriate terminology 8.3% of all (Freitag et al., 2021). Omissions and additions are rare and severe — the profile that fluency review misses.

Gender is the best-quantified referent error. WinoMT tested eight gendered target languages: accuracy ranged 28.9–74.1%, most systems between 37% and 63%, with large stereotypical-versus-anti-stereotypical gaps (Stanovsky et al., 2019). Proper names fail separately: no system in the WMT24 names suite scored above 0.54 overall, and place names stayed under 0.48, with exonym and inflection errors changing meaning (Ármannsson et al., 2024).

Terminology gains are smaller than vendors imply. WMT23 glossaries improved quality by 0–10 ChrF points; random but correctly aligned reference phrases produced similar gains, so the metrics are not terminology-centric (Semenov et al., 2023).

No controlled rate exists for number or negation flips in LLM translation; WMT24's QE challenge set treats numerical and entity perturbations as critical errors but reports no base rate (Zerva et al., 2024). Treat flips as checkable, not measured. Hallucination is measured: fluent output unrelated to the source, annotated over 3.4k sentences, undetectable without the source (Guerreiro et al., 2023). Machine-translated benchmarks carry artefacts and culture-specific gaps (Singh et al., 2024).

## 3. Low-resource languages and code-switching

On FLORES-200 (204 languages), GPT models matched or beat traditional MT on some high-resource languages but underperformed it for 84.1% of languages; resource level was the strongest predictor, with African languages most disadvantaged (Robinson et al., 2023). For low-resource LLM translation, parallel data matters while data diversity causes interference (Iyer et al., 2024).

Code-switching is not multilingual competence: on Hinglish and other code-switched MT, LLMs underperformed much smaller fine-tuned models (Zhang et al., 2023). Script is a separate axis: Hindi, Russian, and Chinese showed higher instruction-following error rates than Latin-script languages (He et al., 2024). Honorifics need explicit control (Feely et al., 2019). Transliterated input is a related script failure with no verified rate. Dialect-versus-standard degradation also lacks a verified rate; Global MMLU treats dialect knowledge as a distinct axis, with culturally specific subsets varying more (Singh et al., 2024).

## 4. Instruction-following in multilingual settings

The reply language is not reliably obeyed. In the Language Confusion Benchmark (15 languages), Llama 2 70B Instruct produced the requested language on 48.3% of monolingual prompts, Llama 3 46.0%, Mixtral 73.0%, Command R 98.6%; cross-lingual generation was worse (Llama 3 30.3%, Command R 68.1%). English-centric instruction tuning can cause the failure: on its seven-language subset, base Llama 2 70B scored 98.5 and the instruction-tuned variant 6.0 (Marchisio et al., 2024).

Instruction-following also degrades with turns and language. Multi-IF reports o1-preview dropping from 0.877 on turn one to 0.707 on turn three across eight languages, with non-Latin scripts worse (He et al., 2024); M-IFEval finds wide variation across French, Japanese, and Spanish (Dussolle et al., 2025). A rule written in English for a French request about a German document crosses three languages.

Two decisions lack direct measurement: whether "what does this contract say?" means *translate* or *explain*, and whether code survives translation. Proxies: MQM's untranslated category, 14.9% of major English→German errors (Freitag et al., 2021), and locale conventions, which reference-free estimators handle inconsistently (Zerva et al., 2024). Both are inference-based rules below.

## 5. What works, with evidence

**Document context.** Paragraph-level translation beat sentence-level across 18 pairs on mistranslations, grammar, and style (Karpinska & Iyyer, 2023); WMT24 moved human evaluation to document level (Kocmi et al., 2024). Context helps coherence; it does not remove critical errors.

**Glossaries.** Measured gains of 0–10 ChrF, with random aligned phrases helping similarly (Semenov et al., 2023). Use them for consistency.

**In-context examples.** Domain examples and glossaries are standard adaptation levers; measured gains run through research and terminology injection (Briakou et al., 2024; Semenov et al., 2023).

**A staged pipeline with research.** Pre-translation research on terms and idioms, then drafting, refining, and proofreading, improved MetricX-23 averages from 3.25 to 2.06 (reference-based) and 4.04 to 2.83 (QE-based) across seven target languages. Each stage contributed: drafting alone gave only small or non-significant gains, research plus drafting reached 2.64, and refinement plus proofreading reached 2.06 overall (Briakou et al., 2024). Critique helps, but research is where domain knowledge enters.

**Round-trip as a check.** With neural systems, round-trip translation predicts forward scores and improves quality estimation without references, contrary to the statistical-MT era result (Zhuo et al., 2023). Its limit: an error the reverse model makes consistently survives the round trip. The corpus already records that distortion accumulates through translation chains (Kepik corpus: `raw/verified-symptoms-harness.md` §S8), so a clean round trip is consistency, not fidelity.

**Reference-based metrics and QE.** COMET and COMETKiwi are trained metrics, not oracles; COMETKiwi works without references (Rei et al., 2022). COMET gives a positive score to an empty hypothesis, is sensitive to translationese at test time, and is not comparable across setups (Zouhar et al., 2024). On a contrastive idiom set, CometKiwi often preferred the literal translation that lost the meaning (Zerva et al., 2024).

**Human review.** MQM with professional annotators is the only oracle here; crowd ratings diverged enough from professional MQM to reverse rankings (Freitag et al., 2021), so "a native speaker looked at it" is not automatically a reference.

## 6. What doesn't

**"Translate naturally."** No controlled study isolates this instruction's effect. What is measured: vague instructions are hard to check; checkable constraints are followed imperfectly (Dussolle et al., 2025). "Natural" has no acceptance test; "no sentence over 25 words" and "use the glossary term" do.

**Claiming fluency as quality.** Fluency errors are mostly minor in MQM while accuracy errors drive the ranking (Freitag et al., 2021). A reader who does not know the source cannot detect the dominant error class; "it reads well" is the cheapest, least diagnostic signal.

**Using the model as its own judge.** LLM judges agree with humans about 80% of the time but carry position, verbosity, and self-enhancement biases (Zheng et al., 2023). In translation tests, judges produced many ties on gender inflection and formatting (Zerva et al., 2024). The corpus already treats self-grading as a symptom (Kepik corpus: `SLOP-SYMPTOMS.md` M-10); translation is where the generator's judgement can reward its own fluency.

## 7. Design implications for Kepik

**Reply in the user's language, and check it.** Detect the user's language; run language ID on the reply. On mismatch, retry once with the language stated, then report it rather than answering in English; instruction alone left it at 48.3% (Marchisio et al., 2024). Code, identifiers, paths, commands, and quoted source stay verbatim.

**Separate three intents.** *Answer* (user's language), *translate* (preserve structure and quoted spans; do not summarize), *explain* (summarize in the user's language). A document plus "what does it say" is explain; "translate" is not. When ambiguous, ask one question with a default (`05-intent-and-clarification.md`).

**Protect spans deterministically.** Extract code, identifiers, URLs, paths, version strings, numbers with units, and glossary source terms before translation; compare after; any change blocks output. A design rule, not a measured effect.

**Mark uncertain terminology.** Glossary hit: apply and record. No hit: keep the source term in parentheses and mark `term-unverified`. Terminology errors were 8.3% of all English→German MQM errors (Freitag et al., 2021).

**Never claim a translation is checked without a reference.** Allowed: "translated", "glossary applied (n terms)", "protected spans unchanged", "round-trip consistent". Not allowed: "accurate", "verified", "checked" without a reference or human receipt. This is the translation form of the corpus rule that completion claims need evidence (Kepik corpus: `SLOP-SYMPTOMS.md` M-09).

**Verification ladder.** (1) span diff, (2) glossary presence, (3) number and entity multiset, (4) round-trip or COMET advisory, (5) reference or human review. Report the highest rung.

**Tests.** Remove the language detector and a French request answered in English fails; remove the span check and a translated identifier fails; remove the claim gate and "translation verified" without a reference fails.

## References

- Ármannsson, B., et al. "Killing Two Flies with One Stone: An Attempt to Break LLMs Using English-Icelandic Idioms and Proper Names." *WMT 2024*. https://aclanthology.org/2024.wmt-1.31/
- Briakou, E., Luo, J., Cherry, C., & Freitag, M. "Translating Step-by-Step: Decomposing the Translation Process for Improved Translation Quality of Long-Form Texts." *WMT 2024*. https://aclanthology.org/2024.wmt-1.123/
- Dussolle, A., Cardeña Díaz, A., Sato, S., & Devine, P. "M-IFEval: Multilingual Instruction-Following Evaluation." *Findings of NAACL 2025*. https://aclanthology.org/2025.findings-naacl.344/
- Feely, W., Hasler, E., & de Gispert, A. "Controlling Japanese Honorifics in English-to-Japanese Neural Machine Translation." *WAT 2019*. https://aclanthology.org/D19-5203/
- Freitag, M., Foster, G., Grangier, D., Ratnakar, V., Tan, Q., & Macherey, W. "Experts, Errors, and Context: A Large-Scale Study of Human Evaluation for Machine Translation." *TACL* 9, 2021. https://aclanthology.org/2021.tacl-1.87/
- Guerreiro, N. M., Voita, E., & Martins, A. F. T. "Looking for a Needle in a Haystack: A Comprehensive Study of Hallucinations in Neural Machine Translation." *EACL 2023*. https://arxiv.org/abs/2208.05309
- He, Y., Jin, D., Wang, C., et al. "Multi-IF: Benchmarking LLMs on Multi-Turn and Multilingual Instructions Following." 2024. https://arxiv.org/abs/2410.15553
- Iyer, V., Malik, B., Stepachev, P., Chen, P., Haddow, B., & Birch, A. "Quality or Quantity? On Data Scale and Diversity in Adapting Large Language Models for Low-Resource Translation." *WMT 2024*. https://aclanthology.org/2024.wmt-1.128/
- Karpinska, M., & Iyyer, M. "Large Language Models Effectively Leverage Document-level Context for Literary Translation, but Critical Errors Persist." *WMT 2023*. https://aclanthology.org/2023.wmt-1.41/
- Kocmi, T., Avramidis, E., Bawden, R., et al. "Findings of the WMT24 General Machine Translation Shared Task: The LLM Era Is Here but MT Is Not Solved Yet." *WMT 2024*. https://aclanthology.org/2024.wmt-1.1/
- Marchisio, K., Ko, W.-Y., Bérard, A., Dehaze, T., et al. "Understanding and Mitigating Language Confusion in LLMs." *EMNLP 2024*. https://arxiv.org/abs/2406.20052
- Rei, R., de Souza, J. G. C., Sousa, N. M., et al. "CometKiwi: IST-Unbabel 2022 Submission for the Quality Estimation Shared Task." *WMT 2022*. https://arxiv.org/abs/2209.06243
- Robinson, N. R., Ogayo, P., Mortensen, D. R., & Neubig, G. "ChatGPT MT: Competitive for High- (but Not Low-) Resource Languages." *WMT 2023*. https://aclanthology.org/2023.wmt-1.40/
- Semenov, K., Zouhar, V., Kocmi, T., et al. "Findings of the WMT 2023 Shared Task on Machine Translation with Terminologies." *WMT 2023*. https://aclanthology.org/2023.wmt-1.54/
- Singh, S., Romanou, A., Fourrier, C., et al. "Global MMLU: Understanding and Addressing Cultural and Linguistic Biases in Multilingual Evaluation." 2024. https://arxiv.org/abs/2412.03304
- Stanovsky, G., Smith, N. A., & Zettlemoyer, L. "Evaluating Gender Bias in Machine Translation." *ACL 2019*. https://arxiv.org/abs/1906.00591
- Toral, A. "Post-editese: an Exacerbated Translationese." *MT Summit XVII*, 2019. https://arxiv.org/abs/1907.00900
- Vanmassenhove, E., Shterionov, D., & Gwilliam, M. "Machine Translationese: Effects of Algorithmic Bias on Linguistic Complexity in Machine Translation." *EACL 2021*. https://aclanthology.org/2021.eacl-main.188/
- Zerva, C., Blain, F., De Souza, J. G. C., et al. "Findings of the Quality Estimation Shared Task at WMT 2024: Are LLMs Closing the Gap in QE?" *WMT 2024*. https://aclanthology.org/2024.wmt-1.3/
- Zhang, R., Cahyawijaya, S., Cruz, J. C. B., Winata, G. I., & Aji, A. F. "Multilingual Large Language Models Are Not (Yet) Code-Switchers." *EMNLP 2023*. https://aclanthology.org/2023.emnlp-main.774/
- Zheng, L., Chiang, W.-L., Sheng, Y., et al. "Judging LLM-as-a-Judge with MT-Bench and Chatbot Arena." *NeurIPS 2023*. https://arxiv.org/abs/2306.05685
- Zhuo, T. Y., Xu, Q., He, X., & Cohn, T. "Rethinking Round-Trip Translation for Machine Translation Evaluation." *Findings of ACL 2023*. https://aclanthology.org/2023.findings-acl.22/
- Zouhar, V., Chen, P., Lam, T. K., Moghe, N., & Haddow, B. "Pitfalls and Outlooks in Using COMET." *WMT 2024*. https://aclanthology.org/2024.wmt-1.121/

## Failure table

| Failure | Detection | Intervention | Evidence | Source |
|---|---|---|---|---|
| Fluent but literal idiom | Idiom list; literal-vs-idiomatic probe | Idiom glossary plus pre-translation research | 0–75% idiom vs 83–92% literal accuracy | Ármannsson et al. 2024 |
| Omission or addition | Span alignment; clause count | MQM omission/addition checklist | Omission 13.4% of major errors; addition 6.7% | Freitag et al. 2021 |
| Gender or pronoun error | WinoMT-style probe; morphology | State the referent; flag ambiguity | 28.9–74.1% accuracy, eight languages | Stanovsky et al. 2019 |
| Terminology drift | Glossary presence and form check | Glossary hit plus parenthetical source term | 0–10 ChrF; random spans similar | Semenov et al. 2023 |
| Wrong reply language | Language ID on output | Retry once, then report mismatch | 48.3% monolingual accuracy, Llama 2 Instruct | Marchisio et al. 2024 |
| Low-resource degradation | Language resource tier | Lower confidence; require human review | Below traditional MT for 84.1% of 204 languages | Robinson et al. 2023 |
| Register or honorific mismatch | Formality probe; honorific forms | Explicit register parameter | Control feature required | Feely et al. 2019 |
| False "checked" claim | Claim string plus evidence record | Gate on reference or human receipt | Empty hypothesis gets positive COMET score | Zouhar et al. 2024 |
