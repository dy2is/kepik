# Experimental engine trace contracts

`differential_cases.json` pins exact journal event order for ten scenarios run
through real engine/recovery test paths. `src/trace_contract.rs` compares actual
journals against these contracts, including lifecycle events, dense `n`, and one
terminal marker. Engine tests also inspect provider requests, file state,
approval activity, and sibling receipts.

These are **Rust regression contracts**, not Python/Rust differential evidence.
The file name retains the planned corpus name, but no formal M7 parity gate
passes until an independent Python oracle run supplies comparable outputs.
`resume_facts` checks journal reconstruction only; it does not run an engine
resume policy. `engine_probe` is a read-only diagnostic, not an executor.
