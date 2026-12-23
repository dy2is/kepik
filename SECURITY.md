# Security policy

## Supported versions

Kepik ships previews of the 0.6.0 line. There is no stable release yet, so only
the latest preview receives fixes. Older previews are not patched. Reproduce a
finding on the latest preview before reporting it.

## Reporting a vulnerability

Do not open a public issue. Report privately through GitHub private
vulnerability reporting:

https://github.com/dy2is/kepik/security/advisories/new

Include:

- the Kepik version (`kepik version`);
- the operating system and its version;
- reproduction steps;
- the impact you believe the issue has.

A report is acknowledged within 7 days. There is no bug bounty.

## Scope

In scope:

- the agent runtime and its tools;
- the daemon WebSocket (`ws://127.0.0.1:8791`, protocol `kepik.ws.v1`);
- the effects and sandbox layer: workspace confinement, journal receipts,
  bounded `exec`;
- the update mechanism: the update index and package verification.

Out of scope:

- outages, errors and policy decisions of third-party model providers.
