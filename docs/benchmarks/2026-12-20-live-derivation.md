# Watch row derivation under concurrent activity, 2026-12-20

Follow-up to [live bursts](2026-12-19-live-bursts.md). The control is Dev
6047 (`d649eebc0`). Use the release CLI and an isolated tmux server. The
driver creates synthetic Codex agents that execute real hooks, plus
saved rows with separate synthetic transcripts.

## Where the time went

In the Arch control a 20-pane Watch refresh launched 20 individual
`tmux capture-pane` clients. A temporary release profile at 2,000 saved
rows attributed about 54 ms per refresh to reading the effort footer.
Grouping the plain screens reduced capture plus footer work to about
8 ms. An idle refresh still spent about 30 ms on process summaries.
Indexing ancestry once per OS sample removes repeated scans and copies
of the host table, but barely changed that figure by itself. Reading
the Linux topology directly brought it to about 11 ms. Each candidate
still passes the existing owner and process identity checks.

The profile covers 22 alternating groups. Some groups cause multiple
refreshes. Stage means refer to the worker, grouped by the surrounding
transition. The diagnostic timers and process tracing were separate
from the final comparison. Neither the 250 ms pulse nor the minimum
spacing of four times the last refresh cost changed.

## Reproduction

Run from the repository root. See the [Tauri build instructions](2026-12-19-live-status.md#measurement)
for the isolated WebKit test. Use the same GUI with both CLI builds.

```sh
python3 -B scripts/bench/live-status.py --hgs target/release/hgs \
  --watch-only --jitter --saved 50000 --live 20 --events 150 --trace-publishers --verbose
python3 -B scripts/bench/live-status.py --hgs target/release/hgs \
  --jitter --saved 10000 --live 20 --events 50
xvfb-run -a -s '-screen 0 1440x960x24' \
  python3 -B scripts/bench/live-status.py --hgs target/release/hgs \
  --gui client/src-tauri/target/release/zerus-client --jitter --saved 10000 --live 5 --events 40
```

The driver sends one tmux command group after the previous observation
and a deterministic 0–500 ms delay. Watch timing ends at the last
matching run key. The service test separately checks one fixed run and
all requested run keys in the visible database generation. GUI timing
ends at the second consecutive animation frame with the fixed run's
expected badge visible. Use a group that fits the viewport. The other
badges are checked only in the database. All modes require a matching
final indexed activity for every run.

## Arch results

Milliseconds from the tmux send, median / p95 / p99 / maximum. Each group
is one latency sample. Use `--verbose` on both Watch commands to request
a counter snapshot after each group. The second 50,000 comparison ran
the candidate before the control. The desktop and GUI series used the
new multi-agent driver on both builds.

| Endpoint | Saved | Live | Groups | Dev 6047 | Updated |
|---|---:|---:|---:|---|---|
| Watch | 10,000 | 20 | 60 | 401 / 543 / 1,545 / 1,545 | 290 / 489 / 647 / 647 |
| Watch A | 50,000 | 20 | 150 | 406 / 615 / 859 / 1,028 | 313 / 653 / 737 / 1,000 |
| Watch B | 50,000 | 20 | 150 | 435 / 726 / 1,292 / 1,563 | 341 / 561 / 810 / 838 |
| All live keys in service | 10,000 | 20 | 50 | 422 / 638 / 667 / 667 | 313 / 541 / 770 / 770 |
| Visible WebKit badge | 10,000 | 5 | 40 | 279 / 396 / 439 / 439 | 261 / 348 / 386 / 386 |

Narrow worker time in the 60-group comparison fell from 7.40 to 3.19 s.
The intermediate builds spent 3.78 s with grouped screens and 3.50 s with
ancestry indexing as well. These are elapsed worker times across the
series, including intervening work. Queue time and publication retries
overlap them. The work includes waiting on other processes.

Pooling both 50,000 runs per build gave 300 group samples per build.
All 6,000 requested transitions arrived in each build, with no extra
Watch walks. The median fell from 417 to 326 ms, p95 from 705 to 571 ms
and p99 from 945 to 738 ms. Groups taking at least 500 ms fell from
70 to 26. Total narrow worker time fell from 40.35 to 18.65 s, across
354 and 359 refreshes respectively. The controls had one and eight
publisher gaps.

The two 50,000 candidate runs had 10 and zero publisher gaps respectively.
In A, the median and p99 improved while p95 got worse. The service maximum
also increased. Treat the work reduction separately from the latency tail.
The series ran on shared machines and stopped between groups. They do
not establish open-loop throughput, a 500 ms p95 guarantee, physical
display timing or behavior during a remote reconnect.

## Copying between generations

```sh
python3 -B scripts/bench/live-status.py --hgs target/release/hgs \
  --watch-only --jitter --saved 2000 --live 10 --events 20 --count-clones
```

This optional diagnostic runs the normal production worker in the foreground
inside the private fixture. It reads the bounded tail of its counters and
requires the exact database, epoch, generation and high-water revision at
both ends. The difference counts copied rows between those commits. It
does not count bytes, fresh seed reads or Watch updates.

On macOS Dev 6047, 20 groups of two agents with 2,000 saved rows copied
40,040 rows in 20 generations despite zero extra Watch walks. With ten
agents the worker copied 70,350 rows in 35 generations, with seven extra
Watch walks. At 10,000 saved rows, 12 groups of two agents copied 70,014
rows in seven generations. An earlier ten-agent diagnostic aborted on a catalog
replacement or removal and is excluded from timings. The Arch candidate
copied zero rows in a separate ten-agent run at 2,000 saved rows.

Mac publication is the next target. The in-place path in
`listing_metadata/repair.rs` currently relies on Linux change tracking.
Before extending it, verify the macOS event fence, including late events,
renames, deletes, dropped events and recovery after a writer crash. Require
the same rows as a full listing and measure copies per committed revision.
Keep the ordinary full repair on uncertain coverage. Further reducing
the Watch polling interval would leave this copying in place.

## Mac validation and writer contention

At 2,000 saved rows with two concurrent agents and 40 groups, the Watch
p95 changed from 761 ms on Dev 6047 to 690 ms on Dev 6049. Separate
20-group runs on both builds copied 40,040 rows each. With 10,000 saved
rows and two agents, each build copied 70,014 rows in 12 groups. The
maximum went from 2.19 s to 3.84 s. Grouped reads leave the cost of
publishing whole generations intact.

The driver's original replacement-or-removal diagnostic covered every
unexpected catalog frame. On Dev 6049, two strict runs with ten agents
at 2,000 saved rows caught a nonfatal `listing_failed` in groups 20
and 24, counting from zero. The latter reported a canonical writer
timeout. A diagnostic run that kept reading after this specific error
received all 500 transitions, saw one such timeout and 17 extra walks,
and measured a p95 of 2.46 s. Keep the strict driver for comparisons.
It now reports the frame type, error code and removal count.

A deterministic continuation test holds the writer lock across the
250 ms deadline after a successor generation has been certified. Watch
now rechecks the original publication on timeout. A superseded walk
follows the existing paced retry path and never publishes partial rows.
An unchanged, valid publication with a held writer still reports the
timeout. The check cannot grant access without acquiring the lock.
The live error alone does not establish which publication was current.
