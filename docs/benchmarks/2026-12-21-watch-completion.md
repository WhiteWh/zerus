# Tool completion during Watch recovery

## Where the time went

Ten synthetic Codex sessions alternated tool starts with completions.
Each start emits PreToolUse. Each completion runs two hooks per agent in
order, PostToolUse and Stop. All 20 writers share the session lock.
Temporary monotonic timers in a private Mac release build from Dev 6083
recorded durations only. The table shows mean milliseconds per call
over 320 calls of each kind with 10,000 saved rows and 50,000 historical
events.

| Hook | Wait and recovery | Held | Terminal | Caller ancestry | Event log | Session write |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| PreToolUse | 128.5 | 28.0 | 9.6 | 0 | 1.3 | 16.7 |
| PostToolUse | 139.6 | 30.2 | 9.8 | 2.4 | 1.5 | 16.2 |
| Stop | 254.0 | 28.6 | 9.2 | 0 | 1.5 | 17.7 |

The last four columns are parts of lock occupancy. The private tmux
wrapper contributes to terminal time. File and directory syncs remain
mandatory. The candidate avoids the process walk for ordinary macOS
PostToolUse calls with no new Advisor context. A pending setting still
requires main caller verification before delivery. This can save a few
milliseconds per writer. It cannot explain multi-second differences.

Of 20 full attempts across startup, the burst and recovery, eight timed
out on admission, nine failed before final validation, one failed at
validation and two succeeded. A single unready revision interval started
the replacement cycle during the burst. A separate uninstrumented Dev
6083 run with 96 groups needed no extra walks. Uncontrolled runs alone
cannot isolate the effect of this change.

## A reproducible stall

The first prototype coalesced transient publication retries. In a Mac
run with 96 groups it observed a gap in retained revisions, then observed
the same gap 92 more times while the replacement was pending. Watch took
4,226 ms at p95. The p95 from the last Stop timestamp to all ready deltas
alone was 3,723 ms. The previous [overlap fix](2026-12-21-watch-live-walk.md)
could read live rows during a walk. Between attempts the gap prevented
the ordinary journal path from scheduling a row refresh.

The candidate also uses journal activity to re-read the verified live
subset between attempts during a gap. The source cursor stays pinned.
Repeated observations of the gap do not reset the retry deadline. The
first mandatory walk, global changes, terminal checks and cost limits
retain their own schedules.

Use the same driver for both release binaries. The first command forces
the gap. The second measures ordinary paced delivery.

```sh
python3 -B scripts/bench/live-status.py --watch-only --journal --stages \
  --jitter --count-clones --trace-publishers --history-events 50000 \
  --saved 10000 --live 10 --tool-events --events 32 --idle-before 1 \
  --idle-after 12 --start-during-walk --revision-gap --verbose --hgs "$bin"
python3 -B scripts/bench/live-status.py --watch-only --journal --stages \
  --jitter --count-clones --trace-publishers --history-events 50000 \
  --saved 10000 --live 10 --tool-events --events 96 --idle-before 5 \
  --idle-after 9 --verbose --hgs "$bin"
```

The gap driver touches the fixture's favorites file once, waits for an
actual replacement dispatch and starts input. After the first group it
waits for the corresponding published snapshot and raises the private
revision history floor to that revision. All rows remain intact because
a live point proof can still depend on predecessor records. The test
requires an observed gap and a successful last walk by the end of the
quiet interval. Each group checks all ten run keys, activity, active
tools and exact journal order. The driver also checks late frames and
the final published snapshot.

Timings run from synthetic tmux input to the last matching Watch delta.
Journal timestamps precede commit. Each group waits for the previous
delivery and adds 0–500 ms of deterministic jitter. Worker CPU, GUI
frames, desktop IPC and network transport are outside the Watch CPU
and latency comparison. Extra walks include the forced dispatch and
rejected attempts after startup, before the final quiet interval.

## Forced gap, 32 groups per run

Latency columns are milliseconds. Ready covers the 16 completions.
Stop measures input to the last Stop timestamp. Stop to ready measures
the remaining time for each completion before taking the percentile.
That interval includes the end of the writer transaction. The 95th
percentile of 16 observations is the maximum. CPU is Watch process
time over the active interval. The rows follow run order on each host.

| Host and build | Median | p95 | Max | Ready p95 | Stop p95 | Stop to ready p95 | Over 1 s | Walks | CPU, s | Wall, s |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Arch Dev 6083 | 1510 | 4070 | 4081 | 4081 | 319 | 3916 | 18 | 19 | 16.71 | 59.6 |
| Arch candidate | 233 | 561 | 648 | 648 | 181 | 467 | 0 | 5 | 4.71 | 16.7 |
| Arch candidate | 251 | 594 | 626 | 626 | 186 | 440 | 0 | 5 | 4.51 | 17.2 |
| Arch Dev 6083 | 1221 | 4113 | 4122 | 4122 | 392 | 3961 | 17 | 19 | 16.05 | 55.0 |
| Mac candidate | 582 | 982 | 1224 | 1224 | 1110 | 439 | 1 | 5 | 4.26 | 29.9 |
| Mac Dev 6083 | 2050 | 4248 | 4290 | 4290 | 836 | 3731 | 18 | 17 | 13.16 | 77.9 |

All six runs observed a gap, preserved event order and ended with a
validated replacement. No late rows crossed the sample barriers. The
first Arch pair overlapped local compilation or tests. The reverse
order reproduced the improvement. On Arch the total CPU consumed per
burst fell by about 72%, with similar CPU use per active second. On Mac
the candidate's slowest Stop timestamp was later than the baseline's.
The major gain came after that timestamp. Even on this run, 1.11 s
elapsed before one group reached its last Stop timestamp.

## Paced groups without a forced gap

These runs have 96 groups including 48 completions. Timing and CPU
columns use the same definitions.

| Host and build | Median | p95 | Max | Ready p95 | Stop p95 | Stop to ready p95 | Over 1 s | Walks | CPU, s | Wall, s |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Arch candidate | 269 | 411 | 583 | 449 | 218 | 246 | 0 | 0 | 4.05 | 50.4 |
| Arch Dev 6083 | 280 | 394 | 425 | 403 | 188 | 248 | 0 | 0 | 3.88 | 49.8 |
| Mac Dev 6083 | 596 | 961 | 1202 | 1015 | 650 | 365 | 3 | 0 | 10.97 | 80.6 |
| Mac candidate | 592 | 1056 | 1135 | 1072 | 776 | 427 | 5 | 17 | 11.54 | 79.7 |

Neither Arch run required another walk. Ordinary Arch p95 was slightly
higher in the candidate. On Mac the baseline saw no retention gap and
the candidate observed 88 gap invalidations while a walk was already
pending. The candidate saw a lower maximum and higher p95. These runs
do not establish a general improvement in hook throughput or typical
latency. They do show that the candidate kept delivering activity when
a gap occurred naturally. All runs accepted the final replacement or
retained the original accepted catalog and passed the ordering checks.

## Remaining limit

The next useful measurement is input to durable Stop under real Mac
writer contention, separating terminal launch, filesystem syncs and
the cost of competing index writers. Keep terminal and run validation
inside the lock, preserve durable writes, and compare the same number
of hook calls. The synthetic tool groups here do not measure a user
interface frame or establish an end-to-end latency bound.
