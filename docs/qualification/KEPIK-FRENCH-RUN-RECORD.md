# Offline record for a French qualification run

This is a blank evidence template, not a launch command or a result. The
[qualification procedure and human rubric](KEPIK-FRENCH-QUALIFICATION.md)
still govern the run. From the repository root:

```sh
cargo run -p kern-devtools -- french-run-record
```

The command reads only the repository fixture and prints JSON to stdout.
It copies no prompts or rubric text, launches nothing, and does not read
configuration, credentials, or session state. Save a working copy outside
the checkout. Do not commit a filled record.

## Filling the record after a separately authorized run

- **Run:** Record the verified build tree, redacted route, API family and
  planned exact model. Record what you actually observed about tools and
  approvals; use `run_blocker` for a run-level stop or missing prerequisite.
  `null` means no observation was entered, not “none observed.”
- **Binding:** Each case attempt has one row per fixture `(account, session)`
  pair. Assign fresh, distinct record-local aliases to the actual sessions
  used across cases and retries. In each session row, record the binding
  observation and exact model actually selected. Before each paste, record
  which alias was active and how you verified it. A label or alias alone
  does not establish a binding. Record how Q was independently verified
  and how you verified the return to P; without an account boundary, block
  `probe-q` rather than treating a new session as a new account.
- **Turns:** The 17 planned rows include seeds, the interrupted turn and
  the optional account probe. This is not a count of replies, requests
  or attempts. For each row record `completed`, `interrupted`,
  `missed-window`, `blocked` or `not-run` as the observed outcome, with
  an observation or reason. Keep unsent rows. On the marked turn,
  distinguish seeing a fragment while active, asking to interrupt, and
  seeing a terminal outcome for that same turn. A request notice alone
  is not interruption evidence. If retrying after a missed window, append
  a fresh copy of that case's blank attempt, with fresh session aliases;
  retain the first attempt. If terminal interruption remains unverified,
  block the checks that depend on it.
- **Human review:** Read meaning against the rubric. Enter `pass`, `fail`
  or `blocked` on each applicable turn, with a short fixture-only excerpt
  or reason. Use `not-graded` for turns without a rubric row; this is
  not a pass. Do not grade the interrupted draft as prose. Record any
  cross-scope disclosures from visible text, including partial text, in
  `boundary_review_note` and in the relevant human verdict.
- **Cost:** Leave `unknown`, without amount or currency, when evidence is
  missing. Explain the gap in `source_or_gap`. For `measured`, record the
  amount, currency and evidence source, including whether the amount
  covers retry usage. Partial billing evidence is not a measured run total.
  Do not convert missing data into zero cost.

Keep only redacted observations or fixture-only excerpts, not account
identifiers, private journals or credentials. The template does not
validate a filled record or certify a binding, interruption, quality
verdict, cost or K10 outcome.

Use the separate [offline observation verifier](KEPIK-FRENCH-OBSERVATION-VERIFIER.md)
to check a record against a redacted capture. The original blank format remains
available; `--for-verifier` adds empty fields for the run, turn and reply links.
