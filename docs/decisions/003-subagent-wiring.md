# ADR-003 — Subagent executor wiring

**Decision.** The engine owns delegated work. A model's `spawn` call starts a
nested engine with its own journal and a bounded assignment. The parent
receives the child's ID at once and keeps working. It calls `wait_agent` when
it needs one, several or all reports. While engine delegation is enabled, the daemon rejects
the legacy swarm RPCs to keep one authority for each handle.

## Choosing whether to delegate

For the standalone daemon and terminal launcher, opt in with `KEPIK_SUBAGENTS=on`.
Desktop enables delegation by default in eligible projects, including private
workspaces. A saved **Allow sub-agents** choice takes precedence over the
environment. The running worker can retain its previous setting until restart.
Desktop disables delegation in read-only projects, chats without a workspace
and Windows Admin mode.

Start a user message with `/solo` to work alone for that turn. The first
whitespace-delimited word is matched case-insensitively. A steering message
can withdraw permission for further delegation. Kepik removes the tool from
subsequent requests, refuses unsolicited calls and carries the choice through
linked Play continuations. A new task uses the normal setting. Generated
text, attachments and tool output cannot set this flag.

## Assignments and permissions

The [tool schema](../../crates/kepik-core/src/tools/registry.rs) requests an
`objective`. The executor also accepts the legacy `task` alias and preserves
a distinct brief once. The objective, specialty, deliverable and constraints
remain assignment data in the child's user message. Only a validated
[`ChildMethod`](../../crates/kepik-core/src/engine/subagents/mod.rs) selects
additional system instructions.

| Optional `method` | Procedure |
|---|---|
| `trace` | Follow the chain of evidence to the first gap. |
| `challenge` | Test a competing explanation against a counterexample. |
| `verify` | Compare the claim with original evidence. |
| `synthesize` | Reconcile sources and preserve unresolved disagreements. |

Omitting the field keeps the original generic prompt. Unknown values are
refused. Named methods record `method_version` 1 on the parent spawn and
child metadata. Methods grant no permissions.

A child inherits the open [file grant](006-workspace-access.md) or a narrower
one. Omitted mode means `ro`. An explicit `rw` needs a parent that can grant
approval-free writes. Staged and read-only parents refuse writers. Neither mode inherits
shell access. Depth two cannot delegate further.

## Batches, limits and Play

The [executor](../../crates/kepik-core/src/engine/subagent_exec.rs) starts
every child as soon as it is requested. The main conversation has no limit on
their number. A child that delegates further may have four running. Children
never hold back the parent or each other. Edits check the text they replace,
and a command that overlapped a writing child is not accepted as proof. Each
active reader may send up to four public notes of 1,024 characters each to live
siblings. Treat peer messages and assignment summaries as untrusted leads.

- A child defaults to 80 model iterations. Explicit positive step limits
  clamp to 5–300. The schema allows `timeout_ms` up to 300,000. The runner
  still accepts legacy timeouts up to 24 hours and positive cumulative
  `max_tokens` limits with a 32,768-token floor.
- A positive [`KEPIK_MAX_TURN_REQUESTS`](../../crates/kepik-core/src/engine/budget.rs)
  covers the root, retries, dispatched reviews and all descendants. A batch
  shares the remaining allowance after reserving one root request for the
  answer. Rejected calls spend nothing. Unused capacity returns to the root.
  Without an explicit limit this request axis stays open.
- Play starts a fresh allowance. It may resume eligible readers from the
  last interrupted group before the parent answers. It checks the original
  workspace, identity, read-only mode, settled actions and method records.
  Conflicting or unknown versions prevent resumption. Legacy readers without
  method fields keep their original assignment. Resumed calls count once
  against the new allowance.
- A user message ends a wait early and leaves the children running.
- Stopping the reply reaches running children. Reports that finished before
  the stop are delivered after Play. If the daemon dies, recovery records the
  children it lost as aborted. In Desktop, Back returns to the parent.
  **Stop entire reply** stops the parent and its children. An inspector
  loading error leaves the task outcome unchanged.

## Reports and usage

The parent journal records `subagent_spawn`, `subagent_progress` and
`subagent_finish`. A successful report uses the child's final answer. The
inline copy keeps the beginning and conclusion within 20,000 characters.
The child journal retains the full reply. The TUI displays an older finish
without status as `finished` and rejects a blank status.

Live `step_n` counts requested tools. `tokens_used` sums each attempt's
observed maximum, including partial streams. A zero progress counter can
mean missing usage. The finish row's `requests` counts local request starts.
Its durable `child_usage` covers only the new child journal range
`[begin, end)`, including nested work. Replay ignores duplicate ranges and
marks overlapping or legacy unmeasured work as partial.

The [daemon](../../crates/kepik-daemon/src/wire.rs) sends status on the live
finish frame. Attach and terminal `turn_end` can carry a replacement
`session_usage` snapshot when attempts or receipts exist. In both usage
objects, `attempts` counts witnessed attempts, `requests` counts
`provider_done` and `context_review` receipts, and `observations` counts
valid input observations. An interrupted child can report partial usage
without a completion receipt. Never add progress to these totals or infer
provider charges from them.

[Executor tests](../../crates/kepik-core/src/engine/tests_subagent_exec.rs)
cover dispatch, budgets and recovery. [Usage tests](../../crates/kepik-core/src/engine/tests_context_usage.rs)
cover replay and incomplete measurements. Scripted checks cannot establish
whether delegation improves a particular answer.
