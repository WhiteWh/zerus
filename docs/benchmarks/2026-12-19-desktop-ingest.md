# Cold desktop catalog writes, 2026-12-19

This follows the [listing index study](2026-12-19-index-pager.md).
The first regular read has to wait for both Watch and the desktop.
A 32-row preview and up to 2,048 provisional rows can be available
while the actor is still writing the replacement.

## Attribution on Arch

A release build of `b5d24a1f3` with temporary monotonic timers processed
100,000 synthetic sessions in 566 Watch catalog pages. First loading and
first committed reads arrived at 9.69 s and 26.79 s. The durations below
are nested and exclude the initial index build.

| Work over all pages | Seconds |
| --- | ---: |
| Handling catalog pages in the actor | 11.66 |
| Applying the page transactions | 11.63 |
| Checking frame encoding and size | 0.45 |
| Validating keys and serializing individual rows | 0.42 |
| Executing inserts including SQL triggers | 8.69 |
| Parsing the just-serialized rows inside the triggers | 0.85 |
| Computing display flags and window hints inside the triggers | 0.88 |

At 10,000 rows, 57 pages took 0.90 s in the actor, including 0.084 s
reparsing rows. The timers are absent from the shipped binaries.

## Reusing one row

The desktop now primes its existing one-row projection cache after
the catalog validates the identity and serializes the row. The count
and window triggers compare the exact bytes bound to SQLite before
reusing the projection. A different payload under the same key misses.
The cache accepts inputs up to 64 KiB. Direct SQL, legacy pages and
larger rows retain the independent JSON path.

A prepared row can outlive a rollback. It has no publication or
authorization effect. The SQL triggers still maintain all state inside
the transaction. Watch sequencing, gaps, full snapshot validation and
the loading cursor limits stay in force.

## SQLite and the delay between pages

The main database on the desktop actor connection has an 8 MiB SQLite
page cache target, shared across sources. The default on this build was
about 2 MiB. This is a soft pager target, independent of the listing
worker, the TEMP database and the number of sessions. The file format,
WAL settings, synchronization and disk quotas are unchanged.

Two diagnostic runs with the row optimization timed the actor with
the default and larger caches. Handling all pages took 11.85 and 9.86 s.
Concurrent builds affected these trials. They help locate time spent
but cannot isolate the cache's contribution.

Early in each walk the actor had a long gap between catalog pages,
5.81 s in one run and 5.54 s in the other. All
other gaps were under 20 ms. Watch limits early staging to the bounded
prefix, then completes and verifies its walk before continuing the
snapshot. A larger loading cursor alone would not unblock that interval.

## Reproduction on Arch

Use a private tmpfs with at least 35 GB free. Set `REFERENCE` to the
Dev 5995 CLI. Run each binary separately with six logical CPUs.

```sh
cargo build --locked --release --bin hgs
for binary in "$REFERENCE" "$PWD/target/release/hgs"
do
  nice -n 8 taskset -c 2-7 python3 -B scripts/bench/desktop-preview.py \
    --hgs "$binary" --scratch-parent /tmp --rows 100000 \
    --progressive --search --trace-staging
done
```

The benchmark starts an isolated service and relay with fresh state, 24
jobs per session and no repositories. The optional probe reads one
generation counter between requests without keeping a transaction open.
Quarter marks are first observations and can lag actual commits. The
test checks provisional identities against the committed catalog, searches
for the last inserted name and checks that every key arrives once.
Times include the private relay and Python reader. Rendering, input
latency, network traffic to peers and macOS performance are outside
this measurement.

## Cold reads through the relay

Each range covers two runs. Order at 100,000 rows was reference,
candidate, candidate, reference. Between those pairs the 10,000-row
runs used candidate, reference, reference, candidate. No local builds
ran during the timed service reads. All walks had 32 preview rows and 2,048
loading rows in 16 reads. Times are seconds from service launch except
for the last-name search, in milliseconds from the first regular page.

| Sessions | Build | Preview | First loading | Last loading | First regular | All rows | Search ms |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 100,000 | Dev 5995 | 0.629–0.656 | 9.711–10.845 | 10.011–11.155 | 26.765–29.165 | 38.031–41.364 | 250.080–266.210 |
| 100,000 | candidate | 0.683–0.692 | 9.680–9.826 | 9.996–10.098 | 24.578–25.114 | 36.140–36.709 | 270.590–286.200 |
| 10,000 | Dev 5995 | 0.678–0.693 | 1.368–1.404 | 1.711–1.721 | 2.731–2.804 | 4.008–4.133 | 8.090–8.810 |
| 10,000 | candidate | 0.701–0.754 | 1.370–1.437 | 1.659–1.749 | 2.455–2.625 | 3.575–3.778 | 7.940–8.000 |

### Progress through 100,000 rows

The last column measures the middle of the write path after the
initial Watch pause. The service and upstream producer can overlap.

| Build | 25% s | 50% s | 75% s | 95% s | 25% to 95% s |
| --- | ---: | ---: | ---: | ---: | ---: |
| Dev 5995 | 18.475 | 22.198 | 25.667 | 28.511 | 10.036 |
| candidate | 16.694 | 19.324 | 22.152 | 24.559 | 7.865 |
| candidate | 16.586 | 19.094 | 21.778 | 24.014 | 7.428 |
| Dev 5995 | 16.944 | 20.113 | 23.468 | 26.137 | 9.193 |

### Desktop service cost

Linux process counters at the first regular page include pipe traffic
and other work since launch. Reads and writes are logical MB from
`/proc` (`rchar`, `wchar`), with no estimate of physical disk I/O. Peak
resident memory covers the desktop service alone.

| Sessions | Build | Logical reads MB | Logical writes MB | Peak MiB |
| ---: | --- | ---: | ---: | ---: |
| 100,000 | Dev 5995 | 6469–6472 | 12103 | 130.8–135.3 |
| 100,000 | candidate | 3436 | 10804 | 141.3–142.8 |
| 10,000 | Dev 5995 | 574 | 1115 | 129.9–132.5 |
| 10,000 | candidate | 477–478 | 1097 | 138.3–139.9 |

At 100,000 sessions, the mean time from the first loading page to the
first regular page fell from 17.69 to 15.09 s (15%). The 25% to 95%
interval fell from 9.61 to 7.65 s (20%). Mean logical reads fell by
47% and writes by 11%. Peak resident memory rose by 9.0 MiB on average.
At 10,000 rows, the first regular page averaged 2.54 s versus 2.77 s
and the complete walk took 3.68 s versus 4.07 s.

There were also slower results. At 100,000 sessions the initial preview
averaged 688 ms versus 643 ms. The last-name search averaged 278 ms
versus 258 ms. Both builds made 27 reads for that query and returned
the match after 769 rows. At 10,000 sessions both used two reads and
search averaged about 8 ms. Two runs per binary cannot isolate the cause
of small timing differences. In particular, first loading time varies
with upstream work before the optimized path starts.

The next measurements should separate the wait for Watch verification
from time spent querying the temporary window index. Preserve full
coverage checks and measure time to the visible result during a walk.

## Live updates

```sh
python3 -B scripts/bench/desktop-updates.py --hgs "$REFERENCE"
python3 -B scripts/bench/desktop-updates.py --hgs "$PWD/target/release/hgs"
```

This separate test drives a passive Watch feed against a private desktop
with 10,000 rows. It changes the name on each update and cycles 50 keys
through read, muted, archived and awaiting input 1,000 times in total.
After every receipt the test checks the committed row, both display bits
and the visible and attention totals against independent expectations.
The mute fixture supplies a complete `notification_preferences` object
bound to the conversation. A bare `notifications.muted` field has no
effect on `ViewRow.muted`.

The digest covers every changed row, both flags and both counters.
Both binaries produced the same digest. This is a sequential correctness
check. Timings only cover sending to the passive feed and waiting for
each receipt. They omit the upstream provider, database readback and UI.

In a separate series on Arch, each binary ran four times on CPUs 10–15
with both binaries copied to tmpfs. Each build went first in
two of the four pairs. The
p95 receipt ranges were 0.472–0.507 and 0.494–0.533 ms respectively.
The p99 ranges were 0.559–0.782 and 0.567–0.691 ms. There is no clear
speedup for individual updates.
