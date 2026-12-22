# Cold catalog staging and search, 2026-12-19

The [desktop ingest study](2026-12-19-desktop-ingest.md) found a gap
after the first 2,048 rows. Watch was building the rest of the catalog
while the desktop had no more pages to write.

## Overlapping the two stages

A cold desktop still gets at most 2,048 display rows in a loading walk.
When all four initial Watch pages fit and the public and internal counts
agree, the same writer can continue sending non-final frames. This lets
SQLite index more rows while Watch continues its walk. The listing thread
reuses saved bodies from the existing builder, including its partially
filled compression block.

* Check new source witnesses against the original cut after each group of
  2,048 additional positions. Each check has a 150 ms deadline. The final
  source check still starts at zero.
* Queue at most four additional frames per internal page. Defer when
  more than 1 MiB is pending in the existing 4 MiB FIFO. Remember only
  the last successfully queued offset, per-key fingerprints and the
  frame proofs. Combined early traffic stops at 65,536 rows or 192 MiB.
* Stop at an ambiguous position, duplicate, unavailable packed body or
  failed check. The ordinary snapshot can finish the job. A rejected
  walk or any difference in the final ordered frames resets staging.
  Only the final page publishes membership.

An exploratory 100,000-row run with a 40,960-row ceiling moved the
longest sampled pause to that ceiling, where it lasted 2.02 s. This
motivated testing the larger bounded allowance. Keeping a fingerprint
per key bounds the key payload to 2 MiB plus set overhead. The byte
limit is cumulative traffic and includes the initial prefix.

## Search

The disposable SQLite name index stores the final tag first, followed by
the remaining scope including the trailing slash. This gives both full
names and exact tags an indexed lookup without adding another index.
A repeated tag gets one candidate. A miss or rejected candidate falls
through to ranked substring search. The point lookup counts toward the
4,096-candidate budget. A hit advances only the set of promoted IDs.
Explicit layout names always require the exact scope.

The native client backs off on an empty sequential loading page. It can
continue an empty search page immediately. A subsequent sequential read
can announce growth so an exhausted text query gets another chance.
The 32-read limit, display quota and four-search burst limit still apply.
Queries entered after this loading walk closes can wait for the regular
baseline. No worker or relay stays occupied waiting for input.

## Reproduction on Arch

Use a private tmpfs with 35 GB free. Set `REFERENCE` to the Dev 5999 CLI
from `a6006c049`. Build the candidate before starting the pair.

```sh
cargo build --locked --release --bin hgs
run_catalog() {
  nice -n 8 taskset -c 2-7 python3 -B scripts/bench/desktop-preview.py \
    --hgs "$1" --scratch-parent /tmp --rows "$2" --progressive \
    --loading-search --search-variants --trace-staging
}
run_catalog "$REFERENCE" 100000
run_catalog "$PWD/target/release/hgs" 100000
run_catalog "$PWD/target/release/hgs" 10000
run_catalog "$REFERENCE" 10000
```

Each run starts a private service and relay with fresh state, 24 jobs
per synthetic session and no repositories. The reader samples the staged
row count between calls. The longest pause is the largest interval between
observed increases, excluding the initial wait and the final publication.
The probe itself and the 50 ms poll can affect this measurement.

The reader checks every provisional key and name against the final
catalog and checks that all committed keys arrive exactly once. An
independent progressive cursor searches for the latest staged name
near the quarter mark. The main cursor searches for the last inserted
name after the first regular page. Two fresh cursors then look for the
same row by tag and by the tag with its first character removed. These
extra queries fall outside the complete catalog timing. All searches
alternate at most four demand reads with a sequential page.


## Results

No local builds ran during these timed service reads. Other workloads on
the development machine varied. Each table shows one pair per size.
All four runs returned 32 preview rows and 2,048 loading rows in 16 reads.
Times below are seconds from service launch, except for the pause duration.
Peak RSS covers the service process up to the first regular page.

| Sessions | Build | Preview | First loading | Past 2,048 | First regular | All rows | Pause | After rows | Peak MiB |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 100,000 | Dev 5999 | 0.643 | 11.589 | 17.625 | 28.143 | 41.270 | 5.846 | 2048 | 137.7 |
| 100,000 | candidate | 0.680 | 10.461 | 10.687 | 22.429 | 34.886 | 0.671 | 56816 | 140.0 |
| 10,000 | candidate | 0.758 | 1.451 | 1.767 | 2.774 | 4.059 | 0.095 | 2579 | 106.6 |
| 10,000 | Dev 5999 | 0.683 | 1.353 | 1.996 | 2.694 | 3.848 | 0.437 | 2048 | 136.2 |

At 100,000 rows, the interval between first loading and first regular
page fell from 16.55 to 11.97 seconds. The candidate had passed 2,048
staged rows before the reader finished its original loading walk.
The cold start still includes the initial listing index build and the
private relay still has to deliver all rows. A lower sampled pause does
not measure frame latency.

### Search

The first two numeric columns describe the independent staged read.
Times are milliseconds through the private relay. Bytes cover the main
search from the first regular page to the last inserted name.

| Sessions | Build | Staged rows | Staged ms | Name ms | Reads | Bytes | Tag ms | Reads | Substring ms | Reads |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 100,000 | Dev 5999 | 25589 | 65.38 | 270.41 | 27 | 1896907 | 277.32 | 27 | 289.01 | 27 |
| 100,000 | candidate | 25487 | 15.42 | 2.74 | 1 | 3469 | 1.46 | 1 | 266.55 | 27 |
| 10,000 | candidate | 2579 | 11.55 | 1.33 | 1 | 3469 | 1.10 | 1 | 7.03 | 2 |
| 10,000 | Dev 5999 | 2756 | 21.32 | 9.64 | 2 | 4002 | 6.38 | 2 | 6.92 | 2 |

At 100,000 rows the independent staged probe needed three reads on
Dev 5999 and one on the candidate. A non-exact substring still needed
27 reads through the last match. Arbitrary substrings, missing rows
and different capitalization can still require the ranked scan.
These results cover the service and Python client. They exclude UI
rendering, typing delays, remote links and macOS performance.

### Smaller catalogs

The first 10,000-row pair took longer to finish on the candidate. Three
more alternating pairs followed, reference first, then candidate first,
then reference first. Host load varied across runs. Medians over the
four pairs show the shorter staging pause and faster exact searches.
They do not establish an overall startup gain at this size. In particular
the provisional display walk finished later in the candidate sample.

| Build | First loading s | Last loading s | First regular s | All rows s | Pause s | Name ms | Tag ms | Substring ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Dev 5999 | 1.733 | 2.058 | 3.189 | 4.740 | 0.519 | 11.130 | 9.030 | 7.640 |
| Candidate | 1.873 | 2.495 | 3.238 | 4.733 | 0.093 | 1.545 | 1.840 | 8.175 |

### Live updates

The [independent update test](2026-12-19-desktop-ingest.md#live-updates)
checked 1,000 changes across 10,000 rows on the candidate. The digest of
the changed rows, display flags and counters matched the reference
`53da0a7085cb90e1d7e58a3c622d6be9d06b12a50dba905780b9ab4baa96c815`.
Receipt p95 was 0.492 ms and p99 was 0.683 ms in this run.
