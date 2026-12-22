# Watch refreshes with saved sessions that require canonical reads

The [mixed-load measurements](2026-12-21-live-load.md) left two questions
about the interval before delivery. Can a few saved records bring back a
full walk every five seconds? Can one slow read delay the next cheap one?
Both occurred in isolated Arch runs against Dev 6111 (`709302f0b`).

## Reproduce the catalog comparison

Run the same driver against each release binary. The driver uses private
state, real tmux and synthetic hooks. Set `TMUX_TMPDIR` to an existing
isolated directory.

```sh
python3 -B scripts/bench/live-status.py --hgs "$bin" --watch-only \
  --stages --jitter --journal --tool-events --tool-exits --hook-locks \
  --saved 10000 --canonical-saved 5 --live 2 --history-events 50000 \
  --events 32 --idle-before 7 --idle-after 2 --count-clones \
  --trace-publishers --verbose
```

The first five saved records include `pausing: false`. Presence alone
requires reading the original binding. Both versions reported 9,995
certified saved sources and 64 index revisions with zero cloned rows in
each run. Each group waits for delivery before the next pause. Watch
latency ends at receipt in the driver. CPU seconds cover just the Watch
process. Extra walks count starts during the event window. The safety
column counts scheduled timer walks through that window, including the
initial idle sample.

| Arch | Extra walks | Safety | Idle CPU (7 s) | Event CPU / wall (s) | Watch p50 / p95 / max (ms) |
| --- | ---: | ---: | ---: | ---: | ---: |
| Dev 6111 | 4 | 3 | 2.18 | 9.15 / 24.03 | 370 / 1,685 / 2,766 |
| Dev 6111 | 4 | 4 | 2.16 | 9.12 / 23.74 | 356 / 1,581 / 2,722 |
| Candidate | 0 | 0 | 0.05 | 0.89 / 13.32 | 181 / 270 / 286 |
| Candidate | 0 | 0 | 0.05 | 0.68 / 13.22 | 168 / 281 / 317 |

One candidate run still scheduled a walk for a pending publication before
the timed events. With 34 saved sessions, 33 exceptions and eight events,
the candidate scheduled two safety walks. This exercises the count limit.

A separate diagnostic varied only the exception count in 34 saved records.
One of 25 live sessions alternated 72 foreground changes. A private driver
scheduled a peer tool cycle every 1,200 ms. With zero exceptions Dev 6111
started zero extra walks twice. With five it started seven and nine, with
p95 of 488 and 485 ms. The candidate with five started zero extra walks
twice, with p95 of 299 and 315 ms. Each candidate run completed 27 peer
cycles without a skipped slot. The diagnostic used a Watch-only adaptation
of the desktop background driver.

## Bound the exception set

Only a completed indexed walk can supply the private check set. Require
an exact source stamp, unique run and display name, matching session and
conversation identity, at least one certified saved row and full coverage
of the remaining roster. The worker reopens up to 32 files totaling at
most 2 MiB by stamp, with a 100 ms cooperative deadline. It verifies
identity and compares the projected rows with the existing catalog using
the usual change digest. A mismatch or failed read requests a walk. This
path cannot update a saved row or advance a cursor.

Keep the five-second terminal and saved checks and the five-minute safety
walk on covered catalogs. Overflow, unsupported rows or uncertain coverage
keep the ordinary five-second safety interval. Publication gaps, global
changes and structure changes retain their own triggers.

## Recover after a single expensive read

After a successful refresh costing at least 250 ms excluding writer wait,
one pending live batch can start 250 ms after completion. Recheck the
backlog, snapshot, pending work, unique live identities and 20-row limit
at dispatch. Retain the normal deadline for wider work. Only an actual
early start spends the allowance. Another ordinary start at least two
normal intervals after the previous start rearms it. Repeated slow work
keeps the four-times-cost spacing.

To isolate that effect, a private tmux shim delayed one invocation by
350 ms before the first event of selected pairs. Each four-pair block used
no delay, delay, delay, no delay. The driver paused 1.25 s before each
pair and sent the second event immediately after receiving the first.
The table measures the second event after a delayed first read. Each
sample has only eight such pairs. All used 34 ordinary saved records.

| Live | Version | Median (ms) | Max (ms) |
| ---: | --- | ---: | ---: |
| 20 | Dev 6111 | 1,176 | 1,290 |
| 20 | Candidate | 295 | 1,214 |
| 25 | Candidate | 282 | 1,217 |

Five of eight delayed pairs in each candidate run dispatched the follow-up
in about 249 ms. Three retained ordinary pacing. A pause in foreground
traffic need not leave the worker idle. A separate trace recorded an
intervening refresh between consecutive pairs. With 2.4 s pauses and
25 live sessions, six of eight dispatched early and two took over a
second to arrive (maximum 1,245 ms). The unit test covers a growing
batch, pending probes and walks, sustained slow reads and rearming.

These are short synthetic service measurements under variable host load.
They do not measure display frames, remote transport or the frequency of
slow reads in production.

## macOS publication during bursts

On Dev 6113 the new saved checks removed the five-second safety walks.
They also left these catalogs outside the existing macOS recovery path.
A hook can reach the journal while file events are still arriving. With
a small live roster, Watch can sample it independently and retry the
same revision interval. In the presence of even one saved exception
it would give the index only three pulses before requesting a walk.
That walk can itself fail to acquire a complete published view.

Reproduce with each release binary on the same Mac and a private
`TMUX_TMPDIR`.

```sh
python3 -B scripts/bench/live-status.py --hgs "$bin" --watch-only \
  --stages --jitter --journal --tool-events --tool-exits --hook-locks \
  --saved 10000 --canonical-saved 5 --live 10 --history-events 50000 \
  --events 32 --idle-before 7 --count-clones --trace-publishers --verbose
```

Four Dev 6113 runs with 5, 0, 0 and 5 exceptions started 4, 0, 4 and 8
extra walks respectively. Both catalog types can encounter a publication
stall. Each group waits for all ten live sessions to reach the expected
activity. Timing includes the actual hook processes, with two serialized
hooks per agent on completion. CPU columns include only the event window.

The candidate lets a checked roster use the same bounded publication
recovery as a fully indexed one on macOS. This requires 1–20 live slots.
The retry remains anchored to the first failed observation with a
five-second maximum. A mismatched revision stamp or pending journal
identity lookup keeps the three-pulse limit. Gaps still require a walk.
The independent saved probe can force replacement on any failed check.
Saved point updates still require their own original evidence.

| Build | Groups | Extra walks | Watch CPU (s) | Worker CPU (s) | Group median / p95 (ms) | Ready median (ms) | Rows copied |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Candidate | 32 | 0 | 3.21 | 1.06 | 567 / 789 | 598 | 0 |
| Dev 6113 | 32 | 4 | 6.74 | 2.12 | 605 / 892 | 825 | 10,010 |
| Dev 6113 | 32 | 6 | 5.29 | 4.42 | 550 / 1,028 | 710 | 40,040 |
| Candidate | 32 | 2 | 4.02 | 6.67 | 555 / 993 | 720 | 50,050 |
| Dev 6113 | 48 | 11 | 7.36 | 4.18 | 572 / 930 | 658 | 30,030 |
| Candidate | 48 | 0 | 4.71 | 3.95 | 548 / 854 | 579 | 30,030 |

The first four runs used the command above. The final pair used
`--events 48`. Across all three pairs (112 groups per arm), extra walks
fell from 21 to two and Watch CPU from 19.39 to 11.94 s. Worker CPU
rose from 10.72 to 11.68 s. Both arms copied 80,080 rows. The second
candidate run advanced six generations with a revision jump of 10,284.
The copy counter cannot rule out a fresh census.

Pooled group median / p95 moved from 574 / 950 to 553 / 872 ms. The
Working median moved from 356 to 362 ms and Ready from 728 to 604 ms.
Four groups took over a second on Dev 6113 and two on the candidate.
The worst observed group took 1,634 and 1,065 ms respectively. The
first two pairs alone gave p95 of 950 and 962 ms. Treat the size of
the latency improvement as uncertain. Keep the change for its consistent
reduction in Watch CPU and replacement walks. The tradeoff is that a
new membership observation can wait longer during publication races.

To exercise recovery, replace `--events 32` with `--events 8` and add
`--start-during-walk --revision-gap --idle-after 12`. The candidate
observed the forced gap, delivered one group during replacement and
accepted the final listing. No late rows or activity reversals were
observed. These measurements end at the local Watch stream and exclude
the desktop frame, remote link and initial load.
