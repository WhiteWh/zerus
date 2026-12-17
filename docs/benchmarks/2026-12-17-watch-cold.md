# Cold Watch startup, 2026-12-17

The [desktop startup measurements](2026-12-17-catalog-startup.md) start with
data available to the desktop. This experiment starts a new `hgs watch --json`
process with no worker or display index in a disposable state directory.

## What delayed the first catalog

Watch waited up to 400 ms for a certified index before requesting its
publisher on timeout. It then charged that sleep as work. The next attempt
was scheduled at four times the previous cost, typically 1.56 seconds from
the start of the first attempt. In a 100-row run, the certificate was already
1.15 seconds old when Watch opened it. Even with the publisher started
separately, a 10,000-row run missed publication by 983 ms.

The listing thread now requests the publisher before opening the walk, once
per walk. Initial admission retries pause for 20 ms, then 40 ms, then 80 ms
and at most 100 ms thereafter within the same 400 ms budget. Only the time
spent sleeping before a failed initial admission is discounted. The 500 ms
minimum interval between attempts, the cost of actual work and the retry
rules for subsequent refreshes remain in force. A failure during assembly or
final verification receives no discount.

The cold census uses the existing two helpers and four input slots to parse
and project verified records. Helpers return only the route fields, compact
seed or error and reusable input buffer. The publisher checks routes, budgets
and writes in key order. It retains at most four reusable buffers of 384 KiB
each during the queue phase. Each seed reuses the serialized record bytes
for its digest and envelope. Reading a page borrows SQLite strings during
decode and keeps the larger summary map in place when adding defaults.

On macOS, the listing path can open an absolute directory in one call with
`O_NOFOLLOW_ANY`. If this fails it walks each component as before. Both paths
reject symlink redirects and compare directory identities on recheck. Every
source and the final cut still have to pass verification before the first
catalog can be sent.

## Arch results

Release builds of Dev 5947 (`a4810dcb0`) and the candidate on the same host.
Times are seconds from process launch to the first catalog page and to the
last page, including Python receipt and decoding. The 100- and 10,000-row
figures are medians of three fresh fixtures per build, in alternating order
with the candidate first in two pairs. Each fixture was immediately reopened
with its publisher still running for the warm measurement.

| Rows | Index | First page before | First page after | Full before | Full after |
|---:|---|---:|---:|---:|---:|
| 100 | Cold | 1.867 | 0.419 | 1.867 | 0.419 |
| 100 | Warm | 0.048 | 0.049 | 0.048 | 0.049 |
| 10,000 | Cold | 4.760 | 3.389 | 4.928 | 3.563 |
| 10,000 | Warm | 1.462 | 1.271 | 1.676 | 1.454 |

At 10,000 rows, cold first pages took 4.690–4.917 s before and 3.302–3.426 s
after. Median time through index admission fell from 3,135 to 1,841 ms.
Median opens per cold startup fell from 41 to 27. Warm first pages ranged
from 1.283 to 1.560 s before and from 1.253 to 1.298 s after. Runs shared a
workstation with other work. Small differences are within that variation.

Two 100,000-row pairs ran in opposite orders. Each cell gives the first
page and full catalog in seconds.

| Pair | Index | Before | After |
|---|---|---:|---:|
| 1 | Cold | 33.272 / 35.014 | 31.006 / 32.494 |
| 1 | Warm | 12.954 / 14.546 | 12.741 / 14.167 |
| 2 | Cold | 39.090 / 40.934 | 33.786 / 36.213 |
| 2 | Warm | 14.072 / 15.743 | 14.743 / 16.581 |

The two cold admissions took 20.76 and 25.25 s before, 18.65 and 19.65 s
after. The remaining cost is substantial. Assembly plus verification took
11.78–13.44 s even after admission. The catalog carried 293 MB across 565
pages and Watch peaked near 752 MB RSS. Warm results were mixed. These two
pairs support no claim of a consistent warm speedup at this size.

In a separate Git subscription check, 48 visible checkouts needed 48 initial
status calls. One subsequent staged file caused exactly one more status call,
zero full walks and zero extra packed rows at both 100 and 10,000 sessions.

## Reproduction

```sh
cargo build --locked --release --bin hgs
python3 -B scripts/bench/watch-git.py --hgs target/release/hgs \
  --scratch-parent /tmp --rows 100 10000 --startup-runs 2
python3 -B scripts/bench/watch-git.py --hgs target/release/hgs \
  --scratch-parent /tmp --rows 100000 --startup-runs 2
```

Each synthetic saved record has 24 shell jobs with large private outputs.
The fixture creates 48 Git checkouts and subscribes to no Git inventories
during startup. A cold index still has freshly written files in the OS cache.
The 100,000-row run needs at least 35 GB of free scratch space. Each run
requires the expected row and distinct key counts, one cursor, no listing
failures and a successfully verified walk. The worker is disabled in the
private fixture on exit. Add `--foreground-worker` to exclude worker launch.

Admission is measured from the first observed walk start. Certificate age
uses the publication file's modification time. Assembly runs from admission
to the start of final verification. The process also spends time preparing
and transmitting frames. The CLI results do not measure desktop ingestion,
rendering, remote transport or a live mixed-provider workload.
