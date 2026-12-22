# Which Watch refresh delivered one live status?

2026-12-21, T-lp2l2j. Follow-up to the [selected desktop badge](2026-12-21-live-frames.md).

## Decision

Keep the existing production schedule. Two private experiments either
almost never qualified or brought detection forward without a reliable
improvement in delivery. The committed change adds attribution to the
opt-in Watch counters and the isolated driver. The stream and normal
application settings are unchanged.

## Measurement

Ten synthetic Codex agents ran real hooks over a private tmux socket with
10,000 saved bindings and 50,000 historical events. Every group alternated
a tool start with a completion (PostToolUse then Stop), with jitter of
0–500 ms between completed groups. The whole group must pass activity,
tool membership, journal order and final index checks. These are warm,
closed-loop measurements through Watch. They exclude GUI and IPC time.

```bash
python3 -B scripts/bench/live-status.py --watch-only --journal --tool-events \
  --tool-exits --stages --jitter --count-clones --saved 10000 --live 10 \
  --history-events 50000 --events 64 --idle-before 2 --idle-after 3 --hgs "$bin"
```

The previous `stage_samples` check requires one journal observation and
one refresh in the whole group. The driver now also tracks the same
fixed run as in the desktop benchmark. Only profile mode accepts
`ZERUS_WATCH_PROFILE_RUN`. It keeps the last transition of that run and
eight numeric poll intervals. No identifiers, paths or payloads are added
to the report.

- `focus_watch` ends at the first matching upsert for that run.
  `focus_exit_to_watch` subtracts the matching Stop process exit, even
  if the upsert arrived first. Both are independent of stage attribution.
- `focus_reads` counts groups with one activity transition matching that
  run in a completed row refresh inside the measured interval. The
  driver reports dispatch from group start, read through application,
  state lock wait within the read and delivery after application. A
  replacement walk can also supply an update. Missing stages stay absent.
- `focus_polls` additionally requires a unique interval covering the
  selected run's last journal sequence before dispatch. The row can
  be read for another reason before its own poll. In that case the
  driver does not borrow a timestamp from the rest of the group.
  The journal timestamp precedes commit.

### Reference with per-run attribution

The CLI used the scheduling code from afcd7360c with the new probes.
Both hosts ran 64 groups. Times below are median / p95 in milliseconds.
Lock wait is part of read time. The stage populations differ.

| Host | Group matches | Run reads | Polls | Journal to poll | Poll to dispatch | Read | Lock wait | Apply to delivery |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Arch | 24 | 64 | 57 | 117 / 213 | 4 / 256 | 37 / 58 | unavailable | 1 / 4 |
| Mac | 1 | 59 | 28 | 74 / 224 | 33 / 274 | 111 / 300 | 55 / 243 | 1 / 7 |

The Mac had five extra walk attempts. Arch had none. Only macOS times
lock contention separately. The driver omits that field on Arch.

## Rejected experiments

### Probe on a quiet retry

At the existing 100 ms publication retry, a private build allowed an
early verified live probe if the journal data version had not changed.
The candidate took that path in zero of 64 groups on Arch and once on
Mac. The Mac series overlapped other builds. It is useful for counting
opportunities, not for estimating a latency change.

### Check the journal between active pulses

For two seconds after a named event, a private build could check SQLite's
data version halfway through a 250 ms pulse. It required an idle catalog
with a verified small live subset, no pending refresh, publication retry,
resync or backlog. Only a changed version triggered an early catalog poll.
The usual refresh pacing and full-list verification stayed in place.

Each row below is a new 48-group fixture with the same driver. CPU is
the sum of process CPU seconds for Watch and the index worker during
the active interval. It excludes hooks and tmux. The exit column covers
24 completions. Timing columns use milliseconds. The group column ends
when every agent has the target activity.

| Host / live | Run | Journal to poll median | Group median / p95 | Selected exit to delivery median / p95 | Reads | Extra walks | CPU s |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Arch / 10 | Control 1 | 125.4 | 251.6 / 378.6 | 185.8 / 277.1 | 53 | 0 | 2.26 |
| Arch / 10 | Trial 1 | 58.7 | 229 / 483.2 | 178 / 361.9 | 66 | 0 | 2.70 |
| Arch / 10 | Trial 2 | 77.6 | 230.5 / 379.4 | 175.3 / 284.8 | 60 | 0 | 2.70 |
| Arch / 10 | Control 2 | 117 | 222.1 / 358.8 | 182.7 / 262.4 | 55 | 0 | 2.26 |
| Arch / 1 | Control 1 | 111.4 | 172 / 270.6 | 147.5 / 238.4 | 48 | 0 | 1.29 |
| Arch / 1 | Trial 1 | 43.6 | 163.8 / 256.9 | 148.5 / 234.8 | 51 | 0 | 2.27 |
| Arch / 1 | Trial 2 | 49.4 | 153 / 225.6 | 141.2 / 220.1 | 49 | 0 | 1.43 |
| Arch / 1 | Control 2 | 104.1 | 167.8 / 279.7 | 149.8 / 257.7 | 48 | 0 | 1.95 |
| Mac / 10 | Control 1 | 79.9 | 574 / 878.7 | 161.5 / 409.5 | 79 | 0 | 5.91 |
| Mac / 10 | Trial 1 | 62.8 | 584.8 / 837.8 | 263.5 / 430.4 | 72 | 0 | 13.91 |
| Mac / 10 | Trial 2 | 76.4 | 586.3 / 885.7 | 223.2 / 406.2 | 70 | 5 | 14.26 |
| Mac / 10 | Control 2 | 129.1 | 569.3 / 883.8 | 202 / 329.4 | 74 | 0 | 6.40 |

For ten live agents on Arch the trial made 126 reads against 108 in
the controls. Combined CPU rose from 4.52 to 5.40 seconds across the two
runs. Both pairs had a higher group p95. Even with one live agent,
detecting the journal change earlier made little difference to the
median interval from Stop exit to delivery.

On Mac, combined CPU was 12.31 seconds for the controls and 28.17
seconds for the trial. The trial had five extra walk attempts, all
in one run. The two pairs disagree on the direction of the group p95
change. Background work and generation changes varied, so these runs
cannot isolate the cause of the CPU difference. They provide no
justification for another wakeup.

Before changing scheduling again, measure the selected hook's time
waiting for the state lock alongside Watch's lock wait during the same
burst. Earlier observation can overlap writes or precede certification
and require another read. Preserve verified ownership, durable publication,
the revision cursor and the independent terminal probe.

The [hook lock measurements](2026-12-21-hook-locks.md) pair the
two clocks and check how unrelated terminal sessions affect delivery.
