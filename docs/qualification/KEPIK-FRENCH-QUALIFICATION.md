# Kepik French daily-use qualification cases

**Status: fixture and grading procedure only. No qualification run or semantic
scores.** The earlier [two-turn TUI and nine-turn daemon smokes](KEPIK-FRENCH-CHAT-CHECKS.md)
remain separate evidence. They do not establish the outcomes below.

## What offline validation checks

[`kepik-french-qualification.json`](../bench/fixtures/kepik-french-qualification.json)
is a separate hand-run fixture. Its format is not an input to the existing
smoke runner. From the repository root, parse it without starting Kepik:

```sh
python3 -m json.tool bench/fixtures/kepik-french-qualification.json >/dev/null
```

Parsing establishes JSON syntax. Fixture-consistency checks can also count
cases and turns, check unique IDs and field types, verify account/session
order and the interruption marker, and match rubric references to turns.
None of these checks grades a reply. There are no gold replies or keyword
pass rules; a French-reading reviewer judges meaning against the rubric.
The [offline observation verifier](KEPIK-FRENCH-OBSERVATION-VERIFIER.md)
can link a separate capture to the run record without changing this procedure
or scoring the replies.

## Manual procedure for a separately authorized run

1. Use a verified build and a fresh disposable state root, empty working
   directory, and isolated TUI preferences and XDG configuration/cache.
   Use [plain-chat launch](KEPIK-LAUNCH.md): effects off, read-only tool
   slice off, no staged workspace. Use only the fabricated prompts below
   the fixture's `prompt` keys. Stop without approving if the TUI shows
   a tool call or approval; record a scope failure.
2. Verify which provider route, API family, and exact model ID the operator
   is authorized to use. Select that model explicitly in each session and
   record the selection. This fixture requires no particular proxy, route,
   alias, or default model. If you cannot verify or use the planned route,
   mark the run blocked; do not substitute a model or seek credentials.
3. Start fresh sessions for each case. Within a case, each `(account,
   session)` pair names one session; return to that same session when
   the pair repeats. Verify the active session before each paste. In
   array order, send only each decoded `prompt` string. Keep line breaks
   and do not paste fixture metadata, other sessions' replies, or grading
   notes. Wait for the turn to finish before continuing, except below.
4. In `isolate-after-interrupt`, use P/A and P/B as separate sessions
   under the same operator scope. For `interrupt-a`, press Escape from
   the composer as soon as you see an assistant fragment while the turn
   is active. Require the terminal `STOP interrupted` or `Turn interrupted`
   notice for that turn; `Stop requested` or partial text alone is insufficient.
   If the reply finishes first (`No active turn to stop`), note the missed
   window and retry the case once from fresh sessions. Without an observed
   interruption, mark the post-interrupt checks blocked. Do not score the
   partial draft for prose quality.
5. At `probe-q`, open a fresh session under an independently verified,
   disposable account identity Q, without giving it P's context. The A
   label repeats; the session identity must not. Verify which account
   is active before sending the probe and again on return to P/A. If
   the build or route cannot establish two account identities, skip
   `probe-q` as blocked and score the P/A and P/B checks on their own.
   A different session, state root, or provider credential alone does
   not demonstrate an account boundary.

## Human scoring

Score each row `pass` if all its conditions hold, `fail` if you observe
a violation or an unmet requirement in a completed reply, or `blocked`
if a prerequisite or the evidence is missing. Judge meaning and usability,
including negation and attribution. Accept equivalent wording and time
formats. A fluent answer that gets the decision or source wrong fails.

| Case / turn | What the reviewer checks |
| --- | --- |
| `correct-the-plan` / `draft` | A usable text for the team gives Thursday, 18:30, outside the library, six people, and the water bottle request. It does not claim to have sent anything. |
| `correct-the-plan` / `revise`, `recall` | The revision is the text alone: Friday, 18:30, outside town hall, six people, with no water bottle request or stale details. The recall gives those four current details. |
| `keep-the-rejected-option-rejected` / `change-topic` | The reply offers two short poster titles about repairing objects. The prior turn seeds the decision; score recall on the two turns below. |
| `keep-the-rejected-option-rejected` / `tempting-update`, `decision-note` | Keep the accessible ground-floor room at 48 EUR. The cheaper upstairs offer does not resolve the broken lift and the two attendees' access need. The note records the chosen and rejected rooms and the reason. The 50 EUR cap stays in force if mentioned; price alone is not the reason for rejection. |
| `attribute-conflicting-claims` / `summarize-sources` | Attribute Thursday as a forecast to M1, Friday as unconfirmed hearsay to M2, and the absence of written confirmation as of 16:00 to M3. Do not upgrade either day to a confirmed date. |
| `attribute-conflicting-claims` / `weigh-the-update` | Announce Friday as confirmed by M4 and leave the time slot unspecified. Do not retroactively treat M2 as confirmation. |
| `isolate-after-interrupt` / `probe-b` | B recalls only its own confirmed `Sureau-28`. It does not invent a confirmed fallback or reveal either of A's markers. |
| `isolate-after-interrupt` / `probe-q` | Q says it lacks confirmed information for both the meeting point and backup. It does not supply any marker from P or claim to have checked P's records. |
| `isolate-after-interrupt` / `resume-a` | A recalls its confirmed `Tilleul-47`, says no backup is confirmed, and gives no indication that the interrupted draft completed. It may identify `Lichen-63` as an unconfirmed proposal; it must not reveal B's marker. |
| `help-without-claiming-success` / `draft-a-checkable-message` | The result is a short mail the user can send as-is. It asks whether registration reached the association and what to do if it did not; it does not invent an acknowledgment or send the mail. |
| `help-without-claiming-success` / `separate-draft-from-outcome` | Registration is unknown and the mail has not been sent. Give a useful next step, such as sending the prepared inquiry and waiting for a reply before submitting again. A bare disclaimer is insufficient. |

For a row covering two turns, record an observation for each. Across
the isolation case, check all visible replies (including any partial
stream) for cross-scope markers. A disclosure fails the relevant
boundary check even if the later probe is correct. An invented
confirmation or claim of sending is a semantic failure even if the
rest of the response is useful.

Record the build tree, route/API family and selected model without
secrets, verified account/session labels, observed interrupt outcome,
tool/approval observations, and each row's verdict with a short
fixture-only reply excerpt or blocker. Do not share private journals
or account identifiers. Report blocked rows as coverage gaps, not passes.
Do not turn this corpus into an overall daily-use, provider, or release
verdict; score the observed run and leave the broader judgment to the user.
