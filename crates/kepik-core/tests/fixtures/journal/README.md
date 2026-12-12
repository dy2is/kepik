# Offline journal fixtures

These fixtures are synthetic, deterministic, and contain no user journals,
credentials, or host paths. They pin the Python-shaped flat JSONL contract and
exercise additive fields/events, mixed conversation and action history,
incremental foreign appends, torn suffixes, corruption, and the staged-native
envelope boundary. They are parser/storage fixtures, not signed Python/Rust
parity evidence.

The compatibility tests consume these source fixtures with `include_bytes!` in
`tests/journal_compat.rs`; that runner checks raw event preservation and a
deterministic metadata/liveness projection without contacting a provider.
