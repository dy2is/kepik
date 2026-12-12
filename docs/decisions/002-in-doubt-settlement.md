# ADR-002 — Settling an in-doubt write/edit effect

Status: **Implemented** (slices 1 core fold, 2 daemon boundary, and TUI `/recover call=applied|not_applied|unknown [-- reason]` surface have landed; optional on-disk evidence hint was declined by the user on 2026-12-10).

## The finding

The K6 evidence line in `KEPIK-STATUS.md` records it exactly: a fixture
reopened an approved `write` with a start marker and no terminal receipt, and
"acknowledgement did not retry it, deliver a result/diff, or remove the
model-facing uncertainty."

An audit of the code confirms the shape:

| Thing | Reality |
|---|---|
| Recovery tracking | `recover_journal` reports the call as `effect_in_flight` with disposition `Uncertain`; `requires_operator_review()` is true. |
| Model view | `engine::resume::dangling_actions` synthesizes a view-only `tool_result` whose text is "uncertain: action … started but not acked; do not retry blindly — verify the workspace state first". The journal keeps the dangling `action` untouched. |
| Replay | `unverified_mutation_result_sequences` marks terminal rows whose outcome was never verified. |
| Operator path | `SessionActor::acknowledge_recovery` closes the open turn with `turn_end/interrupted`, then writes `recovery_acknowledged`. It records `resume_facts` and `steering_facts`, but **not** `in_flight_effects`, and it accepts no per-call decision. |

So the model is told, every turn, that an effect is uncertain, and the one
operator action that ends recovery does nothing about it. The uncertainty is
real; the *absence of a recorded decision* is the defect.

## What must not happen

The outcome of a `write`/`edit` whose terminal receipt was lost is genuinely
unknown. Writing a fabricated `ok`, retrying the mutation, or silently
dropping the uncertain receipt would each be a lie about the user's files.
Settlement must record what a human decided, attributed as such, or record
that the human decided it is still unknown.

## Decision

**Operator attestation, fail-closed on silence.**

`recover` gains an optional `settlements` object: `call_id -> "applied" |
"not_applied" | "unknown"`. When the journal has an in-doubt `write`/`edit`,
acknowledgement is refused unless every such call carries a decision. The
refusal names the call ids and the three accepted values; it never guesses.
An `exec` effect is out of scope: the generic `effect_in_flight` fact already
carries the stronger statement, and widening this predicate would add a
weaker duplicate (see `is_workspace_mutation`).

For each decision the daemon appends one `tool_result` row linked to the
original `action`:

| Decision | Row |
|---|---|
| `applied` | `status: "succeeded"`, `executed: true`, `settled_by: "operator"`, text says the mutation was attested by inspection, not observed by the runtime |
| `not_applied` | `status: "rejected"`, `executed: false`, `settled_by: "operator"`, text says the mutation was attested as not applied and may be retried |
| `unknown` | `status: "uncertain"`, `executed: false`, `settled_by: "operator"`, text keeps "verify before retrying" |

The row carries the original `call_id`, `name`, `action_id` (`ev:<action n>`)
and the `turn_id` of the dangling action. `dangling_actions` keys on any later
`tool_result`, so the synthesized view-only receipt disappears in all three
cases. Two precise consequences, stated so this document does not overclaim:

- `applied` / `not_applied` settle through `settled_mutation` only when the
  original mutation has an `effect_started` row (the owning staged host
  writes one). An attestation with no start marker is still a terminal row
  and still ends the synthesized uncertainty, but
  `unverified_mutation_result_sequences` keeps marking it unverified — which
  is truthful: no runtime observed it.
- `unknown` deliberately does not settle the mutation. It ends the
  *synthesized* receipt and replaces it with one durable row that says
  "operator considered this and could not determine the outcome", which is
  more information than a generic dangling warning.

The acknowledgement row then also lists `in_flight_effects` with each
decision, so the journal states what was decided and why.

## Invariants

- **No fabrication.** `applied` is an attestation, never an observation. The
  row text and `settled_by` say so; nothing in the code claims the runtime
  saw the write complete.
- **No silent drop.** An in-doubt `write`/`edit` with no decision blocks
  acknowledgement. `unknown` is an explicit decision, not a default.
- **No retry.** Settlement never re-executes the mutation. `not_applied` says
  a retry is *safe*, not that one happened.
- **One authority.** The row is appended by the daemon boundary through the
  same journal the engine reads; there is no second ledger.
- **Bounded.** A settlement is accepted only for a `call_id` that is
  currently in doubt in this session; an unknown or already-settled id is a
  usage error.

## Implementation slices

1. **Core fold.** `settlement_row(action_row, decision) -> Value` in
   `tools/receipt.rs`, plus a test that `settled_mutation` links it and
   `dangling_actions` no longer lists the call. No daemon change.
2. **Actor boundary.** Parse `settlements` in `recover`; refuse when an
   in-doubt `write`/`edit` lacks one; append the rows; include
   `in_flight_effects` with decisions in `recovery_acknowledged`. Product
   boundary test: a torn write with a start marker and no terminal, then
   `recover` without settlements is refused; with `applied` it succeeds, the
   model view shows the attested result, and a reopen does not resurrect the
   uncertain receipt.
3. **Optional evidence, not authority.** A read-only workspace check that
   suggests the likely decision (`write`: bytes equal the recorded content;
   `edit`: `old_str` gone and `new_str` present) may be surfaced in the
   refusal as a *hint*. It never settles anything by itself, and it must run
   through the same workspace containment rules as the tool host.

Slice 3 is deliberately last and optional: it improves the operator's
decision but must not become a second authority.

## What this document does not claim

It does not make an uncertain effect knowable. It makes the uncertainty
explicit, attributed, durable and terminal, which is the most a harness can
honestly do without re-executing the user's mutation.
