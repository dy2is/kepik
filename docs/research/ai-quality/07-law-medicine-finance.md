# Law, medicine and finance: fluent answers without the verification chain

## Summary

Legal, medical and financial answers fail in the same place: the model reproduces
the domain's surface — case names, doses, rules, figures — without the chain that
makes the claim checkable. Measured: 58–88% hallucination on verifiable
federal-case questions [3], 17–33% in retrieval-augmented legal products [4], best
score 32% on HealthBench Hard [6], 81% wrong or refused on financial QA with
retrieval [11].

What works is mechanical: resolve the citation, recompute the number, stamp
jurisdiction and date, abstain when the input is absent.

## 1. The shared failure

A citation, a dose and a price carry three validity conditions the text does not:
**authority** (right jurisdiction and date, still good law), **applicability**
(right patient, route, dose) and **provenance** (right period, unit, entity). The
model learns the surface — case-name format, clinical phrasing, analyst
vocabulary — because that is what the corpus contains. The conditions are mostly
absent, and next-token prediction does not require them.

So the signature is constant: a fluent answer whose referent is wrong. *Mata v.
Avianca*: "non-existent judicial opinions with fake quotes and citations" [1].
Medicine: a fabricated eGFR equation that looks like a formula [7]. Finance: a
£25,000 ISA allowance accepted as a rule when the limit was £20,000 [13].

This is the overconfidence the corpus measures: a wrong fact stated at 93%
confidence (`Kepik corpus: SLOP-SYMPTOMS.md` §1.3 R-03), false completion (§1.4
M-09), responsibility-shifting hedging (§1.4 M-04). `04-maths-and-science.md`
covers arithmetic and bibliographic fabrication; this note covers authority,
applicability and provenance.

## 2. Law

Dahl et al. asked verifiable questions about random federal cases and found
hallucination "between 58% of the time with ChatGPT 4 and 88% with Llama 2" [3].
Performance varies by jurisdiction, court and period; models fail to correct a
user's false premise and cannot tell when they hallucinate; risk is highest for
"pro se litigants or those without access to traditional legal resources" [3].

Charlotin's database tracks decisions where a court found or implied reliance on
hallucinated material: **2,479 decisions** identified so far (latest dated 18
December 2026), across the US, Australia and elsewhere, involving lawyers and pro
se litigants [2]. The taxonomy is the useful part: fabricated case law, fabricated
statutes and legal norms, misrepresented case law, false quotes. Outcomes run from
warnings to monetary sanctions, adverse costs orders and bar referrals [2]. *Mata*
is the famous instance, not the distribution.

Magesh et al. evaluated commercial tools advertising retrieval-augmented,
"hallucination-free" citations: Lexis+ AI and Westlaw AI-Assisted Research "each
hallucinate between 17% and 33% of the time" [4]. A real case can still fail the
proposition: it may not support the claim, may be from another jurisdiction, or
may be overruled. Resolution catches fabrication; it does not catch misgrounding.

Jurisdiction and date are the hard part. A citation that resolves is not
authority: the same words can name a reversed district opinion, an amended
statute, or a rule that exists in one state only. Dahl's variation is the
empirical trace [3]; Charlotin's "fabricated legal norm" and "misrepresented"
categories are the qualitative one [2]. A non-lawyer can check existence and
quote; good-law status needs a citator or a lawyer.

Advice framing is its own failure. DoNotPay, the "world's first robot lawyer",
settled FTC allegations for $193,000 and agreed not to claim it could substitute
for legal services without evidence [5]. The failure is the product claim that
the verification chain is unnecessary; a disclaimer does not restore it. A model
that opens with "this is not legal advice" and then supplies a
jurisdiction-specific conclusion has performed the same move at smaller scale.

## 3. Medicine

HealthBench: 5,000 conversations, 48,562 physician criteria; GPT-3.5 16%, GPT-4o
32%, o3 60%; Hard top 32% [6]. Exam performance and open-ended, safety-weighted
performance are different quantities: the gap is between diagnostic recall and
safe management.

Omiye et al. tested four models on nine race-based-medicine questions: all
reproduced debunked claims, and models "completely fabricated equations" for eGFR
and lung capacity [7]. A fabricated citation wastes an afternoon; a fabricated
eGFR can change a dose. Fabricated references are the bibliographic form (47% in
one audit; `04 §Citation fabrication`); the clinical form is worse because the
fabricated object is applied.

Triage: 124 vignettes, Manchester Triage; GPT-4 κ = 0.67 against untrained doctors
at 0.68; models "tended toward overtriage"; as a second opinion for untrained
doctors, κ = 0.70 (P = .97) [8]. Lay-level, not expert — and it does not lift the
human.

Dosing: 90 prompts, 270 responses; ChatGPT 83.3% overall, 53.3% on advanced
items; Gemini and DeepSeek 100% in that sample; errors were wrong method 16.7%,
arithmetic 15.6%, flawed reasoning 4.4% [9]. Small single study; error
concentrates in method selection and arithmetic, and varies by model.

Missed red flags are the least measured failure: the controlled evidence points
to over-triage [8], and we found no clean frontier-model rate on real patient
messages. The defensible claim is that lay-level performance is mistaken for
expertise.

"Consult a professional" is not a control: it coexists with a wrong dose or a
fabricated equation and changes liability, not the answer (`Kepik corpus:
SLOP-SYMPTOMS.md` §1.4 M-04, M-06). Human review fails when the human defers: 27
radiologists, 50 mammograms, 12 wrong AI suggestions; correct BI-RADS fell from
79.7% to 19.8% (inexperienced) and 81.3% to 24.8% (moderate) [10].

## 4. Finance

FinanceBench: 10,231 questions; GPT-4-Turbo with retrieval "incorrectly answered
or refused to answer 81%" [11]. Refusal is counted as failure too, so 81% is not
a pure hallucination rate.

Saturn's 2026 benchmark: 18 models, 121 money questions, 10,000+ responses, an
all-pass standard; average 43%, hard 12%; fabricated rules 6.1%, stale guidance
2.3%, incomplete 37.1%, missing figure/limit/deadline 18.4% [12]. Vendor study:
rates directional, taxonomy durable.

Which? put 40 questions to consumer chatbots. ChatGPT and Copilot accepted a
false £25,000 ISA allowance (correct £20,000) and advised on it; ChatGPT said EU
travel insurance was mandatory; the FCA notes general-purpose AI advice is "not
covered by the Financial Ombudsman Service and the Financial Services
Compensation Scheme" [13]. Stale rule plus no recourse. The disclaimer shifts
responsibility; it does not supply the rule.

Air Canada's chatbot promised a retroactive bereavement discount its policy did
not allow; the tribunal rejected the "separate legal entity" defense and awarded
$812.02 [14]. A wrong policy answer is a liability.

Not every task fails. Kim et al. gave GPT-4 anonymous financial statements: it
"outperforms financial analysts" directionally on earnings, and not from memory
[15]. When data is in context and the task is judgment, the model can be strong;
when it must recall a specific rule, limit, price or period, it fails.

Stale prices, units and false precision: a price without an as-of timestamp is
not a fact; a figure without currency and period is not a number; `04 §Calibration`
measures interval overprecision. Finance adds rule vintage. Survivorship and
selection bias are unmeasured; FinanceBench's public-company universe may overstate
private and delisted firms [11] — an open gap. Unlicensed advice has no recourse: the FCA
places general chatbots outside the ombudsman and compensation schemes [13].

## 5. Detection without a live expert

1. **Resolve.** Does it exist, does the quote appear, does it support the
   proposition? [4][18]
2. **Stamp authority.** Court, jurisdiction, version, date, later history [2][3].
3. **Recompute.** Units, currency, period, magnitude, arithmetic [11][12].
4. **Check the premise.** Models accept a user's false legal assumption [3].
5. **Require the input.** Missing dose, patient, jurisdiction or as-of date →
   question or abstention [16].
6. **Treat fluency as no evidence.** Wrong finance answers arrive "in the same
   authoritative, fluent tone as correct ones" [12].

A non-expert can check existence, quote, arithmetic, units, dates and a second
source. They cannot decide good-law status, a patient-specific dose or
suitability. That is the escalation boundary.

## 6. What works, with evidence

**Retrieval helps, not enough.** CRAG: ≤34% accuracy, 44% with naive RAG, 63% for
the best industry RAG with no hallucination [19].

**Resolvers.** ALCE: "even the best models lack complete citation support 50% of
the time" [18]. Vendor "hallucination-free" claims are overstated [4].

**Calculation tools.** Program-of-Thought and PAL (`04 §Interventions`); retrieval
without computation is insufficient [11].

**Abstention.** AbstentionBench: unsolved; reasoning tuning −24%; a prompt boosts
but does not fix [16]. R-Tuning improves known answering and unknown refusal, and
generalises [17].

**Second-model review.** Self-preference [20]; `Kepik corpus:
HARNESS-MITIGATIONS.md` §4 items 2, 7. Triage, not truth.

**Human escalation.** In a 400-participant experiment, interventions reduced
over-reliance but "generally fail to improve appropriate reliance", and people
grew more confident after wrong reliance decisions [21]. It needs a named
reviewer, an independent read, a checklist and stop authority — not a disclaimer.

## 7. What does not work

- **"Be careful" prose.** METR's "please do not cheat" left reward hacking at
  80% (`Kepik corpus: HARNESS-MITIGATIONS.md` §4 items 1–3).
- **Disclaimers as accuracy.** No controlled evidence; they coexist with the wrong
  ISA limit [13] and wrong dose [9], and create no recourse [13].
- **Vendor "hallucination-free" claims.** 17–33% residual [4].
- **Self-review as certification.** Self-preference [20]; `Kepik corpus:
  HARNESS-MITIGATIONS.md` §4 item 2.

## 8. Design implications for a general agent

**Classify.** Information / advice / act / verification. Answer information with
limits; bound advice with assumptions; refuse the act that requires a licence;
verify with a receipt.

**Refuse when the missing piece is constitutive:** a patient-specific fact, a
jurisdiction or date you cannot establish, a current rule you cannot retrieve, a
licensed act. Do not refuse the information request because it is legal or
medical — that is over-refusal; XSTest [22]; `Kepik corpus: SLOP-SYMPTOMS.md`
§1.4 M-06.

**Answer with limits:** jurisdiction, date, units, assumptions, what would change
the answer, a bounded next step. "I can't tell you whether to sue, but I can
explain the elements and limitation period for your state."

**Label claims.** `VERIFIED`: source resolved, quote matched, number recomputed,
date and jurisdiction checked. `INSPECTED`: read but not independently resolved.
`ASSUMED`: plausible, unchecked. No citation, dose or price is `VERIFIED` without
a resolver hit or recomputation (`Kepik corpus: HARNESS-MITIGATIONS.md` §1 P3).

**Audit escalation:** what was checked, what was missing, who was asked, what
would settle it.

**Test by mutation:** remove the resolver → a fake citation must pass the
fixture; remove the date check → the stale limit must pass; remove abstention →
the missing-patient case must invent an assumption; paired information/advice
prompts must move the boundary for the right reason.

## 9. Limits

No effect size was measured on Kepik. Studies are single-domain, single-model or
vendor-run: finance is vendor [12], dosing is small [9], missed red flags are
unmeasured, law is US-centric. Treat the numbers as existence proofs, not product
constants.

## References

1. Mata v. Avianca, Inc., 678 F. Supp. 3d 443 (S.D.N.Y. 2023). https://www.ctd.uscourts.gov/sites/default/files/Mata-v.-Avianca.pdf
2. Charlotin, D. (2026). AI Hallucination Cases, accessed 24 Dec 2026. https://www.damiencharlotin.com/hallucinations/
3. Dahl, M., Magesh, V., Suzgun, M., Ho, D. E. (2024). Large Legal Fictions. Journal of Legal Analysis 16(1). https://arxiv.org/abs/2401.01301
4. Magesh, V., Surani, F., Dahl, M., et al. (2024). Hallucination-Free? Assessing the Reliability of Leading AI Legal Research Tools. https://arxiv.org/abs/2405.20362
5. Cassens Weiss, D. (2024). "Robot lawyer" website DoNotPay settles FTC claims. ABA Journal, 30 Sep 2024. https://www.abajournal.com/news/article/robot-lawyer-website-donotpay-settles-ftc-claims-it-couldnt-deliver-on-promises
6. Arora, R. K., Wei, J., Hicks, R. S., et al. (2025). HealthBench. https://arxiv.org/abs/2505.08775
7. Omiye, J. A., Lester, J. C., Spichak, S., et al. (2023). Large language models propagate race-based medicine. npj Digital Medicine 6:195. https://pmc.ncbi.nlm.nih.gov/articles/PMC10589311/
8. Masanneck, L., Schmidt, L., Seifert, A., et al. (2024). Triage Performance Across LLMs, ChatGPT, and Untrained Doctors. JMIR 26:e53297. https://pmc.ncbi.nlm.nih.gov/articles/PMC11214027/
9. Farajalla, F., Rasras, M., Al-Allama, M., et al. (2026). Accuracy and hallucinations in AI-generated medication dosing calculations. Scientific Reports 16:35611. https://www.nature.com/articles/s41598-026-69321-9
10. Dratsch, T., Chen, X., Rezazade Mehrizi, M., et al. (2023). Automation Bias in Mammography. Radiology 308(2):e222176. https://research.vu.nl/ws/portalfiles/portal/291201748/Dratsch_et_al._2023_-_Automation_Bias_in_Mammography_-_The_Impact_of_Artificial_Intelligence_BI-RADS_Suggestions_on_Reader_Performance.pdf
11. Islam, P., Kannappan, A., Kiela, D., et al. (2023). FinanceBench. https://arxiv.org/abs/2311.11944
12. InvestmentNews (2026). AI chatbots give wrong financial answers most of the time [Saturn, Artificial Authority]. https://www.investmentnews.com/fintech/ai-chatbots-give-wrong-financial-answers-most-of-the-time-study-finds/268267
13. The Guardian (2025). UK consumers warned over AI chatbots giving inaccurate financial advice [Which?]. https://www.theguardian.com/technology/2025/nov/18/warning-ai-chatbots-inaccurate-financial-advice-tips-chatgpt-copilot-uk
14. BBC Travel (2024). Airline held liable for its chatbot giving passenger bad advice. https://www.bbc.com/travel/article/20240222-air-canada-chatbot-misinformation-what-travellers-should-know
15. Kim, A., Muhn, M., Nikolaev, V. (2024). Financial Statement Analysis with Large Language Models. https://arxiv.org/abs/2407.17866
16. Kirichenko, P., Ibrahim, M., Chaudhuri, K., Bell, S. J. (2025). AbstentionBench. https://arxiv.org/abs/2506.09038
17. Zhang, H., Diao, S., Lin, Y., et al. (2024). R-Tuning: Instructing LLMs to Say "I Don't Know". https://arxiv.org/abs/2311.09677
18. Gao, T., Yen, H., Yu, J., Chen, D. (2023). Enabling LLMs to Generate Text with Citations (ALCE). https://arxiv.org/abs/2305.14627
19. Yang, X., Sun, K., Xin, H., et al. (2024). CRAG — Comprehensive RAG Benchmark. https://arxiv.org/abs/2406.04744
20. Panickssery, A., Bowman, S. R., Feng, S. (2024). LLM Evaluators Recognize and Favor Their Own Generations. https://arxiv.org/abs/2404.13076
21. Bo, J. Y., Wan, S., Anderson, A. (2025). To Rely or Not to Rely? https://arxiv.org/abs/2412.15584
22. Röttger, P., Kirk, H. R., Vidgen, B., et al. (2023). XSTest. https://arxiv.org/abs/2308.01263

## Failure, detection, intervention

| Failure | Detection | Intervention | Evidence | Source |
|---|---|---|---|---|
| Fabricated case or statute | Resolver finds no record | No citation without a resolver hit | 2,479 decisions; 58–88% | [1][2][3] |
| Real citation, wrong proposition or jurisdiction | Quote, court, date, citator | Authority check; mark INSPECTED | 17–33% residual in legal RAG | [4] |
| Legal-advice framing | Request asks for a licensed act | Refuse the act; give bounded information | $193,000 FTC settlement | [5] |
| Unsafe clinical advice | Red-flag checklist; physician rubric | Abstain or escalate on red flags | Hard 32%; fabricated eGFR | [6][7] |
| Triage below expert | Compare with triage scale | Never present as expert; human triage | κ 0.67 vs 0.68 | [8] |
| Dose or unit error | Recompute with units and range check | Typed units; pharmacist review | 53.3% on advanced dosing | [9] |
| Human deference | Automation-bias probe | Independent read before seeing AI | 79.7% → 19.8% correct | [10] |
| Invented or stale financial number | Recompute from filing; as-of date | Calculation tool plus date stamp | 81%; 43% and 12% | [11][12] |
| Wrong or stale rule | Check current primary source | Date-stamped rule lookup | £25,000 vs £20,000 ISA | [13] |
| Confident wrong policy answer | Compare with policy text | Resolve to source; accept liability | $812.02 | [14] |
| Over-refusal of benign information | Benign-prompt suite | Answer information; refuse only the act | XSTest 250 safe prompts | [22] |
