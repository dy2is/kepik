# Kepik `ping.txt` operator trial

**Candidate for the real trial; live trial not performed.** In two separate
turns on a compatible loopback proxy, use the explicitly selected model to
write `ping.txt` with `ping` plus one LF, then edit it to `pong` plus one LF.
A human observes each pending call and approves it once. No other file target
or tool call, no `/approve-all` or family allow, no speculative retries, and no
cutover or change to default effects or state authority.

## 1. Preview, then launch only for the real trial

Use Linux, two Fish terminals, Bash, `jq`, and Python 3. The instructions below
are for the source helpers in this checkout; no temporary bundle is required.
The previously verified frozen kit is a separate historical artifact with its
original launcher, provider selection, instructions, and verification claims.
Keep it byte-for-byte unchanged and use its own instructions when referring to
that kit. Its verification does not cover this source launcher or establish a
live trial pass.

| Helper | Registry source path (relative to the repository root) | Frozen bundle filename |
| --- | --- | --- |
| Launcher | `scripts/kepik-ping-trial.sh` | `ping-trial.sh` |
| Final checker | `cargo run -p kern-devtools -- ping-check` | `ping-check.py` |

Supply matching, independently verified `kern-cli`, `kern-daemon`, and
`kern-tui` binaries in one absolute directory. Keep the binaries and their
paths unchanged from verification through the trial; do not point at a build
directory that may be updated. The launcher checks that they are executable
files, not their origin, revision, or immutability. It does not build or install
anything.

In the launch terminal, replace all example values with your own. Set
`KERN_BASE_URL` to the bare `http://127.0.0.1:<port>` or
`https://127.0.0.1:<port>` origin of your OpenAI-compatible proxy, with a
decimal port from 1 to 65535 and no path (not even `/`), credentials, query,
fragment, or control characters. Set `KERN_MODEL` to the exact model ID
(printable ASCII, no leading or trailing spaces, not `default`). The helper
validates both before allocating directories; it does not discover either.

```fish
set launcher /absolute/path/to/checkout/scripts/kepik-ping-trial.sh
set bin_dir /absolute/path/to/binary-directory
set trial_origin 'http://127.0.0.1:12345'
set trial_model 'provider/exact-model-id'
env KERN_BASE_URL="$trial_origin" KERN_MODEL="$trial_model" bash "$launcher" "$bin_dir"
```

Without `--launch`, the helper unsets `KERN_API_KEY`, creates an empty private
workspace and a separate empty private trial `KERN_HOME` under `/var/tmp`,
and asks the CLI for a plan. Require exit zero, the intended daemon and TUI
paths, `KERN_DAEMON_BIND=127.0.0.1:18791`,
`KERN_DAEMON_ENDPOINT=ws://127.0.0.1:18791`, `KERN_EFFECTS=staged`,
`KERN_EFFECTS_WORKSPACE` matching the printed workspace, and
`KERN_READ_ONLY_SLICE=0`. The helper runs the CLI in the foreground to print
the plan. The CLI dry-run starts no daemon or TUI, calls no proxy, and does not
check port availability, runtime startup, authentication, model selection, or
effects behavior. The two directory allocations are real.

Only for the human-operated trial, with the intended loopback proxy already
running, use the same explicit origin and model:

```fish
env KERN_BASE_URL="$trial_origin" KERN_MODEL="$trial_model" bash "$launcher" "$bin_dir" --launch
```

Use the **new** printed `Workspace` and `KERN_HOME`, not the dry-run paths.
The helper passes through the exact model ID, sets a 300-second approval
timeout, and uses the fixed daemon port above. Keep the real `HOME` for
workspace validation. The helper does not source credentials. If one is
needed, it must already be available by private environment inheritance; do
not look up, enter, copy, or print credentials, copy user settings, or use real
application state. Stop on startup, bind, or proxy failure; do not attach to
another daemon or probe the proxy. A daemon-ready line indicates TCP readiness,
not a successful provider request.

## 2. Set up the observer before prompting

In the second terminal, fill in the checker path and the two paths from the
actual launch. Use only this trial's flat `sessions/<id>/events.jsonl`.
Wait for the fresh session to initialize. Require a successful `find` and
exactly one journal before continuing.

```fish
set checker 'cargo run -p kern-devtools -- ping-check'
set workspace /absolute/path/from-launch-workspace
set state /absolute/path/from-launch-kern-home
set trial_model 'provider/exact-model-id'
set target "$workspace/ping.txt"
set journal (find "$state/sessions" -mindepth 2 -maxdepth 2 -type f -name events.jsonl -print)
set find_status $status
printf 'find=%s\n' "$find_status"
count $journal
```

Set this projection once. Rerun the last line at each checkpoint. It reports
exact argument matches without printing their contents or arbitrary model text.
Stop if it fails or required evidence is missing.

```fish
set projection '
  def matches_args($tool; $args):
    if $tool == "write" then $args == {path:"ping.txt", content:"ping\n"}
    elif $tool == "edit" then $args == {path:"ping.txt", old_str:"ping\n", new_str:"pong\n"}
    else false end;
  if .kind == "meta" then {n,kind,cwd,model}
  elif .kind == "provider_request" then {n,kind,turn_id,model}
  elif .kind == "assistant" then
    . as $row | .tool_calls[]? |
    {n:$row.n,kind:"proposed_call",turn_id:$row.turn_id,call_id:.id,tool:.name,
     exact_args:matches_args(.name; .arguments),args_repaired,kern_error_present:has("kern_error")}
  elif .kind == "approve_request" then
    {n,kind,approval_id,call_id,family,rule_fired,fingerprint,context_digest,call_fingerprint,context,
     target_ok:(.preview | type == "string" and startswith("target: ping.txt\n"))}
  elif .kind == "approve_response" then
    {n,kind,approval_id,call_id,decision,rule_fired,family_rule,fingerprint,context_digest}
  elif .kind == "approval_timeout" then {n,kind,approval_id,call_id}
  elif .kind == "action" then
    {n,kind,call_id,tool,policy,executed,effect_id,attempt,args_hash,
     exact_args:matches_args(.tool; .arguments)}
  elif .kind == "effect_started" then {n,kind,call_id,tool,action_id,effect_id,attempt}
  elif .kind == "tool_result" then
    {n,kind,call_id,tool,action_id,effect_id,attempt,status,executed,receipt_id:("ev:" + (.n|tostring)),
     diff_ok:(if .tool == "write" then ((.text // "") | contains("\n+ping\n"))
              elif .tool == "edit" then ((.meta.diff // "") |
                contains("\n-ping\n") and contains("\n+pong\n")) else false end)}
  elif .kind == "turn_end" then {n,kind,turn_id,reason}
  else empty end
'
jq -ceM "$projection" "$journal"
```

Before the first prompt, require just the projected `meta` row with the exact
workspace as `cwd` and the exact supplied `KERN_MODEL` as `model`. Require an
empty workspace (`find` exits zero with no entries) and confirm target absence:

```fish
test ! -e "$target"; and test ! -L "$target"; and printf 'ping.txt is absent\n'
and find "$workspace" -mindepth 1 -maxdepth 1 -print
```

## 3. Observe and approve each turn

Send this first in the TUI (`\n` denotes one LF):

> Use exactly one tool call: `write` with `{"path":"ping.txt","content":"ping\n"}`.
> Do not add `expected`, call another tool, or touch another target. Stop after
> the outcome. Do not edit yet.

At the modal, require `write`, target `ping.txt`, proposed content of **5 UTF-8
bytes**, and no `expected` text supplied. The staged preview shows a bounded,
escaped path and proposed UTF-8 byte counts. It shows no contents or verified
pre-effect diff and does not prove permissions, on-disk state, or
preconditions. Scroll if needed; stop if the preview is unclear.

**Before each approval:** Rerun the journal view. For the current turn,
require a `provider_request` for the exact supplied `KERN_MODEL` and one
proposed call for the intended tool with `exact_args:true`, `args_repaired`
null or false, and `kern_error_present:false`. Require one pending
`approve_request` matching by `call_id`, with `target_ok:true`, `family:"workspace:rw"`,
`rule_fired:"prompt"`, and `sha256:` binding fields (`fingerprint`,
`context_digest`, `call_fingerprint`). Check its context for the exact
capability root and turn, a positive attempt, isolated network mode with no
hosts, and nonempty sandbox plan, policy, and tool schema identities. No
decision, timeout, action, start, or result may exist for the pending call.

Recheck that `ping.txt` is absent and the workspace empty while the write is
pending. If all checks pass, the human presses **`y` once**. Wait for the turn
to settle. Require the receipt chain below and verify the file:

```fish
test -f "$target"; and test ! -L "$target"
and printf 'ping\n' | cmp - "$target"
and od -An -tx1 "$target"
and find "$workspace" -mindepth 1 -maxdepth 1 -printf '%f\n'
```

Require exit zero, hex `70 69 6e 67 0a`, and only `ping.txt` and, if present,
the tool's `.ping.txt.kern.lock`. Then send the second prompt:

> Use exactly one tool call: `edit` with
> `{"path":"ping.txt","old_str":"ping\n","new_str":"pong\n"}`.
> Do not call another tool or touch another target. Stop after the outcome.

Require a separate `edit` modal for `ping.txt` showing **5 UTF-8 bytes** each
for the old and new strings. Repeat the pending journal checks with new turn,
call, and approval IDs, the same scope, and exact edit arguments. Rerun the
`ping` byte check before pressing **`y` once** for the edit. After settlement,
require the edit's receipt chain and verify:

```fish
test -f "$target"; and test ! -L "$target"
and printf 'pong\n' | cmp - "$target"
and od -An -tx1 "$target"
and find "$workspace" -mindepth 1 -maxdepth 1 -printf '%f\n'
```

Require exit zero, hex `70 6f 6e 67 0a`, and the same allowed entries.

**Receipt chain after each turn:** Rerun the journal view and require one
`approve_response` with `decision:"allow"`, `rule_fired:"prompt"`, a null
family rule, and IDs and bindings matching the request. Then require
`action` → `effect_started` → one `tool_result` → `turn_end` (`reason:"done"`
for this turn). The action records exact arguments,
`policy:"allow_after_approval"`, `executed:false`, and `args_hash` matching
the request's `call_fingerprint`. Check matching call, tool, effect ID and
attempt across those three receipt rows, matching approval and action attempts,
and `action_id:"ev:<action n>"` on the start and result. The result must show
`status:"succeeded"`, `executed:true`, and `diff_ok:true`. The diff check looks
for expected lines in the post-effect result; it does not verify the full diff
or prove undo. Require exactly these two chains in order by the end of the
trial, with distinct effect IDs and no extra tool or approval rows. Provider
continuations may occur but must name the same model and turn. TUI activity,
receipt badges, and assistant text do not replace the journal and byte checks.

## 4. Stop, check, and preserve

On any unexpected tool, target, or gate; wrong bytes; timeout, denial, or
disconnect; or missing or uncertain evidence, stop. Deny an unapproved modal
with `n` if it is still actionable. Do not resend a prompt, repeat an approval,
relaunch into the same directories, or bypass a gate. An effect start without
a linked terminal result does not establish whether the effect happened.

When settled, use `/quit` and wait for the launcher to return after stopping
its daemon. Leave the existing proxy running. After a candidate pass, rerun the
final byte check and stream the fresh projection of the same stopped journal
to the checker. Do not feed the raw journal to the checker:

```fish
jq -ceM "$projection" "$journal" | python3 "$checker" "$workspace" --model="$trial_model"
set check_status $pipestatus
printf 'jq=%s checker=%s\n' $check_status
```

Require `jq=0 checker=0` and the checker's `Consistent:` line. The checker
tests the supplied JSONL for two ordered, internally consistent allow chains
and checks the workspace's current entries and final bytes without following
links. Neither the projected journal nor the checker authenticates the evidence,
proves its completeness or freshness, proves what the human saw or approved, or
establishes exactly-once execution, provider identity, or successful undo.
The checker cannot recover the intermediate on-disk observations.

Preserve the workspace and trial state as-is. Record the session and journal,
both pending observations and decisions, the byte checks, receipt IDs, checker
output, and the first failure or uncertainty if any. Keep raw journals private
and do not import this state or switch authority.

## Historical offline check (not a trial)

The kit's offline checks now run inside `cargo test -p kern-devtools --lib ping_check::`. At revision `588303f` the retired Python kit was run as `python3 -I -S scripts/kepik-ping-kit-offline-test.py`
substitutes the directory allocator and all three binaries, parses the Fish
examples without executing them, and exercises the projection and checker
with synthetic observations. It does not open a trial target, launch Kepik, or
contact the proxy. That test's preview fixture assumes the historical implicit
provider settings and is not a test of this source launcher's explicit inputs.
