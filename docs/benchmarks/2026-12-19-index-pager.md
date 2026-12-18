# Reusing the SQLite pager during session discovery, 2026-12-19

The [Watch transport study](2026-12-18-watch-blocks.md) measured just
over 39 s from launching an empty desktop service to reading 100,000
sessions with 24 jobs each. The first regular page still waited for
the background worker to publish a complete source index.

## Cost of a cold index

A separate Dev 5993 run on Arch sampled the SQLite scan phase and
process I/O every 15 ms. For 100,000 compact records, discovery took
about 1.18 s, projecting queued records 8.44 s and the remaining work
0.32 s. The resulting 234 MB index required about 5.04 GB in logical
reads and 3.77 GB in logical writes. These counts include SQLite pages
seen repeatedly. They do not measure physical disk traffic.

Two exploratory tests used private, disposable databases.

* Smaller database pages saved writes but cost more CPU and space.
  At 40,000 sessions, reducing pages from 4 KiB to 1 KiB reduced
  logical writes from 1,146 to 799 MB. Database size rose from 104 to
  126 MB and CPU time from 2.93–2.95 to 3.39–3.47 s. Page format and
  the existing database quota stay unchanged.
* With a reusable connection, at 50,000 sessions the 500-page target
  read 1,506 MB. Targets of 2,048 and 4,096 pages read 718 and 695 MB
  respectively. Those two larger caches took about 3.3 s each. We chose
  the smaller of those two working sets.

## Lifetime and verification

The certified worker on Linux and macOS can keep one SQLite connection
after a successful productive slice. It sets an 8 MiB connection-local
page cache target. The original idle read-only connection still keeps
the WAL open. The next slice must open and verify the selected root,
take the writer gate, check the disabled marker and WAL quota, and
validate the index. The existing per-slice entry, row, byte and time
limits still apply.

The worker compares the database, WAL and shared memory file identities
before and after its commit. It never parks an open transaction or a
writer lock. Between slices, the pinned directories, file identities,
lengths, modification times and change times must match. A failed
comparison discards the connection. Lookups use no-follow metadata
relative to the directory descriptor to avoid releasing SQLite's
process-wide locks. Schema, epoch, coverage, native change hints and
canonical write fences follow the same checks as a fresh open. The
connection leaves the worker when publication finishes or the census
is abandoned. Shared writers, point reads and steady-state polling do
not use this cache.

## Reproduction on Arch

Use a release build, Git, six logical CPUs and at least 35 GB free on
tmpfs. Set `REFERENCE` to the Dev 5993 CLI from `7f2a875b9`.

```sh
cargo build --locked --release --bin hgs
for workload in '--rows 100000 10000 --without-jobs' '--rows 10000'
do
  nice -n 8 taskset -c 2-7 python3 -B scripts/bench/watch-git.py \
    --hgs "$PWD/target/release/hgs" --compare-hgs "$REFERENCE" \
    --scratch-parent /tmp --publisher-only $workload
done
nice -n 8 taskset -c 2-7 python3 -B scripts/bench/watch-git.py \
  --hgs "$PWD/target/release/hgs" --compare-hgs "$REFERENCE" \
  --scratch-parent /tmp --rows 100000 --startup-runs 2 \
  --preview --compact --shared-checkouts
for binary in "$REFERENCE" "$PWD/target/release/hgs"
do
  nice -n 8 taskset -c 2-7 python3 -B scripts/bench/desktop-preview.py \
    --hgs "$binary" --scratch-parent /tmp --rows 100000 --progressive --search
done
```

The publisher and Watch tests alternate reference, candidate, candidate,
reference on the same files. Ranges cover two observations per version.
Some local tests and compilation overlapped the publisher trials.
The host was shared. Results apply to these fixtures and local pipes.

## Publisher

The interval ends at the first publication signal. After timing, the
harness checks a digest of every ordered source key, seed and stamp,
the retained revisions and retention counters. MB are decimal. The
database size excludes WAL sidecars. CPU includes the helper threads.

| Sessions | Jobs per row | Build | Wall s | CPU s | Peak RSS MB | DB MB | Logical writes MB | Logical reads MB |
| ---: | ---: | :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| 100,000 | 0 | Dev 5993 | 8.804–8.977 | 8.22–8.38 | 35.4–36.0 | 233.7 | 3,773.4 | 5,036.0–5,036.1 |
| 100,000 | 0 | candidate | 7.440–7.639 | 6.90–7.11 | 32.0–32.4 | 233.7 | 3,757.7 | 2,128.9 |
| 10,000 | 0 | Dev 5993 | 0.590–0.611 | 0.54–0.55 | 32.3–34.9 | 30.8 | 154.8 | 140.8–140.9 |
| 10,000 | 0 | candidate | 0.519 | 0.47 | 31.1–31.6 | 30.8 | 154.8 | 58.6 |
| 10,000 | 24 | Dev 5993 | 0.994–1.105 | 2.21–2.36 | 36.2–37.6 | 30.8 | 196.4 | 2,775.1 |
| 10,000 | 24 | candidate | 1.016–1.040 | 2.20–2.29 | 35.0 | 30.8 | 196.4 | 2,652.2–2,652.3 |

At 100,000 compact sessions the mean publication time fell by about 15%
and logical reads fell by 58%. Logical writes barely changed. With 24 jobs
per binding, the worker still has to read and validate about 250 KiB
per record. At 10,000 such sessions the timing ranges overlap.

## Watch with 24 jobs per session

A cold start uses fresh indexes. A warm restart opens the ready index
in a new process. Records share 48 Git checkouts. The harness verifies
the order, status, complete membership, cursor, preview keys and final
Git metadata. All 569 pages used the negotiated block encoding.
Times are milliseconds. Admission and page times are measured from launch.
Assembly and verification are durations that can overlap page delivery.

| Sessions | Index | Build | Preview | Admission | Assembly | Verification | First regular page | First 2,048 | Completion |
| ---: | :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 100,000 | cold | Dev 5993 | 411–412 | 10,243–10,343 | 4,203–4,608 | 361–378 | 10,292–10,398 | 10,387–10,500 | 16,856–17,519 |
| 100,000 | warm | Dev 5993 | 46–47 | 1 | 4,275–4,405 | 351–376 | 49 | 140–141 | 6,566–6,734 |
| 100,000 | cold | candidate | 410–413 | 9,344–9,642 | 4,301–4,356 | 356–369 | 9,398–9,697 | 9,494–9,795 | 16,000–16,365 |
| 100,000 | warm | candidate | 49–50 | 1 | 4,445–4,480 | 362–376 | 52–53 | 143–145 | 6,727–6,846 |

At 100,000 sessions the first cold regular page arrived 0.6–1.0 s
earlier. The cold preview still arrived at about 410 ms. The warm
first page took 3–4 ms longer in this series. The new connection cache
is absent on a ready index. These runs show no warm startup gain.

## Desktop service

The private service starts without an index or retained projection.
It reads 100,000 saved sessions with 24 jobs per record and no repositories.
The relay checks the preview and loading keys against the final catalog
and searches for the last inserted name. Both runs follow the Watch
tests, without competing local builds. Times are seconds from launch,
except search in milliseconds. There is one run per version.

| Build | Preview | First loading page | 2,048 loading rows | First committed page | All rows | Search ms |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| Dev 5993 | 0.66 | 10.80 | 11.09 | 28.28 | 39.64 | 256 |
| candidate | 0.68 | 9.49 | 9.78 | 26.25 | 37.30 | 245 |

The first loading page arrived 1.31 s earlier and the full catalog
finished 2.35 s earlier. The 32-row preview arrived 23 ms later.
A single pair cannot establish the expected speedup on other systems.

This test measures the private service through its local relay. It
does not measure WebView paint time or remote latency. Later processing
still has to project and verify every row, populate the desktop database
and serve every page. The publisher savings cover only one part of
that total.

## Correctness checks

The pager tests use a connection-local marker to distinguish a hit from
a fresh open. An intervening checkpoint and commit force a fresh open and
the next slice observes the new revision. Cached state cannot bypass a
busy writer or an explicit disable. An active transaction and the shared
store are ineligible. Existing coverage includes a displaced source,
an in-place rollback, WAL quota pressure, concurrent canonical writes,
worker restart and stable page continuation.
