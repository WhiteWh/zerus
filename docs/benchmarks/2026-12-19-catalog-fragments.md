# Searching for fragments during catalog delivery, 2026-12-19

This follows [cold catalog staging](2026-12-19-catalog-pipeline.md).
Exact session names and tags have point lookups. A rare substring used
to require up to 4,096 ranked rows per request until a match or the end
of the catalog. The desktop interleaves a sequential page after four
demand reads to guarantee progress on the full list.

## Work per query

Each group of 32 consecutive SQLite row IDs now has a Bloom filter.
The actor records every overlapping four-byte sequence from the same
lowercase UTF-8 terms that SQLite searches. Those terms include up to
1,024 bytes each of name, title, branch and summary before case conversion.
A query checks up to eight sequences, including both ends.

* Two indexed seeks find the remaining ID range within the generation
  and insertion fence. The process checks up to 8,192 group filters.
* If at most 32 groups could match, SQLite checks at most 1,024 row IDs
  in those ranges. The lookup rechecks the full substring on current
  terms, orders matches by priority, time and ID and applies the same
  account, folder, status, cursor and duplicate checks.
* Shorter queries, common fragments and incomplete coverage use the
  previous ranked scan. The scan budget and the four-read burst limit
  still apply. The exact-name probe retains its first slot.

## Limits and consistency

The filter uses 1 KiB of bits per populated group. All sources share a
ring of 8,192 slots, at most 8 MiB of bits plus slot and allocator
overhead. It contains no query strings. The connection starts with
empty filters and never scans retained rows to populate them.

The existing temporary SQLite triggers add bits while writing search
terms. Deletes, rollbacks and overwrites can leave extra bits. They
only cause additional checks. A slot can move to a later group but
can never move backwards, even after rollback. An update to an older
evicted group cannot restore incomplete coverage. A missing group,
mismatched slot or excessive candidate count falls back to the ranked
walk. Group filters never supply results, membership or action targets.

## Reproduction on Arch

Use a private tmpfs with 35 GB free. Set `REFERENCE` to the installed
Dev 6001 CLI from `9a9417389`. Run each private service separately.

```sh
cargo build --locked --release --bin hgs
candidate="$PWD/target/release/hgs"
measure_search() {
  nice -n 8 taskset -c 2-7 python3 -B scripts/bench/desktop-preview.py \
    --hgs "$1" --scratch-parent /tmp --rows "$2" --progressive \
    --trace-staging --loading-fragment --search-variants
}
measure_search "$REFERENCE" 100000
measure_search "$candidate" 100000
for binary in "$candidate" "$REFERENCE" "$REFERENCE" "$candidate"
do
  measure_search "$binary" 10000
done
measure_search "$candidate" 100000
measure_search "$REFERENCE" 100000
```

Each run uses fresh state, synthetic sessions, 24 jobs per session and no
repositories. The benchmark checks provisional keys and names against the
final catalog and verifies every committed key arrives once. At the quarter
mark it opens a separate display cursor for a partial search on a staged
row. The main cursor asks for the last inserted name after page one.
Additional queries start with fresh cursors after the full delivery.
The script closes unused continuations.

The partial query drops the first character of the final tag. The
interior query drops three characters at the start and the last digit,
then uses uppercase. These queries measure time to the last inserted
row. The common query measures the first matching page for `sess`.
The absent query measures completion of the search for `session-zzzzz`.

## Paired results

The tables show two pairs per size in execution order. Local load varied,
including concurrent builds. They measure a private service and Python
reader on Arch. They exclude debounce, Tauri projection, painting and
remote peers. Timings on macOS were outside this benchmark.

### Search time in milliseconds and number of reads

| Rows | Build | Staged partial | Partial | Interior | Missing | Common |
| ---: | --- | ---: | ---: | ---: | ---: | ---: |
| 100,000 | Dev 6001 | 82.75 / 3 | 256.51 / 27 | 272.44 / 27 | 337.30 / 31 | 7.34 / 1 |
| 100,000 | Candidate | 16.07 / 1 | 1.75 / 1 | 2.61 / 1 | 1.48 / 1 | 7.82 / 1 |
| 10,000 | Candidate | 12.20 / 1 | 1.52 / 1 | 1.98 / 1 | 0.98 / 1 | 5.86 / 1 |
| 10,000 | Dev 6001 | 11.73 / 1 | 7.41 / 2 | 7.48 / 2 | 8.91 / 3 | 6.00 / 1 |
| 10,000 | Dev 6001 | 13.31 / 1 | 7.05 / 2 | 7.28 / 2 | 8.66 / 3 | 6.38 / 1 |
| 10,000 | Candidate | 17.16 / 1 | 1.41 / 1 | 1.88 / 1 | 1.19 / 1 | 6.96 / 1 |
| 100,000 | Candidate | 18.15 / 1 | 1.30 / 1 | 2.46 / 1 | 1.12 / 1 | 6.06 / 1 |
| 100,000 | Dev 6001 | 47.60 / 2 | 291.65 / 27 | 271.32 / 27 | 325.78 / 31 | 7.15 / 1 |

### Time spent on the partial query

Search and interleaved sequential times include the private relay.
The response checks and cursor setup are separate. The exact-name
and tag columns are controls. Times are milliseconds.

| Rows | Build | Name | Tag | Search | Sequential | Total reads |
| ---: | --- | ---: | ---: | ---: | ---: | ---: |
| 100,000 | Dev 6001 | 1.39 | 1.05 | 165.53 | 90.67 | 27 |
| 100,000 | Candidate | 1.43 | 1.12 | 1.74 | 0 | 1 |
| 10,000 | Candidate | 1.98 | 0.98 | 1.51 | 0 | 1 |
| 10,000 | Dev 6001 | 1.31 | 1 | 7.39 | 0 | 2 |
| 10,000 | Dev 6001 | 1.29 | 1.05 | 7.04 | 0 | 2 |
| 10,000 | Candidate | 1.7 | 1 | 1.4 | 0 | 1 |
| 100,000 | Candidate | 2.07 | 1.04 | 1.29 | 0 | 1 |
| 100,000 | Dev 6001 | 1.42 | 1.38 | 189.43 | 101.81 | 27 |

### Cold delivery

Times below are seconds since service launch. Peak RSS covers the service
process through the first regular page. The filter payload for 100,000
consecutive IDs occupies about 3.1 MiB. Other allocations can change
peak RSS by more than that. These results do not isolate a speed change
in initial indexing or guarantee a particular time to the first screen.

| Rows | Build | Preview | First loading | Last loading | First regular | All rows | Peak MiB |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 100,000 | Dev 6001 | 1.189 | 14.710 | 15.180 | 29.223 | 42.339 | 136.2 |
| 100,000 | Candidate | 0.689 | 10.519 | 10.915 | 22.275 | 34.401 | 143.1 |
| 10,000 | Candidate | 0.675 | 1.343 | 1.814 | 2.406 | 3.621 | 132.4 |
| 10,000 | Dev 6001 | 0.679 | 1.243 | 1.639 | 2.217 | 3.335 | 124.8 |
| 10,000 | Dev 6001 | 0.674 | 1.346 | 1.784 | 2.389 | 3.586 | 129.8 |
| 10,000 | Candidate | 0.735 | 1.544 | 2.029 | 2.698 | 3.992 | 128.5 |
| 100,000 | Candidate | 0.716 | 15.560 | 16.088 | 30.235 | 43.025 | 143.4 |
| 100,000 | Dev 6001 | 0.692 | 12.877 | 13.295 | 25.951 | 40.768 | 140.5 |

In the two 100,000-row runs the candidate needed one read for the
partial query. Dev 6001 needed 22 search reads and five ordinary pages.
Of its 256–292 ms total, 91–102 ms went to those ordinary pages. Keeping
the four-read limit still lets unrelated sessions make progress on
common and short searches. All eight walks returned 32 preview rows and
2,048 loading rows in 16 reads.

The first two 10,000-row pairs showed slower full delivery on the
candidate. We repeated the smaller benchmark in four more pairs,
alternating which binary ran first. Medians over all six pairs follow.
The first regular read came 96 ms later on the candidate. The gap
between first and last provisional reads and total walk time still
varied with host load. These measurements show a selective search
benefit with a small observed startup cost on this fixture.

| Build | First loading s | Last loading s | First regular s | All rows s | Partial ms | Interior ms | Missing ms | Common ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Dev 6001 | 1.424 | 1.860 | 2.482 | 3.707 | 7.375 | 7.965 | 9.095 | 6.170 |
| Candidate | 1.467 | 1.927 | 2.578 | 3.770 | 1.425 | 1.985 | 1.010 | 6.120 |

## Live updates

Run `scripts/bench/desktop-updates.py --hgs "$binary"` on CPUs 10–15.
Each run changes 1,000 rows over 50 identities in a 10,000-row catalog.
It checks each committed row, its flags and both counters against the
same [reference digest](2026-12-19-desktop-ingest.md#live-updates).

The first implementation added two extra triggers to the temporary
search table. An initial six-pair check showed higher receipt times.
The final implementation records the terms inside the existing insert
and update triggers. The table shows medians of six runs per build with
all six possible orders and executables on tmpfs. All 18 digests matched.

| Build | p50 ms | p95 ms | p99 ms |
| --- | ---: | ---: | ---: |
| Dev 6001 | 0.3660 | 0.5640 | 0.7105 |
| Extra triggers | 0.4215 | 0.6030 | 0.7735 |
| Candidate | 0.3805 | 0.5750 | 0.8605 |

The candidate recovered most of the median difference, with 0.0145 ms
remaining. Its median p99 was 0.15 ms higher than Dev 6001. Individual
p99 measurements range from 0.549 to 1.379 ms on the reference and
0.587 to 1.070 ms on the candidate. Receipt time includes local IPC
and the passive feed. These tests do not establish UI latency.

## Long branch names

A separate private relay check used 10,000 rows and 100 distinct
case-insensitive fragments spanning Cyrillic letters, a four-digit ID
and a Japanese character. Each query matched ten Git branches. The
test compared every key in order with an independent ordering by
descending event time and then insertion ID. The branches shared
a prefix and an ID modulo 1,000, followed by random lowercase ASCII.

With suffix lengths cycling through 16, 32, 64 and 96 characters, all
100 searches finished in one read. With lengths 32, 96, 152 and 512,
all required three reads. All results matched. Long varied terms can
fill enough bits for a query to use the ordinary scan. These are
synthetic stress cases, with no assumed distribution of branch lengths
in real repositories.
