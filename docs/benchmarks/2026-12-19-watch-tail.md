# Pauses during the first Watch snapshot, 2026-12-19

The [desktop delivery measurements](2026-12-19-desktop-delivery.md)
showed pauses around 65,536 staged rows. Direct reads of Dev 6018 on
Arch with 100,000 sessions reproduced a 2.896 s gap at exactly that
position on cold startup and 2.912 s on restart. This path has no
desktop database, relay or WebKit. Watch had exhausted its allowance for
non-final pages. It still had to finish the walk, validate sources,
prepare the final catalog and serialize every staged page a second time.

## What changed

* The [original pipeline](2026-12-19-catalog-pipeline.md) can now send
  up to 131,072 rows or 384 MiB of cumulative encoded traffic. This
  covers the 100,000-row fixture with room for variation in row size.
  The desktop loading cursor still exposes at most 2,048 rows and 6 MiB.
  The four-frame budget per internal page, 1 MiB deferral threshold and
  4 MiB FIFO are unchanged. A large row, slow reader, ambiguous source
  or either cumulative limit can still end early delivery.
* The duplicate filter stores the first 16 bytes of each key hash, at
  most 2 MiB of key data plus tree overhead. A collision stops staging.
  Watch releases the filter before constructing the final row indexes.
* The first mixed pages still use a digest of the complete frame. For
  each later frame of immutable saved rows the worker hashes the ordered
  sequence of full SHA-256 pairs, one key digest and one serialized body
  digest per position. It checks the same boundaries after final ordering
  and catch-up. A body with observation timestamps requires its exact
  wire digest because the ordinary change detector masks those fields.
  A missing packed body, changed key, order or wire fails confirmation.
  The existing gap and restart path discards the provisional generation.
* The listing worker builds the sent-row map for confirmed pages. The
  control loop installs the map when it accepts the initial listing.
  The source check still covers every witness from zero. Only the last
  ordinary page publishes the snapshot.

## Measuring the gap

Run on Linux with isolated scratch space. The direct comparison used
the Dev 6018 source with only the staging timer added as the reference.
The desktop comparison used the installed Dev 6018 binary. Measurements
used CPUs 2–7, nice level 8, tmpfs and 24 synthetic jobs per session.
Development workloads on the same machine varied during the trials.

```sh
python3 -B scripts/bench/watch-git.py --hgs "$candidate" --compare-hgs "$profile" \
  --scratch-parent /tmp --rows 100000 --startup-runs 2 --preview --compact --shared-checkouts
python3 -B scripts/bench/desktop-preview.py --hgs "$binary" --scratch-parent /tmp \
  --rows 100000 --progressive --trace-staging --loading-fragment --search-variants
```

The Watch reader times successive decoded snapshot pages, including the
last page. Its largest gap includes reader scheduling. With
`ZERUS_WATCH_PROFILE`, Watch also reports preparation after the indexed
walk, confirmation and sent-map construction on the listing thread.
The desktop reader samples the SQLite staging counter and separately
times the interval from its last observed increase to the first regular
page. Sampling can miss intermediate counts. Neither test measures
input latency or WebKit frame times.

## Direct Watch results

Each trial started with a new index and then restarted Watch on the
same records, spread over 48 Git checkouts. All eight walks returned
100,000 unique keys with matching order, checked fields and final
workspace data. The times to 2,048 rows and to completion are measured
from process launch. Peak RSS covers Watch through Git settlement.

| Trial | Start | Build | 2,048 (s) | Complete (s) | Gap (s) | After rows | Confirm (ms) | Peak (MiB) |
| ---: | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | cold | reference | 9.896 | 16.628 | 2.745 | 65,536 | 356 | 486.1 |
| 1 | warm | reference | 0.141 | 6.797 | 2.747 | 65,536 | 350 | 476.4 |
| 2 | cold | candidate | 9.786 | 15.991 | 1.131 | 98,304 | 23 | 471.5 |
| 2 | warm | candidate | 0.148 | 6.352 | 1.058 | 98,304 | 21 | 459.3 |
| 3 | cold | candidate | 9.791 | 15.956 | 1.080 | 98,304 | 21 | 470.4 |
| 3 | warm | candidate | 0.149 | 6.354 | 1.019 | 98,304 | 22 | 460.0 |
| 4 | cold | reference | 9.891 | 16.767 | 2.834 | 65,536 | 366 | 486.1 |
| 4 | warm | reference | 0.152 | 7.698 | 3.112 | 65,536 | 363 | 476.8 |

The candidate sends more data during assembly. Assembly took 5.32–5.42 s
against 5.03–5.81 s in the reference. The remaining gap includes the
last partial group, final source verification (365–381 ms), preparation
of the ordered catalog and indexes (396–439 ms), confirmation (21–23 ms)
and sent-map construction (83–89 ms). The latter moved off the control
loop. The initial index build still accounts for most of the wait for
the first 2,048 rows on cold starts.

With `--rows 10000 --reader-mib 1` on CPUs 11–15, both builds stopped
early delivery within the initial prefix, at 1,890 rows on cold starts
and 1,024 on warm starts. All eight catalogs passed the same checks.
Completion took 2.858–2.947 s cold and 2.073–2.105 s warm on the
reference, 2.969–2.979 s cold and 2.051–2.116 s warm on the candidate.
These runs exercise fallback under backpressure. They show no speedup
for a throttled reader.

An independent control on CPUs 11–15 used `--rows 10000 --without-jobs
--probe-activity` without `--preview` or `--compact`. Neither build staged
any rows early. Across eight runs all 320 Activity selections returned
the requested key and session name.

The candidate also completed two direct walks with `--rows 140000
--without-jobs`, preview and compression enabled. Both stopped staging
at 131,072 rows (768 pages), confirmed in 28 ms and delivered the full
140,000 rows in 819 pages on one cursor. The largest gap there was
1.823 s cold and 1.880 s warm. Catalogs beyond the new limit can still
pause while Watch finishes the walk and prepares the remaining pages.

## Desktop service results

Each run used a fresh synthetic catalog and the private relay. All six
returned 32 preview rows and 2,048 loading rows in 16 reads, then the
complete catalog. All search probes passed. Times are seconds. The
last column measures the interval between the last observed increase
in the staged count and the first regular page.

| Rows | Build | Preview | First loading | First regular | All rows | Max pause | After rows | Last interval |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 100,000 | Dev 6018 | 0.740 | 11.069 | 24.242 | 29.335 | 1.458 | 65,536 | 0.058 |
| 100,000 | candidate | 0.696 | 10.691 | 20.318 | 25.036 | 0.489 | 63,112 | 0.059 |
| 100,000 | candidate | 0.647 | 9.825 | 19.266 | 24.054 | 0.427 | 63,112 | 0.058 |
| 100,000 | Dev 6018 | 0.655 | 9.704 | 19.492 | 24.155 | 0.752 | 62,935 | 0.057 |
| 10,000 | Dev 6018 | 0.683 | 1.398 | 2.287 | 2.782 | 0.073 | 3,995 | 0.058 |
| 10,000 | candidate | 0.676 | 1.271 | 2.104 | 2.563 | 0.066 | 6,321 | 0.060 |

Both orders showed shorter maximum pauses at 100,000. The difference
in total delivery time varied from 4.30 s to 0.10 s. The second pair
had nearly identical peak service RSS through the first regular page
(142.4 MiB each). The desktop count can trail Watch and can stall
before the producer reaches its limit. The samples alone cannot assign
the residual pause near 63,000 to one component. The feature still
needs the first full validation before actions become available.
