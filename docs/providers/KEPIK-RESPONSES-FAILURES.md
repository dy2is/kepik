# Responses failure evidence

The local [entitlements notes](KEPIK-PROVIDER-ENTITLEMENTS.md#first-oauth-candidate-chatgpt-plan-usage)
record that usage-limit failures can follow text deltas. The W132 loopback
fixtures at base `6a5d13e` exercise the `subscription_sharing_usage_limit_exceeded`,
`subscription_sharing_usage_unavailable`, and `subscription_sharing_user_not_eligible`
codes. Their reference links describe the preview; the fixtures do not
qualify any live provider, account, connector, or entitlement.

At that base, `ResponsesSseDecoder` extracted messages but dropped the
structured failure code. The engine handled `ProviderEvent::Error` as
retryable before it could see the adapter's later `Incomplete` error.
`http_status_error` read the response body but discarded `x-request-id`; an
incomplete SSE terminal could also forward the raw response as finish
metadata.

The adapter now returns a single `ProviderError::Responses` for a structured
failure, an incomplete response, an inconsistent completion event, or an HTTP
error. Only a `response.completed` carrying `status: "completed"` can prove
completion. A failed response does not release tool candidates, emit a finish,
or turn a usage payload into successful usage accounting. Terminal SSE errors
are not retried. HTTP 429 and 5xx retain the existing bounded retry
classification; no code adds a retry, credential change, or fallback.

The error exposes only the observed HTTP status (for HTTP errors), an
allowlisted code or incomplete reason, and a checked provider request ID if
available. HTTP error parsing uses the existing 64 KiB and ten-second limits.
Absent, unsafe, or unsupported metadata stays unknown. Provider messages,
parameters, raw error responses, and unrelated headers are not propagated.

The request ID is read only from a single `x-request-id` header, with a local
128-byte ASCII `req_` token policy and a check against echoing the configured
credential. It is untrusted correlation metadata, not proof of origin. It is
omitted from both `Display` and `Debug`, and is available only to callers that
explicitly inspect the typed error. A Responses object ID is not a substitute.
The engine currently keeps only the error string and its *local* `request_id`
in the journal. Carrying the provider ID through to the journal, wire, or TUI
would need a separate field and a decision about exposure and retention; it
is not part of this change. No ID is surfaced on success, unframed EOF, or
generic transport/framing errors.

The updated W132 regressions script loopback only. They cover partial text
then terminal error, code and request-ID provenance, unsafe diagnostics,
existing HTTP retry classification, and no second adapter dispatch. The
engine fixture waits for the public text delta before releasing the usage-limit
failure. It checks for one HTTP request and one durable error terminal, with a
partial assistant row, no tool action or retry, and no provider request ID or
raw failure text in the journal or public error. It does not exercise daemon
retry orchestration or live recovery.
