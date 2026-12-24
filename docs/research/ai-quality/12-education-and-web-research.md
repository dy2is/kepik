# Teaching, explaining and web research: failure modes and measured interventions

## Summary

Two domains, one mechanism: in teaching the answer replaces the method; in
research a retrieved artifact replaces the evidence. Unguarded answer-giving cost
students 17% of their exam grade [1]; a human-annotated study found 26.9% of
summaries faithful [15]; the best citation systems lacked complete support half
the time [16]. What survives measurement is structural — hints not answers,
fetched bodies not snippets, dated sources — not exhortations to explain well or
be accurate (`Kepik corpus: HARNESS-MITIGATIONS.md` §4 items 1–3).

## Teaching: the gap between helping and teaching

A field experiment randomised nearly a thousand Turkish high-school students
across three arms [1]. "GPT Base" was a plain chat interface; "GPT Tutor" added a
guardrail "to provide hints to the student without directly giving them the
answer". Practice grades rose 48% and 127% respectively. On the exam without the
tool, GPT Base students scored "statistically significantly worse ... by 17%";
the guardrail "essentially eradicated" that harm "though we still do not observe
a positive effect" [1]. "Without guardrails,
students attempt to use GPT-4 as a 'crutch' during practice problem sessions, and
subsequently perform worse on their own" [1].

The positive case is engineered: a randomised Harvard physics trial
(N = 194) used a tutor "informed by the same pedagogical best practices as
employed in the in-class lessons"; students learned "significantly more in less
time" than in active learning, effect size 0.63 by linear regression and 0.73–1.3
SD by quantile regression, median gains "over double" [2]. Tutor CoPilot, an RCT
with 900 tutors and 1,800 K-12 students, raised mastery 4 percentage points
(p<0.01) and 9 p.p. for students of lower-rated tutors [3].

The baseline is documented. MathDial's authors report that "models like
GPT-3 are good problem solvers, they fail at tutoring because they generate
factually incorrect feedback or are prone to revealing solutions to students too
early" [4]. TutorBench, 1,490 expert-curated samples over adaptive explanation,
feedback and hinting, tested 16 frontier models: "none of the frontier LLMs
achieve a score of greater than 56%", and all scored "less than a 60% pass rate"
on guiding, diagnosing and supporting students [5].

**"As an expert" does not help.** Persona prompting is null across 162 roles and
2,410 questions, with per-persona effects "largely random" (`Kepik corpus:
HARNESS-MITIGATIONS.md` §4 items 13, 27). Expert register changes tone, not
diagnosis.

## Explanation quality

**Fluency is not learning.** With identical content taught actively versus by
"experienced and highly rated" lecturers, "students in active classrooms learned
more ... but their perception of learning, while positive, was lower" — because
"when students experience the increased cognitive effort associated with active
learning, they initially take that effort to signify poorer learning" [6]. A
flowing explanation is optimised for the feeling of understanding — the curse of
knowledge, operationalised; ICAP ranks passive reception lowest [7].

**Two popular rules fail the evidence test.** Learning-styles matching has "no
adequate evidence base" and several valid studies "flatly contradict the popular
meshing hypothesis" [8]. The "six-minute rule" is a scope error: the original
finding was that "median engagement time is at most six minutes, regardless of
total video length" in MOOCs, while a study of standard college courses found it
"perhaps valid for a MOOC environment" but not for "more standard college
courses", suggesting 12–20 minutes [9]. Findings become false when repeated
outside their setting — including by an LLM.

**Length buys approval, not comprehension.** Across 517 ChatGPT answers to Stack
Overflow questions, "52% ... contain incorrect information and 77% are verbose";
readers "still preferred ChatGPT answers 35% of the time due to their
comprehensiveness and well-articulated language style" and "overlooked the
misinformation ... 39% of the time" [10]. Verbosity and confidence carry a wrong
explanation; judges likewise favour longer responses regardless of quality
(`Kepik corpus: SLOP-SYMPTOMS.md` §1.4 M-03).

**Examples that do not run.** The same 52% covers code; 5.2% of commercial and
21.7% of open-source package names are hallucinated across 576,000 samples
(`Kepik corpus: SLOP-SYMPTOMS.md` §1.3 R-04).

**Unverified.** We found no controlled study of how often LLM analogies install
misconceptions, nor one isolating prerequisite-skipping; treat both as plausible
and unquantified, with the adaptivity deficit [5] as the closest proxy (`Kepik
corpus: SLOP-SYMPTOMS.md` §4.2).

## Web research

**Capability.** GAIA reports "92% [human] vs. 15% for GPT-4 equipped with
plugins" [11]. BrowseComp, 1,266 multi-hop questions: humans solved 29.2% (70.8%
gave up after two hours), against 0.6% for GPT-4o, 1.9% with browsing, and 9.9%
for o1 [12]. Deep Research reached 51.5% with 91% calibration error, having been
"trained on data that specifically teach the model to be good at BrowsingComp
tasks" [12]. Browsing alone does not fix it: models must also "reason
strategically, identify relevant search paths, and interpret retrieved content"
[12].

**The dominant failure is guessing.** On SimpleQA, GPT-4o answered 38.2%
correctly, 60.8% incorrectly, and declined only 1.0% [13] — 61:1 against
abstention, the research form of the under-specification failure (`Kepik corpus:
HARNESS-MITIGATIONS.md` §4 item 22).

**Source laundering predates LLMs.** Greenberg reconstructed a complete citation
network around one claim: 242 papers, 675 citations, 220,553
citation paths. Unfounded authority arose through "citation bias against papers
that refuted or weakened the belief; amplification, the marked expansion of the
belief system by papers presenting no data addressing it; and forms of invention
such as the conversion of hypothesis into fact through citation alone" [14]. A
fabricated quotation is the limiting case: nothing but opening the source
detects it.

**Summaries are lossy in a measurable way.** Across 2,500 document-summary pairs
with three annotators each, the best system's summaries were 26.9% faithful and
73.1% hallucinated; even gold human summaries carried 7.4% intrinsic hallucination
[15]. Citations are also checkable: on ELI5, "even the best models lack complete
citation support 50% of the time" [16] — "does this passage support this
sentence" is a mechanical test.

**Staleness has three causes.** Cutoffs are not what vendors say: "effective
cutoffs often differ from reported cutoffs", driven by "non-trivial amounts of
old data in new dumps" [17]. Models drift under a stable name: GPT-4's accuracy on
prime-versus-composite questions fell from 84% in March 2023 to 51% in June 2023
[18]. And pages were stale when written: of obsolete Stack Overflow answers,
"more than half ... (58.4 percent) were probably already obsolete when they were
first posted", and only 20.5% were ever updated [19].

**Link rot makes citations unfalsifiable later.** More than 70% of URLs in the
Harvard Law Review and other journals, and 50% in US Supreme Court opinions, no
longer resolve [20]; across 1,000,000+ references in 3,500,000+ STM articles,
"one out of five" suffers reference rot [21].

**SEO and content farms.** The supply-side mechanism is measured: training on
generated content "causes irreversible defects in the resulting models, in which
tails of the original content distribution disappear" [22]. The usual
prevalence figures for AI-generated articles come from commercial detectors; we
could not verify them against a primary source. Treat "most of the web is now
generated" as **unverified**.

**Paywalls and abstracts.** An abstract is a summary, and summaries drift: across
six medical journals, abstracts containing data "inconsistent with
corresponding data in the article's body ... or not found in the body at all"
ranged from 18% to 68% [23]. An abstract-only citation is secondary.

**Contradiction.** Confirmation bias — "the seeking or interpreting of evidence
in ways that are partial to existing beliefs" — is pervasive in human reasoning
[24]. We found no measurement of LLM query formulation being systematically
one-sided; the transfer is **assumed**, plausible given the corpus's sycophancy
findings (`Kepik corpus: SLOP-SYMPTOMS.md` §1.4 M-01).

## Source evaluation

1. **Primary versus secondary.** Name the primary and say whether it was read
   [14][23]. A secondary source is a claim about a claim.
2. **Peer review is a filter, not a certificate.** Two independent NIPS
   committees reviewing the same submissions produced a consistency figure of
   25.9% [25].
3. **Published is not replicated.** Of 100 psychology studies, 97% of originals
   reported significant results and 36% of replications did; replication effects
   were "half the magnitude of original effects" [26].
4. **Benchmarks are artifacts with authors.** A benchmark audit found "at least
   59.4% ... have flawed test cases" (`Kepik corpus: HARNESS-MITIGATIONS.md` §4
   item 26).

"Studies show" without a study is the tell. The remedy is the Greenberg test:
name the paper, the year, and what it measured [14].

## What works, with evidence

1. **Read the primary source** — abstracts diverge from bodies in 18–68% of
   cases [23]; summaries hallucinate at 73.1% [15].
2. **Quote the exact passage and record both dates** — citation support is
   mechanically checkable [16]; retrieval and publication dates guard against
   drift [17][18].
3. **Decompose into atomic claims and verify each against retrieved text** —
   SAFE "agrees with crowdsourced human annotators 72% of the time" and wins 76%
   of sampled disagreements, at "more than 20 times cheaper" [27].
4. **Cross-check independent sources** — indirect support: single-source chains
   amplify without data [14]; per-claim verification beats unverified generation
   [27]. No study fixes "two" as the threshold.
5. **Separate fact from inference** — label each material claim `VERIFIED`,
   `INSPECTED` or `ASSUMED` (`Kepik corpus: HARNESS-MITIGATIONS.md` §1 P3).
6. **Cite the final URL and archive it** — against 50–70% link rot [20][21].
7. **Search operators** — vendor-documented; no measurement of improved research
   accuracy. **ASSUMED.**

## What does not work

- **"Be accurate" prose.** Reward hacking measured at 80% with no instruction,
  80% with "Please do not cheat", and 95% with a well-intentioned variant
  (`Kepik corpus: HARNESS-MITIGATIONS.md` §4 item 1).
- **Trusting the first result.** No measurement found; 70.8% of humans gave up
  before solving BrowseComp [12]. **ASSUMED.**
- **Citing a snippet, or summarising a summary.** A snippet is a retrieval
  system's summary: 26.9% faithfulness [15], 50% incomplete citation support
  [16]. Amplification with extra steps [14].
- **An expert persona.** Null over 2,410 questions (`Kepik corpus:
  HARNESS-MITIGATIONS.md` §4 item 13).

## Design implications for Kepik

1. **A citation must carry a fetched source.** Claim record:
   `{url, fetched_at, quote, page_date}`; a claim with no `fetched_at` renders as
   `ASSUMED`. This applies the corpus label contract (`Kepik corpus:
   HARNESS-MITIGATIONS.md` §1 P3) and reuses the maths note's resolver [16].
2. **Prefer primary sources; record whether the primary was read.** A secondary
   citation names the primary and sets `primary_read: false`, making the claim
   `INSPECTED`, not `VERIFIED` [14][23].
3. **Show the date.** Both dates render beside the link; undated pages are
   downgraded [17][18].
4. **Never present a snippet as a read page.** The record distinguishes
   `snippet` from `fetched_body`; a snippet-sourced claim cannot be `VERIFIED`
   [15][16].
5. **Record contradictions, do not resolve them silently.** Both are listed with
   dates and provenance; the note says which is primary.
6. **Teaching asks one diagnostic question.** Ask one question that
   discriminates between two plausible starting points, then explain against the
   answer. This operationalises the adaptivity TutorBench measures as weakest
   [5], within the corpus question budget — at most three questions, one
   outstanding, each with a default (`Kepik corpus: HARNESS-MITIGATIONS.md` §1
   U3).
7. **When the user asks to learn, hints precede answers** — the guardrail that
   removed the −17% harm [1]; default behaviour is the opposite [4].
8. **Do not optimise explanations for felt clarity.** Prefer a short explanation
   plus a check the learner performs [6][7].
9. **Execute every code example before it ships** [10]; resolve every import
   (`Kepik corpus: SLOP-SYMPTOMS.md` §1.3 R-04).

## Failure, detection, intervention

| Failure | Detection | Intervention | Evidence | Source |
|---|---|---|---|---|
| Answer instead of method | Answer before any attempt | Hints-first; require an attempt | −17% exam; +127% during practice | [1] |
| Tutor cannot diagnose | Rubric pass on identifying the need | One diagnostic question; adaptive rubric | No model >56%; all <60% on diagnosis | [5] |
| Feels clear, teaches less | Self-rating vs delayed test | Short explanation + learner check | Active > passive, lower felt learning | [6][7] |
| Over-long lecture | Length vs scope; retention | Segment; cap; check between segments | Six-minute rule is MOOC-scoped | [9] |
| Confident wrong example | Execute it; resolve imports | Run every sample first | 52% incorrect; 5.2–21.7% packages | [10]; R-04 |
| Snippet cited as read page | No `fetched_body`, no quote | Require `fetched_at`; snippet ⇒ ASSUMED | 73.1% summaries hallucinated | [15] |
| Source laundering | Citation depth > 1, no primary | Resolve to primary; mark `primary_read` | Hypothesis becomes fact by citation | [14] |
| Stale page or model | Publication date vs claim date | Record both; re-verify | Cutoffs differ; 84%→51% in 3 months | [17][18] |
| Dead citation | HTTP status at read time | Archive snapshot; cite final URL | >70% HLR; 50% SCOTUS | [20][21] |
| Abstract read as paper | Full text not fetched | Mark abstract-only claims INSPECTED | 18–68% abstracts deficient | [23] |
| "Studies show" | No study named | Name paper, year, and measure | 97% significant → 36% replicated | [26][14] |
| One-sided queries | No disconfirming query | Pre-register a disconfirming query | Confirmation bias pervasive | [24] |

## References

1. Bastani et al. (2025). Generative AI without guardrails can harm learning. PNAS 122(26):e2422633122. https://doi.org/10.1073/pnas.2422633122
2. Kestin et al. (2025). AI tutoring outperforms in-class active learning: an RCT. Scientific Reports. https://doi.org/10.1038/s41598-025-97652-6
3. Wang et al. (2024). Tutor CoPilot. Preprint. https://doi.org/10.21203/rs.3.rs-5363154/v1
4. Macina et al. (2023). MathDial. Findings of EMNLP 2023. https://aclanthology.org/2023.findings-emnlp.372/
5. TutorBench (2025). https://arxiv.org/abs/2510.02663
6. Deslauriers et al. (2019). Measuring actual learning versus feeling of learning. PNAS 116(39). https://doi.org/10.1073/pnas.1821936116
7. Chi, Wylie (2014). The ICAP Framework. Educational Psychologist 49(4). https://doi.org/10.1080/00461520.2014.965823
8. Pashler et al. (2008). Learning Styles: Concepts and Evidence. PSPI 9(3). https://doi.org/10.1111/j.1539-6053.2009.01038.x
9. Lagerstrom et al. (2015). The Myth of the Six Minute Rule. ASEE. https://peer.asee.org/the-myth-of-the-six-minute-rule-student-engagement-with-online-videos.pdf
10. Kabir et al. (2024). Is Stack Overflow Obsolete? CHI 2024. https://doi.org/10.1145/3613904.3642596
11. Mialon et al. (2023). GAIA. https://arxiv.org/abs/2311.12983
12. Wei et al. (2025). BrowseComp. https://arxiv.org/abs/2504.12516
13. OpenAI (2024). SimpleQA. https://arxiv.org/abs/2411.04368
14. Greenberg (2009). How citation distortions create unfounded authority. BMJ 339:b2680. https://doi.org/10.1136/bmj.b2680
15. Maynez et al. (2020). On Faithfulness and Factuality in Abstractive Summarization. ACL 2020. https://aclanthology.org/2020.acl-main.173/
16. Gao et al. (2023). Enabling LLMs to Generate Text with Citations (ALCE). https://arxiv.org/abs/2305.14627
17. Lu et al. (2024). Dated Data: Tracing Knowledge Cutoffs in LLMs. https://arxiv.org/abs/2403.12958
18. Chen, Zaharia, Zou (2023). How is ChatGPT's behavior changing over time? https://arxiv.org/abs/2307.09009
19. Chen et al. (2019). An Empirical Study of Obsolete Answers on Stack Overflow. IEEE TSE. https://doi.org/10.1109/tse.2019.2906315
20. Zittrain, Albert, Lessig (2014). Perma: Link and Reference Rot in Legal Citations. https://hls.harvard.edu/bibliography/perma-scoping-and-addressing-the-problem-of-link-and-reference-rot-in-legal-citations/
21. Klein et al. (2014). Scholarly Context Not Found. PLOS ONE 9(12):e115253. https://doi.org/10.1371/journal.pone.0115253
22. Shumailov et al. (2024). AI models collapse when trained on recursively generated data. Nature 631. https://doi.org/10.1038/s41586-024-07566-y
23. Pitkin et al. (1999). Accuracy of data in abstracts. JAMA 281(12):1110–1111. https://doi.org/10.1001/jama.281.12.1110
24. Nickerson (1998). Confirmation Bias. Review of General Psychology 2(2). https://doi.org/10.1037/1089-2680.2.2.175
25. Lawrence (2014). The NIPS experiment. https://inverseprobability.com/2014/12/16/the-nips-experiment
26. Open Science Collaboration (2015). Estimating the reproducibility of psychological science. Science 349(6251). https://doi.org/10.1126/science.aac4716
27. Wei et al. (2024). Long-form factuality in LLMs (SAFE). https://arxiv.org/abs/2403.18802
