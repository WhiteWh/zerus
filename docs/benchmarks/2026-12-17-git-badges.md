# Git badge refresh on a large catalog

Arch Linux, 2026-12-17. The control was Dev 5884. Tests used synthetic
sessions, temporary checkouts and private windows.

## What changed

The UI tick could predate a newly received Git result by nearly one second.
A negative age made that result look stale until the next tick. Changing a
count also replaced the DOM nodes for the unchanged arrows. The card now
checks the render time between ticks and updates its slots in place. The
projection indexes at most 48 selected and visible rows by computer and
checkout. A single Git delta touches only the matching rows.

Watch now renews successful remote checks at about 55 seconds. Both the
shared inventory and the remote cache honor renewal. Failed checks still
wait 60 seconds. In an isolated checkout with a local bare remote the time
between verified frames was 60.13 s on the control and 55.36 s with the
change. Slow networks and queueing can still exceed the 60 s display
deadline. Verification then expires. The earlier check can raise the
steady rate of successful remote lookups by about 9%.

## Git work after catalog startup

Run on Linux with a release CLI and enough space for the private fixture.

```sh
python3 -B scripts/bench/watch-git.py --hgs target/release/hgs --scratch-parent /tmp
```

Each run generates saved sessions with a shared transcript and follows
48 distinct empty local Git checkouts without upstreams. The wrapper counts
real Git inventories. It stages a file in one checkout and waits for its
new count. These control measurements describe an existing subscription
limit. They exclude Tauri, network requests and active terminal work.

| Saved rows | First complete Watch catalog | 48 initial inventories | One edit to Git frame | Extra inventories | Extra full walks |
|---:|---:|---:|---:|---:|---:|
| 100 | 0.29 s | 0.40 s | 0.83 s | 1 | 0 |
| 10,000 | 4.91 s | 0.40 s | 0.70 s | 1 | 0 |

These are individual runs. The one-second minimum gap between starts for
a folder affects the time of the first edit. The cold catalog still scales
with saved state. An edit outside an agent that leaves Git metadata unchanged
can wait for the periodic check.

## Rendering

Run the following command in `client/` to measure a mounted 48-card viewport
in happy-dom. The benchmark changes one file count per batch for 100 warmup
and 1,000 timed updates. The median of three per-run p95 values for 10,000
rows fell from 1.07 ms to 0.12 ms. All 48 original incoming-commit nodes
survived, up from zero. The measurement covers synchronous client work only.

```sh
VITE_BENCH_GIT=1 npm test -- src/store/git.render.test.ts -t 'measures single' --silent=false
```

For the [mounted WebKitGTK benchmark](../../client/bench/README.md#session-catalog-pages)
build with `VITE_BENCH_PAGES=10000 VITE_BENCH_SCATTER=1 VITE_BENCH_MIXED=1
VITE_BENCH_LIVE=1 VITE_BENCH_GIT=1`. Each Xvfb run used 500 projects and
verified 1,000 successive file counts, arrow identity and badge colors.
The first animation callback precedes display presentation. These synthetic
store batches exclude Git and IPC.

| Rows per synthetic batch | Total loading | Slowest synchronous append | Git apply p95 | First callback p95 | Slowest Git callback |
|---:|---:|---:|---:|---:|---:|
| 1,000 | 0.99 s | 107.44 ms | 0.70 ms | 17.54 ms | 19.34 ms |
| 128 | 2.61 s | 55.60 ms | 0.70 ms | 17.54 ms | 27.14 ms |

The smaller batch used `VITE_BENCH_PAGE_SIZE=128`. It reduced the longest
append and increased total loading time. Production batch sizes are unchanged.
