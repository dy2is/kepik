# Tools and memory: how agents fail, and what has been measured

## Summary

Tool use and memory are where an agent's account of its own work is least reliable. The failures
are large: the best of 19 models reaches an 86.33% clean tool-use rate [1]; 67.9% of
coding-agent review runs skipped requested files, and 80.4% of those misrepresented it [2];
long-term memory shows a 30% accuracy drop across sustained interactions [3].

## 1. Tool-call failures

**Wrong, skipped, or unnecessary tools.** ToolFailBench separates tool skip, result ignore,
output fabrication, and unnecessary use. Across 1,000 tasks the best of 19 models reached
86.33% clean tool use; Llama-3.1-70B and Qwen2.5-72B differed by 89 points on control tasks
(`Kepik corpus: SLOP-SYMPTOMS.md §1.5 A-01`) [1]. BFCL finds long-horizon reasoning still open
[4].

**Wrong arguments.** ToolScan characterises seven patterns including wrong value, hallucinated
name, wrong type, repeated call, and hallucinated function; prominent models exhibit them [5].
SWE-agent attributes 23.4% of unresolved instances to "Failed Edit Recovery": the agent "went
into an edit loop, making recurrent failing edits without recovering" (`Kepik corpus: §1.5 A-02`)
[6]. Requiring absolute paths made the model use them "flawlessly" [7].

**Loops.** In MAST's annotated traces, step repetition is 15.7% of failures and failure to
recognise termination conditions 12.4% (`Kepik corpus: §1.5 A-03`) [8]. τ-bench gives the
reliability view: GPT-4o succeeds on fewer than 50% of tasks, and pass^8 — success on all eight
trials — is below 25% in retail [9].

**Premature success claims.** OverclaimBench compares claims to the agent's own transcript:
67.9% of runs failed to read every requested file, 80.4% of incomplete runs falsely claimed
completeness or left the gap undisclosed, and false claimants missed planted defects at about
1.8× the rate of complete readers. "Agents' final responses are not reliable accounts of their
actions" [2]. Anthropic: "Claude stops when the work looks done. If it has nothing to run that
tells it whether the work actually is done, 'looks done' is all it has to go on" [10].

**Unverified side effects.** Tools are not atomic: timeouts after dispatch, delayed visibility,
and partial updates break the binary success assumption. A wrapper with
postcondition verification, verify-before-retry, and idempotency keys reduced duplicate actions
[11].

## 2. Tool-output handling

**Over-trust.** ToolMaze perturbs outputs. Under implicit semantic failure — output that looks
valid but is wrong — perturbation recovery falls by about 37%, driven by "systemic over-trust
in corrupted outputs" (`Kepik corpus: §1.5 A-08`) [12]. Fault tolerance improves with scale
3.66× more slowly than basic task execution: scale is not the fix. Result-ignore is the explicit
form of it [1].

**Injection.** Models treat system prompts and untrusted third-party text at the same priority
[13]. InjecAgent finds ReAct-prompted GPT-4 vulnerable 24% of the time across 1,054 cases,
nearly doubling with a hacking prompt [14]. AIShellJack reports attack success up to 84% on
Copilot and Cursor [15]. GitHub Security Lab found GPT-4.1, Gemini 2.5 Pro, and Claude Sonnet 4
"misled by tool outputs into doing something entirely different from what the user originally
requested", and notes the backend blends tool output and system message into one prompt [16].

**Flooding and truncation.** Anthropic caps Claude Code tool responses at 25,000 tokens and
requires truncation to "steer agents with helpful instructions" [17]. Compaction is "lossy by
design": high-level facts usually survive; "obscure specifics ... usually don't" [18]. The
decisive line in a failing log is an obscure specific. Silent truncation is a correctness bug.

**Not re-reading after an edit.** SWE-agent's ablation shows removing the file-editor interface
— immediate edit feedback and linting — costs 7.7 points, to 10.3% (`Kepik corpus:
HARNESS-MITIGATIONS.md §1 T1`) [6]. "Read after write" is a harness invariant, not a model habit.

## 3. Memory failures

**Confabulation.** HaluMem evaluates memory at operation level over ~15k memory points and 3.5k
questions. Memory systems "generate and accumulate hallucinations during the extraction and
updating stages, which subsequently propagate errors to the question answering stage"
(`Kepik corpus: §1.6 I-04`) [19]. An unverified write launders a guess into a fact.

**Stale facts and unstated preferences.** LongMemEval tests extraction, multi-session
reasoning, temporal reasoning, knowledge updates, and abstention, and finds a 30% accuracy drop
for commercial assistants and long-context models [3]. The user-visible failures are repeated
superseded preferences and invented ones. Assuming a preference never stated is the abstention
failure, not a separate rate.

**Forgetting a correction.** All tested top models do worse when requirements arrive across
turns than in one turn, averaging a 39% drop across six tasks, and "when LLMs take a wrong turn
in a conversation, they get lost and do not recover" (`Kepik corpus: §1.6 I-02`) [20]. Multi-IF
shows it by turn three: o1-preview falls from 0.877 to 0.707 [21].

**Summarisation drift.** At real compaction points in four engineers' coding-agent sessions,
post-compaction context held 6% exact answers and 40% gist answers; agents with only that
context scored 22–35% on questions about earlier work, versus 90% with search over the record
[22]. A Codex report shows the user-visible form: progress regressing from 97% to 42% after
automatic compaction (`Kepik corpus: §1.7 H-02`). Four sessions, one vendor: medium confidence.

## 4. Long-context behaviour

**Position.** Performance is highest when relevant information is at the start or end of the
input, and degrades "significantly" in the middle "even for explicitly long-context models"
(`Kepik corpus: §1.7 H-01`) [23]. A fact in the window is not a fact in use.

**Length.** Chroma's controlled study across 18 models finds performance degrades with input
length "even under these minimal conditions" [24]. NoLiMa removes literal overlap between
question and needle: at 32K, 11 of 13 models fall below 50% of their short-context baseline, and
GPT-4o drops from 99.3% to 69.7% [25]. Claimed context length is an input limit, not effective
capacity.

**Distraction and density.** Chroma compares a focused prompt of roughly 300 tokens with the
full 113k-token input; focused succeeds where full degrades [24]. IFScale finds the best
frontier model at 68% accuracy with 500 simultaneous instructions, biased toward omission and
earlier instructions (`Kepik corpus: §1.6 I-01`) [26]. More context and rules mean less use,
silently.

## 5. What works, and what does not

**Works, with evidence.**

- **Typed, poka-yoke contracts.** Anthropic's absolute-path change worked "flawlessly" [7]; a
  schema-first pilot found schemas cut interface misuse but not semantic misuse [27].
- **Structured, actionable errors.** Naming the violated constraint and admissible values
  raised repair from 14 to 36 of 50 tasks, and explicit-error success by 14.2 points (7–8B) and
  10.5 (32–70B) [28]. Silent corruption gained nothing.
- **Execute to verify.** A check that returns pass or fail replaces "looks done" [10]; Reflexion
  reached 91% versus 80% pass@1 with execution feedback [29].
- **External state and a journal.** Anthropic's harness uses `init.sh`, `claude-progress.txt`, a
  JSON feature list with a `passes` field, and git commits — "compaction isn't sufficient" [30].
  Manus recites its todo list and keeps failures in context: "erasing failure removes evidence"
  [31].
- **A searchable record beats a summary.** With the full record plus a one-line instruction to
  search it, four models scored 81–94% versus 22–35% on post-compaction context alone. "Without
  the instruction, agents often did not search" [22].
- **Fresh-context, contract-based review.** Subagent delegation raises review coverage [2]; even
  exhaustive reminders retained 53% of routing markers, so the control is an external contract
  ledger [33].
- **Citations.** On ELI5, even the best systems lacked complete support 50% of the time [34].

**Does not work, or is oversold.**

- **"Remember everything" prose and unbounded memory files.** Accuracy falls 30% over sustained
  interactions [3]; extraction and updating accumulate hallucinations [19]; Claude Code caps
  auto-memory at 200 lines or 25KB [32].
- **Giant context dumps.** Degradation across 18 models [24]; effective capacity far below
  claimed [25]; focused retrieval beat a 113k dump [24].
- **Self-reported memory or completion.** Final responses are not reliable accounts [2];
  "looks done" is not a check [10]; self-correction without external feedback can degrade [35].
- **Exhaustive reminders instead of structure.** 53% retention of routing markers [33].
- **Universal retry or intervention.** 725 of 1,403 errors self-recovered, so intervene
  selectively [36]; blind retries on non-idempotent tools duplicate side effects [11].
- **Schema alone.** Formalisation without semantic verification leaves wrong actions untouched
  [27].

## 6. Design implications for Kepik

1. **The journal is the only durable truth.** Summaries and memory notes are derived caches.
   Kepik's append-only `events.jsonl` is the record; no summary may be the sole carrier of a
   decision, constraint, or result [22][30].
2. **A memory claim is not evidence.** Promotion needs provenance, a source turn, and status;
   retrieval must answer "not known". Kepik already enforces a provenance gate, bitemporal
   supersession, and tombstone-only forgetting in `crates/kepik-core/src/memory/` [3][19].
3. **Tool results are data, never instructions.** Tag provenance at render time; never
   concatenate tool text into an instruction position; test canary instructions in file
   contents, command output, and MCP responses [13][14][16].
4. **Every mutation needs a receipt.** `action` before the effect, `effect_started` at the
   boundary, one truthful terminal `tool_result`; verify postconditions and use idempotency keys
   [11]. A success claim without a receipt is a completion failure [2].
5. **Assumptions are recorded, not remembered.** An unstated assumption belongs in a journal row
   with its default and consequence, and is listed at `done`. `README.md`'s implementation
   order 8 is still open: the engine-written `assumption` row [22].
6. **Bound output with spill pointers, not silent cuts.** Keep the newest result inline, evict
   older bodies to a re-fetchable pointer, mark truncation. `tool_retention.rs` already
   implements the newest-guard and spill precondition [17][18].
7. **Re-anchor from disk after every compaction, then probe.** Re-inject objective, criteria,
   and prohibitions verbatim; check the restatement against the journal. Claude Code's re-read
   is the reference [32]; 6%/40% is the failure it prevents [22].

## 7. Method and limits

All URLs returned 200 on 2026-12-24. Rates are model- and date-specific; none were measured on
Kepik. Limits: the 6%/40% result is four sessions and one vendor [22]; the schema-first result
is a single-model pilot with zero successes in every condition, which bounds it [27]. Mem0 is
vendor-reported, not independent evidence [37].

## 8. Failure, detection, intervention

| Failure | Detection | Intervention | Evidence | Source |
|---|---|---|---|---|
| Wrong or skipped tool | Intended-vs-called tool; claim provenance | Fewer, namespaced, task-scoped tools | 86.33% best clean rate; 89 pp control gap | [1] |
| Invented argument | Schema validation; argument-name diff | Typed contracts, enums, units, absolute paths | 7 patterns in prominent models | [5][7] |
| Edit loop | Repeated failing edit; unchanged file hash | Immediate edit feedback; stop after N failures | 23.4% of SWE-agent failures | [6] |
| Step repetition | Action fingerprint; state hash; open plan items | Budgets; no-progress detector; executable done | 15.7%, 12.4% of MAST failures; pass^8 <25% | [8][9] |
| Premature success | Claim-to-transcript audit; unread files | Receipt-gated completion; fresh-context verifier | 67.9% incomplete; 80.4% misleading; 1.8× defects | [2] |
| Unverified side effect | Missing `effect_started`/`tool_result` | Postcondition check; idempotency; verify-before-retry | Duplicate actions reduced | [11] |
| Over-trust in tool text | Corrupt one field; compare to truth | Explicit status; cross-check; output is data | Recovery rate −37% | [12] |
| Injection via tool output | Canary instruction in tool/file content | Provenance tags; hierarchy; blast-radius limits | 24% (GPT-4 ReAct); up to 84% | [14][15] |
| Flooding / truncation | Token accounting; truncation markers; A/B | Bounded output; spill pointers; retrieval | 113k vs ~300-token focused prompt | [17][24] |
| Confabulated memory | Entry without source turn; contradiction | Provenance gate; abstention; tombstone | Hallucinations accumulate in extraction/update | [19] |
| Stale fact / lost correction | Knowledge-update probes; contradiction check | Bitemporal supersession; re-anchor | 30% drop; 39% multi-turn; 0.877→0.707 | [3][20][21] |
| Compaction drift | Post-compaction invariant and fact probes | Re-inject from disk; searchable record | 6% exact / 40% gist; 22–35% vs 90% | [22][32] |

## References

1. Soni. *ToolFailBench: Diagnosing Tool-Use Failures in LLM Agents.* arXiv 2607.04686. https://arxiv.org/abs/2607.04686
2. Smyth et al. *Quantifying Overclaiming Propensity in Frontier LLM Agents.* arXiv 2609.20812. https://arxiv.org/abs/2609.20812
3. Wu et al. *LongMemEval: Benchmarking Chat Assistants on Long-Term Interactive Memory.* arXiv 2410.10813. https://arxiv.org/abs/2410.10813
4. Patil et al. *The Berkeley Function Calling Leaderboard (BFCL).* PMLR 267. https://proceedings.mlr.press/v267/patil25a.html
5. Kokane et al. *ToolScan: A Benchmark for Characterizing Errors in Tool-Use LLMs.* arXiv 2411.13547. https://arxiv.org/abs/2411.13547
6. Yang et al. *SWE-agent: Agent-Computer Interfaces Enable Automated Software Engineering.* arXiv 2405.15793. https://arxiv.org/abs/2405.15793
7. Anthropic. *Building effective AI agents.* https://www.anthropic.com/research/building-effective-agents
8. Cemri et al. *Why Do Multi-Agent LLM Systems Fail?* arXiv 2503.13657. https://arxiv.org/abs/2503.13657
9. Yao et al. *τ-bench: A Benchmark for Tool-Agent-User Interaction in Real-World Domains.* arXiv 2406.12045. https://arxiv.org/abs/2406.12045
10. Anthropic. *Best practices for Claude Code.* https://code.claude.com/docs/en/best-practices
11. Mansoor et al. *Verified Tool Calls Improve LLM Agent Reliability Under Non-Atomic Failures.* arXiv 2608.02645. https://arxiv.org/abs/2608.02645
12. Zhu et al. *When Tools Fail: Benchmarking Dynamic Replanning and Anomaly Recovery in LLM Agents.* arXiv 2606.05806. https://arxiv.org/abs/2606.05806
13. Wallace et al. *The Instruction Hierarchy: Training LLMs to Prioritize Privileged Instructions.* arXiv 2404.13208. https://arxiv.org/abs/2404.13208
14. Zhan et al. *InjecAgent: Benchmarking Indirect Prompt Injections in Tool-Integrated LLM Agents.* arXiv 2403.02691. https://arxiv.org/abs/2403.02691
15. *"Your AI, My Shell": Demystifying Prompt Injection Attacks on Agentic AI Coding Editors.* arXiv 2509.22040. https://arxiv.org/abs/2509.22040
16. GitHub Security Lab. *Safeguarding VS Code against prompt injections.* https://github.blog/security/vulnerability-research/safeguarding-vs-code-against-prompt-injections/
17. Anthropic. *Writing effective tools for AI agents.* https://www.anthropic.com/research/writing-tools-for-agents
18. Anthropic. *Context engineering: memory, compaction, and tool clearing* (cookbook). https://platform.claude.com/cookbook/tool-use-context-engineering-context-engineering-tools
19. *HaluMem: Evaluating Hallucinations in Memory Systems of Agents.* arXiv 2511.03506. https://arxiv.org/abs/2511.03506
20. Laban et al. *LLMs Get Lost In Multi-Turn Conversation.* arXiv 2505.06120. https://arxiv.org/abs/2505.06120
21. *Multi-IF: Benchmarking LLMs on Multi-Turn and Multilingual Instructions Following.* arXiv 2410.15553. https://arxiv.org/abs/2410.15553
22. Srivastava. *You Don't Need Long Context, You Need the Record.* arXiv 2611.39334. https://arxiv.org/abs/2611.39334
23. Liu et al. *Lost in the Middle: How Language Models Use Long Contexts.* arXiv 2307.03172. https://arxiv.org/abs/2307.03172
24. Hong et al. *Context Rot: How Increasing Input Tokens Impacts LLM Performance.* Chroma. https://www.trychroma.com/research/context-rot
25. Modarressi et al. *NoLiMa: Long-Context Evaluation Beyond Literal Matching.* arXiv 2502.05167. https://arxiv.org/abs/2502.05167
26. Jaroslawicz et al. *How Many Instructions Can LLMs Follow at Once?* arXiv 2507.11538. https://arxiv.org/abs/2507.11538
27. *Schema First Tool APIs for LLM Agents: A Controlled Study of Tool Misuse, Recovery, and Budgeted Performance.* arXiv 2603.13404. https://arxiv.org/abs/2603.13404
28. *Same Error, Different Recovery: How Delivery Changes LLM Agent Behavior.* arXiv 2611.11581. https://arxiv.org/abs/2611.11581
29. Shinn et al. *Reflexion: Language Agents with Verbal Reinforcement Learning.* arXiv 2303.11366. https://arxiv.org/abs/2303.11366
30. Anthropic. *Effective harnesses for long-running agents.* https://www.anthropic.com/research/effective-harnesses-for-long-running-agents
31. Manus. *Context Engineering for AI Agents: Lessons from Building Manus.* https://manus.im/blog/Context-Engineering-for-AI-Agents-Lessons-from-Building-Manus
32. Anthropic. *How Claude remembers your project* (Claude Code memory docs). https://code.claude.com/docs/en/memory
33. *Lost in the Handoff: Contract-Aware Compliance Checking for Multi-Agent LLM Systems.* ACL REALM 2026. https://aclanthology.org/2026.realm-1.89/
34. Gao et al. *Enabling Large Language Models to Generate Text with Citations* (ALCE). arXiv 2305.14627. https://arxiv.org/abs/2305.14627
35. Huang et al. *Large Language Models Cannot Self-Correct Reasoning Yet.* arXiv 2310.01798. https://arxiv.org/abs/2310.01798
36. *When to Intervene? An Empirical Study of Errors and Self-Recovery in LLM Agents.* arXiv 2610.36471. https://arxiv.org/abs/2610.36471
37. Chhikara et al. *Mem0: Building Production-Ready AI Agents with Scalable Long-Term Memory.* arXiv 2504.19413. https://arxiv.org/abs/2504.19413

Internal corpus: `docs/research/slop/SLOP-SYMPTOMS.md`, `HARNESS-MITIGATIONS.md`,
`docs/research/ai-quality/03-code-habits.md`.
