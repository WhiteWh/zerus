# Verified startup pages during Watch assembly, 2026-12-18

The [index study](2026-12-18-index-queue.md) found that opening a warm
index took 1 ms at 100,000 sessions. The first regular page still took
about 6.4 seconds because the reader waited for all rows, the complete
source proof and the final ordering.

## Delivery and failure boundaries

A desktop without a retained projection subscribes to `catalog.preview`.
Its [display sample](2026-12-18-startup-preview.md) can still arrive
before index admission. A multi-page indexed walk can now also send
ordinary non-final `catalog` pages on that connection. A client with an
existing projection keeps its previous list. A client without a preview
subscription keeps the original delivery sequence.

* The listing worker rechecks the source witnesses collected so far
  and reopens the exact admitted cut before sending each internal batch.
  It attempts at most four batches so repeated checks stay bounded.
  Each attempt retains the existing cooperative 150 ms deadline.
* Resolved terminals lead in terminal order. A missing terminal rank
  stops the prefix there. Saved rows follow in source order. The full
  listing retains the later provider groups. A row needing parent
  decoration, a duplicate key or an oversized item ends early delivery.
* The worker uses the bounded writer FIFO for the preview and early pages.
  It never waits for space. The prefix stops at 2,048 rows or 6 MiB of
  snapshot bodies and yields under writer pressure. These limits follow
  the [desktop loading cursor](2026-12-18-progressive-catalog.md).
  The worker remembers keys and one SHA-256 digest and end offset per
  accepted frame. It keeps no separate copy of the transmitted catalog.
* The full source proof, catch-up, ordering and decoration still run.
  Before resuming at the first unsent row, the worker reproduces every
  staged frame from the final roster and compares the exact wire digest,
  including keys, order and observation times. On a mismatch, mode
  change or failed walk, Watch retires cursor one with a catalog reset
  gap. Only a new page zero on a fresh cursor can restart the snapshot.
  No further early attempt runs on that connection.
* The desktop can browse and filter staging rows. The last page still
  gates membership, notifications and action lookup. A gap invalidates
  the loading cursor. The service never promotes a partial generation.

## Reproduction on Arch

Use release binaries on a shared host with six logical CPUs and at least
35 GB free on tmpfs. The reference is Dev 5989 (77445907a). Run one
large fixture at a time.

```sh
cargo build --locked --release --bin hgs
nice -n 8 taskset -c 2-7 python3 -B scripts/bench/watch-git.py \
  --hgs target/release/hgs --compare-hgs "$REFERENCE_HGS" \
  --scratch-parent /tmp --rows 100000 10000 --without-jobs \
  --startup-runs 2 --preview --shared-checkouts
for binary in "$REFERENCE_HGS" target/release/hgs
do
  nice -n 8 taskset -c 2-7 python3 -B scripts/bench/desktop-preview.py \
    --hgs "$binary" --scratch-parent /tmp --rows 100000 --progressive --search
done
```

## Watch on Arch

The Watch test uses the same compact saved records across 48 checkouts
in reference, candidate, candidate, reference order. Each cold attempt
starts with empty indexes. Its warm restart launches a new Watch process
against the ready index. The test checks page numbers, a single cursor,
a static fingerprint including order and status, and final Git metadata.
Times are milliseconds from process launch. Each range covers two trials.
The preview is the separate sample of 32 or 48 rows. The first page is
part of the regular snapshot. Only the final page commits the snapshot.

| Sessions | Start | Build | Preview | Index admitted | Rows on page one | Page one | First 2,048 | Completion |
| ---: | :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| 100,000 | cold | Dev 5989 | 404–405 | 9,343–9,641 | 179 | 14,828–15,871 | 14,857–15,903 | 16,463–17,618 |
| 100,000 | warm | Dev 5989 | 51–55 | 1 | 176 | 5,395–5,721 | 5,426–5,755 | 7,000–7,355 |
| 100,000 | cold | candidate | 405–406 | 9,345–10,000 | 179 | 9,401–10,059 | 9,507–10,176 | 16,614–18,285 |
| 100,000 | warm | candidate | 50–54 | 1 | 176 | 53–58 | 148–159 | 7,453–7,819 |
| 10,000 | cold | Dev 5989 | 405–406 | 742 | 179 | 1,330–1,344 | 1,362–1,376 | 1,493–1,505 |
| 10,000 | warm | Dev 5989 | 52–57 | 1 | 176 | 548–630 | 580–664 | 716–798 |
| 10,000 | cold | candidate | 404 | 641–742 | 179 | 694–799 | 800–908 | 1,400–1,498 |
| 10,000 | warm | candidate | 50–54 | 1 | 176 | 53–59 | 156–162 | 726–752 |

The new warm reader returned 176 rows in 53–58 ms and 2,048 in
148–159 ms at 100,000 sessions. A cold reader still needs the initial
publication. Its first page arrived 56–59 ms after admission. Neither
the full 295 MB stream nor peak Watch RSS (766–777 MB) shrank materially.
Full warm delivery at 100,000 was slower in both candidate trials.

### Repeated warm reads from one index

An additional check kept the same 100,000-row publisher and files
while alternating readers in the startup harness. After a cold candidate
walk the order was A B C C B A C A B B A C. A used Dev 5989 with
a preview subscription, B the candidate without a subscription and C
the candidate with it. Each row gives the median of four observations
in milliseconds, plus the range of completion times.

| Reader | Page one | First 2,048 | Assembly | Final proof | Completion | Completion range |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| Dev 5989 | 5,839 | 5,871 | 4,931 | 372 | 7,566 | 7,533–8,243 |
| candidate, unsubscribed | 5,799 | 5,832 | 4,916 | 374 | 7,490 | 7,425–7,718 |
| candidate, subscribed | 58 | 165 | 4,944 | 381 | 7,553 | 7,372–7,774 |

Median full delivery was 7.553 s with the new subscription path and
7.566 s on Dev 5989. The difference between the two candidate modes
was 63 ms. These ranges overlap. The first page improvement was
consistent, while the effect on total time is uncertain. This test
does not measure tail latency, active terminals or a slow filesystem.

## Desktop service on Arch

The separate desktop test creates a private service with no retained
projection, 24 shell jobs per saved record and no repositories. The
local relay polls for loading pages, searches for the last inserted name
after the first committed page and drains the full baseline. Times are
seconds since service start, including Python receipt and decoding.
All early keys and names must match the final catalog.

| Sessions | Build | Sample | First loading page | All 2,048 loading rows | First committed page | All rows |
| ---: | :--- | ---: | ---: | ---: | ---: | ---: |
| 10,000 | Dev 5989 | 0.73–0.74 | 2.03–2.07 | 2.46–2.49 | 3.26–3.35 | 4.50–4.61 |
| 10,000 | candidate | 0.72–0.78 | 1.51 | 1.87 | 2.95–3.04 | 4.19–4.34 |
| 100,000 | Dev 5989 | 0.78 | 22.42 | 22.94 | 40.11 | 52.62 |
| 100,000 | candidate | 0.74 | 12.25 | 12.61 | 31.92 | 44.12 |

There were two runs per build at 10,000 and one at 100,000. The smaller
series used the initial implementation before extending terminal rank
handling, which these saved-only fixtures do not use. Some compilation
overlapped the desktop trials. The 100,000-row first loading page
arrived 19.66 s before the first committed page in the candidate run.
The paired Watch test isolates the effect of early delivery better.
Neither benchmark includes WebView rendering or remote transport.

## Correctness

A test pauses the worker immediately before final verification on a
530-session index. A preview subscriber receives staged pages and a
pong. Changing a staged prompt or replacing a session forces a reset and
a fresh snapshot on cursor two. An unchanged prefix resumes without
duplicates on cursor one. The next delta removes a staged key and inserts
the replacement. Existing non-subscriber tests still require a quiet
catalog while a proof is pending. Other checks exercise terminal order,
unclaimed terminals, duplicate keys, parent links, a stopped writer and
a change to a volatile field.

In a separate 4,096-row pipe test on Arch, the reader slept for 2.5 s
before consuming stdout. Both cold and warm runs delivered all keys in
24 contiguous pages and passed the final checkout checks.
