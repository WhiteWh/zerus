# Concurrent tool completions on macOS

The [live walk study](2026-12-21-watch-live-walk.md) traced the slowest
groups to tool completion. Ten agents issue ten PostToolUse hooks followed
by ten Stop hooks. Each agent waits for its own first hook to exit.
These writes share the session state lock with each other and with live
status reads. The listing worker competes for a separate writer lock.

## What the timer includes

```sh
python3 -B scripts/bench/live-status.py --watch-only --journal --tool-events \
  --tool-exits --stages --jitter --count-clones --trace-publishers \
  --hgs "$bin" --saved 10000 --live 10 --history-events 50000 \
  --events 64 --idle-before 5 --idle-after 9
```

The fixture uses isolated state, real tmux behind a private shell wrapper,
synthetic agents and production hooks. Each group waits for the previous
one, with 0–500 ms of deterministic jitter. The driver requires the
requested activity and tool membership for every run, the exact journal
sequence and final index publication. This measures a warm catalog through
Watch. Network transport, desktop IPC and rendering are outside the test.

The journal timestamps precede commit. With `--tool-exits`, the agent
also checks the child exit status and timestamps each return. It replaces
one receipt per run outside the watched tree after both calls. The driver
checks the receipts after timing Watch and before the next group. Times
use the same host clock, which must stay stable during a run.

- `last_post_exit` and `last_stop_exit` run from group input to the
  final return of each kind. Different agents can finish last.
- `post_duration` and `stop_duration` cover individual fixture calls,
  including synthetic payload preparation, process startup and contention.
- `ready` ends at the final matching Watch delta for a completion group.
  `watch` covers both group types. `last_exit_to_ready` measures the
  difference in each completion group. It can be negative when Watch
  delivers the change before the last child exits.

## Where the time goes

A private release build based on Dev 6085 recorded elapsed times with
a monotonic clock inside each process. The workload above ran without
exit receipts. The table gives mean milliseconds for 320 calls per kind.
Only aggregate durations are retained.

| Stage | PreToolUse | PostToolUse | Stop |
| --- | ---: | ---: | ---: |
| State lock admission including recovery | 117.56 | 122.70 | 231.17 |
| Time holding the lock | 25.71 | 26.84 | 26.80 |
| Terminal check including fixture wrapper | 9.47 | 9.84 | 9.27 |
| Activity journal | 1.28 | 1.41 | 1.41 |
| Process index | 1.22 | 1.24 | 1.20 |
| Listing reservation | 2.12 | 2.60 | 3.20 |
| File sync | 4.76 | 4.92 | 4.76 |
| Staging observation and rename | 0.22 | 0.23 | 0.23 |
| Parent directory sync | 4.55 | 4.58 | 4.72 |
| Listing settlement | 1.47 | 1.41 | 1.51 |

The rows after lock occupancy are parts of that time. The ordinary
PostToolUse path in this test spent no measurable time walking caller
ancestry. Twenty critical sections alone account for about 536 ms.

## Parallel file preparation

A private experiment overlapped temporary file sync with index reservation.
Rename still required both operations. With 2,000 saved sessions and
48 groups in each run, the last Stop journal median fell from 533 to
521 ms and from 550 to 519 ms in reverse order. The corresponding p95
went from 586 to 647 ms and from 695 to 562 ms. With 10,000 saved sessions
and 64 groups, the final Stop exit median fell from 583 to 548 ms and
p95 from 752 to 605 ms in one pair. This also introduced a thread per
write and extended the lifetime of an unpublished file. The inconsistent
tail and modest median gain do not justify that change. The experiment
is excluded from the following measurements.

## Scheduling the index worker

The resident worker waits outside the writer gate. In a separate
diagnostic build, 15 initial waits reached the 320 ms deadline during
36 groups on 2,000 saved rows. Thirteen continuations followed. In
the trial with both changes, 36 initial waits ended with the ordinary
70 ms quiet interval and none needed a continuation. Filtering alone
still reached the deadline 18 times. The extended deadline alone reached
it once. With both changes the median queued event count when a quiet
wait ended was 40, compared with 63 for the longer deadline alone.
These counts exclude waits interrupted by a half-full queue.

The candidate retains the original quiet period. A second distinct
binding can raise the limit once to 640 ms from the first observed
binding. This lets several agents finish a group without competing
with a partial publication. A sustained stream can defer publication
up to 320 ms longer. The separate continuation still ends within its
original 200 ms budget. The queue skips only known auxiliary paths
in addition to the worker's own files. All loss flags, the sentinel,
controls and source events remain visible. The final implementation
also ends the wait on a control or namespace restart and refuses to
extend an expired deadline.

### Diagnostic pairs

The same instrumented release executable ran in both orders. A uses
the original schedule, B uses both changes. Use the command above
with three seconds before and six seconds after the active interval.
The wait diagnostics were temporary. Each line is a separate run of
64 groups with 10 live agents, 10,000 saved sessions and 50,000 old
journal events. Latencies are median / p95 milliseconds. Retries count
observed publishers that succeeded after contention. Gaps count observed
preparation failures. The trace uses best-effort local datagrams.

| Run | Last Stop exit | Watch | Retries | Gaps | Copied rows | Watch CPU, s |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| B1 | 545 / 602 | 575 / 817 | 11 | 0 | 0 | 6.28 |
| A1 | 580 / 964 | 583 / 955 | 170 | 5 | 100,100 | 4.76 |
| A2 | 556 / 751 | 580 / 827 | 78 | 0 | 30,030 | 4.47 |
| B2 | 554 / 985 | 578 / 859 | 68 | 0 | 30,030 | 6.50 |

Across both pairs, 56 initial waits reached the old deadline and two
reached the new one. Extra Watch walks after readiness were zero for
all four runs. The second pair had a worse p95. Watch CPU increased in
both pairs. This measures one process and excludes the worker, the
agent hooks and tmux. The next comparison measures the worker too.

### Release checks

The first uninstrumented candidate used the original five and nine
second idle intervals. It had one preparation gap, 20,020 copies and
12 additional Watch walk attempts during the 64 groups. Only one
eligible walk was counted including startup. Fourteen groups arrived
during a walk. A replacement succeeded in the final quiet interval.
The run had Watch median / p95 of 579 / 905 ms and a maximum of
1,295 ms. The occurrence of a gap can still dominate the result.

One live agent with the same catalog and 24 groups had Watch median /
p95 of 383 / 500 ms, no copies and no extra walks. With 20 agents,
2,000 saved rows, no history and 16 groups the corresponding numbers
were 990 / 1,525 ms, 4,040 copies and zero extra walks during the active
interval. One additional walk ran after those groups. All three runs
passed journal, tool, late frame and final publication checks. The two
smaller series are functional stress checks without paired controls.

### Release pairs

These runs compare installed Dev 6085 (A) to the final release candidate
(B). They use the diagnostic pairs' workload and idle intervals with no
temporary Rust instrumentation. Each run has 32 completion groups and
32 start groups. The driver now measures both process CPU deltas across
the active interval when an idle interval and a counted worker are enabled.
This excludes startup, final settling, tmux and the hook processes.

| Run | Last Stop exit, median / p95 | Ready p95 | Watch median / p95 / max | Watch CPU, s | Worker CPU, s | Retries | Gaps | Copied rows |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| A1 | 567 / 823 | 1,107 | 588 / 885 / 1,510 | 6.13 | 5.27 | 53 | 1 | 30,030 |
| B1 | 554 / 796 | 999 | 575 / 893 / 1,034 | 6.67 | 6.00 | 72 | 0 | 40,040 |
| B2 | 540 / 735 | 869 | 586 / 863 / 926 | 4.52 | 4.61 | 50 | 1 | 30,030 |
| A2 | 551 / 692 | 913 | 589 / 886 / 989 | 5.16 | 5.43 | 79 | 0 | 30,030 |

All four runs passed the correctness checks with zero extra walks.
The combined Watch and worker CPU total was 21.99 s for A and 21.80 s
for B. Each build had one observed preparation gap. The copy reduction
in the diagnostic pairs did not repeat. A separate Arch control on Dev
6085 recorded Watch median / p95 of 279 / 438 ms with zero copies and
no extra walk. The scheduling change is macOS only.

Keep the bounded wait for concurrent completions. Their Ready p95
improved in both release pairs and the median final Stop returned
11–13 ms sooner. The effect on p95 for all groups was mixed. The
samples are small, particularly at the tail. They establish neither
a CPU saving nor a maximum latency. In the two candidate runs the
per-group interval from last exit to Ready still reached 313 and
287 ms at p95. Before changing another timer, separate time waiting
for the next Watch poll from the verified row read and measure the
same changes at the desktop frame.

The [selected badge follow-up](2026-12-21-live-frames.md) separates
these stages for exact Watch refreshes and traces one agent through
the desktop service and the Arch WebKit client.
