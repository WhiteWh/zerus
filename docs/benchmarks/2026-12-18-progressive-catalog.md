# Browsing the first desktop catalog during loading, 2026-12-18

The regular baseline used to wait for two complete operations. Watch checked
the source catalog before streaming it. The desktop service then inserted
every incoming page into its private SQLite generation before a reader could
see any of those rows. The [startup sample](2026-12-18-startup-preview.md)
could already show up to 48 saved rows while waiting.

An empty client can now browse the first incoming Watch pages during the
second operation. The service sends one start hint. A separate bounded
display walk can show up to 2,048 rows and 6 MiB of charged data over at most
32 reads. Viewport hints and current filters can promote rows already received
by the service. They cannot discover a row that Watch has yet to send.
The native client limits the combined early rows across computers, keeps
them out of the action mirror and yields on empty pages.

A complete publication still starts a fresh ordinary walk. Provisional
keys never authorize deletions or advance the revision cursor. A real upsert
supersedes the corresponding temporary row. The additional read traffic
is the cost of making this early prefix disposable. See the
[private read contract](../desktop-catalog-read.md#reading-the-first-snapshot-during-startup).

## Checks

The service test holds back the last Watch frame, reads the first staged
row, adds a second page and asks for its last row by name. The next
sequential read returns the other two keys. A consumed cursor refuses
replay. A gap or final publication ends the loading cursor. Tests also
exercise the native relay with a held second page, reconnect, preview
overlap, replay in a new window, malformed identities and replacement by a
published row. The normal client still waits for the full baseline and
journal catch-up before marking the computer live.

## Handling a busy writer

The initial 100,000-row experiment improved time to the first Watch rows
(28.845 s compared with 38.786 s for an ordinary read), but the complete
walk took 61.893 s compared with 53.645 s. A second pair in reverse order
also showed a difference (64.428 s compared with 57.109 s). In that pair
we sampled the highest staged SQLite row ID after each relay response.
The first 2,832 insertions were already visible at 30.584 s and 26.345 s
respectively, before the progressive reader requested its second page.
That difference alone accounts for over four seconds of the spread.

The trace also exposed a separate delay. The actor could insert 16 Watch
pages of 177 rows each before handling the next request. The first 16
early replies spanned 6.78 s while the writer advanced from 2,832 to
45,312 rows. The desktop actor now checks its FIFO inbox after each Watch
catalog page. A waiting request ends the batch. With no request the actor
can still process 16 events per pass. A test queues three pages, yields
to a request after one, then drains the other two in the next pass.

## Method

The Arch fixture generates private saved records in isolated state on
tmpfs. Run each size with and without the option against the same release
executable. Reserve at least 35 GB of free scratch space for 100,000 rows.

```sh
cargo build --locked --release --bin hgs
for size in 10000 100000
do
  taskset --cpu-list 2-7 python3 -B scripts/bench/desktop-preview.py --hgs target/release/hgs \
    --scratch-parent /tmp --rows "$size" --search
  taskset --cpu-list 2-7 python3 -B scripts/bench/desktop-preview.py --hgs target/release/hgs \
    --scratch-parent /tmp --rows "$size" --search --progressive
done
```

The relay reader requests the startup path, checks the identity of every
early key against the final catalog, searches for the actual last insertion
after the first ordinary page and drains the full baseline. The timings
include Python receipt and decoding. They exclude webview layout, paint
and action readiness. The benchmark uses an unchanged catalog so that
exact key parity can be checked.

## Results

The first pair at each size on Arch used the same six logical CPUs (2–7),
reversing the run order between sizes.
All times are seconds from service startup. Each sample contained 32
saved rows. The early columns count rows of the incoming Watch snapshot
and can overlap that sample.

| Sessions | Progressive | Sample | First early page | Early rows | Last early page | First ordinary page | All rows |
| ---: | :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| 10,000 | enabled | 0.77 | 3.26 | 2,048 | 3.83 | 4.92 | 6.64 |
| 10,000 | off | 0.77 | — | 0 | — | 4.30 | 5.99 |
| 100,000 | off | 0.72 | — | 0 | — | 44.59 | 59.98 |
| 100,000 | enabled | 0.67 | 20.71 | 2,048 | 21.10 | 33.79 | 45.67 |

With early reads enabled, the incoming rows reached the reader
1.66 s and 13.08 s before the ordinary page within the same runs.
Each enabled run used 16 extra replies totaling 6,022,924 bytes when
re-encoded as compact JSON. The slowest of these replies took 68.98 ms
at 10,000 rows and 48.25 ms at 100,000 rows. The last-name lookup in
the ordinary walk took 12.18 ms and 269.15 ms respectively. All four
baselines returned the expected number of distinct keys. Every early key
matched its final name.

Two more 10,000-row pairs reversed the order each time. The enabled
runs delivered their first Watch rows at 2.386 s and 2.317 s. They
finished at 4.655 s and 4.619 s compared with 4.448 s and 4.564 s with
early reads off. Across the three pairs, the first Watch rows reached
the reader at a median of 2.39 s compared with 3.37 s. The median full
walk increased from 4.56 s to 4.65 s. The individual full walks took
0.65 s, 0.21 s and 0.06 s longer.

These runs support earlier browsing. The fixed CPU set still shared
the machine with other work. The variation in the cold scan is large
enough that the 100,000-row pair cannot establish a full-walk speedup.
Before the early pages can start, Watch must still validate the source
and assemble a snapshot. During that interval the optional small sample
remains the only early display path. No Mac latency claim follows from
these Arch measurements.
