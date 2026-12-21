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
