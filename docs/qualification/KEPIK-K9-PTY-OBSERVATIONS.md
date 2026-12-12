# K9 — Linux PTY timing probe (W146)

`kern-devtools pty-bench` is the Rust replacement for the retired `bench/kepik-k9-pty.py`. Run it
against the already verified composer-keys preview bundle, not a fresh
build. It verifies the SHA-256 of both executables it runs (`kern-tui`
and `kern-daemon`) against hard-coded pins for preview tree
`076f0f6692852634dad1bc3a05a4624cc0885aca`. It does not run `kern-cli`.

```sh
cargo run -p kern-devtools -- pty-bench --bundle "$PREVIEW_BUNDLE" --samples 1
# Repeat under the parent-held measurement lock, with compilers idle:
cargo run -p kern-devtools -- pty-bench --bundle "$PREVIEW_BUNDLE" --samples 15
```

Use `--samples 1` for a functional check, not a performance result. Record
the command, JSON output, any failure, and load or concurrent work. The
script neither acquires the shared build lock nor probes for compilers.
It reports all per-sample values and min/median/max in milliseconds;
there is no warm-up discard, percentile, retry of failed samples, or
pass threshold. A failed invocation does not emit a timing summary.

## Observation boundary

Each sample uses a fresh daemon, TUI, PTY and disposable home, state and
workspace. The real pinned daemon binds loopback with effects off and the
read-only tool slice disabled. The only provider is a local HTTP fixture
that checks the submitted model and input, then emits Responses SSE.
The child environment is constructed from scratch and contains no real
credentials or proxy configuration. The TUI runs detached from any
physical terminal. The harness supplies a 105×25 `xterm-256color` PTY
with truecolor and `C.UTF-8`, responds only to primary DA (legacy
keyboard encoding), and disables synchronized output. Sample count is
capped at 15. The harness bounds readiness, the PTY observation window
and captured PTY bytes; it reaps children and removes disposable state.

| Metric | Start | End |
| --- | --- | --- |
| Startup to visible | Immediately before spawning `kern-tui`, after the daemon's post-bind effects-off diagnostic | PTY read that first establishes both the `Effects off` and fixture model markers |
| Input to painted | Immediately before writing one printable UTF-8 key (`λ`) to the raw PTY | PTY read first containing that key's output bytes, before Enter is sent |
| First stream chunk to painted | Immediately before the fake HTTP provider writes the first SSE text delta | PTY read first containing that delta's unique text marker |

The HTTP fixture withholds the remaining stream, including completion,
until the first delta's marker is observed. The stream interval excludes
prompt submission and request time before the first SSE write; it includes
the local HTTP transport, daemon forwarding, TUI scheduling and drawing,
and observer scheduling. There is no model inference in this measurement.
Startup excludes daemon launch time. All
timestamps use a single monotonic clock. The end markers are literal
bytes in the pinned TUI's output, not frame reconstruction, terminal
emulation or pixels; the measurements don't include display latency.

A successful sample also observes raw mode while running, a clean Ctrl-D
exit, exact equality of the slave's before/after termios attributes and
ordered entry/exit counterparts for alternate screen, bracketed
paste, basic mouse reporting and cursor visibility. The byte checks do
not establish how a terminal emulator interpreted the controls or whether
it restored modes on interruption. There is no SSH, multiplexer,
physical-terminal, real provider or product-gate result.

## Observed series

`--samples 15` completed on Linux `7.3.5-2-cachyos` x86_64 / Python `3.14.10`
with 12 affinity CPUs. The shared build lock was held, no compiler was
observed before the series, and the preceding load averages were 1.49,
2.12 and 2.12. All 15 clean exits restored the slave PTY attributes and
emitted the expected terminal-mode exits. The first rehearsal had failed
on a fixture handler name collision; it was not counted.

| Interval | Median (ms) | Nearest-rank p95 (ms) |
| --- | ---: | ---: |
| Startup to visible | 18.730 | 69.486 |
| Input to painted | 0.131 | 0.176 |
| First stream chunk to painted | 88.947 | 89.165 |

With 15 samples the nearest-rank p95 is the maximum. The stream interval
exceeds the 50 ms comparison target under this fixture. Neither the
first two intervals nor the clean-exit checks qualify physical terminals
or SSH.

In a separate six-pair alternating-order probe, setting `TCP_NODELAY`
only on the fake HTTP server's accepted sockets did not materially
reduce the delay: median first-stream results were 88.452 ms baseline
and 88.702 ms with the option. All 12 clean exits restored the PTY.
The remaining interval is not an isolated WebSocket or renderer
measurement. Timestamp HTTP receipt, WebSocket forwarding and TUI
paint separately before changing production behavior.

One separate syscall trace of the same binaries matched the first-delta
marker as it crossed the fixture, daemon, TUI and PTY. The two largest
intervals in that run were 27.329 ms between the daemon's WebSocket write
and the TUI's socket read, and 37.994 ms between that read and its stdout
write. HTTP receipt and daemon forwarding together took about 1.36 ms
from the fixture timestamp. This one ptrace-instrumented sample cannot
separate TCP delivery from receiver scheduling, or TUI scheduling from
paint time. It is localization evidence, not a cause or a performance gate.
See the [diagnostic plan](KEPIK-K9-PTY-WAKE-DIAGNOSTIC.md) for controlled
comparisons of the remaining local delay.
