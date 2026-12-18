# Preparing the first session catalog, 2026-12-18

The [startup preview](2026-12-18-startup-preview.md) is optional. The
first regular page still requires a complete certified source snapshot,
all projected rows and final verification. The [desktop relay](2026-12-18-catalog-windows.md)
also has to accept and index those rows. This experiment separates those
costs from frame rendering.

## Changes and invariants

* During a certified census an idle read-only SQLite connection avoids
  repeated last-close WAL teardown. It rolls back its read transaction
  immediately. Each slice still opens a verified writer, checks the WAL
  quota, commits separately and releases the publisher gate. A productive
  slice can yield until 12 ms have elapsed since the previous pause.
  Idle, contended and empty iterations keep their backoff.
* The revision journal retains first-generation evidence, including
  diagnostics for damaged bindings. The membership pass probes the queue
  for at most 128 ordered source keys per query, including all matches.
* A Watch page with at least 96 eligible saved records can use two helpers
  on a machine with at least three available CPUs. The owner chooses each
  source, reserves its position and owns live rows, overlays, final
  enrichment and proof checks. Helpers share the page's single lazy reply
  reader and the original deadline. They have no canonical read allowance.
  A refused chunk or a failed thread launch falls back to the owner within
  the original budget. A failed page never publishes a partial catalog.
* The first Watch reader and publisher can both observe a missing metadata
  directory. On Unix a losing creator can release its own verified empty
  staging directory and reopen the winner without following symlinks.
  Exclusive clone and conversation publication retain their own rules.
* If an initial preview cannot even obtain queue entries, the next ordinary
  admission timeout allows one more lookup. Reading a binding consumes the
  attempt even on a source race or timeout. There is still only one sample
  of up to 32 bindings and one optional preview message. The certified
  first page remains the fallback.

## Reproduction

Compare a release CLI from Dev 5963 (`550da093d`) and a release build of
the change on the same host. Start from the repository root. Allow at
least 35 GB of free scratch space for a 100,000-session run. Each fixture
uses generated records and isolated state. The startup tests verify unique
keys, a common cursor, page completion and zero listing failures. The
desktop test checks that sample keys occur in the regular catalog and
requests the last saved name after receiving the first regular page.

```sh
cargo build --locked --release --bin hgs
python3 -B scripts/bench/watch-git.py --hgs target/release/hgs \
  --scratch-parent /tmp --rows 10000 100000 --startup-runs 2 --preview
python3 -B scripts/bench/watch-git.py --hgs target/release/hgs \
  --scratch-parent /tmp --rows 100 10000
for size in 10000 100000
do
  python3 -B scripts/bench/desktop-preview.py --hgs target/release/hgs \
    --scratch-parent /tmp --rows "$size" --search
done
```

The first command with `--startup-runs` opens a cold index and then
reopens the same fixture with the publisher still alive. The second Watch
test waits for Git status on 48 visible checkouts and edits one file.
The desktop tests use a separate cold fixture each time. The timers include
receipt and decoding by the Python client. No WebKit paint is timed.

## Arch observations

Single paired release runs on tmpfs, in seconds. These timings describe
large saved catalogs with 48 visible Git checkouts. They do not predict
percentiles for sustained arrivals or catalogs of running terminals.

| Watch rows | Index | First page before | First page after | Full before | Full after |
|---:|---|---:|---:|---:|---:|
| 10,000 | Cold | 3.088 | 2.666 | 3.239 | 2.840 |
| 10,000 | Warm | 1.273 | 0.929 | 1.443 | 1.079 |
| 100,000 | Cold | 31.820 | 28.513 | 33.441 | 30.381 |
| 100,000 | Warm | 13.477 | 9.818 | 15.015 | 11.509 |

On 100,000 rows, cold admission took 19.243 s before and 18.341 s after.
Assembly fell from 11.072 to 8.624 s cold and 11.779 to 8.385 s warm.
Final cold verification took 0.978 and 0.990 s. Watch peak RSS was 764
and 753 MB respectively. Cold previews took 0.417 and 0.426 s. The first
index build remains the largest cost. The warm run still transmits roughly
293 MB across 565 pages.

Both 100- and 10,000-row Git runs issued 48 initial status calls. A single
edit added one status call and zero full walks or repacked rows.

| Desktop rows | Build | Preview | First regular page | Last-name lookup after first page | Full |
|---:|---|---:|---:|---:|---:|
| 10,000 | Dev 5963 | 0.708 s | 4.559 s | 9.47 ms | 6.045 s |
| 10,000 | Candidate | 0.726 s | 4.035 s | 10.52 ms | 5.576 s |
| 100,000 | Dev 5963 | 20.998 s | 52.230 s | 348.23 ms | 68.855 s |
| 100,000 | Candidate | 0.689 s | 39.420 s | 365.94 ms | 57.988 s |

The 100,000-row baseline missed the early sample and showed 48 rows from
the certified page instead. The cause of that miss was not captured.
The [earlier run](2026-12-18-catalog-windows.md) saw the early sample at
0.682 s and reached its first regular page at 44.985 s, with all pages at
59.203 s. Host load varied, including concurrent compilation during the
Dev 5963 desktop measurement. One run cannot establish the probability of
a preview miss or a stable improvement in full transfer time. Last-name
lookup took slightly longer in both pairs and needs separate profiling.
An intermediate build timed out during a desktop run that overlapped
replacement of the executable. Final measurements used one unchanged
release executable throughout each run.
