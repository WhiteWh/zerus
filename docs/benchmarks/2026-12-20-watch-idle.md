# Quiet Watch on macOS

## Repeated reads

A private fixture ran the Dev 6075 CLI with 2,000 saved sessions, one
quiet terminal and 50,000 retained Activity events. Watch used 0.93 CPU
seconds over 22 seconds. A separate symbolized release build from
`4e5c0ca87` was sampled at a requested 1 ms interval for 21 seconds.
Of 605 samples in the main thread's `check_publication`, 594 passed
through `WatchCut::saved_change_since`. Opening both SQLite readers
included WAL shared memory setup with `ftruncate` and `pwrite`.
Directory verification also appeared repeatedly. The sample counts
include time spent waiting in system calls.

The first experiment matched every index directory timestamp and WAL
identity. It skipped zero reads with both 2,000 and 10,000 saved sessions.
In one quiet observation the certified WAL changed 18 times in about
four seconds. The empty file kept acquiring a new inode and the parent
directory timestamp moved with it.

## When a read may wait

Watch checks the activation policy once per pulse. The journal and
global inputs are checked independently. The Mac shortcut covers only
an applied catalog eligible for saved-row updates. It samples before
the verified read, so a change during that read can wake the next pulse.
It retains a sample only after success with no work, row publication
or revision advance. Repeated matches keep the original two-second
deadline. The terminal probe and periodic full check keep running.

The sample covers binding and control directory stamps, the objects
containing the two indexes and coverage files, both databases, their
WALs and rollback journals, coverage gaps and all certificate slots.
Only an empty private WAL is equivalent to an absent WAL. Directory
timestamps are significant for source membership. SQLite and certificate
directories are checked by identity, owner and mode with their individual
inputs checked separately. The hint keeps no descriptors, snapshots
or per-session entries. It never advances a cursor or serves data.
In-place binding edits still depend on the native index publisher.

The Mac worker uses its own sample after a complete step with zero
entries and no publication. It may skip opening the certified writer
only while the native feed is clean and its queue is empty. Restart,
loss, a delivery barrier, a prepared batch, a deferred rename or census
work all rule that out. Checks for replacement and disable, shared index
maintenance, the eight-row reconciliation step and the native wait stay
on the existing schedule. The hint never drains the native queue.

## Reproduction

Run on a private tmux fixture with the release CLI selected explicitly.

```sh
python3 -B scripts/bench/live-status.py --watch-only --journal --stages \
  --hgs "$bin" --history-events 50000 --jitter --saved 2000 --live 1 \
  --events 40 --idle-before 25 --idle-after 25 --count-clones
```

The driver waits one second before each idle measurement. It validates
late catalog deltas against the expected run keys and final activity.
`--count-clones` uses a foreground index worker and reports its idle
CPU separately. On Darwin, process CPU comes from `ps` at centisecond
resolution. Each figure excludes child processes. The active series
measures the command through the matching Watch delta. It excludes
desktop IPC and display time.

## First paired measurements

The first candidate and Dev 6075 used the same Mac. This version
could start collecting hints immediately. The 2,000-row pair ran
the candidate first with a counted worker. The 10,000-row pair ran
Dev 6075 first with the normal detached worker, omitting `--count-clones`.
Each pair had 40 groups. Idle columns give CPU seconds before / after
the series, each over 25 seconds. Active gives Watch CPU / wall time
in seconds. Delivery is median / p95 / max in milliseconds.

| Saved | Build | Idle Watch | Idle worker | Active | Delivery | Reads | Extra walks |
| ---: | --- | --- | --- | --- | --- | ---: | ---: |
| 2,000 | Dev 6075 | 1.33 / 1.34 | 2.44 / 2.50 | 2.28 / 24.0 | 378 / 463 / 516 | 42 | 0 |
| 2,000 | Candidate | 0.28 / 0.34 | 1.38 / 1.50 | 1.78 / 24.2 | 375 / 450 / 528 | 43 | 0 |
| 10,000 | Dev 6075 | 1.27 / 1.29 | — | 4.87 / 25.2 | 382 / 581 / 662 | 42 | 0 |
| 10,000 | Candidate | 0.34 / 0.31 | — | 5.65 / 25.1 | 387 / 539 / 712 | 44 | 0 |

Combined idle CPU at 2,000 rows fell by 56% before the series and 52%
after it. Neither build cloned rows in that pair. Both 10,000-row runs
advanced three generations. The candidate consumed more active CPU in
that pair. All final idle windows had zero further walks. The candidate
skipped 88 empty reads in each final window including the settling second.

The repeat at 10,000 rows reversed the order and used a counted worker
with 12-second idle windows. Combined idle CPU fell from 1.75 to 0.85
seconds before activity and from 1.79 to 0.88 after. Watch alone used
0.61 / 0.60 seconds on Dev 6075 and 0.16 / 0.17 on the candidate. Active
Watch CPU was 3.06 versus 5.50 seconds. Delivery was 350 / 448 / 542 ms
versus 363 / 437 / 1,812 ms. The candidate scheduled one additional
walk for an unready revision. Its walk work total was 1,693 ms. The
baseline had zero extra walks. These counters do not match a walk to
an individual delivery.

With 50 groups, five idle seconds before the series and publisher
tracing, Dev 6075 used 6.15 active Watch CPU seconds over 30.8 seconds
and the first candidate used 6.38 over 31.9. Delivery was 377 / 448 /
514 ms and 369 / 613 / 890 ms respectively. The worker copied 10,001
and 40,004 rows. Neither needed a walk. Active CPU varied with the
amount of work and was higher on the first candidate in all three
10,000-row comparisons.

The retained design waits a second after activity before even sampling
the idle inputs. Watch restarts that interval on journal activity, retries
or a changed saved projection. The worker restarts it on a publication,
an incomplete step or a busy WAL. Ordinary verified reads and native
event handling continue during that second.

## Final candidate

The final pair used 10,000 saved rows, 50 groups, `--trace-publishers`,
`--count-clones` and 25-second idle windows. The candidate ran first.

| Build | Idle Watch | Idle worker | Active | Delivery | Reads | Extra walks |
| --- | --- | --- | --- | --- | ---: | ---: |
| Dev 6075 | 1.30 / 1.30 | 2.41 / 2.56 | 8.26 / 32.2 | 375 / 506 / 1,902 | 51 | 1 |
| Candidate | 0.34 / 0.35 | 1.45 / 1.44 | 5.71 / 31.9 | 384 / 512 / 1,835 | 53 | 1 |

Combined CPU fell from 14.8% to 7.2% of a core before the series and
from 15.4% to 7.2% afterwards. Neither final idle interval incurred a
walk. Active CPU went down in this comparison. The runs differed in
publication work. The candidate copied 20,002 rows, Dev 6075 copied
none. The evidence supports lower idle CPU. It does not establish a
reduction in active CPU or latency across workloads.

Both runs had a long tail. After startup, the counters recorded one
`point_pending` walk on Dev 6075 and one `index_pending` walk on the
candidate. Their total walk work during the series was 1,743 and
1,764 ms respectively. The next useful trace would connect a delayed
revision to the recovery decision and the first subsequent delta
without weakening coverage or extending the live retry deadline.

Repeating the 2,000-row reproduction command on the final candidate gave
0.34 / 0.32 CPU seconds for Watch and 1.43 / 1.41 for the worker. Watch
used 1.61 active seconds over 24.5 seconds. Delivery was 379 / 472 /
495 ms with 44 reads and zero extra walks.

### Ten simultaneous tool sessions

These are separate stress runs at 2,000 saved rows with `--live 10`,
`--tool-events`, `--count-clones` and publisher tracing. The 34-group
runs also measured CPU with five idle seconds before the series.
No group in the final run qualified for individual stage attribution.

| Build | Groups | Delivery | Reads | Extra walks | Copied rows |
| --- | ---: | --- | ---: | ---: | ---: |
| First candidate | 26 | 654 / 1,399 / 1,565 | 37 | 4 | 12,060 |
| Dev 6075 | 26 | 644 / 895 / 948 | 34 | 5 | 8,040 |
| Dev 6075 | 34 | 645 / 1,190 / 1,201 | 48 | 7 | 18,090 |
| First candidate | 34 | 643 / 893 / 1,158 | 48 | 0 | 16,080 |
| Final candidate | 34 | 635 / 1,223 / 1,396 | 42 | 13 | 16,080 |

Every series delivered all expected groups and passed the journal
checks. The final stress case still spent 6.2 seconds on walks and
2.5 seconds waiting for refresh locks. The 13 walks are a concern.
They include retries, so a walk count alone cannot identify how many
distinct changes required recovery. Watch used 4.02 active CPU seconds
over 29.7 seconds versus 3.84 over 29.9 on Dev 6075. The median
time to the last journal entry varied from 306 to 451 ms across the
34-group cases. Busy-host tail latency remains unresolved.

## Post-commit wake experiment

A private release build with the Watch shortcut, before the worker
shortcut, also tested an optional notification. The benchmark worker
sent a nonblocking datagram after a successful step with a published
cut. The certificate file alone would be premature. Publication stages
that file before the SQLite commit and may still abort.

The receiver could wake one retained live interval once, provided no
catalog job or scheduled read had priority. It repeated the normal
publication checks without polling the journal or moving its cursor.
The control used the same binary without the socket. Both ran with
2,000 saved rows, 50,000 historical events, jitter, stage probes and
`--count-clones --tool-events --trace-publishers`. Rows are in run order.
Times are median / p95 / max in milliseconds. Reads count row refreshes
during the series. Early reads are expedited probes that queued work.

| Live | Groups | Wake | Early reads | Watch latency | Reads | Copied rows | Extra walks |
| ---: | ---: | --- | ---: | --- | ---: | ---: | ---: |
| 1 | 36 | On | 25 | 314 / 549 / 598 | 40 | 0 | 0 |
| 1 | 36 | Off | 0 | 385 / 488 / 520 | 37 | 2,001 | 0 |
| 10 | 26 | Off | 0 | 663 / 1,180 / 1,271 | 35 | 16,080 | 6 |
| 10 | 26 | On | 15 | 616 / 1,095 / 1,699 | 44 | 14,070 | 1 |
| 1 | 36 | Off | 0 | 387 / 529 / 546 | 39 | 0 | 0 |
| 1 | 36 | On | 23 | 315 / 443 / 474 | 39 | 2,001 | 0 |

The single-agent median improved twice, but p95 changed direction.
With ten agents the wake arm did more row reads, fewer walks and had
a worse maximum. These short runs do not establish that the signal
caused the outlier. The extra socket and wake path remain experimental.
For a future trial, match the wake to the complete batch of committed
keys. A publication from one writer can arrive while others still
hold the canonical writer lock.
