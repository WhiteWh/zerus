# Watch latency after Activity changes

## Finding the retained range

Watch reads the Activity sequence range on opening the journal, after
a changed SQLite data version and when starting a subscription. These
reads run on the control thread. The combined MIN/MAX aggregate scanned
the retained history each time. The writer normally trims history to
50,000 rows every hundred inserts. Two scalar subqueries now seek the
first and last integer primary keys in one statement. They see the
same snapshot, including after retention or a reset. An empty table
still reports two zeroes.

In a synthetic in-memory SQLite 3.55.0 database with 50,000 events,
256 payload bytes per row and a session index, the progress handler
counted 350,014 virtual machine instructions for the old statement
and 29 for the new one on both hosts. The Rust regression test uses
the application's bundled SQLite and checks the step budget, zero
full-scan steps and the actual endpoints after deletion.

| Host | Old median / p95 (µs) | New median / p95 (µs) |
| --- | ---: | ---: |
| Arch | 1,773 / 2,277 | 3.0 / 8.1 |
| Mac | 2,123 / 2,174 | 2.4 / 4.7 |

These are warm Python sqlite3 statement and fetch timings for 100
alternating pairs after ten warmups. The instruction counts were
measured separately. Removing the scan saves CPU on a busy stream.
The following delivery measurements include much longer delays.

## Where the Mac waits

A temporary diagnostic build from Dev 6067 recorded only stage names,
counts and times on a private Watch stream. With 2,000 saved sessions
and one active session, 35 of 36 updates had an observed journal change
followed by a complete read within the group. One update overlapped a
read. The medians for the matched groups were 59 ms to the journal
timestamp, 120 ms from there to the Watch poll, 118 ms to dispatch a
read, 69 ms in the worker and 0.3 ms from applying the result to
receiving the delta. Percentiles of separate stages do not add up to
the percentile for an entire group.

Watch can probe at most 20 verified terminals when publication is late.
Moving this probe earlier can make the worker compete with hooks that
are still publishing. The same change can also require a second read
when the revision is finally certified. These are exploratory runs of
the same binary with different probe delays. They use 36 alternating
groups for one agent and 26 for ten agents, with jitter and no seeded
history. Refresh counts are totals including startup.

| Live | Delay (ms) | Watch median / p95 (ms) | Refreshes | Extra walks |
| ---: | ---: | ---: | ---: | ---: |
| 1 | 250 | 368 / 470 | 37 | 0 |
| 1 | 0 | 286 / 515 | 45 | 0 |
| 1 | 100 | 346 / 467 | 38 | 0 |
| 10 | 100 | 484 / 801 | 38 | 1 |
| 10 | 0 | 493 / 970 | 35 | 4 |
| 10 | 250 | 510 / 671 | 34 | 0 |

Keep the 250 ms Mac grace period. Neither shorter interval improved
the ten-agent tail, and immediate reads increased work for one agent.

## Repeating the measurements

For paired timings use the same driver and workload with both release
binaries. This seeds only the existing private fixture database, before
Watch starts. `--journal` validates the exact expected events per run.
`--idle-before` also samples Watch process CPU before the first event
and during the timed series including jitter. It excludes child processes,
the index worker and the desktop. On macOS the process counter has
centisecond precision.

```sh
python3 -B scripts/bench/live-status.py --watch-only --journal --jitter \
  --hgs "$binary" --saved 2000 --live 1 --events 42 \
  --history-events 50000 --idle-before 20
```

With a build that supports Watch stages, add `--stages`. This asks for
a private counter sample after timing each group. Only the most recent
observation, start and finish are retained. The driver requires one
journal observation through the group's last exact sequence, one
complete refresh, no full walk and ordered timestamps between the last
journal event and receipt. `stage_samples` counts these groups. All
groups contribute to overall latency, including those with overlapping
reads, walks or multiple observations. The journal timestamp precedes
commit. Host wall clock steps can invalidate samples. Do not extrapolate
the stage breakdown to excluded groups or sum marginal percentiles.

```sh
python3 -B scripts/bench/live-status.py --watch-only --journal --stages --jitter \
  --hgs "$binary" --saved 10000 --live 1 --events 60 --history-events 50000
```

All groups in these local tests wait for delivery before the next
submission. The tests exercise real hooks in private tmux sessions
and do not time the renderer or sustained open-loop arrivals.

## Arch controls

With 2,000 saved sessions, 50,000 seeded events, one live session and
42 groups, Dev 6067 and the query change alone used 0.20 and 0.19
CPU seconds over 20 idle seconds. During the series they used 0.77
and 0.62 CPU seconds over 17.0 and 17.3 wall seconds. Both had zero
extra walks. Watch p95 was close at 272 and 275 ms. This single pair
does not establish an idle CPU improvement.

The separate stage run at 10,000 saved sessions with a 12-second idle
interval matched 58 of 60 groups. Median journal timestamp to Watch
observation was 108 ms. Dispatch took another 2.9 ms at the median,
then the read and apply took 32.6 ms and delivery took 0.3 ms. Overall
median / p95 was 194 / 323 ms.

With ten active agents, 2,000 saved sessions, 50,000 seeded events
and 40 tool groups, the candidate had 896 / 1,465 ms median / p95
during heavy unrelated host activity. Only two groups were simple
enough for stage attribution. A repeat on a quieter host used
`--verbose` on both builds to sample counters after every group.
Dev 6069 measured 253 / 393 ms and the candidate 231 / 343 ms.
The respective maxima were 440 and 504 ms. Neither repeated run
needed an extra walk or a generation copy. The heavy run copied
2,010 rows. This comparison illustrates host sensitivity. It cannot
separate scheduling effects from contention in the publication path.

## Mac publication window experiment

A second private release build based on Dev 6069 included the range
query change, profile counters and a diagnostic switch for the native
index worker. It varied the quiet interval after seeing one distinct
binding. As soon as a second key appeared in the same batch, it
restored the normal 70 ms. It kept the 320 ms maximum, event barriers
and publication checks. All runs used 50,000 seeded events, jitter,
the counted foreground worker and publisher tracing.

The repeat reversed the order of the 40 and 70 ms arms. Its one-agent
pair included the additional stage counter probe. The probes matched
58 of 60 groups on each arm. The 10,000-session case used tool events.
Each cell of the latency column shows median / p95 / max in milliseconds.

| Live / saved | Groups | Quiet interval (ms) | Watch latency | Rows copied | Extra walks |
| --- | ---: | ---: | ---: | ---: | ---: |
| 1 / 2,000 | 40 | 70 | 345 / 478 / 562 | 4,002 | 0 |
| 1 / 2,000 | 40 | 40 | 316 / 396 / 426 | 0 | 0 |
| 1 / 2,000 | 40 | 15 | 328 / 413 / 436 | 0 | 0 |
| 1 / 2,000 | 60 | 40 | 336 / 442 / 556 | 2,001 | 0 |
| 1 / 2,000 | 60 | 70 | 383 / 438 / 492 | 0 | 0 |
| 2 / 10,000 | 26 | 70 | 391 / 634 / 663 | 30,006 | 0 |
| 2 / 10,000 | 26 | 40 | 394 / 484 / 496 | 10,002 | 0 |
| 10 / 2,000 | 32 | 40 | 560 / 975 / 2,414 | 12,060 | 6 |
| 10 / 2,000 | 32 | 70 | 490 / 951 / 982 | 2,010 | 9 |
| 10 / 2,000 repeat | 32 | 70 | 520 / 1,264 / 1,300 | 6,030 | 7 |
| 10 / 2,000 repeat | 32 | 40 | 504 / 953 / 1,113 | 8,040 | 7 |

Keep the 70 ms production setting. The one-agent median improved twice,
but the p95 improvement did not repeat. With ten agents the direction
of the p95 change depended on run order. Both 40 ms runs copied more
rows and exhausted a publisher retry once each. Neither 70 ms ten-agent
run exhausted a retry. The tests do not establish that the shorter
interval caused a particular outlier. They provide too little evidence
for reducing the interval under load.

The next useful experiment would distinguish a committed single update
from the start of a burst using an explicit completion signal. Any such
signal should only wake a reader, leaving revision and identity checks
intact. Further fixed timer changes are unlikely to resolve both cases.
