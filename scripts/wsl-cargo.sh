#!/usr/bin/env bash
# Run Cargo on a Linux build copy. Use fmt --all -- --check for formatting.
set -euo pipefail
root=$(cd -- "$(dirname -- "$0")/.." && pwd -P)
key=$(printf '%s' "$root" | sha256sum | cut -c1-16)
cache="$HOME/.cache/kepik-wsl/$key"
mkdir -p "$cache"
exec 9>"$cache/build.lock"
flock 9
snapshot="$cache/source"
if [[ -L $snapshot || ( -e $snapshot && ! -f $cache/managed ) ]]; then
    echo "Refusing to overwrite an unmanaged build directory" >&2
    exit 1
fi
mkdir -p "$snapshot"
touch "$cache/managed"
cd "$root"
# Only the generated source copy is reconciled. Keep its absolute path
# stable between builds so Cargo can reuse incremental compiler results.
rsync -a --delete --exclude target --exclude .git --exclude node_modules \
    Cargo.toml Cargo.lock rust-toolchain.toml crates release fixtures scripts \
    README.md CHANGELOG.md LICENSE NOTICE docs bench .github CLAUDE.md AGENTS.md "$snapshot/"
cd "$snapshot"
export CARGO_TARGET_DIR="$HOME/.cache/kepik-target"
printf 'Linux build directory: %s\n' "$PWD"
cargo "$@"
