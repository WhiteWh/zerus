# Live status during catalog replacement

## Why the stream could stall

In [the previous study](2026-12-20-index-writer-gate.md), an expensive
listing sometimes overlapped a slow activity update. The controller left
journal and revision processing to the next pulse after the catalog
worker returned. A completed row refresh could also wait behind the
walk if both were ready on the same controller iteration.

The first prototype let one display read run alongside an indexed
replacement. The full walk still owns membership. In 80 paced Mac
groups with ten live agents, the prototype published ten interim
updates. It still took 2,728 ms to deliver one group. An accepted walk
overlapped that group for 2,084 ms. The candidate also drains pending
deltas before dispatch. The traces do not isolate how much each change
contributes to the combined result.

## Deliver during a known walk

The driver uses a private fixture, 10,000 saved sessions, two synthetic
tool agents, real hooks and 50,000 historical journal events. Before
each group it touches the fixture's favorites file and waits for Watch
to report a new walk in progress. Input alternates tool start and
completion. The measured interval starts at tmux input and ends when
Watch has sent the matching activity for every live key. The harness
then waits for an accepted listing, checking every subsequent catalog
frame for activity regressions, removals or unexpected keys. This wait
and any retries count towards CPU and wall time only.

```sh
python3 -B scripts/bench/live-status.py --watch-only --journal --stages \
  --jitter --count-clones --trace-publishers --history-events 50000 \
  --idle-before 1 --saved 10000 --live 2 --events 4 --tool-events \
  --during-walk --verbose --hgs "$bin"
```

Each pair ran Dev 6081 then the candidate with a fresh fixture. CPU
is Watch process time, excluding hooks and the index worker. The
samples target one ordering deliberately. They do not measure how
often the ordering arises.

| Host and build | Delivered during walk | Median, ms | Max, ms | Watch CPU, s | Wall, s |
| --- | ---: | ---: | ---: | ---: | ---: |
| Arch Dev 6081 | 0/4 | 2,008 | 2,184 | 19.19 | 49.97 |
| Arch candidate | 4/4 | 120 | 257 | 19.09 | 49.77 |
| Mac Dev 6081 | 0/4 | 2,073 | 2,228 | 16.42 | 55.31 |
| Mac candidate | 4/4 | 159 | 573 | 16.41 | 55.20 |

Each run dispatched eight additional walks after startup. On Mac one
replacement needed another read to reconcile a conflicting live row.
All four runs passed the late-frame, journal, tool membership and final
publication checks. A second Arch candidate run delivered all four
updates during the walks with a median of 225 ms and maximum of 242 ms.

## Paced bursts

Use the command above without `--during-walk`, with `--live 10`,
`--events 160`, `--idle-before 5` and `--idle-after 3`. Each group waits
for delivery before the next 0–500 ms jitter interval. The historical
Mac Dev 6081 series omitted the final idle interval. The driver reports
the last matching Watch delta. It excludes desktop IPC, rendering,
cold loading and remote transport.

| Host and build | Median, ms | p95, ms | Max, ms | Groups over 1 s | Extra walks | Copied rows | Watch CPU, s |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Mac Dev 6081 | 601 | 986 | 3,169 | 7 | 7 | 70,070 | 22.02 |
| Mac candidate | 608 | 1,015 | 1,330 | 12 | 5 | 110,110 | 15.45 |
| Arch candidate | 282 | 413 | 705 | 0 | 0 | 10,010 | 6.69 |

Watch delivered four groups during replacement on the Mac candidate.
All twelve groups over one second were tool completions. Their sequence
includes both PostToolUse and Stop from each live agent. Across all
groups, the last hook timestamp in the journal was already 644 ms after
input at p95. This timestamp does not measure transaction commit time.
One publisher exhausted its retries. Both candidate runs passed all
journal, tool, activity and final publication checks.

The paired forced samples demonstrate early delivery while the full
walk continues. In the paced test the Mac maximum fell but p95 was
slightly higher and more rows were copied. The series are too short
and the background workload too variable to establish a latency bound
or a consistent CPU improvement. The next measurement should separate
hook serialization, journal commit, verified terminal read and delivery
for the same tool completion, including cases with no walk.
