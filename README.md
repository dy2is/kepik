<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/banner-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/banner-light.svg" />
    <img alt="Kepik" src="docs/assets/banner-dark.svg" width="680" />
  </picture>
</p>

<p align="center">
  A fast, local-first AI coding and everyday agent written in Rust.<br />
  Native desktop app and terminal client for Windows and Linux.
</p>

<p align="center">
  <a href="https://github.com/dy2is/kepik/releases"><strong>Download for Windows</strong></a> ·
  <a href="docs/README.md">Docs</a> ·
  <a href="LICENSE">AGPL-3.0</a>
</p>

---

## What Kepik does

- **Desktop and terminal, one local engine.** Use the native Material 3 Expressive desktop app or jump into the terminal with `kepik`. Both drive the same local engine and the same state root (`~/.kepik`), so sessions persist in one place. Each desktop window starts its own daemon on an ephemeral loopback port; the terminal client connects to the daemon that `kepik launch` starts on `ws://127.0.0.1:8791`.
- **Bring any model or provider.** Built-in support for OpenAI, Anthropic, Google Gemini, and custom OpenAI-compatible gateways or local proxies, with automatic model discovery and context tracking.
- **Clear permission modes.** Pick `Ask`, `Auto`, or `Full access` per conversation. Approve individual actions, allow similar commands for the session, or run isolated in a sandbox.
- **MCP and skills without context bloat.** Connect external MCP servers in `~/.kepik/mcp.json` and add custom skills in `~/.kepik/skills/`. Tools and skills load on demand instead of filling up every prompt.
- **Built to stay reliable.** Every session is saved locally as an append-only journal, edits are verified before applying, and sub-agents can run tasks in parallel without losing track of state. They are on in the desktop app. In the terminal, set `KEPIK_SUBAGENTS=on` before you run `kepik`.

## Install

### Windows

Download **`KepikSetup.exe`** from [Releases](https://github.com/dy2is/kepik/releases).
The installer sets up the desktop app, CLI tools, Start Menu shortcut, `PATH`, and in-app updates.

### Build from source (Windows, Linux, WSL)

```bash
cargo build --workspace --release --locked
./target/release/kepik install local --from ./target/release
```

Then run `kepik-desktop` (or `kepik` in any terminal).

## Documentation

- [Desktop guide](docs/DESKTOP.md)
- [Settings, permissions and providers](docs/SETTINGS.md)
- [Architecture and workspace layout](docs/ARCHITECTURE.md)
- [Releases and verification](release/README.md)
- [Security policy](SECURITY.md)
- [Contributing](CONTRIBUTING.md)
- [Full docs index](docs/README.md)

## License

Licensed under [AGPL-3.0-or-later](LICENSE).
See [NOTICE](NOTICE) for attribution requirements (credit to **dy2is** is required when reusing or deploying this code).
