# Git metadata during Watch startup, 2026-12-18

[Row assembly](2026-12-18-watch-assembly.md) previously waited for Git
on a checkout cache miss. Each enrichment call had a 750 ms budget for
all folders. A page with many repositories could delay the catalog and
still miss branches, particularly on macOS. An earlier diagnostic on Mac
with 48 adjacent repositories showed only 12–21 ready on the cold page.

Watch now reads folder identity and a bounded cache entry on the listing
worker. Two independent workers resolve missing checkout metadata. They
can warm up to 64 repeated folders during an indexed first walk. After
assembly the queue prioritizes subscribed paths. Hidden work starts at
least 32 ms apart after an initial allowance of 64. The roster indexes
unresolved slots by folder. At most eight jobs and completed results
are retained for delivery, with at most two workers active. The controller
applies up to 32 slots per slice, checks a 2 ms budget between slots and
yields at least 5 ms between slices. Encoding and sending can take longer.
It respects writer backpressure and never edits a snapshot in flight.

## Reproduction on Arch

Use a release build, Git, six logical CPUs and at least 35 GB free on
tmpfs for the largest run. The reference here is Dev 5983 (0ed54916b).

```sh
cargo build --locked --release --bin hgs
taskset -c 2-7 python3 -B scripts/bench/watch-git.py \
  --hgs target/release/hgs --compare-hgs "$REFERENCE_HGS" \
  --scratch-parent /tmp --rows 100 10000 --startup-runs 2 --preview
taskset -c 2-7 python3 -B scripts/bench/watch-git.py \
  --hgs target/release/hgs --scratch-parent /tmp --rows 10000 100000 \
  --startup-runs 2 --preview --shared-checkouts --without-jobs
taskset -c 2-7 python3 -B scripts/bench/watch-git.py \
  --hgs target/release/hgs --scratch-parent /tmp --rows 100 10000
```

The first series uses 48 adjacent repositories and 24 shell jobs per
record. Each trial starts with fresh indexes and Git metadata, then
restarts once. The order is reference, candidate, candidate, reference.
The reader compares ordered session keys, identity, status and folders
across snapshots. It requires the expected root and branch in every
fixture checkout, either on its original row or in a subsequent upsert
with the same key and session fields. It checks cursor continuity and
rejects removals and unexpected updates while waiting.

## Results

Elapsed milliseconds from Watch launch, including the Python reader.
The first page is the regular catalog. Git ready includes the full catalog
and all expected checkout roots and branches. File counts use a separate
subscription. Each range covers two trials on a shared host during another
build. This measures neither UI frames nor tail latency.

| Sessions | Start | Build | Assembly | First page | Full catalog | Git ready |
| ---: | :--- | :--- | ---: | ---: | ---: | ---: |
| 100 | cold | Dev 5983 | 237 | 270–311 | 270–311 | 270–311 |
| 100 | cold | candidate | 22–24 | 55–57 | 56–57 | 163–165 |
| 100 | warm | Dev 5983 | 23 | 34–36 | 34–36 | 34–36 |
| 100 | warm | candidate | 23–24 | 35–36 | 35–37 | 35–37 |
| 10,000 | cold | Dev 5983 | 635–658 | 1,712–1,725 | 1,859–1,874 | 1,860–1,874 |
| 10,000 | cold | candidate | 450–452 | 1,527–1,673 | 1,676–1,827 | 1,761–1,911 |
| 10,000 | warm | Dev 5983 | 432–443 | 510–515 | 658–669 | 658–670 |
| 10,000 | warm | candidate | 442–449 | 517–527 | 666–676 | 666–676 |

With 10,000 cold rows, assembly fell from 635–658 to 450–452 ms. The
first candidate trial spent an extra 141 ms waiting for the cold index.
The preview still arrived in 412–416 ms across both builds. Warm
restarts showed no speedup. The candidate delivered 48 follow-up rows
on cold starts and none on warm starts.

### All sessions sharing 48 checkouts

The second series uses compact records without shell jobs. One run per
case measures how many rows need an upsert after the initial snapshot.

| Sessions | Start | Preview | First page | Full catalog | Git ready | Follow-up rows |
| ---: | :--- | ---: | ---: | ---: | ---: | ---: |
| 10,000 | cold | 404 | 1,324 | 1,492 | 1,870 | 1,987 |
| 10,000 | warm | 53 | 541 | 702 | 703 | 0 |
| 100,000 | cold | 405 | 15,300 | 16,915 | 17,291 | 2,033 |
| 100,000 | warm | 56 | 5,518 | 7,138 | 7,142 | 0 |

An early prototype with only two warm-up requests admitted before
assembly finished needed 9,631 follow-up rows at 10,000. The final
queue keeps two workers but accepts up to 64 hints. At 100,000 cold
rows the largest remaining costs were 9.743 s for index admission and
4.656 s for assembly. Peak Watch RSS was 778 MB. The regular catalog
still needs the full verification pass before publication.

### Refresh checks

The last command subscribed to 48 paths. Staging one file caused one
additional status call, zero full walks and zero additional packed rows
at both sizes. It took 725 ms at 100 and 866 ms at 10,000 sessions.

In a separate isolated test, a Git wrapper delayed `rev-parse` by 120 ms.
Watch retained a 25-second-old branch while checking, answered a ping in
0.1 ms and sent one changed row at 124 ms with session fields intact.
Removing the folder cleared its metadata on the next observation.
