# Cold session index construction, 2026-12-18

The [progressive desktop reader](2026-12-18-progressive-catalog.md) can
display rows as soon as Watch starts sending a snapshot. On a new machine
the certified listing publisher must first discover the saved bindings and
commit a complete index. Watch then builds and verifies the catalog. This
experiment times the publisher separately and the first Watch page on the
same synthetic workload.

## Diagnosis

An Arch release run on Dev 5975 reached the first page of 100,000 sessions
in 20.80 s. Admission took 13.89 s, assembly 5.54 s and final verification
0.93 s. A private run with temporary timers measured the ordered queue in
the publisher on 10,000 saved records with about 250 KiB of command history
each. Opening, reading, checking and dispatching took 558 ms on the publisher
thread, waiting for decoded records 47 ms, route checks 35 ms and projecting
the results into SQLite 229 ms. Whole publication took 1.34 s. The queue
already used two JSON workers. Moving only parsing off the publisher still
left it copying every binding into a buffer.

The initial read-ahead experiment reduced median publisher time on three
10,000-row pairs from 1.36 to 1.18 s, with 2.41 and 2.46 CPU seconds
respectively. The first Watch page on 100,000 rows was slower in two
separately generated pairs (21.98 vs 20.80 s and 25.15 vs 24.43 s). We
also found the publisher was repeatedly opening an empty shared writer cache
during the same census. The final experiment includes both changes and
alternates binaries on a single set of files.

## Bounds and correctness

* The publisher opens and selects the file, checks its size and stamp and
  tries the current seed first. A 64–384 KiB miss can go to one of at most
  three workers, leaving one available CPU for the owner when possible.
  The publisher reserves the entire length before admitting another job.
  Four slots bound the queue. Each helper reuses one raw buffer. Smaller
  and larger records and systems without a spare helper keep inline reads.
* Inline and queued reads check the length, open file stamp, pinned parent
  directory and reopened path before projecting a record. The owner checks
  legacy routes, processes errors and commits in key order. Dropping an
  unconsumed slot waits for its read to settle. The slice still admits at
  most 256 entries, 128 rows, 16 MiB of input and 512 KiB of projected data.
* The compatibility check can report that the shared cache contains neither
  sources nor pending intents. The worker may skip the optional cache lookup
  until the end of the current productive burst (12 ms). A stale empty hint
  forces a raw read on a certified cache miss. The final canonical write
  fence and pending intent check remain mandatory. No SQLite transaction
  or writer lock is retained for the hint.
* Tests cover file truncation, path and directory replacement, abandoned
  work, damaged records, seed limits, a stale empty hint and an intervening
  pending write.

## Reproduction on Arch

Use two fixed release binaries. The reference for this run was Dev 5975
(`58d4f8da0`). The commands use tmpfs and one group of six logical CPUs
on a shared host. Pick an available set on another host. Reserve at least
35 GB of free scratch space for the largest run.

```sh
cargo build --locked --release --bin hgs
taskset -c 2-7 python3 -B scripts/bench/watch-git.py \
  --hgs target/release/hgs --compare-hgs "$REFERENCE_HGS" \
  --scratch-parent /tmp --rows 100000 10000 --startup-runs 2 --preview
for binary in "$REFERENCE_HGS" target/release/hgs
do
  for variant in '' '--without-jobs'
  do
    taskset -c 2-7 python3 -B scripts/bench/watch-git.py \
      --hgs "$binary" --scratch-parent /tmp --rows 10000 --publisher-only $variant
  done
done
```

The comparison runs the reference, the candidate twice, then the reference
again. It rotates only the synthetic indexes after each private worker
releases its leases. Each cold start is followed by a warm Watch restart.
The reader compares the digest of all session keys across runs, checks
snapshot completion, a single cursor, visible sample names, cardinality
and zero listing failures. Watch timings include Python receipt and decoding.
They exclude the subsequent desktop relay, webview and actions.

The Linux publisher probe uses a foreground worker with no Watch client.
It times the first committed cut, checks the published count and reads
process CPU time including retired threads. The main thread's logical read
counter includes SQLite traffic. It does not measure physical disk I/O.

## Paired Arch results

Each value is a range over two trials. Times are seconds. The 48 Git
folders and the 24 jobs per session were the same across each group of
four runs. The shared machine was also building an unrelated update during
part of the run. The ranges describe these trials only.

| Sessions | Build | Cold admission | First cold page | Cold completion | First warm page |
| ---: | :--- | ---: | ---: | ---: | ---: |
| 10,000 | Reference | 1.501–1.520 | 2.354–2.567 | 2.511–2.719 | 0.738–0.884 |
| 10,000 | Candidate | 1.246–1.500 | 2.267–2.323 | 2.444–2.466 | 0.783–0.814 |
| 100,000 | Reference | 15.502–16.001 | 22.867–23.732 | 24.463–25.188 | 7.423–7.940 |
| 100,000 | Candidate | 12.892–13.064 | 20.218–20.713 | 21.636–22.172 | 6.922–7.174 |

The first 32 cold preview rows still arrived in 0.41–0.42 s. In the
100,000-row runs Watch peak RSS was 716 MiB on the reference and 718 MiB
on the candidate. At each size all eight cold and warm snapshots had the
same catalog key digest. The change targets publisher startup. Warm runs
reuse that publication and still pay for projection and final verification.

### Publisher measurements

Medians of three interleaved pairs at 10,000 rows, with a fresh private
fixture each time. Wall and CPU times are seconds. RSS and logical reads
are MiB. The process reading the binding bytes still has to read and
validate the complete contents.

| Jobs per row | Build | Wall | CPU | Main thread reads | Process reads | Peak RSS |
| ---: | :--- | ---: | ---: | ---: | ---: | ---: |
| 24 | Reference | 1.452 | 2.52 | 2661.3 | 2661.3 | 22.2 |
| 24 | Candidate | 1.139 | 2.49 | 185.4 | 2656.6 | 24.5 |
| 0 | Reference | 0.750 | 0.68 | 146.8 | 146.8 | 20.0 |
| 0 | Candidate | 0.677 | 0.62 | 143.9 | 143.9 | 23.5 |

Read-ahead shifts large file reads off the publisher thread. The total
CPU time on large records was close in these runs, with higher peak
memory. Small records use the inline path. Their improvement comes with
fewer empty cache probes. A populated writer cache, slower storage and
concurrent edits can change the balance. These numbers do not establish
latency under sustained load or on macOS.

The separate Git check on 100 and 10,000 rows issued 48 initial status
calls for the visible checkouts. Editing one checkout added one status call,
zero full walks and zero repacked catalog rows in each run.
