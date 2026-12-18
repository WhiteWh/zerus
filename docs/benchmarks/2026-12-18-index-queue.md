# Cold listing queue and projection, 2026-12-18

The [Git startup study](2026-12-18-watch-workspaces.md) measured 9.743 s
for Watch to admit an index with 100,000 compact sessions on Arch.
Admission includes waiting for a complete publication and the next retry.
This study separates publication from Watch startup.

## Where the time went

In a separate sampled run the publisher built 100,000 compact bindings in 9.21 s. Queue discovery took about 1.1 s, ordered source projection about 7.8 s and the check for unvisited sources about 0.3 s. Logical reads and writes were 5.16 GB and 3.82 GB. These process counters include SQLite and do not measure physical disk traffic.

The diagnostic sampled the committed scan phase every 25 ms in a
disposable database. Its phase boundaries are approximate. The comparisons
below use the worker's publication signal without polling SQLite.

## Changes and invariants

* New databases store the discovery queue once in primary-key order with
  SQLite `WITHOUT ROWID`. The unique key stays `(generation, source)`.
  A partial index on sources with an issue makes the final issue check
  cheap even for a healthy catalog with no matches. Old databases keep
  their schema, reader version and existing cursors.
* In the immediate repair transaction, an indexed lookup determines
  whether any local source remains above the page cursor. If none does,
  writes to earlier keys cannot supply a later hit in this ordered page.
  Independent writer projections still need matching file stamps and
  valid seeds. A new page checks again. The worker skips per-row deletion
  of write intents only when the transaction saw an empty intent table.
  Publication still checks both stores for pending writes.
* A queue page retains one pinned parent across consecutive sources in
  the same folder. Helpers share its handle and still check each file
  and directory. On Unix the first open uses the pinned descriptor.
  The subsequent check reopens the original path. No directory pin
  passes to the next page. Point changes take fresh observations.
* The [worker limits](2026-12-18-cold-census.md) and revision retention
  are unchanged. An experiment grouping journal eviction checks saved
  about the same total time relative to its control as the simpler version.
  We kept the per-change checks.

## Reproduction on Arch

Use a release build, Git, six logical CPUs and at least 35 GB free on
tmpfs. The reference is Dev 5987 (f13b547ec).

```sh
cargo build --locked --release --bin hgs
for workload in '--rows 100000 10000 --without-jobs' '--rows 10000'
do
  nice -n 8 taskset -c 2-7 python3 -B scripts/bench/watch-git.py \
    --hgs target/release/hgs --compare-hgs "$REFERENCE_HGS" \
    --scratch-parent /tmp --publisher-only $workload
done
nice -n 8 taskset -c 2-7 python3 -B scripts/bench/watch-git.py \
  --hgs target/release/hgs --compare-hgs "$REFERENCE_HGS" \
  --scratch-parent /tmp --rows 100000 10000 --startup-runs 2 --preview \
  --without-jobs --shared-checkouts
```

All comparisons use reference, candidate, candidate, reference on the same
synthetic files with fresh indexes. The Linux publisher probe measures
wall time, process CPU, logical I/O and peak RSS through first publication.
After timing stops it reads the snapshot in source order and checks a
digest of every key, seed and stamp, the retained revision records and
the retention counters. Database size is SQLite page count times page
size, excluding sidecars. Sizes use decimal MB.


## Publisher results

Compact rows show the range of two observations per build. We repeated
the job-heavy command four times in total because the first pair looked
slower. Those rows show medians over eight observations per build.

| Sessions | Jobs per row | Build | Wall s | CPU s | Peak RSS MB | DB MB | Logical writes MB | Logical reads MB |
| ---: | ---: | :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| 100,000 | 0 | Dev 5987 | 10.679–10.736 | 9.96–10.01 | 31.0–32.2 | 242.1 | 3,821.0 | 5,165.6 |
| 100,000 | 0 | candidate | 10.243–10.303 | 9.53–9.59 | 24.5–25.1 | 233.7 | 3,773.6 | 5,043.9 |
| 10,000 | 0 | Dev 5987 | 0.788–0.792 | 0.71–0.72 | 30.1–32.0 | 31.6 | 157.6 | 151.0 |
| 10,000 | 0 | candidate | 0.688–0.692 | 0.63 | 21.9–23.7 | 30.8 | 154.8 | 141.0 |
| 10,000 | 24 | Dev 5987 | 1.110 | 2.43 | 33.4 | 31.6 | 199.6 | 2,785.6 |
| 10,000 | 24 | candidate | 1.106 | 2.43 | 26.7 | 30.8 | 196.4 | 2,775.1 |

The isolated publisher took about 13% less time at 10,000 compact rows
and 4% less at 100,000. At 24 jobs per row elapsed times overlapped
(1.071–1.229 s for the reference and 1.055–1.164 s for the candidate).
Peak RSS fell across all three fixtures. Every publication matched the
reference digest for the same files.

## Watch results

Each cold trial was followed by a fresh Watch process on its warm
index. All sessions share 48 repositories. Times in milliseconds run
from process start. The preview is provisional. The first regular page
requires a verified catalog. The last column includes follow-up Git
metadata for every synthetic checkout.

| Sessions | Start | Build | Preview | Index admitted | First page | Full catalog | Git ready |
| ---: | :--- | :--- | ---: | ---: | ---: | ---: | ---: |
| 100,000 | cold | Dev 5987 | 405 | 10,343–10,523 | 16,604–17,949 | 18,371–19,805 | 18,895–20,363 |
| 100,000 | warm | Dev 5987 | 55–71 | 1 | 6,018–7,733 | 7,796–9,516 | 7,803–9,523 |
| 100,000 | cold | candidate | 406–407 | 10,244–10,501 | 16,505–17,163 | 18,305–18,998 | 18,874–19,388 |
| 100,000 | warm | candidate | 53–59 | 1 | 6,398–6,409 | 8,149–8,155 | 8,154–8,161 |
| 10,000 | cold | Dev 5987 | 405–406 | 741–842 | 1,336–1,504 | 1,504–1,671 | 1,854–2,014 |
| 10,000 | warm | Dev 5987 | 54 | 1 | 596–600 | 764–773 | 764–773 |
| 10,000 | cold | candidate | 405 | 741–742 | 1,312–1,344 | 1,483–1,511 | 1,864–1,868 |
| 10,000 | warm | candidate | 55 | 1 | 617–621 | 785–792 | 786–792 |

The 100,000-row cold Watch ranges overlap. The new build still waited
10.24–10.50 s for admission and spent 5.30–5.64 s assembling rows.
Warm admission took 1 ms, yet the first regular page took 6.40–6.41 s.
That path assembled the whole catalog before sending any verified page.
The cold Watch process peaked at 777–778 MB and emitted about 295 MB in
569 pages. This memory is separate from the publisher's peak above.

The host was shared and some tests and compilation overlapped early
trials. The warm 10,000-row first page was 17–25 ms slower with the
candidate. Two samples per build cannot establish a change in startup
latency. These observations cover CLI output through a local pipe.
They do not measure UI rendering, slow storage or remote transport.

Regression tests exercise folder replacement and leaf deletion during
page reuse, plus writes before and after the cursor, a deletion and an
insertion before publication. The cursor test checks both queue layouts,
the final roster, edited prompts and the revision high-water mark.
