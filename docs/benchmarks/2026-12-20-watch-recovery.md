# Watch recovery under concurrent publication on macOS

## Two independent paths

A poll without journal activity can wait for the index to publish a
saved row. A pulse with journal activity reads the revision interval
and resolves journal identities. On Dev 6077 only a successful saved
poll or a listing reset the timestamp of a pending saved poll. Short
publication races on opposite sides of successful journal reads could
therefore count as one continuous outage.

In a run with 10,000 saved rows and one live agent, groups 52 and 54
each recorded a failed saved poll. Watch refreshed rows from the
journal between failures. Group 56 triggered a full listing on its
first failed poll. The group took 1,841 ms, including 1,609 ms of
listing work. There was no row refresh in that group. Group numbers
start at zero.

Watch now clears the timer after validating the entire revision
interval and resolving all journal names on a clean catalog with no
pending listing. This includes success without a revision increase.
Partial pages, failed publication checks and speculative live probes
cannot reset it. The one-second timeout for a continuous outage and
the deadlines for revision retries are unchanged.

## Measurements

Run these commands for each release binary on the same Mac.

```sh
python3 -B scripts/bench/live-status.py --watch-only --journal --stages \
  --jitter --count-clones --trace-publishers --history-events 50000 \
  --idle-before 5 --saved 10000 --live 1 --events 64 --hgs "$bin"
python3 -B scripts/bench/live-status.py --watch-only --journal --stages \
  --jitter --count-clones --trace-publishers --history-events 50000 \
  --idle-before 5 --saved 2000 --live 10 --events 40 --tool-events --hgs "$bin"
```

The driver waits for Watch to report the target activity on all
expected run keys before starting another group. It verifies journal
entries, tool state and final publication. Timing starts at synthetic
tmux input and ends at the Watch delta. It excludes the desktop frame,
network and time to open the initial catalog. See the [previous idle
measurements](2026-12-20-watch-idle.md) for the fixture and CPU context.

With `--stages --verbose`, a walk sample shows the first scheduling
cause, source revision and journal position at that decision, then
queue, dispatch and completion times relative to the group start.
The adjacent journal cursor is the group's final position. A negative
offset indicates earlier work. The private Watch profile retains only
the latest dispatch and one queued request. It includes no names,
paths or row contents. Coalesced reasons remain separate counters.

`walk_overlap_ms` includes only intervals with one new dispatch, ordered
timestamps and completion during the group. A rejected walk also costs
time. Overlap alone cannot prove that the walk delivered the change or
account for time waiting in the queue. Older binaries report no samples.

## Discarded late recheck

A prototype tried to prove a small live-only interval just before a
publication timeout caused a listing. With ten agents it avoided one
of eight attempts across two 40-group runs. There were still five and
seven extra walks. It added another synchronous read to the Watch loop
and was removed. With one agent no recheck ran. That 64-group series
had zero extra walks and a maximum of 613 ms, compared with one extra
walk and 1,841 ms in the Dev 6077 trace above.

## Forced contention on Linux

With 2,000 saved sessions, two agents, 12 tool groups and
`--hold-publisher-ms 1000 --verbose`, the release candidate still ran
a required walk after the revision check timed out. The first request
observed journal position 50,010. The walk started 324 ms before
group 3, overlapped it for 38 ms and succeeded. The group ended at
journal position 50,014. All groups passed the state and journal
checks. There was one extra walk and no late row. The timing illustrates
why the scheduling cause and position must travel with the worker.
A repeat recorded 277 ms of listing work between the same two counter
reads but no qualifying overlap. All 12 groups again passed.

## Discarded second FSEvents marker

Another build combined the Watch timer fix with a worker experiment.
After receiving one quiet FSEvents marker for multiple bindings, the
worker waited for a second quiet marker if it had at least 20 ms left
in the existing deadline. This also ran on the single continuation.
The following release runs used fresh fixtures, in order. Durations
are median / p95 / max in milliseconds. Extra walks include rejected
dispatches. Copies count rows cloned between certified generations.
A full census can increase work without increasing that counter.

| Build | Saved | Live | Delivery | Extra walks | Copies |
| --- | ---: | ---: | --- | ---: | ---: |
| Two markers | 2,000 | 10 | 648 / 1,204 / 1,476 | 9 | 24,120 |
| Two markers | 10,000 | 1 | 379 / 460 / 714 | 0 | 0 |
| Dev 6077 | 2,000 | 10 | 641 / 911 / 2,220 | 6 | 14,070 |
| Dev 6077 | 10,000 | 1 | 369 / 477 / 1,939 | 1 | 40,004 |
| Dev 6077 | 2,000 | 10 | 619 / 1,193 / 4,684 | 9 | 8,040 |
| Two markers | 2,000 | 10 | 640 / 1,004 / 1,278 | 7 | 16,080 |

All 16 additional walks in the two ten-agent test runs with profiling
overlapped deliveries. Median overlap was 525 and 565 ms. The second
marker increased copies in both pairs, and the p95 change reversed
direction. The maximum improved in both pairs but the sample is too
small to attribute the difference to the marker. It was removed.
The single-agent control reached a revision timeout on this occasion.
The timer fix addresses a separate cause of unnecessary walks.

## Discarded check after a live read

The third experiment used one release binary with the timer fix and
a private switch. All four fresh fixtures ran ten agents with 2,000
saved sessions. Enabling the switch allowed another revision check
100 ms after a small live read acquired its lock, within the original
deadline. The hope was to observe a current index between bursts of
writes. An extra check was eligible only after a failed revision check
between the first and second pulse intervals.

| Extra check | Delivery, ms | Successful / attempted | Extra walks | Row reads | Active Watch CPU, s |
| --- | --- | --- | ---: | ---: | ---: |
| Off | 625 / 1,147 / 1,674 | 0 / 0 | 4 | 59 | 3.49 |
| On | 648 / 908 / 1,131 | 7 / 14 | 5 | 55 | 3.32 |
| On | 630 / 1,112 / 2,301 | 3 / 13 | 8 | 51 | 4.21 |
| Off | 633 / 911 / 1,238 | 0 / 0 | 4 | 59 | 3.25 |

Ten of 27 checks completed the interval without a pending walk or
retry. The enabled runs still had 13 extra walks versus eight in the
controls. The p95 and maximum moved in opposite directions between
pairs. No experimental switch or additional timer ships.

## Decision

Keep the stale timer fix and private measurements. The two ten-agent
controls still exceeded one second at the maximum. All completed
runs passed the journal and activity checks. These are small, paced
samples with varying publication work. They do not establish p99 under
sustained arrivals. For future work, capture the reason a point update
falls back to copying or census and the duration of the writer lock
for the same revision. Further timer changes have no consistent
benefit in the current evidence.
