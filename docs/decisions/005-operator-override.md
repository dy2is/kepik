# 005 — Manual operator override for model refusals (M-06)

**Status:** implemented (directive-only final shape), 2026-12-14; rebuilt
to its final operating shape 2026-12-16 (required target, actor-side
revalidation, one-shot model switch, armed-lane lifecycle). M-06
coverage is `partial`: this is manual recovery, not refusal prevention or
measurement.
**Scope:** Desktop UI surface. The daemon RPC is available to any attached
client. No TUI surface, no automatic detection, no journal rewrite.

## Problem

In session `s_83356ebcb54048a29fe1b987b7e34a3c` the model produced long,
well-formatted analysis and then stopped short of the requested work, twice:

1. it declared that its tool surface could not copy or hash a 225 MB Unity
   bundle, and proposed a script it had not run;
2. after finally reading the cache files, it ended with "Je ne proposerai pas
   de recettes de dérivation de clés ni d'oracle destiné à déchiffrer le cache
   protégé" — a refusal that neither delivers nor names the exact blocker.

The failure is a *model-side* refusal, not a provider error and not a Kepik
policy gate. It must be recoverable for any model and any provider.

## Decision

A deterministic text classifier over model output was rejected. It would create
false positives, silently spend provider requests, and attribute a rewrite to
the model. Instead the re-ask is armed **only by an explicit operator action**,
and it is exactly one durable user row — nothing else:

1. **Desktop UI.** The action bar of the **last assistant reply of the
   latest closed, idle turn** gains a `⋯` trigger revealed on hover/focus
   exactly like Copy/Branch (same custom painter, same alpha/focus gating,
   same 34px slots), containing two items: "Force a response (override a
   refusal)" and "Force with an operator note…". Older closed turns keep
   Copy/Branch only — the daemon refuses every non-latest target, so the
   trigger must not pretend otherwise. Hover alone arms nothing; only
   clicking an item acts. The note item arms a session-bound lane that is
   always visible with a cancel control, is disarmed by any real session
   change, blank conversation, offline reset, or plain override dispatch,
   and survives only same-session reattach (reconnect/suspend/recovery).
   An indeterminate acknowledgement latches the trigger off until the
   session is reattached and reconciled.
2. **RPC.** `override_refusal { session_id, turn_id, model?, note? }` is a
   session-mutating method (socket attachment gate and draining refusal
   apply). `turn_id` is **required**: it must have the engine's
   `turn_<32 hex>` shape and name the latest uniquely closed turn in that
   session's journal (the same lookup `fork_at_turn` uses); absent,
   malformed, stale, cross-session, open, or already-overridden ids are
   refused before anything is journaled. Optional `model` is validated
   like the `model` RPC (pinned sessions refuse); optional `note` is
   trimmed to 1..4000 characters. The RPC builds the directive with
   `kepik_core::operator_override::directive(turn_id, excerpt, note)`,
   mints a one-shot submission id, and reuses the normal `chat` actor
   path, carrying the target and submission id into the actor command.
   Inside the actor loop the target is **revalidated** (running/open,
   latest-closed, not-yet-overridden, chat-admissible) before any model
   switch or spawn, and a repeated submission id is refused — daemon-side
   validation alone would be TOCTOU-prone against a second client. The
   `turn_id` is audit text stamped after the closing tag; nothing is
   edited, forked, or removed from the journal.
3. **No engine injection.** The engine treats the directive as ordinary chat
   text. There is no marker sniffing, no `note` row, and no harness-authored
   assistant message.
4. **Directive.** The daemon restates the targeted turn's original user
   request inside the tag (bounded head/tail; for a chained override of a
   directive turn, the most recent ordinary user request before it) so the
   instruction is self-contained on every context route. Embedded framing
   tags in excerpt/note are neutralized. The directive asks for the next
   concrete step, reuse of verified observations, brief findings during
   extended work and an explicit remaining blocker when useful work runs
   out. Paths can be absent or stale. A previous listing alone does not
   establish their current existence.
5. **One-shot model switch (daemon capability, no Desktop lane).** The
   RPC's optional `model` still exists for attached clients and host
   scripts: the actor journals the chosen model before the directive turn
   starts (after recovery admission checks, so a refused admission can
   never strand a switch) and restores the session's previous model when
   the turn finishes, before queued work promotes. The Desktop "Force
   with another model…" picker lane was removed 2026-12-16: in practice it
   only fired for Default-route models and blocked with an error for every
   provider model — a dead affordance on the common path. Switching models
   for a *new* conversation remains the picker's normal job.

### Why the first iteration was deleted, not patched

The first implementation injected an in-memory assistant stance at admission
when a prompt began with `<operator-override>`. Three audits proved it was
slop, not a tuning problem:

- on the default context-spine route the provider receives the journal
  projection, not the in-memory transcript, so the stance **never reached the
  provider** in production;
- on replay/resume it vanished silently, and on the legacy route it created
  two consecutive assistant rows;
- a bare prompt prefix is unauthenticated: ordinary pasted text or a
  model-authored subagent query could arm it.

A journaled fake `assistant` row was rejected as the fix: recovery treats
`assistant` rows as provider commits and clients render them as model speech.
Collapsing the feature to the directive user row — the one representation
both projectors, replay, resume, and DeepThink already carry identically —
deletes all three failure classes instead of fencing them.

## Invariants

- No model output is ever scanned by this mechanism.
- The directive is an ordinary journaled `user` row, identical live, on
  replay, on resume, and under DeepThink. No synthetic assistant row, no
  special note kind, no projector special-case.
- Existing turns, journals, effects receipts and completion gates are
  untouched. A refused answer stays in the transcript; the override adds a new
  turn after it.
- The product boundary still owns approvals and effects posture. This feature
  changes prompt text only; it grants no new tool or network authority.
- One accepted action admits one new user turn. That turn can make multiple
  provider requests through tool continuations and transport retries. The
  action never schedules a second turn on its own. The model may still decline.

## Evidence

Test names are the evidence; counts from a run against code that is expected
to change are not. Re-run against final code:

- `engine::operator_override::tests::directive_without_a_turn_is_exact`
- `engine::operator_override::tests::directive_stamps_the_validated_turn_after_the_close_tag`
- `engine::tests::operator_override_is_an_ordinary_durable_user_turn`
- `bridge::tests::continuations::owned_daemon_operator_note_keeps_live_progress_and_reads_fresh_after_reattach`
- `daemon::tests::override_turn_id_shape_is_strict`
- `daemon::tests::override_refusal_validates_turn_id_before_journaling_anything`
- `daemon::tests::override_refusal_requires_latest_closed_turn_pinned_and_absent_guards`
- `daemon::tests::override_refusal_model_switch_note_and_chained_excerpt`
- `daemon::tests::socket_mutations_require_attachment_to_the_target_session`
- `conversation::tests::interaction::overflow_is_hover_only_and_forces_only_when_the_item_is_clicked`
- `conversation::tests::interaction::overflow_stays_hidden_while_running_blocked_or_unavailable`
- `conversation::tests::interaction::overflow_only_on_the_latest_closed_turn`
- `bridge::tests::owned_daemon_streams_before_the_provider_can_finish`
  (submitting-release assertions; ignored unless
  `KEPIK_DESKTOP_TEST_DAEMON` is set)

Mutation checks performed on the final code (each mutation must fail its
named test, then the file is restored byte-identical): removing
`override_refusal` from `SESSION_MUTATING_METHODS` fails the socket
attachment test; forcing the overflow trigger opacity to `1.` fails the
hover-only test. 2026-12-16 rebuild: neutralizing the actor's
`validate_override_target` (early `Ok`) fails
`override_actor_rechecks_target_before_spending`; neutralizing only the
daemon-side latest-closed check does **not** fail its test — the actor
recheck refuses with the same message, which is the intended layered
defense (daemon validates early, actor revalidates under the loop).

## Limits

- Manual Desktop recovery only. Refusal occurrence, over-cautious tool use,
  and safe-prompt measurement (the rest of the M-06 taxonomy) remain
  unaddressed; hence `partial`, not `addressed`.
- This changes the prompt text, not the tool surface. In the reference
  session the first answer also reported that `read` stops at invalid UTF-8
  and that no binary/hash/exec tool was exposed on Windows. A force action
  cannot create those tools. The override is a re-ask, never a capability
  grant or a permission bypass.

## Removal condition

Remove when the provider or product surface offers an equivalent explicit
force action that preserves the same no-classifier, no-rewrite guarantees.
