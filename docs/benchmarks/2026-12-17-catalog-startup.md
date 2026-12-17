# Session catalog startup

Arch Linux, 2026-12-17. Fixtures use synthetic sessions. Each measurement
covers a different stage. Do not sum the times or interpret a callback as
a displayed frame.

## Design and invariants

1. Reopen the current viewport. On an ordinary launch, a bounded device-local
   preference holds scope, anchor, identities and optional Git counts. No
   messages, executable targets, approval state or search terms are restored.
   Wait up to 30 seconds for an exact, fresh selection and cancel on input.
   The normal selection path owns Activity and composer loading. Git values
   under 15 minutes old can only supply muted counts for a matching identity,
   checkout and branch. No cached observation establishes a clean checkout.
2. Prioritize selected and visible keys, then attention, work, recent visits
   and favorites. Keep the two independent computer walkers. A new window
   over the resident service replays current mirror rows in rounds across
   computers. No full mirror copy is required. With project assignments,
   order up to 8,192 upcoming indices by preferred project, group and rank.
   The pending insert queue also caps its key copy at 512 KiB. No new
   per-session view cache is required.
3. Reuse the desktop SQLite projection and the existing revision journal.
   An optional catalog_page preferred list names at most 48 exact keys.
   Indexed lookups respect generation and insertion watermark. The ordinary
   cursor advances only over visited rows and skips already promoted IDs.
   Replacement, invalidation and journal gap rules still apply. Older actors
   can reject the optional field before advancing the cursor. Only that
   refusal permits an unhinted retry. In indexed hgs watch startup, a
   certified saved-prompt publication that races the final check can repair
   the held projection once. Revalidate source stamps, membership and slot
   identity. Retired proofs, ambiguity and larger changes retain the regular
   retry path.
4. Keep summary rows separate from followed details and history. Probe the
   renderer's gzip decoder before requesting compressed binary IPC. Compress
   only eligible bulk batches containing at least 128 upserts and 128 KiB to
   4 MiB of JSON. Preserve every field including explicit false and null.
   The watch wire format and the persisted catalog schema are unchanged.
5. Start with 128 rows. Adjust the next pull within 128–1,024 according to
   synchronous application time. A slow or hidden window keeps one outstanding
   pull. New observations coalesce by key. Give viewport updates priority.
   Preserve removals, replacement and organization transitions together.
   A queued Live completion follows the last pending insert for its computer.
   The feedback controls work per pull and does not guarantee a frame deadline.

## Native stages

A synthetic Rust debug test on a resident mirror requested the last key.
The timer covers native replay setup and first take, excluding IPC and UI.
Three window trials and one legacy full-copy control per size were run
with no pending changes.

| Rows | First 128 with selected key | Legacy full replacement |
| ---: | ---: | ---: |
| 10,000 | 0.22–0.33 ms | 26.1 ms |
| 100,000 | 0.32–0.35 ms | 389.5 ms |

With 10,000 redundant upserts still pending, disposing of the superseded
queue and providing the first 512 rows took 19–22 ms. Disposal happens
outside the pump lock. In a separate in-memory SQLite fixture the first
128 rows including key 99,999 took 0.27 ms. EXPLAIN confirmed an indexed
lookup by generation and key. The 20,000-row relay fixture took 0.93 s for
157 baseline pages and two delta requests in one run. A 512-row serialization
fixture with synthetic names and otherwise mostly default fields shrank
from 595,639 to 16,368 bytes. Compression ratios depend on row contents.

## Mounted list

WebKitGTK on private Xvfb, 500 projects, mixed row sizes and parent links.
The first viewport includes two animation callbacks after the initial update.
Each following page also changes the first card and checks its badge at the
next callback. The fixture includes the real list, assignments and counters.
It excludes native work, IPC, Activity and compositor presentation.

| Rows | Insertion order and batch size | First viewport | Total | Synchronous inserts over 50 ms | Visible status p95 |
| ---: | --- | ---: | ---: | ---: | ---: |
| 10,000 | Scattered, fixed 1,000 | 147 ms | 1.08 s | 10/10 | 121 ms |
| 10,000 | Scattered, adaptive | 79 ms | 2.33 s | 1/72 | 48 ms |
| 10,000 | Scattered, fixed 1,000 | 124 ms | 0.89 s | 10/10 | 103 ms |
| 10,000 | Scattered, adaptive | 94 ms | 2.92 s | 4/78 | 58 ms |
| 10,000 | 8,192-key grouping windows, adaptive | 105 ms | 1.19 s | 2/45 | 42 ms |
| 10,000 | 8,192-key grouping windows, adaptive | 96 ms | 1.17 s | 2/45 | 34 ms |
| 100,000 | Scattered, adaptive | 90 ms | 37.19 s | 199/764 | 99 ms |
| 100,000 | Globally grouped control, adaptive | 149 ms | 22.72 s | 8/678 | 49 ms |
| 100,000 | 8,192-key grouping windows, adaptive | 86 ms | 22.92 s | 7/656 | 53 ms |

The 1,000-row control is a fixed synthetic batch, not a measured native
batch size. Smaller pulls can lengthen total loading. Clustering reduces
repeated updates across unrelated projects. The bounded-order trial models
a known organization and an ample backlog. A live relay can have fewer
keys available. These are individual runs on a shared workstation.

## Reproduction and limits

Run the [mounted list benchmark](../../client/bench/README.md#session-catalog-pages)
with VITE_BENCH_PAGES=10000 or 100000, VITE_BENCH_MIXED=1,
VITE_BENCH_SCATTER=1 and VITE_BENCH_LIVE=1. Add VITE_BENCH_ADAPTIVE=1 for
the controller and VITE_BENCH_LOOKAHEAD=8192 for the bounded grouping trial.
The global control omits VITE_BENCH_SCATTER and VITE_BENCH_LOOKAHEAD.

```sh
cargo test --locked --manifest-path client/src-tauri/Cargo.toml --lib measure_renderer_first_batch -- --ignored --nocapture
cargo test --locked --manifest-path crates/desktop-catalog/Cargo.toml --lib large_catalog_uses_indexed_pages -- --nocapture
python3 -B scripts/bench/watch-git.py --hgs target/release/hgs --rows 10000 --scratch-parent /tmp
```

A cold CLI with no usable projection still requires a complete validated
walk. The Dev 5940 synthetic 10k control reached the first watch page at
4.718 s cold and 1.308–1.385 s on repeated starts. The full catalog carried
about 29.3 MB. The CLI benchmarks now report first_page_seconds separately.
The saved-write regression asserts one validated finish with one corrected
row. It makes no claim of faster unchanged cold walks. End-to-end startup
on physical displays, including remote links and macOS, remains unmeasured.
The [cold Watch follow-up](2026-12-17-watch-cold.md) measures worker launch,
publication, assembly and validation up to receipt of the catalog by a CLI reader.
