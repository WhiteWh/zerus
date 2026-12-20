# Concurrent hook writes and live session updates

## What occupies the state lock

Temporary instrumentation in an isolated macOS release build timed each
stage with a monotonic clock. The diagnostic collected stage durations
only, with no session text. Ten synthetic Codex sessions alternated
prompt and stop over a catalog of 2,000 saved sessions. The harness
launches real hooks and a private tmux server through a shell wrapper.
Terminal times include that wrapper. The first run used Dev 6065 source
and 220 events. The second used the directory change and 260 events.

| Mean milliseconds per event | Dev 6065 | Directory change |
| --- | ---: | ---: |
| State lock admission including recovery | 189.4 | 153.6 |
| Work under the lock | 42.7 | 34.4 |
| Terminal check | 9.7 | 9.3 |
| Advisory process index preparation | 8.6 | 1.8 |
| Canonical file publication | 13.8 | 14.3 |

The last three rows are parts of the work under the lock. The old
directory open flushed the parent even when it had found an existing
child. The advisory index now syncs the pinned parent on creation and
verifies both directories on every open. It retains the private mode
check and exclusive creation. A competing creator still cannot replace
the entry. Other directory callers keep their previous sync behavior.

File sync and directory sync for the actual session took about 6.9 ms
each. Both remain in place. The main Codex caller and task check took
another 2.3 ms on average. A second change avoids walking the caller's
process tree on events with no use for that proof. Native task tools,
terminal input attribution and advisor context still require proof.
Session admission, routing and clear checks remain separate.

The first change alone moved Watch median from 592 to 476 ms, with
p95 of 649 and 663 ms. Shorter time under the lock does not guarantee
a faster Watch update. The index worker and Watch have independent
schedules. Use the paired runs below to assess the delivery path.

## Reproduction

Use the same driver for the installed and candidate binaries. Run each
workload for both builds before moving to the next one.

```sh
python3 -B scripts/bench/live-status.py --hgs "$binary" --journal --jitter \
  --saved 2000 --live 10 --events 40
python3 -B scripts/bench/live-status.py --hgs "$binary" --journal --jitter \
  --watch-only --tool-events --trace-publishers --count-clones \
  --saved 2000 --live 10 --events 30
```

Each group waits for the previous one and adds 0–500 ms of deterministic
jitter. The timer starts before tmux input. The desktop endpoint checks
all run keys in the committed catalog. The Watch endpoint checks the
requested activity on every key and verifies the active tools. These
are measurements of a warm local catalog. They exclude UI rendering,
network transport and continuously arriving work.

`--journal` checks the fixture's Activity rows after timing each group.
It reads at most the expected number of events plus one via the sequence
index and requires the exact sequence per run. A tool group starts with
PreToolUse and the next group requires PostToolUse followed by Stop.
The journal timestamps are taken while preparing the event before its
transaction commits. `journal_first` and `journal_last` measure time
from input to those timestamps. `journal_span` measures the time between
them, including work between consecutive hooks. It is not a lock timer.

An earlier strict counter read stopped on an extra delta in a tool run
on each platform. Those runs are excluded. In journal mode the counter
barrier counts late upserts only for known live keys still showing the
requested activity. Removals, other keys, regressions and other catalog
frames fail the run. The ordinary counter barrier remains strict.

## Mac results

Each cell gives the median and p95 in milliseconds. A is installed Dev
6065, B is the release candidate with both changes. The repeat reverses
the order. Each row represents a pair of runs on the same Mac. The
desktop runs alternate prompts and stops. The Watch runs alternate tool
starts and finishes using the counted foreground index worker. The
desktop runs use the normal background worker. For the larger Watch
catalog use the second command
above with `--saved 10000 --live 2`.

| Endpoint | Live / saved | Groups each | Order | A journal span | B journal span | A delivery | B delivery |
| --- | ---: | ---: | --- | ---: | ---: | ---: | ---: |
| Desktop | 10 / 2,000 | 40 | AB | 336 / 513 | 282 / 409 | 598 / 676 | 514 / 938 |
| Desktop | 10 / 2,000 | 40 | BA | 444 / 575 | 337 / 404 | 606 / 1,187 | 564 / 975 |
| Watch | 10 / 2,000 | 30 | BA | 303 / 732 | 287 / 608 | 746 / 1,127 | 625 / 856 |
| Watch | 2 / 10,000 | 30 | AB | 90 / 162 | 35 / 104 | 416 / 602 | 396 / 546 |

Both ten-session desktop pairs reached the last journal timestamp
earlier at p95 (602 to 468 ms and 635 to 492 ms). Median time to all
desktop rows improved in both pairs, but p95 moved in opposite
directions. In the first pair the index advanced by 403 and 2,409
revisions respectively. In the repeat both advanced by about 2,410.
A census can overlap the measurements. The candidate's slowest group
took 1,141 ms. The short runs do not establish a tail latency guarantee.

In the ten-session tool pair the refresh worker spent 4.15 and 2.34
seconds in total waiting for the state lock. Each build exhausted the
publisher retry budget once. Extra walks fell from five to three and
the clone counter fell from 14,070 to 10,050 rows. With two live
sessions the baseline exhausted seven publisher retries and cloned
50,010 rows. The candidate had neither, but started one extra walk
and advanced by 10,058 revisions. A zero clone count can still include
a full census. Neither Watch pair had late rows at the final barrier.

### A single live session

The single-session control used 2,000 saved sessions. The journal
column gives the p95 time to the single event. Desktop columns give
median / p95 to its committed row in milliseconds.

| Groups each | Order | A journal | B journal | A desktop | B desktop |
| ---: | --- | ---: | ---: | ---: | ---: |
| 20 | BA | 95 | 94 | 348 / 448 | 382 / 537 |
| 48 | AB | 110 | 93 | 371 / 465 | 358 / 515 |

The two shorter pairs had slower p95 desktop delivery with the
candidate despite similar or earlier journal and binding timestamps.
A further pair used 100 groups each, candidate first, with
`--stages --verbose` to separate binding publication, Watch receipt
and desktop processing. These extra probes sample one exact binding
version and change the workload.

| Stage | A median / p95 (ms) | B median / p95 (ms) |
| --- | ---: | ---: |
| Input to binding | 77 / 108 | 72 / 99 |
| Binding to Watch receipt | 302 / 392 | 297 / 372 |
| Service apply | 0.8 / 1.2 | 0.8 / 1.3 |
| Input to desktop row | 387 / 490 | 379 / 455 |

The longer pair did not reproduce the p95 increase. The slowest
candidate group reached the binding at 42 ms, the matching index
version at 155 ms, Watch at 701 ms and the desktop row at 704 ms.
Only 47 baseline and 46 candidate groups sampled an exact index
match before delivery, all on the transition to ready. The slowest
baseline group already took 687 ms to reach the binding. The most
useful next measurement is the wait between a known journal change,
the next eligible live read and Watch delivery. Keep idle polling and
the durability of actual session writes unchanged.

Across these paired Mac runs each version produced 1,508 expected
journal events. All sampled groups matched their exact per-run sequences.
This checks the synthetic hooks in this workload. It does not cover
arbitrary providers or the Mac renderer.

## Why the runtime changes are limited to macOS

An earlier prototype applied both shortcuts on Linux too. With ten live
sessions and 2,000 saved, four runs of 60 groups each in ABBA order on
Arch yielded these pooled times to all desktop rows. The benchmark's
temporary home was on tmpfs.

| Build | Median | p95 | Max |
| --- | ---: | ---: | ---: |
| Dev 6065 | 229 | 311 | 446 |
| Cross-platform prototype | 246 | 337 | 437 |

Two shorter tool pairs also disagreed on direction. There was no
reliable Linux improvement to justify changing the runtime path there.

A separate disk-backed Arch control used the final code and the ignored
`record_write_cost_at_10k_and_100k_sessions` test. This debug-mode test
warms up ten times, then measures 100 writes per case including canonical
file sync. It uses synthetic process identities and excludes native
process verification, full catalog reads, Watch and the UI.

| Synthetic bindings | Stable write median / p95 (ms) | Changed binding median / p95 (ms) |
| ---: | ---: | ---: |
| 10,000 | 1.81 / 2.28 | 3.88 / 5.02 |
| 100,000 | 1.76 / 2.17 | 3.83 / 4.74 |

The single-write timings stayed close across these sizes. This does
not measure initial indexing or concurrent production load.
