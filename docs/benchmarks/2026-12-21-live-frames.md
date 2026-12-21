# Live tool status through the selected desktop badge

2026-12-21, T-js3h74. Follow-up to [concurrent macOS writers](2026-12-21-mac-writers.md).

## What the timer covers

The fixture uses isolated tmux, synthetic Codex agents, real hook processes
and a private desktop service. Each group starts all tools or completes all
tools. The deterministic pause varies from 0 to 500 ms after the previous
group settles. This is a closed-loop test. A slow group delays the next one.
There are 10,000 saved rows, 50,000 historical events and 10 live agents
unless specified otherwise. Times are milliseconds. Tail estimates use the
nearest rank within each run. Completion metrics have half the samples.

The timed session is the same one throughout a run. The driver checks the
current run, active tools, journal order and catalog activity of every live
agent. It waits for the full initial catalog and checks the selected key, the
status sequence, row count and badge in the viewport. The badge must have
the expected class and pass a hit test in two consecutive animation callbacks.
This measures an opportunity to display the new state. It cannot certify
physical presentation, input latency, or the visibility of the other agents.

- `stop_exit` comes from the fake agent after its Stop process returned.
  `exit_to_watch` and `exit_to_total` subtract that same run's exit from
  Watch receipt by the service and the second visible callback. A negative
  value is possible if publication beats hook exit. The last process in
  the group may belong to another session.
- With `--stages`, `service_to_ipc` starts at the end of the service write
  and includes relay and pump delay. Without it the reference is the
  driver's catalog observation, which can trail IPC. `decode` covers the
  frontend reply through normalization. `batch_wait` ends at application
  start. `batch_apply` ends when the selected status effect runs. More
  work can still run before the first visible callback.
- Only batches that contain the timed row during synchronous application
  contribute to these four metrics. Check `batch_samples` before comparing
  them. The frontend keeps one in-flight reference only in benchmark mode.
  The probe exports timestamps, status and counts without session data.

## Arch, WebKitGTK in Xvfb

In the first 64-group run on Dev 6087, frontend decode p95 was 1 ms.
Application to the selected effect took 117 ms at the median and 168 ms
at p95. Stop exit to the second visible callback took 408 / 621 ms.
All 64 transitions matched a batch. Profiling a separate short run showed
repeated full-list grouping when Activity published an empty subagent map.
The catalog could also contain an empty array. Both are truthy in JavaScript.

Use the effective nonempty roster or an open child to decide when selection
affects list structure. A nonempty catalog roster still requires selection
because a fresh empty inspection can hide those children. Track reconciliation
of the catalog array length, including updates without a scalar change.
Regression tests cover both shared and grouped lists. They fail on the old
model at the list identity assertion.

### Repeated comparison

Both development clients used the same release profile, probes and source
base (78c7192e3). Only the list model differed. The four series ran back
to back with 32 groups each. All 128 selected transitions matched a batch.
Each cell shows median / p95. Each exit column covers 16 completions per
run, so its p95 is the observed maximum.

| Model | Exit to Watch | Write end to IPC | Apply to effect | Effect to second callback | Start to second callback | Exit to second callback |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Original 1 | 151 / 256 | 24 / 165 | 150 / 211 | 38 / 235 | 520 / 784 | 420 / 669 |
| Candidate 1 | 171 / 231 | 16 / 34 | 17 / 26 | 36 / 52 | 360 / 475 | 266 / 326 |
| Candidate 2 | 169 / 327 | 17 / 31 | 17 / 26 | 36 / 48 | 331 / 481 | 262 / 411 |
| Original 2 | 181 / 338 | 23 / 247 | 149 / 267 | 38 / 216 | 548 / 1089 | 470 / 902 |

Both orders show a reduction in list work and in time to the visible
badge. The watch and desktop service code did not change. A separate
short profile of the candidate also identified synchronous width measurement
in the changed badge animation callback. Keep the existing animation until a comparison can show that
batching the reads also preserves the transition.

Host contention can dominate the result. A separate 64-group candidate
run during concurrent CPU-heavy jobs recorded 49 / 115 ms to apply,
but Watch receipt from group start already took 476 / 1974 ms and
the second visible callback took 769 / 2313 ms. This is a stress case
outside the paired comparison. These measurements do not establish
a latency guarantee on saturated machines.

## macOS, service and Watch

The desktop was locked. These runs end at the local service. No macOS
frame or rendering improvement is inferred. Dev 6087 ran the ten-agent
series and Dev 6089 ran the twenty-agent series. Only the session detail
UI and its test changed between the two builds.

| Live agents | Groups | Timed Stop exit median / p95 | Exit to Watch median / p95 | Service write p95 | Exit to write end p95 |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 10 | 64 | 473 / 915 | 197 / 439 | 6 | 441 |
| 20 | 32 | 1095 / 1861 | 130 / 429 | 12 | 434 |

The twenty-agent case is a stress observation. More time was spent before
the selected Stop returned. It does not isolate a particular writer or
establish a throughput limit.

Separate Watch-only runs on Dev 6089 used 64 groups and checked the exact
journal interval for each stage sample. With one live agent, 51 groups
qualified. Journal to poll took 101 / 228 ms, poll to read 140 / 440 ms,
read to apply 58 / 77 ms and apply to delivery 0.2 / 5.5 ms. There
were no extra walks. With ten agents only one group qualified and there
were five extra walk attempts. Multiple refreshes can cover a single group.
Keep the scheduling thresholds unchanged until individual refreshes can
be associated with a specific run in a burst. Avoid summing percentiles.

The [per-run Watch follow-up](2026-12-21-watch-burst.md) measures these
overlapping reads and evaluates two earlier wakeup strategies.

## Reproduction

Use an isolated tmux directory and a release build of the development
client. Use the same CLI for both GUI variants. To reproduce the comparison,
keep the probes and switch only `client/src/ui/sessions/model.ts` between
the parent and the candidate. Run the following from the repository root
with `HGS_BIN` and `CLIENT_BIN` pointing to the test executables.

```bash
common=(--hgs "$HGS_BIN" --stages --jitter --journal --tool-events --tool-exits
        --saved 10000 --history-events 50000)
xvfb-run -a -s '-screen 0 1440x1100x24' python3 -B scripts/bench/live-status.py \
  "${common[@]}" --live 10 --events 32 --gui "$CLIENT_BIN" --select
python3 -B scripts/bench/live-status.py "${common[@]}" --live 10 --events 64
python3 -B scripts/bench/live-status.py "${common[@]}" --live 20 --events 32
for live in 1 10; do
  python3 -B scripts/bench/live-status.py "${common[@]}" --live "$live" --events 64 \
    --watch-only --count-clones
done
```
