# Watch arrival and desktop writes, 2026-12-19

The [source verification study](2026-12-19-index-verification.md) found
a second wait after the first provisional rows. Time the input and the
desktop actor on the same local walk. A different Watch process can
run at a different speed, especially under load.

## Reproduction

On Linux, use the release CLI and an isolated scratch volume with at
least 35 GB free. These measurements used tmpfs, CPUs 2–7, 24 synthetic
jobs per session, a new index and a private desktop service and relay
per run. The shared host also ran other development workloads.

```sh
cargo build --locked --release --bin hgs
nice -n 8 taskset -c 2-7 python3 -B scripts/bench/desktop-preview.py \
  --hgs "$PWD/target/release/hgs" --scratch-parent /tmp --rows 100000 \
  --progressive --trace-staging --profile-ingest --loading-fragment --search-variants
```

The script sets `ZERUS_DESKTOP_PROFILE=1` for the private fixture.
The actor writes one numeric summary to stderr for the first successful
local Watch snapshot. It retains no samples or row data in the profile.
The script requires the summary to match the fixture size. Omit
`--profile-ingest` for binaries without the timers.

## Reading the times

The reader records a monotonic timestamp when a complete Watch line
arrives, before reserving ingress, decompressing or decoding. The
following intervals partition elapsed time from receipt of the first
catalog snapshot line to the return of the final application call.

* `pre_read_us` sums gaps from the previous return until receipt of the
  next line, counting zero if that line was already read. It excludes
  initial source indexing. It can include pipe and scheduling delays.
* `after_read_us` counts from the later of receipt and the previous
  return to the start of applying the page. It includes any exposed
  decoding, scheduling, observations and unrelated actor work.
* `apply_us` covers the broker call including frame validation and SQLite.
  Nested in that interval, `bind_us` includes statement preparation, row
  validation, serialization, projection and binding. `execute_us` times
  the grouped INSERT with all triggers. `commit_us` times committing the
  page. Other statements and frame checks account for the remainder.

`read_ahead` counts pages read before the previous application returned.
Such pages can still be awaiting decoding or a queue permit.
`peak_apply_us` measures the slowest single application.
`longest_gap_us` records the longest interval between returning from a
page and starting the next one. `gap_before_read_us` is the part of
that interval before the next line arrived, and `gap_after_rows` gives
the number of preceding rows. The largest
gap between increases in the sampled staging counter is a different
measurement. Neither measures WebKit rendering.

## Diagnosis

The starting point was Dev 6026 (`08b006deb`) with timers. At 100,000
sessions the reader had already read 566 of the 568 subsequent pages
by the previous return. Waiting for the next line accounted for 0.149 s
and other work between calls for 1.009 s. Of 8.699 s applying pages,
the grouped INSERT took 4.836 s and commits 2.164 s. Increasing the
ingress queue would have little room to help this interval.

## What changed

The [previous grouping](2026-12-19-desktop-delivery.md) decomposed a
176-row snapshot page into five 32-row statements and one 16-row tail.
Each statement could generate its own temporary rollback records. Now
that page uses one statement. The maximum group of 192 rows uses 769
parameters. The number of rows sets the SQL shape. Only values are
bound. The connection's existing 16-entry statement cache evicts uncommon
shapes and clears their bindings on return.

The validated frame still bounds the input to 1 MiB. Both the writer
and trigger cache use the same group limit. A projection still needs
an exact byte match and at most 64 KiB of input to enter the cache.
The temporary search trigger selects its single hint with `LIMIT 1`
instead of requiring SQLite to materialize a table per row.
The same trigger handles direct writes and deltas.

The service still commits once per Watch page and can yield to a
waiting request after each page. A duplicate in the second group
rolls back the first group. A regression test follows all the original
display pages after that error and checks every key and JSON body.
Legacy input and display reads keep their separate 128-row limits.

In a 1,200-row trace on a private fixture the count of `pwrite64`
calls to unnamed temporary files fell from 4,164 to 548. Both runs
made 3,874 writes to the desktop WAL and 1,534 to the main database.
The trace used `strace -f -qq -y -s 0 --seccomp-bpf -e trace=pwrite64,pread64,fsync,fdatasync`
with `--progressive --trace-staging` and no search probes.

## Alternatives

Single diagnostic runs on 100,000 rows compared interim versions
using power-of-two groups up to 128. Other builds ran during some
trials. Byte counts are process logical I/O through the first regular
page. They include IPC and repeated SQLite pages. They do not measure
physical disk traffic.

| Variant | Apply (s) | Execute (s) | Commit (s) | Read (GB) | Write (GB) | Peak service RSS (MiB) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 32 rows, Dev 6026 with timers | 8.699 | 4.836 | 2.164 | 3.441 | 8.284 | 140.1 |
| 128 rows | 7.912 | 4.474 | 1.957 | 3.440 | 7.855 | 142.6 |
| 128 rows, 8 MiB TEMP cache | 8.808 | 4.898 | 2.232 | 3.079 | 7.634 | 148.6 |
| 128 rows, 16 MiB main cache | 8.969 | 4.887 | 2.391 | 2.944 | 7.860 | 150.7 |
| 128 rows, TEMP journal in memory | 7.343 | 3.956 | 1.928 | 3.440 | 7.022 | 143.4 |
| 128 rows, both TEMP changes | 7.645 | 4.080 | 2.035 | 3.071 | 6.793 | 148.5 |

Larger pager targets reduced logical reads at higher RSS without a
clear latency benefit. An in-memory TEMP journal would retain rollback
pages for a whole transaction, even for an unusually dense input page.
The shipped change keeps the existing pager targets and journal modes.

## Snapshot writes and live updates

The passive feed isolates the service from the cost of building the
source index. It sends 1,000 pages followed by 1,000 single-row changes.
The second series cycles page lengths from 1 to 199 rows, exercising
more SQL shapes than the cache can hold. Pairs still sum to 200 rows.
For each change the test checks the raw JSON, shared flags and both
generation counts. All eight runs produced the same digest across
8,000 changes, including read, mute, archive and attention transitions.

```sh
for option in '' '--vary-pages'
do
  for binary in "$reference" "$candidate" "$candidate" "$reference"
  do
    nice -n 8 taskset -c 10-15 python3 -B scripts/bench/desktop-updates.py \
      --hgs "$binary" --rows 100000 $option
  done
done
```

Each range covers two runs. Snapshot time includes the Python producer.
The page and update percentiles measure sending through acknowledgement.
Logical writes include IPC and journals during the snapshot. These runs
overlapped the generation of other synthetic fixtures.

| Page size | Build | Snapshot (s) | Logical writes (MB) | Page p99 (ms) | Update p99 (ms) |
| --- | --- | ---: | ---: | ---: | ---: |
| 100 | 6026 | 2.636–2.676 | 710.6 | 3.557–3.589 | 0.543–0.571 |
| 100 | candidate | 2.431–2.469 | 433.7 | 3.340–3.361 | 0.523–0.569 |
| 1–199 | 6026 | 2.665–2.797 | 782.4 | 5.338–5.637 | 0.523–0.550 |
| 1–199 | candidate | 2.581–2.624 | 433.5 | 4.921–5.163 | 0.529–0.535 |

## End-to-end desktop measurements

These runs include source discovery, the Watch walk, the service and
reading every row through the private relay. Each walk returned 32 preview
rows and 2,048 loading rows in 16 reads. The fixture matched provisional
identities to committed rows and checked unique keys, a fragment search
during staging and full, partial, missing and common queries. The
following runs used the normal binaries with profiling disabled. The
staging counter was still sampled. Times are seconds except for search.

| Rows | Build | First loading | First regular | Complete | Logical writes (GB) | Search during loading (ms) |
| ---: | --- | ---: | ---: | ---: | ---: | ---: |
| 100,000 | 6026 | 9.356 | 18.035 | 22.545 | 8.285 | 15.12 |
| 100,000 | candidate | 9.591 | 18.591 | 23.289 | 7.468 | 15.80 |
| 10,000 | candidate | 1.397 | 2.149 | 2.627 | 0.673 | 13.81 |
| 10,000 | 6026 | 1.507 | 2.366 | 2.841 | 0.815 | 15.42 |

The 100,000-row candidate finished 0.744 s later, including 0.235 s
before the first provisional page. The 10,000-row candidate finished
0.214 s earlier. Compilation overlapped part of the series. These
results support lower logical writes and faster isolated snapshot
receipts. They do not establish faster full startup under load.

## What still pauses

These are the profiled 100,000-row runs in order. The first four used
the aggregate timers. The last run also recorded the position and split
of the longest gap. The time columns are seconds except for the peak
application of one page, which is in milliseconds.

| Build | Read ahead / pages | Before read | After read | Apply | Bind | Execute | Commit | Peak (ms) | All rows |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 6026 with timers | 566 / 569 | 0.149 | 1.009 | 8.699 | 1.174 | 4.836 | 2.164 | 23 | 24.110 |
| candidate | 566 / 569 | 0.136 | 0.850 | 7.755 | 0.981 | 4.326 | 2.009 | 22 | 22.284 |
| 6026 with timers | 566 / 568 | 0.132 | 0.873 | 7.835 | 1.049 | 4.438 | 1.883 | 21 | 22.590 |
| candidate | 567 / 569 | 0.148 | 1.039 | 8.498 | 1.050 | 4.690 | 2.263 | 23 | 24.695 |
| candidate with gap position | 566 / 569 | 0.123 | 0.863 | 7.787 | 0.959 | 4.337 | 2.022 | 20 | 22.374 |

After **64,098 rows** in the last run, both the sampled counter and
the actor located the same pause. Sampling reported 171 ms. The actor
measured 125.8 ms between finishing one page and starting the next,
including 112.9 ms before the next line arrived. The largest entire
page application was 20.1 ms. The per-page transaction is worth
optimizing for throughput, but it does not explain that interruption.

The final 10,000-row run applied 59 pages in 552 ms. All 58 subsequent
lines arrived early. The largest gap between calls was 12.2 ms.

To isolate the longer pause, correlate the last provisional frame
actually queued by Watch, its writer backlog and the time when the
verified remainder starts on the same walk. The actor's receipt time
alone cannot distinguish Watch preparation, pipe pressure and scheduling.
