# Contributing

Read [`CLAUDE.md`](CLAUDE.md) first. It is the single source of truth for this
repository; where a document disagrees with it, `CLAUDE.md` wins.

## Prerequisites

- Rust, pinned by [`rust-toolchain.toml`](rust-toolchain.toml) (channel plus
  `rustfmt` and `clippy`). Run `rustup show` from the repository root; rustup
  reads the file, so no separate install step is needed.
- On Linux, `bubblewrap` for the sandbox and `exec` tests. CI installs it
  before the test job:

  ```bash
  sudo apt-get update && sudo apt-get install -y bubblewrap
  ```

## Verification

These are the commands the [workspace checks](.github/workflows/tests.yml) run,
in this order. Run them from the repository root before opening a pull request.

```bash
python3 -B -m unittest discover -s release -p test_update_index.py
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --locked --no-fail-fast
cargo build --workspace --release --locked
```

The first command needs only Python 3; the release index scripts use the
standard library. The last one is the separate release build job.

Focused runs while working:

```bash
cargo test -p kepik-core <filter> --locked
cargo test -p kepik-daemon <filter> --locked
cargo test -p kepik-tui --test tui_tests --locked
cargo run -p kepik-cli -- doctor --json
```

Unit tests sit next to the code they cover; integration tests live in
`crates/<crate>/tests/`.

## Rules

- One topic per pull request. Unrelated cleanups, refactors and fixes belong in
  their own pull request.
- Every fix ships a test that fails without the fix. A change to a guard is
  proven by removing the guard and watching its test fail.
- `cargo fmt --all -- --check` must pass.
- `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings`
  must pass.
- No secrets, tokens, keys or live user state in commits, fixtures, logs or
  screenshots.
- Documentation and the [CHANGELOG](CHANGELOG.md) are updated when behaviour,
  configuration or user-visible output changes.

## License

Kepik is licensed under the GNU Affero General Public License v3.0 or later
(`AGPL-3.0-or-later`); see [`LICENSE`](LICENSE). Contributions are accepted
under the same license.

The [`NOTICE`](NOTICE) file carries the attribution required by AGPL-3.0
section 7(b). Keep it, and keep the attribution to **dy2is** intact in forks,
derivatives and network deployments.
