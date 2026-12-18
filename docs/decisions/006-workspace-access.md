# ADR-006 — Keep the project directory separate from access grants

Implemented on 2026-12-17 for the opt-in Desktop and terminal settings.
[ADR-001](001-project-effects.md) describes the project default.
[ADR-004](004-bounded-exec-proposal.md) describes supervised execution.

## Launch contract

A session has one verified project. Relative file operations, command cwd,
command scratch and relative cited output paths use that project. Changing the file
grant must never select a volume root as the project.

* The standalone daemon starts with effects off. The launcher defaults to
  `project`. A paired Desktop read-only window uses an effects-off daemon
  bound to the selected project. It offers read, list, glob and grep only.
  No folder means no tools.
* `KEPIK_EFFECTS=machine` adds file operations by local absolute path.
  They still use the rooted file walkers, edit preconditions and receipts.
  Reject parent traversal, device paths, link escapes, protected user state
  and absolute requests under a territory lease. Windows uses local fixed
  drives. Linux excludes the standard process and device trees.
* `KEPIK_EXEC_ROOT=machine` requires machine file access and Windows MXC.
  Refuse this combination on other platforms. Mounting the host filesystem
  over Bubblewrap's private mounts would expose daemon state.
* `KEPIK_EXEC_NET=full` separately authorizes network access from commands.
  The default is isolated. Refuse `allow` until an allowlist is enforceable.
  The model cannot change these settings through a tool call.
* An explicit Desktop preference takes priority over an inherited value.
  An automatic chat directory needs an explicit network choice. An explicit
  project may inherit the operator's network setting. A read-only or
  folderless window always sets isolated networking and disables commands.

## Windows policy

The [MXC filesystem policy](https://learn.microsoft.com/en-us/windows/apps/develop/mxc/policy)
keeps the project writable and its Git metadata read-only. For wider
commands, add eligible first-level directories on fixed drives. Skip
reparse points and reserved directories. Grant the runtime paths separately.
Keep the container environment independent of the host profile and PATH.
On a fresh profile, a missing intermediate directory can prevent Windows
from creating the security environment. Deny the first missing component
without creating it. Never retry a failed launch in an unrestricted shell.

Check for hard-linked files in the project before each command. For wider
commands also check the active daemon state, since an alias can exist
elsewhere on the drive. Only metadata is required for these checks.
Their cost scales with those two trees and the top-level directory count.
An inaccessible tree or unsafe link can block a command. Do not change
protected paths concurrently with a running command. These checks do not
provide a snapshot of the disk.

Wider access is a high-trust setting. Other local files, installed software
and sensitive material outside the protected paths may be readable or
writable. Use project mode for untrusted tasks. Shell output evidence
collected through `cited_paths` follows the command grant. Relative paths
stay in the project. Only machine commands can cite absolute files outside
it, within writable local folders in the actual MXC plan. File access alone
never grants command access. Omit citations for read-only commands.

## Reconnection and evidence

Persist the operator's choice before replacing an idle bridge. Retire the
old daemon before opening its journal again. Clear stale permissions while
preserving the conversation, draft and settings page. Verify the protocol,
file posture, command scope, network ceiling and project binding before
accepting the connection. Report the effective scope in
`sandbox.command_root` and `sandbox.network`. A successful handshake does
not certify that an individual command or network destination will work.

The file tests exercise absolute paths, discovery and the durable action,
effect-start and result sequence. On Windows, run the native command tests
with `KEPIK_MXC_REQUIRED=1`. The Desktop integration tests in
`bridge/tests/access.rs` require `KEPIK_DESKTOP_TEST_DAEMON` set to the
built daemon. They use local fixtures and a loopback provider.

## Delegated file access

Pass the parent's existing local file grant to each eligible child. A
read-only assignment can search and read the authorized files. A writing
assignment retains the parent's file scope and uses its own receipts.
Neither assignment gets the process supervisor. Reference aliases remain
weak so the user can revoke them. A territory lease excludes machine file
delegation. Relative paths still refer to the original project.
