# First display rows during catalog startup, 2026-12-18

The [previous startup experiment](2026-12-17-watch-cold.md) measured the first
page of the authoritative Watch snapshot. A desktop with no retained projection
also has to wait for the service to ingest the entire snapshot. The new
[optional preview](../reference.md#event-stream) lets that desktop show a
small set of checked saved sessions while both stages continue.

## Boundaries

* A cold Watch admission timeout permits one optional read from the initial
  census queue. It takes at most 32 paths and releases the SQLite transaction
  before reading bindings. The queue establishes no membership. Each selected
  binding must be a matching private file and pass route, identity, stamp and
  public projection checks. The path shares the selected-record limit of
  16 MiB and uses a cooperative 150 ms deadline.
* During development, the ordinary workspace decoration could launch Git for
  every distinct folder in a sample. With 48 checkouts the cold sample missed
  its budget and the first rows came from the certified page at 1.85–1.96 s
  for 10,000 sessions. The early cold path now omits workspace and cross-session
  decoration. Normal catalog rows still carry those fields.
* If the cold sample is unavailable, an admitted multi-page walk can supply
  up to 48 saved rows after rechecking the first page and its exact cut.
  No sample is guaranteed. Live terminals, missing run keys, source races,
  pressure on the writer and unsupported hosts can leave the ordinary path
  as the first result.
* The service prioritizes preferred keys within the sample. It cannot reach
  an arbitrary key beyond that sample until the ordinary projection exists.
  The existing indexed viewport lookup still applies to retained and newly
  published projections. A retained list never switches to a preview.
* The window receives temporary rows via the coalescer. The native action
  mirror, desk, approval and notification indexes only receive ordinary rows.
  A preview can change as the authoritative ordering, grouping, Git data and
  session states arrive. Membership is settled only after baseline and catch-up.

## Arch measurements

Single release-mode observations, in seconds from process launch. These are
synthetic saved sessions with 24 shell jobs each and warm filesystem caches.
Cold means no index or service projection. Warm Watch starts a second process
with an existing index. The Watch fixture includes 48 checkouts. The desktop
fixture uses a separate private service, no peers and no Git checkouts.
It polls a retained catalog relay every 50 ms, then drains the entire baseline
through the same child. Python decoding is included. Each run checks distinct
keys and matches the sample names to the final rows on a static fixture.

| Path | Sessions | First sample | First regular page | Full read |
| --- | ---: | ---: | ---: | ---: |
| Watch cold | 100 | none | 0.342 | 0.342 |
| Watch warm | 100 | none | 0.041 | 0.041 |
| Watch cold | 10,000 | 0.416 (32) | 3.177 | 3.341 |
| Watch warm | 10,000 | 0.083 (48) | 1.254 | 1.404 |
| Desktop cold | 10,000 | 0.806 (32) | 4.055 | 7.920 |
| Desktop cold | 100,000 | 0.701 (32) | 38.666 | 77.794 |

The 100,000-row desktop run returned all 100,000 distinct keys. The first
32 names matched their final rows. The remaining 39.13 s after the first
regular page included 128-row relay requests and Python processing. This
measurement cannot assign the entire interval to the service or the UI.

A development run before skipping workspace decoration on cold samples
measured 100,000 rows over Watch. The first 32 cold rows arrived at 0.480 s,
the first regular page at 34.624 s and the last at 36.310 s. The warm run
took 0.325 s for 48 rows, 12.978 s for the first page and 14.743 s in total.
Both full snapshots contained 565 pages and about 293 MB. Watch peaked near
751 MB RSS. The full catalog still has substantial CPU, wire and memory costs.

These measurements end at the receiving process. They exclude window paint,
interactive latency, remote transport and active mixed-provider workloads.
The desktop service fixture and the Tauri relay fixture test the two sides of
the IPC boundary separately.

## Reproduction

Run the large cases separately with sufficient free space in the scratch
directory. The desktop test uses a short Unix socket path on Linux.

```sh
cargo build --release --locked --bin hgs
python3 -B scripts/bench/watch-git.py --hgs target/release/hgs \
  --scratch-parent /tmp --rows 100 10000 100000 --startup-runs 2 --preview
python3 -B scripts/bench/desktop-preview.py --hgs target/release/hgs \
  --scratch-parent /tmp --rows 10000
python3 -B scripts/bench/desktop-preview.py --hgs target/release/hgs \
  --scratch-parent /tmp --rows 100000
```
