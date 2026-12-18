<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/banner-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/banner-light.svg" />
    <img alt="Kepik" src="docs/assets/banner-dark.svg" width="680" />
  </picture>
</p>

# Kepik

A personal agent harness written in Rust — daemon-first, journaled, receipt-verified, anti-slop, with a Material 3 Expressive terminal client for **Windows** and **Linux / WSL**.

**[Windows x64 previews on GitHub](https://github.com/dy2is/kepik/releases)** · Download the standalone **KepikSetup.exe** from a new preview. Older previews through build 4 require the full ZIP. Previews have GitHub provenance and no Windows publisher signature. [Verification and installation](release/README.md)

## Highlights

- **[Desktop preview](docs/DESKTOP.md)** for Windows and graphical Linux / WSL. Run `kepik-desktop .` to ask questions, edit files and inspect tool results in the same conversation.
- **Root-confined tools (Linux & Windows):** `read`, `write`, `edit`, `glob`, `grep`, `list_dir` with native OS containment (Linux `openat2`/dir-fd + Windows NTFS reparse-point/verbatim/ADS/DOS-device guards), plus isolated `exec` via Bubblewrap on Linux and Microsoft Execution Containers on compatible Windows hosts.
- **Anti-slop & honest completion:** Engine-owned `ChangeSet`, `CheckRunner`, deterministic receipt-bound `CompletionHonestyGate` (0 extra model tokens), mid-turn objective reconciliation, and calibrated advisory craft checks.
- **Anti-bloat MCP Streamable HTTP:** Configure servers in `~/.kepik/mcp.json`; Kepik exposes only 2 compact meta-tools (`mcp_search` + `mcp_call`) so dozens of remote MCP tools never bloat the prompt.
- **Direct providers or local proxy:** First-party OpenAI Responses (`OPENAI_API_KEY`), Google Gemini (`GEMINI_API_KEY`), and Anthropic Messages (`ANTHROPIC_API_KEY`), or any OpenAI-compatible proxy via `KEPIK_BASE_URL`.
- **Fast M3E TUI:** TrueColor Windows 11 native accent/theme support, Linux Matugen support, sub-millisecond frame rendering, per-card click expand/collapse, and 33/33 live slash commands.

## Workspace Layout

```text
crates/
  kepik-types/     Portable wire frames, RPC/event/subagent contracts
  kepik-core/      Engine, providers, tools/sandbox/MCP/receipts, journal, memory spine, quality core
  kepik-daemon/    Local WebSocket server (127.0.0.1:8791) and session actors
  kepik-tui/       Daemon-only Material 3 Expressive terminal client
  kepik-desktop/   Native graphical project client with its own local daemon
  kepik-cli/       `kepik` CLI launcher, doctor, quality reporting, and atomic local install/rollback
  kepik-devtools/  Non-product hygiene, offline R1 lab, PTY benchmark, and verification tooling
docs/              Roadmap, verified status, architecture, ADRs, and anti-slop research corpus
fixtures/          Deterministic context/memory unit-test fixtures
bench/             Offline chat & provider compatibility fixtures
release/           Build-time protocol and schema contract (`versions.conf`)
```

## Quick Start

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --locked --no-fail-fast
cargo build --workspace --release --locked
```

Install locally with SHA-256 verification and atomic rollback:

```bash
./target/release/kepik install local --from ./target/release
```

Then inside any project directory, simply run:

```bash
kepik
```

## Settings and accounts

Press **F2** or enter `/settings` to change appearance and agent limits.
Use `/connect` to sign in, add a key, or choose a provider and model.
Choose [Add custom provider](docs/SETTINGS.md#custom-providers) to review
a Chat Completions catalog, manage several keys and see model capabilities.
See [Settings and provider accounts](docs/SETTINGS.md) for billing, supported
providers, keyboard shortcuts and encrypted storage on Windows and WSL.

## Turn budgets

A parent turn defaults to 120 model steps, including the final answer. A step
can request several tools together. Set `KEPIK_MAX_STEPS` to a positive integer
before starting the daemon to change the limit. A child uses its own spawn
budget (50 steps by default, configurable from 5 to 120). Request and time
limits still apply. When a budget runs out, Kepik records the completed tool
results and stops before the next request. Repeating an identical effect can
stop the turn earlier.

### Following subagents in Desktop

Select an active agent above the conversation or click its `spawn` row.
The read-only thread shows its assignment, tools, results, messages and
any public reasoning summaries supplied by the provider. Press **Esc** to
return with the parent draft intact. Expand the parent in the sidebar to
revisit earlier agents. Opening a thread makes no model request.

On connections with tool support, Desktop enables delegation by default.
Set `KEPIK_SUBAGENTS=off` to disable it. Up to four adjacent read-only
delegations can run together. Each participant can send up to four public
notes of 1,024 characters each to live peers in its group. A queued note
may go unread if the recipient stops. Agents with write access run in
sequence. Each agent's model requests count toward provider usage.

### Native Windows commands

Start Kepik in a local project with `kepik launch` or `kepik-desktop .`.
The daemon checks [Microsoft Execution Containers](https://learn.microsoft.com/windows/apps/develop/mxc/)
at startup. On compatible Windows 11 hosts, the default project mode offers offline
Windows PowerShell without an administrator setup, WSL, or a Codex account.
Check `sandbox.kind = windows_mxc` and `sandbox.available` in the daemon
capabilities. Other hosts retain the six workspace tools. A failed launch
never retries in a host shell. Read-only and staged sessions cannot run commands.

Commands have private temporary storage for each run. By default the project is
writable, Git metadata is read-only, and Kepik state, other projects and host
loopback are off limits. Windows runtime files and recognized Git, Node.js,
Python, PowerShell and .NET installations can be read. Host PATH, profile
scripts and credentials are not inherited. Keep secrets out of the selected
project. Windows may expose the existence of a known path even when access
to its contents and directory listing are blocked. The SDK has its own [Windows diagnostic events](https://github.com/microsoft/mxc/blob/main/docs/telemetry.md)
independent of the command's network policy.

Use a dedicated local directory. A preflight walks the tree before each
command and refuses hard-linked files, including dependency caches using
hard links. Avoid concurrent external changes to the tree during execution.
A large checkout can take longer to check. Use a copy with ordinary files if
necessary. Network shares cannot serve as project roots.

**Settings → Project and tools → Access and sandbox** controls file scope,
command scope and networking separately. The Windows command sandbox can use
the network when explicitly enabled. The terminal equivalents are
`kepik launch --machine` for broader file access, `KEPIK_EXEC_ROOT=machine`
for broader Windows command access in that mode, and `KEPIK_EXEC_NET=full`
for networking. See [the access matrix](docs/SETTINGS.md#desktop-file-and-command-access)
before widening permissions.

Project commands stop on unhandled errors. In Windows PowerShell 5.1,
Kepik checks native exit status at statement boundaries before a later
program can replace it. To handle an expected nonzero status, check
`$LASTEXITCODE` or `$?` immediately and return the intended exit code.
On Linux, project commands use Bash with `-e -o pipefail`. Use a conditional
for an expected nonzero exit. These checks do not inspect stderr or reach
inside a child program. Run unrelated diagnostics as separate calls.

The default context keeps a short list of failed commands from the current
turn. An unrelated check cannot clear a failure. A matching retry can clear
it after a clean exit with no file checks requested or all checks confirmed.
Desktop links back to the original output during the turn and after the
reply. These links never run commands. A failed experiment can coexist with
a working alternative. An exit code alone cannot establish task completion.

Project commands store tool data in a project-local home directory
(`.kepik-home-windows` or `.kepik-home-linux`) when a program saves it.
Keep that directory out of version control. It contains ordinary, untrusted
workspace files. Host profile scripts and credentials remain unavailable.
The sandbox never adds writable project folders to PATH. Use an explicit
path to run a project-local executable.

Offline installs need compatible local packages and their dependencies.
For example, prepare wheels from a trusted source on a connected machine
with `python -m pip download --only-binary=:all: -d wheelhouse -r requirements.txt`.
Place the directory in the project. In a Windows project command, use
`python -m pip install --no-index --find-links=wheelhouse -r requirements.txt`.
Python can reuse its per-user packages on subsequent commands. For managed
Linux interpreters, use a project virtual environment or an explicit
`--target` directory and include that directory in your import path.

`read` and `grep` decode text by content, independent of the file extension.
They handle UTF-8, marked UTF-16 and UTF-32, and recognize some unmarked
wide text and common legacy encodings. Unmarked text can be ambiguous.
The preview reports non-UTF-8 encodings. Edits still require UTF-8.

To require all integration checks on a supported Windows host, set
`$env:KEPIK_MXC_REQUIRED='1'` and run
`cargo test --locked -p kepik-core --test windows_exec -- --test-threads=1`.

## Documentation

- [`CLAUDE.md`](CLAUDE.md) — project constitution (single source of truth)
- [`docs/ROADMAP.md`](docs/ROADMAP.md) — active 3-block execution plan
- [`docs/STATUS.md`](docs/STATUS.md) — verified current capabilities & test evidence
- [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) — codebase & runtime map
- [`docs/README.md`](docs/README.md) — full documentation index

## License & Attribution

Licensed under the **GNU Affero General Public License v3.0 or later (`AGPL-3.0-or-later`)**.
See [`LICENSE`](LICENSE) and [`NOTICE`](NOTICE). Any redistribution, derivative work, or network deployment must retain attribution to **dy2is** (`https://github.com/dy2is/kepik`).
