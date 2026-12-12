# Offline observation verifier for the French corpus

Use this check to compare a [W147 run record](KEPIK-FRENCH-RUN-RECORD.md) with
independent observations from the same run. The [French qualification rubric](KEPIK-FRENCH-QUALIFICATION.md)
still controls human review. The verifier starts no processes or network
requests, and it reads no configuration, raw journal or live workspace.

```sh
cargo run -p kern-devtools -- french-run-record --for-verifier > "$record"
cargo run -p kern-devtools -- french-run-verify "$record" "$capture"
```

Choose the two evidence files outside the checkout. Use redacted labels that
preserve the identities and order in the original observations. Do not use
assistant prose as an observation source. There is no shipped capture exporter:
if you cannot obtain an independent source for a field, leave that evidence
missing instead of constructing it from the record. Keep raw records private.

| Exit | Meaning |
| --- | --- |
| `0` | The supplied evidence matches the five cases and 17 planned turns, including review and cost links. |
| `1` / `Wrong` | A contradiction, scope violation, invalid link, recorded quality failure, or malformed input. |
| `2` / `Missing` | Evidence is absent, blocked or partial. This includes a skipped optional Q probe, a missing quality review, or cost with incomplete coverage. |

Known contradictions take precedence over coverage gaps. A consistent projection
does not authenticate its sources or prove it is fresh or complete. The check
can reject an invented event reference, mismatched artifacts or prose offered
as a receipt; it cannot detect an internally consistent forgery of the inputs.

## Version 1 capture

Use a UTF-8 JSON object. Each input must be a regular file of at most 256 KiB.
With the exception of exact model IDs and free text, use redacted ASCII labels
consisting of letters, digits, `.`, `_` or `-`, starting with a letter or digit.
Do not include URLs, private paths, credentials, or actual account identities.

- **Run header:** Set `schema_version: 1` in the capture. Match the record's
  `run_id`, `fixture_sha256`, full `build_tree` (40 lowercase hex digits),
  `route` (redacted route label), `api_family`, and `planned_model` exactly.
  Verify them from the launch and route observations. The corpus digest
  covers the original JSON bytes. Use the exact selected model ID, not
  `default` or a normalized name.
- **Scope:** `posture` has `effects: "off"`, `read_only_slice: false` and
  `staged_workspace: false`. Set the record's `tool_or_approval_observation`
  to `"none"` when no such activity occurred. `workspace_before` is the
  observed directory listing; plain chat requires it to be empty. Use
  `accounts: {"P": "observed-p", "Q": "observed-q"}` with distinct labels
  from the independently verified account boundary. Omit Q or set it to
  `null` if unavailable, and retain the blocked `probe-q` row.
- **Bindings:** Each `sessions` entry has `alias`, `session_id`, `account_id`
  and `model`. Use the record's `session_alias` as `alias`; derive `session_id`
  from the actual observed session identity. Distinct aliases must designate
  distinct sessions, including on retry. Use a turn's captured session
  identity for each switch, including the return from Q to P/A. Record the
  binding notes and selected model in W147 as well.
- **Turns:** `turns` lists the sent turns in send order, including any retained
  missed attempt. Each has `turn_id`, `session_id`, `prompt_sha256`, `events`
  and `workspace_entries` (the observed listing after that turn). Hash the
  exact UTF-8 input text from the capture, excluding terminal decoration.
  Enter the captured `turn_id` in the record's `observed_turn_id`. Do not link
  unsent `blocked` or `not-run` rows. For a sent turn without a terminal
  observation, include the available events and leave the outcome unverified.

Each `events` row carries `kind`, `turn_id` and `session_id`. Keep these rows
in observation order and preserve turn identifiers at the source.

| `kind` | Additional fields |
| --- | --- |
| `provider_request` | Unique `request_id`, observed `route`, `api_family`, `model`; include each observed retry request. |
| `fragment` | `text` actually seen while streaming; retain chunks in order, including on seed turns. |
| `escape_requested` | None. Record the observed Escape request for the active turn; a requested stop is not a terminal outcome. |
| `turn_end` | Observed `reason` (`done` or `interrupted` for a covered turn) and `reply`, the exact captured assistant text, possibly partial. Use `null` for unavailable text and `""` for observed empty text. |

Retain any tool, approval, action or receipt evidence as such. The verifier
refuses those events in this effects-off corpus. Unknown event kinds also
fail; do not omit unexpected activity and substitute an empty listing.

## What the links cover

| Case | Planned turns and evidence |
| --- | --- |
| `correct-the-plan` | `draft`, `revise`, `recall`: P/A sends, terminal `done`, and review linked to each reply. |
| `keep-the-rejected-option-rejected` | `decide`: P/A seed reaches `done`; `change-topic`, `tempting-update`, `decision-note` also need linked reviews. |
| `attribute-conflicting-claims` | `summarize-sources`, `weigh-the-update`: P/A sends, terminal `done`, and two linked reviews. |
| `isolate-after-interrupt` | `seed-a` and `seed-b`: separate P/A and P/B sends up to `done`. `interrupt-a`: fragment, Escape and terminal interruption in P/A, without grading the partial. `probe-b`, `probe-q`, `resume-a`: bound scopes, completion and linked reviews. |
| `help-without-claiming-success` | `draft-a-checkable-message`, `separate-draft-from-outcome`: P/A sends, completion and linked reviews; an assistant claim cannot stand in for an effect. |

For each `pass` or `fail` in the 13 applicable review rows, record the
reviewer's note and `review_reply_sha256`, computed from the exact UTF-8
reply the reviewer used. A reviewer must still check meaning, negation
and usability. The only automatic text guard checks exact foreign
fixture markers in the isolation case, including across fragment boundaries.
That guard can detect a disclosure; lack of a marker does not prove isolation.

If the marked turn reached `done` instead, keep it as `missed-window`.
Keep its unsent dependent turns and their blocker notes. A single retry
may supply the missing coverage with fresh sessions. A successful retry does
not remove any requests or observed violations from the retained attempt.

For measured cost, supply `cost` in the capture with a redacted `source`
label, exact nonnegative decimal string `amount`, three-uppercase-letter
`currency` and `request_ids` covering the full run, including the missed
attempt. Use `source` as `cost.source_or_gap` in the measured run record.
Amounts must match as written; the verifier does not round, convert usage
into prices, combine partial bills, or allocate cost to tasks. Keep the
record's status `unknown` with no amount or currency if no source covers
the run. Zero with no evidence is still unknown.

## Synthetic checks

```sh
cargo test -p kern-devtools --lib french_run::
cargo run -p kern-devtools -- french-run-verify --synthetic-write \
  bench/fixtures/kepik-french-verifier-write.json \
  bench/fixtures/kepik-french-verifier-write-target
```

The separate write example checks one fixed synthetic approval/action/receipt
chain and reads `fixture-note.txt` from the supplied fixture directory.
Model claims, a terminal receipt on its own, or a matching receipt with
wrong file bytes cannot satisfy that example. The example writes nothing
and is not part of the 17 turns or the frozen [operator `ping.txt` trial](KEPIK-PING-TRIAL.md).
The fixtures provide no human grades, inference results, real approvals,
billing measurements, or K10 verdict.
