# Why the listing worker starts a generation

The [previous macOS runs](2026-12-21-watch-redrain.md) counted copied
rows but needed a specially instrumented build to identify a cause.
A Watch walk, a worker census and a copy of a certified snapshot are
three different operations. One does not imply the others.

## Reading the counters

Use `hgs listing-index status --json` on the computer that owns the index.
The optional `accounting` object is an aggregate since `worker_started_at`.
Compare two samples from the same worker. Check `sampled_at` for freshness.
Counters can lag a ready index, particularly if a small generation starts
and finishes in the same slice. A restarted worker replaces the previous
sample on its first status write. A missing sample means unknown.

`clones` and `censuses` count **starts**, once per committed first slice.
A busy open, an interrupted point attempt followed by success and the
remaining slices of the same generation contribute zero starts. A committed
start still counts if the generation is later abandoned. `cloned_rows`
counts every committed copy, including partial work before a restart.
A zero here is compatible with a fresh census. Compare the reason maps
directly instead of dividing by the current catalog size.

Only fixed enum labels and saturating counts are stored alongside the
timestamps. No paths, prompts, keys, or per-session histories are added.
The worker reuses the bounded private status file. The status reader
ignores an unknown counter label or invalid sample and independently
checks the current index before reporting it ready.

| Clone reason | Last check that prevented an in-place update |
| --- | --- |
| `feed_behind`, `key_limit` | Native events still pending or too many keys for the proof |
| `cut`, `gap`, `namespace` | Active version, gap witness or binding directory identity failed |
| `missing_base`, `observation` | No eligible indexed version or no usable fresh binding |
| `unsupported_change`, `same_stamp`, `mixed_changes` | Change outside the allowed fields, unchanged file stamp or a mix of live and saved updates |
| `deadline`, `payload_limit` | Pre-staging check ran out of time or data budget |
| `settlement`, `proof`, `history` | Writer interval, proof reservation or retained version capacity failed |
| `stage_event`, `stage_barrier` | Events after staging or no completed delivery barrier |
| `stage_directory`, `stage_coverage`, `stage_version` | Directory, coverage or source version changed at the final check |
| `membership`, `idle_coverage` | Empty native batch without a matching roster or valid covered cut |

| Census reason | What started fresh discovery |
| --- | --- |
| `stream_start` | Opening a new worker stream, including reinitialization after an error |
| `index_changed`, `coverage` | Changed database or epoch, or an unverified base |
| `feed_restart` | Native restart or control event, including during an unfinished scan |
| `missing_keys`, `settlement` | On macOS a second drain still lacked keys or failed to prove the settled writer interval |
| `incomplete` | The previous generation finished without full coverage |

## Reproduction

The private fixture uses the release CLI and an isolated socket directory.
`--count-clones` runs the worker in the foreground with
`ZERUS_WATCH_PROFILE=1`. Its existing stderr samples include the cumulative
counters at publication. The harness matches the database, epoch,
generation and high water mark to both endpoint cuts. It subtracts the
initial sample, so the first build is excluded. It rejects worker changes
and decreasing counts. Older binaries report just `cloned_rows`.

```sh
python3 -B scripts/bench/live-status.py --hgs target/release/hgs \
  --watch-only --stages --jitter --journal --tool-events --tool-exits \
  --saved 10000 --live 10 --history-events 50000 --events 48 \
  --verbose --hook-locks --count-clones --trace-publishers \
  --idle-before 7 --canonical-saved 5
```

## Closing an unchanged binding on Linux

On Arch, use the isolated `ListingIndex` fixture in
`tests/test_listing_index.py` with 10,000 calls to `saved`. Wait for
`ready`, then open the last binding with `path.open("ab")` and close it
without writing. Verify equal file metadata. Query status about every
50 ms until the generation advances or 2.5 seconds pass. Give the worker
another 250 ms before repeating. The installed Dev 6131 CLI went from
generation 1 to 4 in three attempts. All three sampled `building`.
The first ready samples for the next generations arrived after 473, 403
and 683 ms. With the candidate debug CLI all three attempts stayed on
generation 1 and every sample reported ready. This comparison checks
whether a generation changed. Sampling cannot measure exact unavailability.

An inotify close after a writable open can carry no content change.
Previously an unchanged stamp alone rejected the point operation. The
worker now retains its exact cut for a **single** eligible binding with
identical freshly decoded seed and stamp. It requires the same directories
and gap, a quiet follow-up drain (a delivery barrier on Darwin), current
writer coverage, a final file check and the original deadline. It creates
no revision, certificate or snapshot and retains no new witness.
A mixed batch containing a duplicate still reconciles. A later real edit
must remain observable. The Linux tests check both cases and count one
deadline fallback across a 270-row copy. The macOS tests inject a delayed
duplicate after a live commit and independently interrupt staging or
withhold a writer event.

## macOS watch runs

Private release builds based on `25b39a3d6`. The control includes the
counters alone. The candidate adds the single-binding duplicate check.
Each ordinary run alternates 24 starts and 24 completions. A ten-agent
group waits for all ten activities. Ready measures dispatch through the
last required Watch delta. The single-agent runs used no saved bindings
and one second of initial idle time.

| Build | Live | Ready p50 / p95 / max (ms) | Cloned rows | Clone causes | Census causes | Extra Watch walks |
| --- | ---: | --- | ---: | --- | --- | ---: |
| Control | 10 | 568 / 866 / 886 | 0 | none | none | 0 |
| Control | 1 | 345 / 471 / 484 | 0 | none | 1 missing_keys | 5 |
| Candidate | 10 | 589 / 865 / 895 | 0 | none | none | 0 |
| Candidate | 1 | 329 / 447 / 462 | 0 | none | none | 5 |
| Candidate | 10 | 561 / 1,106 / 1,228 | 10,010 | 1 stage_barrier | none | 0 |

Across the two large candidate runs (96 groups), the worker copied
one generation after it could not confirm delivery following staging.
The counter identifies a failed check, without establishing why
the marker was late or which group had the largest delay. The five walks
on each small run were periodic Watch checks. These short sequential
samples do not demonstrate a general speedup or a lower copy rate.
There was no direct display measurement. Keep the existing deadlines.

Two eight-group recovery runs on the candidate passed the final index
check. With `--live 2 --saved 2000 --canonical-saved 0 --hold-publisher-ms
140 --idle-after 10`, the trace recorded one exhausted writer retry.
The worker copied 2,002 rows for `gap`. With the large fixture and
`--start-during-walk --revision-gap --idle-after 12`, Watch performed
two extra walks while the worker advanced 80 revisions without a clone
or census.

The live hook integration check used to require a new generation for
every writer event. Both installed Dev 6131 and the Linux candidate
advanced revisions 214, 215 and 216 within generation 1 on the 213-row
fixture. The check now requires an advancing revision of the actual live
source and the exact native file stamp, plus the existing catalog,
identity, lease and canonical-byte checks. The independent saved
large-seed copy test still requires a generation change.
