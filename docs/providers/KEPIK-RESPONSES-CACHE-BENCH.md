# Offline Responses prefix and cost bench (W158)

Run from the repository root with existing Cargo dependencies:

```sh
cargo test --locked --offline -p kern-core --test w158_responses_cache_accounting -- --nocapture --test-threads=1
```

The test posts to an uncredentialed `127.0.0.1` listener on an ephemeral port.
It uses the real Responses adapter with proxies and redirects disabled. The
test supplies its own messages; it does not exercise daemon assembly, load
profiles, or call a model.

## Body observations

[`cold-request.json`](../bench/fixtures/w158-responses-cache/cold-request.json)
pins the compact HTTP body. The test checks each subsequent body against
that golden plus the intended edits. The wire starts `input` with a
`developer` item, followed by committed dialogue and the current user tail.
It sets `store: false` and sends no `instructions`, `previous_response_id`,
conversation, or cache controls. `store: false` is not a provider cache
retention opt-out.

The bench reports two independent local measurements: the longest common
prefix of the raw body in bytes, and the equal leading *complete* `input`
items (with their compact byte sizes, excluding separators). It reports
zero guarded items if any non-`input` field differs. The reasoning setting
appears after `input` on the wire, so a long raw prefix can conceal an effort
change. The baseline transport refuses native Responses tool schemas; the
bench substitutes a local JSON edit to check the tool-options guard. That
probe does not dispatch and contributes no usage or cost.

[`trajectory.json`](../bench/fixtures/w158-responses-cache/trajectory.json)
defines a cold start, a tail-only warm case, an early developer edit and
retry, an effort change, a divergent tail at a fork, and an identical request
after a 31-minute logical gap. There is no clock wait or cache implementation.
The stub returns canned text and terminal usage independent of the request
bytes. Use the output to check serialization and accounting, not tokenization,
cache eligibility, cache hits, expiry, fork isolation, or model quality.

## Accounting

The bench uses the field definitions from the
[Platform Responses prompt cache contract](https://developers.openai.com/api/docs/guides/prompt-caching):

- For the GPT-5.6+ schema, ordinary input = `input_tokens − cached_tokens − cache_write_tokens`.
  The 30m and 12h details partition writes; the bench does not charge the
  aggregate again. The trajectory uses only 30m writes. A separate arithmetic
  test includes both TTLs without adding a TTL field to a request.
- The older schema lacks write fields. Ordinary input = `input_tokens − cached_tokens`.
  Select the schema from an explicit fixture contract, not the model name
  prefix or a missing field.
- Omitted or null counters stay unknown. With an explicit zero aggregate
  write count there is no write charge, even if the TTL detail is unknown.
  Positive writes without both TTL counts make the charge unknown.
  `reasoning_tokens` is a subset of `output_tokens`; charge output once.
- The benchmark quotes only declared Platform fixtures. In 1/20ths of an
  ordinary input-token price, the modern weights are 20 ordinary, 1 read,
  25 for 30m writes, 50 for 12h writes, and 80 output. The read/write ratios
  match the reviewed GPT-6.2 Sol example; output and the older fixture's
  read weight (2) are illustrative. These weights do not give USD, plan cost,
  or entitlement. No quote transfers to an unverified service tier or profile.

For each scripted attempt, the bench compares the bucketed estimate with
pricing that same attempt's input at the ordinary rate. The two columns use
the same tasks, outputs, and retries. Strict label equality determines task
success, so a completed response with a stale label still adds its cost and
counts as a failed attempt. Divide totals by the number of distinct verified
tasks. If an attempt is unpriced, keep it in the count and withhold the matched
total and per-success comparison. The ordinary column is an arithmetic
reference, not a second, cache-disabled run. Neither column includes unrelated
storage, retrieval, tool, or compaction charges.
