# Live session status through the desktop, 2026-12-19

This extends the [saved binding measurements](2026-12-19-index-generations.md)
to a running terminal. The control is Dev 6038, commit `778e7e85c`.
The release CLI runs one local fake Codex process through real tmux,
tracking hooks, the listing worker, Watch and the background desktop service.
Each trial alternates a prompt and a stop, waiting for the preceding result.
Saved rows have distinct synthetic transcripts and no shell jobs.

## Measurement

Run from the repository root with a release CLI and a live, embedded
Tauri build. Use a test display and a separate development client.
The script creates a private home, configuration, state, tmux socket and
service. It requires Python 3, tmux and the repository's test harness.
Omit `--gui` to end the measurement at the desktop database.
Use `--watch-only` instead to see Watch counters without a service.

```sh
cargo build --release --locked --bin hgs
(cd client && npm run build)
cargo build --release --locked --manifest-path client/src-tauri/Cargo.toml \
  --features tauri/custom-protocol,video
xvfb-run -a -s '-screen 0 1440x960x24' \
  python3 -B scripts/bench/live-status.py --hgs target/release/hgs \
  --gui client/src-tauri/target/release/zerus-client \
  --saved 10000 --events 40 --jitter
python3 -B scripts/bench/live-status.py --hgs target/release/hgs \
  --watch-only --events 8
```

The clock starts before sending input to the private tmux pane. The
driver samples the run's binding (`hook`) and the current desktop
generation's exact run key (`catalog`) at 5 ms intervals. Both times
include the input. The GUI reports the first Solid observation of the
new status. Its difference from the sampled commit (`apply`) includes
transport, batching and frontend work. Sampling and millisecond clock
resolution limit this estimate.

The frontend requires the matching badge inside the WebKit viewport on
two consecutive animation callbacks. `first` and `frames` start at the Solid
observation. `total` runs from input through the second callback. A hidden
document, a skipped status sequence, a wrong row count or a timeout cannot
pass the measured series. These callbacks are a frame proxy. Only the Arch
run measured WebKit, under Xvfb. The Mac screen was locked and the client
did not confirm a visible frame. Mac results stop at the service.

## Findings

* On Arch, changing just the single-row scheduling policy reduced the
  2,000-saved median from 603 to 407 ms. Its p95 stayed at 624 ms.
  The service could still sleep up to 200 ms on the command channel
  while a catalog delta sat on the separate source channel. Queuing a
  delta now sends one coalesced, nonblocking wakeup. The payload, order,
  capacity accounting and commit stay in the normal fleet path.
* On macOS, eight real hook transitions led to eight additional full
  Watch walks with `revision_pending`. The certified database had
  `user_version` 3. The reader required version 4, while the journal
  migration and writer were Linux-only. macOS now writes the same
  bounded history (32,768 entries and 16 MiB per index). Existing
  data starts with a history floor at the current revision. A missing
  revision, including a write from an older binary, forces reconciliation.
  Linux-specific in-place publication of saved prompts remains separate.
* A single known live row can refresh once per 250 ms pulse, subject to
  the existing four-times-cost limit. Bulk changes retain their original
  delay. The idle pulse frequency is unchanged.

## Results

Each entry covers 40 alternating transitions. Times are milliseconds
from tmux input. The Arch 10,000 case uses deterministic gaps of 0–500 ms
between trials. Other cases start the next trial as soon as the preceding
result arrives. The same instrumented frontend ran both Arch CLIs.

| Host and endpoint | Saved | Dev 6038 median / p95 / max | Updated median / p95 / max |
|---|---:|---:|---:|
| Arch, second frame | 0 | 607 / 617 / 624 | 255 / 297 / 305 |
| Arch, second frame | 2,000 | 603 / 623 / 752 | 344 / 480 / 529 |
| Arch, second frame | 10,000 | 845 / 1,022 / 2,144 | 651 / 814 / 851 |
| Mac, service | 0 | 1,271 / 1,322 / 1,485 | 512 / 604 / 2,834 |
| Mac, service | 2,000 | 1,902 / 2,134 / 2,337 | 515 / 799 / 816 |

The machines also ran other jobs. A separate 20-event Mac comparison
with 2,000 saved rows recorded p95 of 1,714 and 781 ms. The eight-event
Mac Watch control showed 24 retries and eight full walks after startup.
The updated runs saw zero such walks in isolation and one
`journal_lookup_failed` fallback alongside a service benchmark.
The longer service run with no saved rows included a 2.8 s outlier.
These small samples cannot establish a production p99.

In the updated Arch 10,000 case the hook was visible by 20 ms p95,
the catalog by 753 ms p95, and the next two stages took 40 and 36 ms
p95 respectively. An earlier pair recorded 1,219 and 797 ms end to end
at p95, with maxima of 2,567 and 1,925 ms. The next investigation should
measure publication and retry latency under concurrent writes. The
[500 ms target](2026-12-13-refresh.md#proposed-acceptance-criteria)
remains open. These serial trials exclude bursts, remote links, attention
requests, window restore and physical display presentation.

## Rejected experiment

At 10,000 saved rows a separate Watch probe saw a publication retry on
every transition. An experimental early read used the durable session
identity from a new hook while leaving the publication retry outstanding.
The median fell to 274 ms but p95 rose from 797 to 2,887 ms in the
40-event series with variable gaps. The next hook could arrive while the
previous publication was still pending. In a separate 25-event probe,
four retries reached the full-walk fallback (`revision_unready`). This
version was discarded. Any future early read should be tested under
continuous writes with an independent publication progress check.
