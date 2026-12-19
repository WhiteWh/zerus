# Concurrent local status publication, 2026-12-19

Follow-up to [live status through the desktop](2026-12-19-live-status.md).
The control is Dev 6041 (`8aa54200b`). These are isolated release binaries
on Arch with synthetic Codex processes running in actual tmux panes. They
use real hooks, private bindings and an enabled listing index. The synthetic
saved sessions span 100 projects, with distinct transcripts and no shell jobs.

## What changed

On Linux a live prompt or stop could require a new generation of the entire
catalog. A single prompt often committed two writes to the same binding.
The existing shortcut covered only saved prompt edits and could attribute
at most one canonical write. The new path checks the shared journal,
publishes eligible running rows in place and leaves their derivation to the
normal terminal refresh. See the [publication rules](../reference.md#event-stream).

The scheduler can refresh a small batch of known live sessions on the
current 250 ms pulse. It still limits starts to four times the last cost
and keeps ambiguous rows and pending probes on their ordinary schedule.
Only Linux uses the new in-place publication. Other systems retain their
existing platform-specific index paths.

Twenty agents produced 340 inotify events in a prompt round, delivered
over more than one worker step. One observed split was 8, 9 and 3 changed
keys, followed by two groups of 10 on stop. Keeping only the last group's
verified records forced another generation when renewing the 32-revision
proof. That version advanced 25 generations in 50 rounds at 50,000 saved
rows. The final worker retains the exact observations across groups within
the same bounded proof interval. A failed commit cannot add evidence.
Neither the native event budget nor the proof limit increased.

## Reproduction

Use the [embedded Tauri build](2026-12-19-live-status.md#measurement)
from this revision with both CLIs. Run from the repository root.

```sh
python3 -B scripts/bench/live-status.py --hgs target/release/hgs \
  --watch-only --jitter --saved 10000 --live 20 --events 20
xvfb-run -a -s '-screen 0 1440x960x24' \
  python3 -B scripts/bench/live-status.py --hgs target/release/hgs \
  --gui client/src-tauri/target/release/zerus-client --jitter --saved 10000 --events 40
```

Each round sends alternating prompt and stop commands to all active panes
in one tmux invocation. Watch timing ends when every expected run key has
reported the matching activity. The next round waits for the previous one
and a deterministic 0–500 ms gap. The harness verifies that all runs also
reach the expected final activity in the published index. It records
generation and revision advances separately. Multiple writes may coalesce
or split. A generation advance alone does not count cloned rows.
Extra walks exclude cold startup and its publication retries.

The single-agent GUI series waits for the entire catalog in the webview.
The visible prefix alone proved insufficient during warmup. Timing ends
with the matching badge in the viewport on two consecutive animation
callbacks under Xvfb. This measures a frame proxy, without physical
display latency. The service and Watch runs are separate experiments.

## Results

Times are median / p95 / maximum in milliseconds from tmux input.

| Endpoint | Saved | Live | Rounds | Dev 6041 | Updated |
|---|---:|---:|---:|---:|---:|
| WebKit | 10,000 | 1 | 40 | 647 / 780 / 800 | 288 / 404 / 414 |
| WebKit | 50,000 | 1 | 40 | — | 283 / 402 / 431 |
| Watch | 10,000 | 2 | 30 | 693 / 965 / 2,422 | 191 / 336 / 358 |
| Watch | 10,000 | 20 | 20 | 845 / 4,869 / 5,210 | 506 / 623 / 704 |
| Watch | 50,000 | 2 | 12 | 4,701 / 11,143 / 11,143 | 171 / 347 / 347 |
| Watch | 50,000 | 20 | 50 | — | 491 / 3,521 / 8,893 |
| Watch, repeat | 50,000 | 20 | 50 | — | 501 / 4,453 / 7,959 |

For 10,000 saved rows the hook p95 was close to 20 ms with either CLI.
The desktop commit p95 fell from 716 to 344 ms. The generation advanced
40 times in the control and zero times in the updated GUI series. In the
20-agent Watch test at 10,000 saved rows the generation advanced once
and Watch ran no extra full walks, down from 22 advances and four walks.
The 50,000-row series with one or two active agents stayed in one generation.

With 20 agents and 50,000 saved rows, each 50-round series delivered all
1,000 requested row transitions. These are 50 latency samples per series.
The two series advanced one and two generations respectively. Both took
two extra walks. In the repeat, sampling shared and certified metadata
after each round showed two slow rounds with 16 and 18 shared reservations
for 20 stop events. Both advanced the generation. Other pauses of 7.6 and
8.0 seconds occurred without a generation change. The counters include two
`revision_unready` schedules. The next probe should correlate those retries,
the cost-based refresh delay and individual row refresh durations before
changing the fallback policy. The 500 ms target remains open for bursts.

These are short series on a shared machine, with build jobs and other
benchmarks sometimes running concurrently. A 12-round p95 is the maximum.
The [larger acceptance test](2026-12-13-refresh.md#proposed-acceptance-criteria)
still needs sustained traffic, attention changes, remote sources, more
projects and measurements while the window loads or returns from hiding.
