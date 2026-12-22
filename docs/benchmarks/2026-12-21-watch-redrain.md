# Single binding updates and interrupted publication on macOS

2026-12-21, T-p14xkq, following the [process sample study](2026-12-21-watch-processes.md).
The reference is Dev 6119 (`fa28ae330`). The Watch and listing code is
unchanged since Dev 6117.

## What triggers a copy

The resident worker tries to update a small set of existing rows in the
current generation. If a batch is incomplete it releases the writer
gate and collects the keys again. A new event can invalidate a staged
certificate even after that second drain. Previously this could lead
straight to copying every row into a new generation.

In one reference run with ten agents and 10,000 saved sessions, the
worker copied 10,010 rows while Watch performed zero extra walks.
A private release build recorded the rejection site, batch size, native
event count, pass, barrier status and budget exhaustion. Two further
48-group runs with ten agents each copied one generation.

- With the original scheduling, the first drain was incomplete. A
  second one reached staging but failed to observe a stable delivery
  barrier. That run also had a separate settlement mismatch and census.
- With a shorter single-key wait, the directory stamp changed after
  staging. The in-gate retry exhausted its 32 ms budget while writing
  replacement versions.

A one-agent reference also showed a repeated stamp. A source whose
version is unchanged still fails the replacement test. A new census,
copied rows and extra Watch walks measure different work.

## Changes

Use a 32 ms quiet interval for events affecting a single key. Preserve
the 70 ms interval for multiple bindings and for finishing a burst,
including the original deadlines. The first Watch retry can now see
more completed publications. The Watch pulse and row pacing are unchanged.

On macOS allow a final pass when the existing continuation reached
staging but lost the delivery barrier or observed another binding on a
directory race. Roll back the transaction and release the writer gate.
Carry at most 32 distinct candidate keys. Verify all keys again under
the normal admission, settlement, namespace, proof and delivery checks.
A second settlement mismatch, feed loss or control change still requires
recovery. Every slice retains the 256-event and 16 MiB input limits.
The extra pass can add a burst wait of up to 200 ms plus one more
slice of work if publication keeps racing.

## Reproduction

Use a private tmux socket directory, real release binaries and the
same Mac. Each group waits for every synthetic Codex agent to change
status and then adds deterministic jitter. A completion runs a real
PostToolUse and Stop pair per agent. Timing ends at local Watch.

```sh
python3 -B scripts/bench/live-status.py --watch-only --hgs "$bin" \
  --stages --jitter --journal --tool-events --tool-exits --hook-locks \
  --saved 10000 --canonical-saved 5 --live 10 --history-events 50000 \
  --events 48 --idle-before 7 --count-clones --trace-publishers --verbose
```

For the single-agent case set `--saved 0 --canonical-saved 0 --live 1`
and `--idle-before 1`. The driver checks activity, tool membership, exit
receipts, journal order, final publication and late updates.

## Paired release builds

We pinned both binaries before a separate local update. The table
excludes an earlier four-run check during that build. Each row is a
fresh fixture in execution order. Time columns give median / nearest-rank
p95 in milliseconds. Stop to Ready starts at the last Stop process
exit. Ready starts at group input. Both cover 24 completions. All groups
also includes 24 starts. CPU is the sum of Watch and worker CPU seconds
during the active window and excludes tmux and hook processes.

| Live | Build | Stop to Ready | Ready | All groups | Refreshes | Copied rows | Extra walks | CPU s |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | Dev 6119 | 276.9 / 324.9 | 375.3 / 452.1 | 361.8 / 451.8 | 46 | 0 | 6 | 3.99 |
| 1 | Candidate | 231.4 / 332 | 336.8 / 448.7 | 322.8 / 444.7 | 45 | 2 | 5 | 3.58 |
| 10 | Candidate | 47.4 / 343.1 | 577.9 / 878 | 526.5 / 859.7 | 78 | 0 | 0 | 6.33 |
| 10 | Dev 6119 | 39.6 / 488 | 622.2 / 1039.3 | 539.4 / 1020.3 | 78 | 20020 | 0 | 8.04 |
| 10 | Dev 6119 | 38.9 / 262.1 | 581 / 780.6 | 546.3 / 769.1 | 77 | 0 | 0 | 7.60 |
| 10 | Candidate | 75 / 315.1 | 646.1 / 845.9 | 527.9 / 844.9 | 77 | 10010 | 0 | 7.59 |
| 1 | Candidate | 263 / 356.1 | 390.2 / 489.4 | 342.1 / 472.1 | 47 | 1 | 5 | 3.69 |
| 1 | Dev 6119 | 275.4 / 371 | 381 / 515.4 | 376.6 / 472.4 | 45 | 2 | 6 | 3.98 |

With one agent both pairs had a lower median after Stop. Across 48
completions per build it went from 276 to 252 ms. Ready went from
381 to 343 ms at the median and stayed near 472 ms at p95. The second
pair had a worse Ready median. Across starts and completions the median
fell from 372 to 339 ms. There was one additional refresh across 96
groups and three single-row copies against two in the controls. Both
versions continued to run periodic safety walks.

At ten agents Ready was essentially flat at the median (590 vs 591 ms).
The median interval after the last Stop exit increased in both pairs
(40 to 47 ms and 39 to 75 ms). The median across starts and completions
fell from 546 to 528 ms.
Pooled Ready p95 went from 1,020 to 860 ms but the second pair went
in the opposite direction and the worst case rose from 1,110 to
1,218 ms. Both builds did 155 refreshes and zero extra Watch walks.
There were two generation copies in the controls and one in the
candidate. The copy counts vary even within the same build. These short
runs do not establish a general reduction in copy rate or maximum latency.
The deterministic test below isolates the specific race.

## Recovery

The macOS test `interrupted_redrain_rechecks_the_latest_file_and_cannot_loop`
injects another native event for an already staged key twice. The original
cut stays active and neither attempt publishes or copies a row. A new
canonical write between attempts must appear in the final in-place commit.
In the companion case a third interruption forces reconciliation. Other
tests cover a missing settlement, deletion, rename and interrupted staging.

Two eight-group release checks also accepted the final listing. The
ten-agent fixture with `--start-during-walk --revision-gap --idle-after 12`
recovered from a forced revision gap. With `--live 2 --saved 2000
--canonical-saved 0 --hold-publisher-ms 140 --idle-after 10`, the trace
reported an exhausted writer retry and the worker copied 2,002 rows.
The new pass must never turn a missing writer record into evidence
for an in-place commit.
