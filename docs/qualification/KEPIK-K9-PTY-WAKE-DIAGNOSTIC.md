# K9 — PTY latency diagnostic plan (W153)

**Evidence, not a diagnosis.** On W138, enabling `TCP_NODELAY` on the
fixture's accepted **HTTP** sockets moved first-delta-to-PTY median from
88.452 to 88.702 ms (six pairs; median paired improvement −0.095 ms).
One separate, ptrace-instrumented sample took 66.791 ms: 27.329 ms from
daemon WebSocket write return to TUI socket read return, then 37.994 ms to
the TUI's sentinel-bearing stdout write. That trace did not timestamp TCP
delivery, inbox enqueue, frame drain, or reducer work. Neither interval is
explained by its duration alone. The W138 preview tree and the W153 base
have identical tracked contents (`git diff --name-only` was empty).

## 1. Attribute the two gaps before changing behavior

Use a disposable instrumented W138 copy. Capture only single-sentinel
monotonic timestamps and small counters in memory; export after clean
detach and terminal restoration. Match the first live fixture delta
(`K9FirstDelta`) by connection and event sequence; exclude replay and
withhold the tail as in W146. Use same-host monotonic time or calibrated
clock anchors for cross-process subtraction. Report missing marks, not
estimates based on the schedule.

| Location | Marks |
| --- | --- |
| `crates/kern-daemon/src/daemon.rs`: `publish_live`, `serve_socket`'s `event_rx.recv` arm and writer task; `crates/kern-daemon/src/connection.rs`: `enqueue_socket_message_with_timeout` | Broadcast, outbox enqueue, writer dequeue, `sink.send` start/return, and whether enqueue hit the full-queue branch. |
| `crates/kern-tui/src/daemon_client.rs`: `read_loop`, `poll_frames` | `reader.next()` yielded the matching message; inbox `try_send` succeeded; matching frame was drained. Record inbox depth and whether `POLL_FRAME_BUDGET` was hit. A send return can be observed after the consumer runs; keep start/return brackets rather than forcing a total order. |
| `crates/kern-tui/src/app.rs`: main loop poll and current-session reducer; `crates/kern-tui/src/render.rs`: terminal diff flush | For the poll spanning receipt, record start/return, selected tick, wake reason and queue depth. Mark reduce start/end and first sentinel-bearing render/flush; correlate with the fixture's PTY read. |

The TUI reader runs in a Tokio task and enqueues frames without waking the
UI's blocking `event::poll(tick)`. `app.rs` drains bounded daemon batches
near the top of its loop, then renders and waits for terminal input or
timeout when its terminal queue is empty. `motion.rs::FrameClock::next_tick`
chooses 16/33/50 ms (including SSH, paint-budget and deterministic rules).
Check the actual wait and enqueue timestamps: the active tier or the
dominant part of the read-to-paint gap cannot be inferred from W146 alone.

## 2. Test one change at a time

1. **WebSocket sender socket only.** In
   `crates/kern-daemon/src/daemon.rs::connection`, add a scratch-only
   toggle for `stream.set_nodelay(true)` on the accepted socket before
   `accept_async_with_config`. Leave the TUI's `connect_async`, the HTTP
   mock and application queues untouched. Compare writer-send to matching
   TUI message as well as end-to-end latency. A shift isolates sensitivity
   to the socket option, not the packet mechanism. If needed, a separately
   approved packet/ACK timeline restricted to the disposable loopback
   tuple can separate delivery from receiver scheduling. Do not toggle
   both WebSocket ends in this comparison.
2. **Inbox wake only, if enqueue-to-drain dominates.** Use an opt-in,
   scratch-only wait adapter in `app.rs` with one terminal-event owner and
   the existing frame deadline. Compare the same adapter with and without
   a latched, coalescing inbox wake (for example, connection-scoped
   `Notify::notify_one` after successful enqueue in `daemon_client.rs`).
   First check the adapter without the wake against the unmodified loop.
   The wake returns to the ordinary drain/reduce/paint phases; it does not
   carry a frame, inject terminal bytes, or force a dirty frame.
   If using the pinned Crossterm fork's optional `EventStream`, never mix
   it with `event::poll/read` while live. Keep capability negotiation and any
   synchronous picker outside its lifetime; confirm OSC and ESC handling
   and clean teardown before using it for timing. If parity is not clear,
   stop at the passive timestamps.

## Constraints and readout

Preserve terminal FIFO and existing phase order. When terminal input and an
inbox wake are both ready, queue and drain ready terminal events first;
keep existing normalization and `route_app_key` precedence, including
modal ownership, bare Escape vs. sequences, and repeat/release handling.
Keep `push_coalesced` semantics: consecutive hover moves only, with keys,
clicks, drags and scrolls in order. A pending frame must not strand the
bounded drain, and a stale permit or closed inbox must not cause a spin.
Do not shorten the frame tick, move the timer deadline on spurious wakes,
or change motion policy, synchronized output, RPC ordering, reconnect,
replay or outbox limits.

For a future approved run, alternate bounded pairs under the shared lock
with compilers idle. Reuse the disposable Linux PTY and loopback-only fixture;
record hashes, sample counts, per-stage deltas, idle wake rate, keyboard
and hover behavior, and restoration. Check the existing ESC/composer,
hover, deterministic-motion and reconnect cases before interpreting any
speedup. Keep this a diagnostic benchmark, not an SSH or product gate.
