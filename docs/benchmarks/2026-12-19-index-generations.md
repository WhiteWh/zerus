# Sustained prompt updates on Linux, 2026-12-19

## Is the generation copy the whole problem?

It accounts for a large fraction of publisher CPU. Eliminating it alone
still left seconds of delay in Watch. The [previous study](2026-12-19-watch-pressure.md)
describes the private desktop service and workload. Each wave replaces
1,000 different saved bindings on a clock and checks every final key
and prompt through the desktop relay.

```sh
agent-tmp run -- nice -n 8 taskset -c 2-7 python3 -B scripts/bench/watch-refresh.py \
  --hgs "$binary" --scratch-parent /tmp --rows 50000 --distinct-transcripts \
  --desktop-startup --paced 20 100
```

Exploratory runs on Arch with 50,000 rows and 20 writes/s showed how
much each stage contributed. Each row represents one complete wave.
The timings run from the start of atomic replacement through the
private service's receipt, including Python forwarding.

| Cumulative changes | Cloned rows | Receipt p95 | Watch CPU seconds |
| --- | ---: | ---: | ---: |
| Dev 6032 | 750,000 | 6.20 s | unmeasured |
| Verify the last committed base in place | 450,000 | 5.19 s | unmeasured |
| Retry a batch on late native events | 0 | 5.71 s | unmeasured |
| Wake the publisher on native activity | 0 | 6.58 s | 22.20 |
| Stop walks after verified retirement | 0 | 5.51 s | 4.81 |

The native wake mainly matters at 100/s. In the 10,000-row run at
that rate, adding it reduced copies from 130,000 rows to 20,000.
During a 50,000-row run with no clones at 20/s, Watch spent 2.7–4.0 s
per admitted refresh that failed its end check. The pinned SQLite view
was readable long after a second successor made repair impossible.
Stopping those walks saved CPU. In another run a missed predecessor
still delayed the first prompt for eight seconds. Watch can now
recognize a retired predecessor before enumerating the directory and
use the existing verified prompt path during the first wait.

## Comparison with process CPU accounting

The driver measures Linux user and system CPU time for the two private
processes between the start and end barriers. These totals include
their threads and exclude the desktop relay, Python and child processes.
A 20/s wave offers writes for about 50 seconds, a 100/s wave for about
10 seconds. CPU totals include any time spent catching up before the
last receipt. The final membership read comes afterwards.

| Build | Rows | Writes/s | Clones (rows) | CPU s (publisher / Watch) | Receipt p50 / p95 / p99, ms | Ping p99, ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 6032 | 10,000 | 20 | 300,000 | 10.48 / 13.60 | 378 / 1691 / 2191 | 0.7 |
| Candidate A | 10,000 | 20 | 0 | 2.45 / 2.73 | 221 / 519 / 529 | 0.3 |
| Candidate B | 10,000 | 20 | 0 | 2.38 / 3.23 | 231 / 586 / 938 | 0.5 |
| Final | 10,000 | 20 | 0 | 2.55 / 4.33 | 192 / 303 / 500 | 3.2 |
| 6032 | 10,000 | 100 | 170,000 | 6.45 / 0.94 | 1563 / 2464 / 2621 | 17.6 |
| Candidate A | 10,000 | 100 | 0 | 1.08 / 1.03 | 218 / 689 / 984 | 3.9 |
| Candidate B | 10,000 | 100 | 0 | 1.03 / 0.92 | 213 / 845 / 1045 | 25.1 |
| Final | 10,000 | 100 | 0 | 1.21 / 1.19 | 235 / 554 / 716 | 25.9 |
| 6032 | 50,000 | 20 | 650,000 | 29.82 / 12.83 | 2039 / 7683 / 9263 | 31.3 |
| Candidate A | 50,000 | 20 | 0 | 2.22 / 5.42 | 218 / 579 / 779 | 0.2 |
| Candidate B | 50,000 | 20 | 0 | 2.14 / 5.59 | 268 / 720 / 1034 | 0.2 |
| Final | 50,000 | 20 | 0 | 2.37 / 5.17 | 232 / 640 / 984 | 0.3 |
| 6032 | 50,000 | 100 | 250,000 | 9.82 / 7.97 | 9732 / 14116 / 14516 | 1.1 |
| Candidate A | 50,000 | 100 | 0 | 0.91 / 1.32 | 269 / 773 / 1113 | 41.5 |
| Candidate B | 50,000 | 100 | 0 | 0.96 / 1.15 | 229 / 576 / 776 | 3.6 |
| Final | 50,000 | 100 | 0 | 0.97 / 1.34 | 227 / 573 / 773 | 83.7 |

Run A used CPUs 2–7 for 50,000 rows and 10–15 for 10,000 rows.
Run B and the instrumented control used CPUs 18–23 and 24–29
respectively. A and B used the same candidate. Other development
work continued during these measurements. The uninstrumented Dev 6032
control measured 6.20 and 8.31 seconds p95 at 50,000 rows, showing
why the exact speedup varies. A 100/s wave has only 50 ping samples,
so its nearest-rank p99 is its maximum.

## An idle regression found during testing

The first candidate sometimes published a second generation with no
new revisions during the concurrent compact terminal capture test.
The four canonical bindings were unchanged. Native events showed
creation of `codex_questions` and `metadata-cache` after the initial
publication. A stamp taken before the quiet samples was already stale
when the worker compared membership. The earlier wake exposed this race.
After late events without binding keys, the final build takes a new
directory observation and still verifies the complete affected roster,
file stamps, gap and certificate. A regression test creates a cache
directory during settling. The original terminal capture test still
requires the identical generation. The final rows repeat run A after
this fix. The terminal capture test passed 40 consecutive runs.

All twelve candidate and final waves delivered 1,000 markers each with
1,000 publisher revisions and zero cloned rows. Every final prompt and
the entire key set matched. On the final 50,000-row run at 20/s, the
two processes used 7.54 CPU seconds combined against 42.65 on the
instrumented control. At 100/s they used 2.31 against 17.79. Ping
p99 at 100/s increased from 1.1 ms to 83.7 ms in that comparison.
The service remained available but tail responsiveness needs follow-up.

## Scope and remaining work

The active proof, retained predecessor, full fallback and reader rules
are described in the [reference](../reference.md). The publisher can
still clone on a structural change, overlapping unverified edits, loss
of coverage or exhausted budgets. In particular, the row count alone
does not determine the cost of a burst. Large saved records can exceed
the byte budget first.

The 10,000-row sequential control with 70 replacements reached Watch
in 252 ms p95 on the final build. Bursts of one, two and twenty changes took
249–251 ms. None required a generation copy or a full Watch walk.
Sustained service receipt still misses the [local latency goals](2026-12-13-refresh.md#proposed-acceptance-criteria)
in some waves. Watch polls every 250 ms and a new walk can spend
400 ms trying to open a current snapshot. Keep the reader checks.
Measure that wait alongside actual visible changes before tuning either
interval. The private service test excludes WebKit, visible frames, live
terminal activity, remote transport and macOS.
