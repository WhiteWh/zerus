# Delivering a cold catalog, 2026-12-19

This follows [selective substring search](2026-12-19-catalog-fragments.md).
A display query can reach a row before the sequential cursor. Delivering
every row still takes time after the desktop publishes a generation.

## Two separate costs

* The service decoded a stored row, rebuilt the JSON tree while wrapping
  the row, rebuilt it again for the page and again for the response
  envelopes. The relay cloned the response value and rebuilt it for
  stdout. The code now transfers ownership at these boundaries. It still
  parses each stored row and the IPC response, checks the request ID,
  checks encoded frame sizes and consumes continuations once.
* Each snapshot row used a separate SQLite statement inside the page
  transaction. With the count and window triggers active, the service
  repeatedly wrote pages to temporary files. In two diagnostic traces
  of 1,200 rows the count of service `pwrite64` calls to unnamed temp
  files fell from 22,554 to 4,164. These calls were counted separately
  from writes to the main database and WAL. The trace used
  `strace -f -y -s 0 --seccomp-bpf -e trace=pwrite64,write,writev` on
  a private fixture only.

The desktop binds groups of up to 32 snapshot rows. It takes the largest
power of two that fits each time, so six statement shapes cover every
tail. Watch and legacy pages keep their transaction boundary. A duplicate
in the second group rolls back the first group too. The trigger cache
holds at most 32 prepared projections plus the previous single row.
It compares the actual bytes from SQLite and skips preparation for
inputs over 64 KiB. Direct SQL, legacy writes and cache misses still
compute from the bound row. Pending projections are discarded when the
frame returns. Deltas still write one identity at a time.

## Cold walk on Arch

Use a private tmpfs with 35 GB free. The reference is the installed CLI
from Dev 6011 (`68665cc90`). The candidate uses `eba13d243` plus this
change. The intervening commit changed Android and its tests.
A diagnostic build with only the JSON changes is labeled **Move**.
The candidate includes both changes.

```sh
cargo build --locked --release --bin hgs
candidate="$PWD/target/release/hgs"
measure_delivery() {
  nice -n 8 taskset -c 2-7 python3 -B scripts/bench/desktop-preview.py \
    --hgs "$1" --scratch-parent /tmp --rows "$2" --progressive \
    --trace-staging --loading-fragment --search-variants
}
measure_delivery "$REFERENCE" 100000
measure_delivery "$candidate" 100000
measure_delivery "$candidate" 100000
measure_delivery "$REFERENCE" 100000
measure_delivery "$REFERENCE" 100000
measure_delivery "$candidate" 100000
```

Every run uses fresh state, synthetic sessions with 24 jobs each and
no repositories. The Python reader checks that every key arrives
exactly once and compares provisional keys and names with the published
catalog. It searches for a fragment at one quarter of staging, then
for the last inserted name after the first regular page. The remaining
search probes run after the timed walk.

The first two pairs below ran on a shared host with changing load,
including builds and independent tests. The third pair ran sequentially
without our other build or benchmark jobs. **First** is the first
regular page. **Delivery** runs from that page through the last page,
including the exact name probe. The CPU columns measure the service
and the relay independently over this interval, using Linux user and
system ticks. Service CPU includes concurrent work in the process.
Neither column includes the Python reader or the separate Watch process.
All times are in seconds. These are service tests without Tauri, painting
or remote links.

### 100,000 sessions

| Build | Preview | First loading | First | All rows | Delivery | Service CPU | Relay CPU |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Dev 6011 | 0.651 | 10.694 | 23.205 | 34.774 | 11.569 | 8.83 | 4.32 |
| Move | 0.676 | 10.355 | 21.937 | 26.664 | 4.727 | 4.39 | 1.67 |
| Candidate | 0.728 | 13.143 | 27.868 | 32.752 | 4.885 | 4.52 | 1.68 |
| Candidate | 0.675 | 10.863 | 23.912 | 28.825 | 4.914 | 4.52 | 1.67 |
| Dev 6011 | 0.646 | 10.086 | 21.379 | 32.845 | 11.465 | 8.79 | 4.32 |
| Dev 6011 | 0.638 | 9.839 | 20.949 | 32.404 | 11.455 | 8.82 | 4.26 |
| Candidate | 0.652 | 9.755 | 19.482 | 24.322 | 4.840 | 4.54 | 1.65 |

The next table follows the same order. Peak RSS covers the service
through the first regular page. The logical writes include IPC and
other service activity from launch up to that page. Search times are
milliseconds. **Staged** measures the independent query during loading.
The other queries use fresh cursors after delivery.

| Build | Peak MiB | Writes GB | Staged | Substring | Mixed case | Missing | Common |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Dev 6011 | 140.29 | 10.813 | 18.14 | 1.30 | 2.59 | 1.12 | 6.20 |
| Move | 144.48 | 10.818 | 16.44 | 1.27 | 2.40 | 1.25 | 5.61 |
| Candidate | 140.38 | 8.294 | 19.40 | 1.36 | 2.65 | 1.08 | 3.64 |
| Candidate | 144.02 | 8.289 | 20.67 | 1.16 | 1.55 | 0.99 | 3.37 |
| Dev 6011 | 143.65 | 10.816 | 16.92 | 1.20 | 2.28 | 0.99 | 6.17 |
| Dev 6011 | 141.07 | 10.816 | 18.68 | 1.42 | 2.61 | 1.19 | 6.45 |
| Candidate | 140.66 | 8.285 | 18.51 | 1.15 | 1.56 | 1.01 | 3.10 |

The delivery interval fell from 11.46–11.57 s to 4.84–4.91 s.
Changing only JSON ownership already accounted for most of this
difference. Full delivery finished 2.02, 4.02 and 8.08 s earlier in
the three pairs. The first regular page came **4.66 and 2.53 s later**
in the first two pairs and **1.47 s earlier** in the third. The tests
support faster delivery once a generation is available. The effect
on time to the first regular page under load remains unclear.

The first two candidate walks had sampled staging gaps of 1.98 and
1.76 s at 65,536 rows, the [early staging limit](2026-12-19-catalog-pipeline.md).
The third had a maximum gap of 0.85 s at 64,528 rows. Measure Watch
assembly and the cost of the final consistency check separately before
changing those limits. No additional unverified rows are published.

### 10,000 sessions

Six pairs alternated the starting binary, reference first in the first
pair. Four pairs ran on CPUs 10–15 alongside larger tests. These are
medians in seconds. All walks at both sizes returned 32 preview rows and
2,048 loading rows in 16 reads. All final keys were accounted for.

| Build | Preview | First loading | Last loading | First | All rows | Delivery | Service CPU | Relay CPU |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Dev 6011 | 0.675 | 1.382 | 1.827 | 2.496 | 3.841 | 1.317 | 0.96 | 0.46 |
| Candidate | 0.688 | 1.435 | 1.731 | 2.424 | 2.948 | 0.538 | 0.45 | 0.17 |

The median first loading page came about 54 ms later. The first regular
page came 72 ms earlier. The independent query during staging took
12.58 ms on the reference and 14.48 ms on the candidate. After delivery
the selective substring query took 1.34 and 1.15 ms respectively.

## Isolated snapshot and live updates

```sh
for binary in "$REFERENCE" "$candidate" "$candidate" "$REFERENCE"
do
  nice -n 8 taskset -c 10-15 python3 -B scripts/bench/desktop-updates.py \
    --hgs "$binary" --rows 100000
done
```

Each passive service receives 1,000 pages of 100 short rows. Snapshot
time includes synthetic frame creation and waiting for each receipt.
The page percentiles start just before sending a page. Linux `wchar`
counts logical bytes written by the service between the hello receipt
and the last snapshot receipt, including IPC and journals. Physical
disk traffic can differ. The host load changed between runs.

| Build | Snapshot s | Logical MB | Page p50 ms | Page p95 ms | Page p99 ms | Live p99 ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Dev 6011 | 7.419 | 4,705 | 6.760 | 9.789 | 12.284 | 2.213 |
| Candidate | 5.111 | 711 | 4.543 | 6.987 | 8.841 | 1.644 |
| Candidate | 4.583 | 711 | 4.108 | 6.216 | 8.161 | 0.697 |
| Dev 6011 | 5.080 | 4,705 | 4.723 | 6.349 | 7.206 | 1.124 |

In a second diagnostic series the fixture added a `padding` field
of 2,340 ASCII bytes to every row. The same four builds in order took
7.684, 5.259, 5.655 and 7.405 s. Logical writes fell from 5,853 MB to
1,488 MB. Page p99 went from 11.15–12.69 ms to 8.49–9.10 ms.

For 10,000 rows, six runs per build on CPUs 24–25 and 30–31 covered all
six orders of the three builds. The table shows medians. These short
runs overlapped other work, including a cold catalog test.

| Build | Snapshot s | Logical MB | Live p50 ms | Live p95 ms | Live p99 ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| Dev 6011 | 0.6795 | 398.31 | 0.5875 | 1.378 | 2.4655 |
| Move | 0.5950 | 398.31 | 0.5945 | 1.324 | 2.3355 |
| Candidate | 0.4700 | 63.62 | 0.6170 | 1.353 | 2.1450 |

Every snapshot was followed by 1,000 single-row changes on 50 identities.
The test checked the stored row, display flags, visible and attention
totals after every receipt. Digests agreed across builds for each of the
three fixtures. The 10,000-row digest also matched the
[earlier reference](2026-12-19-catalog-pipeline.md#live-updates).
Live changes show no consistent speedup. Median p50 was about 0.03 ms
higher on the 10,000-row fixture.
