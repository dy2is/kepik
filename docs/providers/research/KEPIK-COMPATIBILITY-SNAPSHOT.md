# OpenAI endpoint compatibility snapshot

[`openai-endpoints-v1.json`](../bench/fixtures/model-compatibility/openai-endpoints-v1.json)
records what three public OpenAI model pages documented at the recorded UTC
observation time. The records are sorted by exact model ID. Each endpoint
value comes from an explicit row in the model page’s **Endpoints** table:
`true` means “Supported,” `false` means “Not supported,” and an absent field
means no fact was recorded. An unlisted model ID has no recorded facts.

The SHA-256 is over the raw Markdown bytes returned by the listed URL. It lets
reviewers check whether they have the same bytes; it does not authenticate
the source or establish that the documentation is still current.

This fixture is for offline review and tests, not a runtime allowlist, default,
or routing input. No inference, account access, or gateway behavior was tested.

## Recheck a reviewed archive

Supply a directory containing the exact `<model_id>.md` bytes originally
reviewed for the listed sources. The verifier has no network path and does
not accept a similar model's card or infer support from an endpoint label.

```fish
set cards /absolute/path/to/reviewed-cards
cargo run -p kern-devtools -- model-evidence \
    bench/fixtures/model-compatibility/openai-endpoints-v1.json "$cards"
```

The loader checks a bounded, versioned schema for trusted local bytes.
It reassesses observation time at lookup, even when the parsed snapshot
is cached. Stale, future-dated, and absent facts yield `Unknown`. A newly
retrieved document with different bytes needs review; matching a digest is
not a signature. No scheduled refresh or direct-route activation is part
of this fixture.

## Other first-party evidence sources

- **Google Gemini:** the [Models API](https://ai.google.dev/api/models)
  declares `supportedGenerationMethods` for the exact resource. Combine
  this with the documented [generation API](https://ai.google.dev/api/generate-content)
  and Kepik's separate streaming tests. It is not a claim about every
  optional capability or the Interactions API. Google's
  [model versions](https://ai.google.dev/gemini-api/docs/models#model-versions)
  include mutable aliases, so a prior result must not establish support for
  an unverified new target.
- **Claude:** the [model overview](https://platform.claude.com/docs/en/about-claude/models/overview)
  distinguishes Claude API IDs and aliases from other platforms.
  The [Models retrieval API](https://platform.claude.com/docs/en/api/models/retrieve)
  explicitly resolves aliases for the selected Claude route. Record that
  binding from the first-party source; do not transfer it to a gateway or
  another cloud route.

These are source requirements for future ingestion, not permission to
probe a live account. A translating gateway is never a substitute for
first-party evidence.
