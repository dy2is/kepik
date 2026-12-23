# Repository setup checklist

What the issue flow expects from `github.com/dy2is/kepik`, and what is still manual.
Nothing here is required for the app to work; it decides how good the issues look once
they arrive.

## Labels

Created on 2026-12-23:

| Label | Colour | Use |
|---|---|---|
| `session-report` | `#6f42c1` | issues opened from Kepik's prefilled report |
| `bug` | `#d73a4a` | already exists by default |
| `needs-repro` | `#fbca04` | no steps or no report yet |
| `provider` | `#0e8a16` | model/provider transport, retries, switches |
| `ui` | `#1d76db` | TUI, desktop, rendering |
| `performance` | `#c5def5` | slow turns, context, token cost |

The generated URL carries `labels=session-report,bug`. If either label is renamed
or deleted, remove it from `ISSUE_LABELS` in
`crates/kepik-core/src/diagnostics/report.rs`: an unknown label can make GitHub
answer `404` instead of opening the page.

## Security

Settings → Code security → **Private vulnerability reporting: enable**. The issue
template chooser already points there instead of a public issue.

## What is already in the repository

- `.github/ISSUE_TEMPLATE/bug_report.yml` — the manual form.
- `.github/ISSUE_TEMPLATE/config.yml` — blank issues allowed, private security link.

## What is deliberately not automated

The app never posts an issue and never stores a GitHub token. Opening the prefilled
page is the last step, and it is the user's decision. A device-flow login is a separate
project, not a button.
