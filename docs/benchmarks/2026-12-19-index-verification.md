# Cold publication and final Watch verification, 2026-12-19

The [previous comparison](2026-12-19-watch-tail.md) left two separate
waits. On a cold start, Watch needed a complete source index before it
could stream the first 2,048 saved rows. At the end of both cold and
warm walks, checking the sources behind 100,000 rows took 365–381 ms.

## What changed

* The publisher can overlap SQLite work with reads and decoding of small
  files on full 128-key queue pages when no local cached sources follow
  the cursor. It still checks the separate writer cache before scheduling
  a read. The existing pool has at most three helpers. Files above 384 KiB
  stay inline. Records below 64 KiB also stay inline on shorter pages,
  during incremental repair and when local sources remain.
* Up to six results can be pending. Each input spends its byte reservation
  before the next one is scheduled. A failed reservation stops read-ahead.
  The publisher alone resolves routes and commits in key order. It waits
  for discarded reads before releasing the writer gate. Each slice retains
  the 16 MiB input, 512 KiB seed, 128 row and 256 entry limits and the
  cooperative time budget.
* The final check uses up to three threads including the listing thread
  when at least 8,192 witnesses all come from saved rows. The thread count
  stays below the available CPU count on multicore hosts.
  Each range reopens each leaf and
  rechecks its pinned parent after at most 512 leaves, on a folder change
  and at the end. Helpers share the deadline and borrow no SQLite handle.
  If a helper cannot start, the listing thread checks that range.
* Keys use the exact indexed spelling of a supported folder and leaf.
  Parsing borrows both slices. A single damaged row or canonical overlay
  keeps the entire verification on the listing thread with its original
  namespace checks and canonical I/O limits. Prefix checks, publication
  requirements, the database format and the Watch protocol are unchanged.

## Reproduction

The Linux comparison used release binaries on CPUs 2–7 unless specified,
at nice level 8 with tmpfs scratch space. Other development work ran on
the machine. The reference was installed Dev 6022
(`88c643c42`). For each size and workload the script ran the reference,
candidate, candidate and reference against the same temporary fixture.
Each trial started with a fresh index and workspace cache. A warm run
restarted Watch within that trial. Cold here describes index state.
File contents could already be in memory.

```sh
bench() {
  nice -n 8 taskset -c 2-7 python3 -B scripts/bench/watch-git.py \
    --hgs "$candidate" --compare-hgs "$reference" --scratch-parent /tmp "$@"
}
bench --publisher-only --rows 100000 10000 --without-jobs
bench --publisher-only --rows 10000
bench --publisher-only --rows 100000
bench --rows 100000 --startup-runs 2 --preview --compact --shared-checkouts
bench --rows 100000 --startup-runs 2 --preview --compact --shared-checkouts --without-jobs
bench --rows 10000 --startup-runs 2 --preview --compact --shared-checkouts --probe-activity
```

The publisher comparison checks the ordered source keys, seeds, stamps,
retained revision log and counters. CPU time comes from Linux process
and main-thread counters through observation of the published cut.
Process CPU includes helpers that already exited. The direct Watch CPU
measurement runs through workspace settlement, excluding the separate
publisher and any later Activity probes. It cannot be added to a separate
publisher trial to estimate total machine load.

## Direct Watch

The fixtures spread sessions over 48 Git checkouts. The script checked
one cursor, unique keys, order, selected row fields and final workspace
data. The 10,000-row runs also checked all 320 Activity selections.
The table gives ranges over **two runs** per cell. The first 2,048 rows
are provisional. The gap is the longest time between successive pages
as seen by the reader. Both 100,000-row fixtures staged 98,304 rows
before their largest gap.

| Rows | Jobs per row | Start | Build | 2,048 (s) | Complete (s) | Verify (ms) | Gap (s) | Watch CPU (s) |
| ---: | ---: | --- | --- | ---: | ---: | ---: | ---: | ---: |
| 100,000 | 24 | cold | 6022 | 10.015–11.004 | 16.272–18.142 | 374–376 | 1.117–1.173 | 8.00–8.98 |
| 100,000 | 24 | cold | candidate | 9.793–12.771 | 15.864–21.284 | 121–127 | 0.959–0.981 | 8.05–10.92 |
| 100,000 | 24 | warm | 6022 | 0.143–0.151 | 6.273–7.763 | 372–392 | 1.044–1.164 | 7.63–9.30 |
| 100,000 | 24 | warm | candidate | 0.143–0.154 | 6.506–7.257 | 114–134 | 0.862–1.092 | 8.19–8.94 |
| 10,000 | 24 | cold | 6022 | 1.037–1.224 | 1.530–2.010 | 35–39 | 0.113–0.169 | 0.87–1.39 |
| 10,000 | 24 | cold | candidate | 1.103–1.116 | 1.811–1.841 | 11 | 0.145–0.162 | 1.32–1.37 |
| 10,000 | 24 | warm | 6022 | 0.282–0.348 | 1.054–1.164 | 37–39 | 0.159–0.170 | 1.28–1.32 |
| 10,000 | 24 | warm | candidate | 0.212–0.230 | 0.924–1.000 | 11–14 | 0.159–0.182 | 1.23–1.31 |

Final verification improved consistently. Overall delivery varied more
than that saving. The slower candidate cold run took 12.771 s to reach
2,048 rows and spent 7.862 s assembling the catalog. Assembly alone
ranged from 5.371 to 7.862 s across the two candidate cold runs.
Peak Watch RSS through workspace settlement stayed below 472 MiB for
both builds at 100,000 rows.

A separate 100,000-row comparison added `--without-jobs` on CPUs 10–15
while the heavier comparison ran. With short records, the first cold
2,048 arrived in 6.668–7.597 s against 9.725–11.471 s. Cold completion
took 14.709–17.414 s against 19.322–21.542 s. Warm completion was slower
on the candidate at 10.142–11.842 s against 9.435–9.551 s. The warm
assembly ranges were 9.206–10.723 s and 8.322–8.430 s respectively.
Warm verification took 125–161 ms against 378–381 ms. These small,
contended samples cannot establish a change in warm throughput.

Repeating the short-record comparison on CPUs 2–7 with no other catalog
benchmark running produced the following results. In this series, too,
the largest gap followed 98,304 staged rows. Watch used 7.61–7.93 CPU
seconds on the candidate and 7.78–8.07 on the reference.

| Start | Build | 2,048 (s) | Complete (s) | Verify (ms) | Gap (s) |
| --- | --- | ---: | ---: | ---: | ---: |
| cold | 6022 | 7.543–7.647 | 13.741–13.871 | 364–378 | 1.073–1.100 |
| cold | candidate | 5.899–5.915 | 11.862–11.903 | 117–118 | 0.836–0.873 |
| warm | 6022 | 0.143–0.144 | 6.375–6.472 | 372–385 | 1.075–1.096 |
| warm | candidate | 0.139–0.144 | 5.990–6.034 | 120 | 0.817–0.887 |

## Publisher cost

| Rows | Jobs per row | Build | Wall (s) | Main CPU (s) | Process CPU (s) | Peak RSS (MB) |
| ---: | ---: | --- | ---: | ---: | ---: | ---: |
| 10,000 | 0 | 6022 | 0.597–0.643 | 0.54–0.58 | 0.54–0.58 | 29.8 |
| 10,000 | 0 | candidate | 0.412–0.439 | 0.36–0.38 | 0.58–0.63 | 31.5 |
| 100,000 | 0 | 6022 | 7.489–8.692 | 6.94–8.08 | 6.94–8.08 | 29.1–29.4 |
| 100,000 | 0 | candidate | 6.840–7.275 | 5.88–6.50 | 8.14–9.01 | 31.0–31.3 |
| 10,000 | 24 | 6022 | 1.191–1.408 | 0.61–0.66 | 2.48–2.68 | 31.4–32.4 |
| 10,000 | 24 | candidate | 1.153–1.363 | 0.59–0.66 | 2.49–2.68 | 32.6–32.9 |
| 100,000 | 24 | 6022 | 9.607–10.119 | 6.47–6.76 | 21.59–22.53 | 31.4–31.7 |
| 100,000 | 24 | candidate | 9.598–9.617 | 6.34–6.37 | 21.81–21.82 | 32.1 |

Overlapping small decodes spent more process CPU and about 2 MB more
peak RSS during the cold build. On 100,000 short records it reduced
mean elapsed time by 13% while increasing mean process CPU by 14%.
Both binaries wrote 3.758 GB of logical data. This includes repeated
SQLite page writes. It does not measure storage device traffic.

The 100,000-row publisher test with 24 jobs ran separately from the other
benchmarks. Both builds already parallelized these larger records.
The times overlap, with 28.03 GB of logical reads and 4.05 GB of logical
writes on each build. Increasing the queue depth from four to six and
stopping read-ahead at the first failed reservation gave a small benefit
in an earlier comparison of two development variants. The median for
10,000 rows with 24 jobs fell from 0.928 to 0.881 s over four runs per
variant. That difference is smaller than the variation between runs
on the shared machine.

Separate 10,000-row checks pinned to one logical CPU and then two
returned identical publications and retained revision history. With
one CPU the main and total CPU counters agreed in every run
(0.80–0.82 s on the candidate, 0.81–0.82 s on the reference).
With two CPUs the candidate used 0.61–0.64 s on the main thread and
0.84–0.87 s overall against 0.81–0.85 s for both on the reference.

## Desktop service

The desktop test uses a new fixture for each run. It starts the private
service and relay, requests a partial name during ingestion and checks
additional search queries on fresh cursors. The preview contained 32
rows and the loading cursor returned 2,048 rows in 16 reads. The pause
column measures the largest observed interval between increases in the
SQLite staging counter. Sampling can miss intermediate counts.
These measurements stop at the relay and do not measure rendered frames.

```sh
nice -n 8 taskset -c 2-7 python3 -B scripts/bench/desktop-preview.py \
  --hgs "$binary" --scratch-parent /tmp --rows 100000 \
  --progressive --trace-staging --loading-fragment --search-variants
```

| CPUs | Rows | Build | Preview (s) | First loading (s) | First regular (s) | Complete (s) | Pause (ms) | Search during loading (ms) |
| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 10–15 | 10,000 | 6022 | 0.754 | 1.460 | 2.402 | 2.915 | 72 | 22.69 |
| 10–15 | 10,000 | candidate | 0.684 | 1.414 | 2.436 | 2.977 | 68 | 18.70 |
| 10–15 | 100,000 | candidate | 0.740 | 14.531 | 26.649 | 32.891 | 170 | 20.02 |
| 10–15 | 100,000 | 6022 | 0.677 | 11.773 | 23.553 | 29.350 | 438 | 17.02 |
| 2–7 | 100,000 | 6022 | 0.646 | 9.977 | 19.942 | 24.552 | 441 | 15.92 |
| 2–7 | 100,000 | candidate | 0.655 | 9.857 | 19.846 | 24.732 | 235 | 17.98 |

Part of the first series overlapped other benchmarks. The second pair
ran alone in reverse order. Both 100,000-row pairs showed shorter peak
staging pauses. Neither completed sooner on the candidate. In the first
pair, 2.758 s of a 3.541 s difference elapsed before the first loading
page. In the second, the first regular page arrived 96 ms earlier, but
reading the rest took 4.886 s against 4.609 s. The peak service RSS
through the first regular page was below 142 MiB on both builds.

The remaining wait is substantial. In the last run, reaching the first
loading page took 9.857 s and getting from there to the first regular
page took another 9.989 s. Before changing more limits, time the queue
between Watch and desktop ingestion on that same run and separate
waiting for input from SQLite work. Faster final source checks alone
cannot remove either interval.
