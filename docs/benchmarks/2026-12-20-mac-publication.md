# Native change delivery and catalog copies, 2026-12-20

## Method

The [earlier measurements](2026-12-20-live-derivation.md) identified
repeated generation copies during ordinary live activity. The same
strict driver ran with isolated synthetic Codex sessions, real tmux,
real hooks and a resident index. Each group alternates all agents
between working and ready. The driver requires the requested activity
for every run before starting the next group. It rejects unexpected
catalog frames. Copy counts come from a private worker matched to the
exact database, epoch, generation and high-water revision.

Times below are milliseconds from group submission to the last required
Watch row. They include hook and filesystem work. They exclude the
desktop queue, renderer and paint. Groups are sequential with jitter.
These shared hosts do not model sustained open-loop arrival rates.
The first Linux control and the intermediate build requested verbose
counters after each group. The repeated 100-group control used the same
final counters as the candidate. Interpret small differences with care.
An extra walk means an additional eligible Watch walk after bootstrap.
A generation copy is separate work in the index.

```sh
python3 -B scripts/bench/live-status.py --watch-only --jitter --count-clones \
  --hgs target/release/hgs --saved 50000 --live 20 --events 100 --trace-publishers
python3 -B scripts/bench/live-status.py --watch-only --jitter --count-clones \
  --hgs target/release/hgs --saved 50000 --live 20 --events 24 --trace-publishers \
  --idle-before 40 --hold-publisher-ms 140
python3 -B scripts/bench/live-status.py --watch-only --jitter --count-clones \
  --hgs target/release/hgs --saved 2000 --live 10 --events 50
```

## Linux

The first experiment moved quiet sampling before the gate shared with
canonical writers. Exhausted retries fell to zero but p95 regressed.
In a separate instrumented run, nine incomplete drains each consumed
256 raw events for only 15 distinct binding keys. Temporary files and
other activity use that same budget. All nine led to copies.

The next version retains up to 32 candidate keys over one yield, then
reacquires the gate and reads the entire union again. It keeps both the
raw event limit per step and the final check after staging.

| 50,000 saved, 20 live, 100 groups | p50 | p95 | p99 | Max | Exhausted retries | Copied rows | Extra walks |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Dev 6051, verbose | 357.5 | 671.5 | 856.8 | 984.2 | 8 | 150,060 | 0 |
| Dev 6051, repeat | 325.4 | 697.5 | 793.0 | 826.3 | 6 | 150,060 | 0 |
| Sampling outside gate only | 360.4 | 1,033.8 | 1,335.8 | 2,118.1 | 0 | 450,180 | 0 |
| One bounded continuation | 318.8 | 544.6 | 718.6 | 724.4 | 0 | 0 | 0 |

With a deliberate 140 ms writer hold after 40 seconds idle, the candidate
reported three exhausted retries and copied one generation of 50,020
rows. All 24 groups arrived with zero extra walks, p95 708.8 ms and
maximum 1,152.7 ms. Genuine write gaps still require recovery.

A second run with 150 groups gave the following results. This is
3,000 requested status changes in each build. Counts are per group
for latency and per run for copies and retries.

| 50,000 saved, 20 live, 150 groups | p50 | p95 | p99 | Max | Exhausted retries | Copied rows | Extra walks |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Dev 6051, verbose | 333.7 | 568.6 | 1,035.8 | 1,038.7 | 5 | 100,040 | 0 |
| Candidate | 324.3 | 511.2 | 782.1 | 820.2 | 0 | 0 | 0 |

For a separate [WebKit measurement](2026-12-20-live-derivation.md#reproduction),
the same isolated Tauri development client ran on Xvfb with 10,000 saved
and five live sessions for 40 groups. The candidate ran first. Time to
the second frame showing the selected status was similar. Dev 6051 gave
250.1 / 348.2 / 369.3 ms at p50 / p95 / max, the candidate gave
260.1 / 341.1 / 369.0 ms. Both indexed all 200 changes without a new
generation. This small group does not demonstrate a visible speedup.

## macOS

In a small native probe with the original 50 ms stream latency, a
synchronous flush returned in under 0.1 ms while delivery of the marker
could take another 62 ms. A release build that only flushed still copied
11 generations in 12 groups of two agents. The worker now requests 5 ms
stream latency and waits on the callback queue. The deadline only limits
the wait. It cannot certify delivery.

| Saved | Live | Groups | Build | p50 | p95 | Max | Generations copied | Extra walks |
| --- | ---: | ---: | --- | ---: | ---: | ---: | ---: | ---: |
| 2,000 | 2 | 40 | Dev 6051 | 483.0 | 703.2 | 746.4 | 40* | 0 |
| 2,000 | 2 | 24 | Candidate | 482.2 | 716.7 | 830.3 | 9 | 0 |
| 2,000 | 10 | 50 | Dev 6051 | 869.6 | 2,671.6 | 2,888.6 | 86 | 18 |
| 2,000 | 10 | 32 | Candidate | 842.8 | 1,830.8 | 1,943.7 | 39 | 10 |
| 10,000 | 2 | 12 | Candidate | 399.7 | 853.0 | 853.0 | 3 | 0 |

The starred run counted generation changes without worker accounting.
The candidate copied 18,018, 78,390 and 30,006 rows respectively.
Different group counts limit direct comparisons. At 10,000 rows the
[earlier Dev 6049 run](2026-12-20-live-derivation.md#mac-validation-and-writer-contention)
copied 70,014 rows and peaked at 3.84 seconds over 12 groups.
The candidate still sometimes rebuilds. In particular, two agents on
the smaller catalog saw no improvement in p95. The ten-agent tail
remains well over one second. A next investigation should distinguish
delayed FSEvents, competing canonical writes and unrelated changes
to directory stamps before changing any timeout.

## Recovery checks

Linux tests inject a second key during a busy open, fill one and two
native pages with unrelated directory activity, and delete a binding
between pages. Darwin tests use a real FSEvents stream with a pinned
synthetic process, interrupt staging and move or delete the binding
before commit. Separate tests cover stale markers, dropped events,
overflow and namespace replacement. The CLI test terminates its own
isolated resident worker, edits one record and removes another during
downtime. It compares both the live update and the recovered inventory
against the canonical listing.

## Installed Dev 6053

The release installations on Arch and macOS ran the same 150-group
Linux and 50-group Darwin series as Dev 6051. Both Linux runs requested
verbose counters and publisher traces. Both Darwin runs used the
counted worker. The two-agent 10,000-row run repeats the earlier short
experiment.

| Host | Saved | Live | Groups | p50 | p95 | p99 | Max | Copied rows | Extra walks |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Arch | 50,000 | 20 | 150 | 312.4 | 516.5 | 762.1 | 829.9 | 0 | 0 |
| macOS | 2,000 | 10 | 50 | 797.2 | 1,694.8 | 2,721.1 | 2,721.1 | 90,450 | 11 |
| macOS | 10,000 | 2 | 12 | 463.0 | 843.2 | 843.2 | 843.2 | 10,002 | 0 |

## Tool activity

A prompt and stop do not exercise changes in the active tool roster.
The additional Watch fixture sends a synthetic PreToolUse hook for each
agent, alternating with PostToolUse and Stop. It checks every requested
Watch activity, then verifies each run identity and tool key directly
from its binding outside the measured interval. The test only submits
hook payloads. It never runs the command in the payload.

```sh
python3 -B scripts/bench/live-status.py --watch-only --jitter --count-clones \
  --hgs target/release/hgs --tool-events --trace-publishers \
  --saved 10000 --live 5 --events 40
```

| Arch, 10,000 saved, 5 live, 40 groups | p50 | p95 | Max | Copied rows | Extra walks |
| --- | ---: | ---: | ---: | ---: | ---: |
| Dev 6053 | 575.0 | 732.9 | 777.0 | 390,195 | 0 |
| Public tool updates in place | 198.2 | 282.0 | 330.1 | 0 | 0 |

Neither run had an exhausted writer retry. The index published 195 and
201 revisions respectively. Multiple hooks can settle between two
publications. The checks cover each requested activity, the tool
roster and the final indexed state. They do not require a separate
display revision for every intermediate hook.

With 50,000 saved and 20 live sessions, the candidate delivered all
50 tool groups with no copies, exhausted retries or extra walks. The
median was 368.5 ms, p95 734.6 ms and maximum 755.2 ms. Tool completion
includes two hooks per agent. Removing copies does not eliminate the
latency of the hooks and subsequent live reads.
