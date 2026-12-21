# macOS process sampling during live updates

2026-12-21, T-g5fddw. Follow-up to the
[publication measurements](2026-12-21-watch-exceptions.md).

## What to optimize

Two agents with 10,000 saved sessions, including five checked exceptions,
had a median 301 ms between the last Stop exit and the corresponding
Ready update on Dev 6115. In 24 alternating groups the selected run's
refresh never waited for the state lock. In contrast, with ten agents
the 20 hook calls themselves occupied the lock for a median 482 ms per
completion and the last Stop exited at 520 ms. The two workloads have
different limits.

A private experiment moved the first live sample forward when a
nonblocking test found the writer free during a publication retry.
It still had to reconcile the certified interval. Across 32 groups with
two live agents, median Ready fell from 438 to 322 ms but row reads
rose from 37 to 49. With one live and one saved session, reads rose
from 34 to 48 and the median from Stop exit to Ready moved from 266
to 263 ms. With ten live agents and 40 groups, median Ready went from
590 to 734 ms. The trial also had four extra walks versus zero in
the control. Index churn varied across runs. Keep the existing timers.

## Process inventory

An idle agent may still have background jobs. Watch needs a current
process tree to make that distinction. On a Mac with about 760 processes,
two batches of 40 calls to `ps -axo pid=,ppid=,pgid=` took a median
16.57 and 15.03 ms per call. A native `KERN_PROC_ALL` query took 0.48
and 0.46 ms. Both measurements include conversion to a Python dictionary.
One comparison bracketed ps with two native snapshots. No stable
overlapping PID had a different parent or group.

The candidate uses the Darwin SDK for the kernel layout and copies only
the PID, parent and group into Rust. A sizing error, insufficient space,
invalid result, duplicate PID or missing observer uses the existing ps
path. The fast path is bounded to 16,384 entries. Each Watch sample
builds the tree at most once and discards it afterwards. Individual
owners and descendants still need the same kernel identity and image
checks. No process control or hook behavior changes.

## Reproduction

Run each release binary on the same Mac with a private `TMUX_TMPDIR`.

```sh
python3 -B scripts/bench/live-status.py --hgs "$bin" --watch-only \
  --stages --jitter --journal --tool-events --tool-exits --hook-locks \
  --saved 10000 --canonical-saved 5 --live 10 --history-events 50000 \
  --events 40 --idle-before 7 --count-clones --trace-publishers --verbose
```

The driver alternates tool starts and completions in synthetic Codex
sessions with real tmux and hook processes. It checks activity, tool
membership, event order, exit receipts, final publication and late deltas.
The read column uses `focus_read - focus_lock` per matched completion,
then takes the median. It includes the remainder of the verified refresh.
Ready measures group input to the last requested Watch status, including
completions without an attributable refresh. Times are milliseconds.

The rows are in run order. For the two-agent case change only `--live`.
For one agent use `--live 1 --saved 0 --canonical-saved 0 --events 32
--idle-before 1`. Matches count selected Ready reads. Refreshes, extra
walks and copied rows cover both starts and completions. The first four
runs also recorded delivery splits in the driver.

| Live | Build | Matches | Read | Refreshes | Last Stop median | Ready median / p95 / max | Extra walks | Copies |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 2 | Native | 20/20 | 46.8 | 42 | 148.4 | 395.9 / 473.3 / 541.7 | 0 | 0 |
| 2 | Dev 6115 | 20/20 | 61.2 | 43 | 152.4 | 408.3 / 499.4 / 506.8 | 0 | 0 |
| 10 | Dev 6115 | 20/20 | 67.8 | 62 | 532.5 | 625.3 / 904.8 / 1046.6 | 0 | 10010 |
| 10 | Native | 20/20 | 51.1 | 63 | 527.2 | 586.4 / 776 / 1063.2 | 0 | 0 |
| 10 | Native | 19/20 | 54.4 | 56 | 521.1 | 637.4 / 826.6 / 950.9 | 6 | 30030 |
| 10 | Dev 6115 | 20/20 | 66 | 64 | 528.9 | 596.5 / 1107.8 / 1131.4 | 0 | 10010 |
| 2 | Dev 6115 | 20/20 | 64.2 | 46 | 156.9 | 416.5 / 614.5 / 793.6 | 0 | 0 |
| 2 | Native | 20/20 | 52.1 | 45 | 148.9 | 438.7 / 532.5 / 690.4 | 0 | 10002 |
| 1 | Native | 15/16 | 69.9 | 32 | 111.4 | 412.1 / 585.3 / 585.3 | 4 | 0 |
| 1 | Dev 6115 | 14/16 | 76.3 | 29 | 109 | 403.7 / 506 / 506 | 4 | 1 |

## Decision

Keep the native sample for the repeatable reduction in verified read
cost. With two live agents the pooled median read fell from 62.5 to
49.7 ms and with ten from 67.1 to 52.6 ms. In the large catalogs
Watch performed 206 refreshes against 215 in the controls. Both arms
delivered all requested transitions.

Across the two orders, Ready median / p95 went from 412 / 579 to
399 / 533 ms at two agents and from 619 / 1,047 to 599 / 827 ms at ten.
These are 40 completions per arm at each size. Four completions at ten
agents exceeded a second on Dev 6115 and one on the candidate. At both
sizes the second pair had a worse Ready median. One native run had six
extra walks and three generations' worth of row copies. This comparison
cannot establish a tail bound, a CPU saving or a causal change in index
churn.

With one live session and none saved, both versions still ran four
safety walks. The measured median from the Stop exit to Ready was
301 ms on Dev 6115 and 303 ms with the native sample. There is no
evidence of a user-visible gain in this case. With only 16 completions
the nearest-rank p95 is the maximum. All these timings end at Watch
and exclude remote transport, desktop IPC and presentation.

For a functional check run `test_listing_index.BackgroundListingIndex`
with `HGS_TEST_BIN` pointing to the release binary, an isolated tmux
socket directory and `tests` on `PYTHONPATH`. It compares live, unknown
and historical work with the canonical listing. Its second test removes
two fixture jobs one at a time without hooks and checks that Watch and
the canonical listing both go from two to one to zero.
