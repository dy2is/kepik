# Launching Kepik

`kepik launch` is the one-command entry point that validates configuration, starts `kepik-daemon` on loopback, waits for readiness, attaches `kepik-tui`, and tears down the daemon cleanly when the TUI exits.

## Effects Postures

| Mode | Command | Behavior |
|---|---|---|
| **Project (default)** | `kepik launch` (or `--project`) | Grants approval-free, journaled `read`, `write`, and `edit` confined strictly to the current launch directory. Sub-agents (`mode=rw`) inherit the exact same grant. Refuses `exec`, network, paths outside the project, and any overlap with `KEPIK_HOME`. |
| **Staged (manual approval)** | `kepik launch --staged <empty-dir>` | Confines `write`/`edit` to a dedicated disposable workspace and requires a separate manual approval for every mutation. |
| **Read-only** | `kepik launch --read-only` | Enables `read` only (`KEPIK_EFFECTS=off`); no file mutations allowed. |

> **Raw daemon safety:** Starting `kepik-daemon` directly without `kepik launch` defaults to `KEPIK_EFFECTS=off`. `KEPIK_EFFECTS=on` is always refused at startup.

## Common Commands

```bash
# Preview the exact launch plan without starting processes or leaking secrets
kepik launch --dry-run

# Launch in the current project directory (project posture by default)
kepik launch

# Launch read-only
kepik launch --read-only

# Launch with per-write approval inside a disposable directory
kepik launch --staged /var/tmp/kepik-sandbox

# Inspect effective configuration and health without mutating state
kepik status
kepik doctor --json
```

## Key Environment Variables

- `KEPIK_HOME`: daemon state directory (default `~/.kepik`; legacy `~/.kern` is always refused).
- `KEPIK_DAEMON_BIND`: loopback address (default `127.0.0.1:8791`).
- `KEPIK_BASE_URL`, `KEPIK_API_KEY`, `KEPIK_MODEL`, `KEPIK_PROTOCOL`: provider routing.
- `KEPIK_SUBAGENTS=1`: enable nested sub-agent execution (`spawn` tool).
- `KEPIK_CONTEXT_SPINE=0`: disable the context/memory spine (ON by default).
- `KEPIK_REVIEW=on`: enable optional completion review (OFF by default).

## Platform Note

Filesystem containment for `read`/`write`/`edit` currently requires Linux (or WSL2 on Windows). Native Windows containment is tracked in Block 1 of [`docs/ROADMAP.md`](../ROADMAP.md).
