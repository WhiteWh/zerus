# Tool hooks and mixed tmux catalogs

This follows the [selected Watch burst study](2026-12-21-watch-burst.md).
The driver runs real tmux on a private socket, synthetic Codex agents,
production hook commands and a foreground listing worker. All timings
here end at the local Watch stream. They exclude IPC, remote links and
desktop rendering.

## Reproduction

```sh
python3 -B scripts/bench/live-status.py --watch-only --journal --tool-events \
  --tool-exits --stages --jitter --count-clones --hook-locks \
  --hgs "$bin" --saved 10000 --live 10 --history-events 50000 \
  --events 48 --idle-before 2 --idle-after 3
```

Each completion group sends ten PostToolUse hooks followed by a Stop
per agent. Each agent waits for its own first hook to exit. Groups
alternate between starting and completing a tool. The driver requires
the expected tool membership and activity per binding, journal events,
exit receipts, final publication and consistent late agent deltas.

With `--hook-locks`, the fake agent requests numeric stderr timings
only on those two invocations. The CLI samples blocking acquisition,
then recovery, the terminal query and the final record write within
the hold. The remaining time includes reading the binding, admission,
event processing and journaling. Terminal time includes a private
shell wrapper. Durations use monotonic clocks. Matching a receipt and
intersecting a lock with a Watch read require a stable host wall clock.
Diagnostics are written after unlocking.

`hooks_held` sums all twenty holds in a completion group.
`hooks_during_read` clips them to the selected run's matched Watch read,
including its worker dispatch and result delivery to the controller.
This is overlap, not a measure of contention. `focus_lock` measures
Watch's own contended wait. A replacement can deliver an update
without a matched refresh. Such groups still have all twenty hooks and
contribute no overlap sample. `--verbose` prints per-group selected
hook and Watch timings. Omit `--hook-locks` for ordinary exit timing.

## Reference

Dev 6107 with only the timers, 48 groups on each OS, 240 calls per
hook kind. Values are median / p95 milliseconds.

| Host | Hook | Wait | Hold | Terminal | Final write |
| --- | --- | ---: | ---: | ---: | ---: |
| Arch | PostToolUse | 32 / 68 | 7.3 / 9.4 | 3.6 / 5.0 | 2.0 / 2.6 |
| Arch | Stop | 64 / 76 | 7.3 / 13.3 | 3.5 / 5.0 | 2.3 / 8.6 |
| Mac | PostToolUse | 124 / 240 | 25.4 / 41.4 | 9.7 / 11.3 | 13.9 / 29.8 |
| Mac | Stop | 218 / 310 | 24.5 / 35.1 | 9.1 / 10.1 | 13.8 / 21.4 |

Recovery was 0.1 ms at p95. The median sum of holds was 157 ms on
Arch and 511 ms on Mac. All 24 completion groups per host had a matched
Watch read. The p95 overlap with writers was zero on Arch and 308 ms on
Mac. On Mac, 18 of 24 matching completion reads encountered a
busy lock. Watch waited up to 320 ms. Arch only reports overlap. The measurements do not support weakening
durable publication or moving the ownership check outside the lock.

## More terminal sessions

Add `--other-terminals 500` and use 24 groups on Arch or 16 on Mac.
The extra tmux sessions share one window. This grows the session list
without running 500 independent agents. A hook for an identified owner
now requests all windows of that exact terminal. Keep the full
inventory for background owner selection, unusual names and older
tmux commands that reject the target. An accepted row must still
match the terminal name, singleton pane, live state and run marker.

A is the instrumented reference. B changes only hook terminal selection.
The table reports two run medians in milliseconds per cell. Order was
ABBA on Arch and BAAB on Mac.

| Host | Build | Stop terminal | Stop wait | All holds | Last Stop exit |
| --- | --- | ---: | ---: | ---: | ---: |
| Arch | A | 6.8 / 6.7 | 94 / 93 | 220 / 217 | 243 / 244 |
| Arch | B | 3.7 / 3.9 | 62 / 65 | 152 / 155 | 175 / 177 |
| Mac | A | 13.4 / 13.1 | 248 / 249 | 581 / 586 | 640 / 650 |
| Mac | B | 9.6 / 9.4 | 220 / 214 | 520 / 507 | 583 / 569 |

The direct query still incurs process startup and tmux server work.
With ten terminals alone, a separate paired query test was essentially
flat at 2.2 vs 2.4 ms on Arch and 6.6 vs 6.6 ms on Mac. Fewer returned
rows help most on a crowded server.

## A mixed catalog still needs to update

B alone left Watch stalls of up to 10.3 seconds on Mac. A plain terminal
made the whole roster ineligible for live sampling, even with just ten
tracked runs. Watch still scheduled the five-second safety listing. A
status change could wait for that listing, retries and another pulse.

C includes B and separates a complete live roster from a mixed one.
With a certified saved source and up to 20 unambiguous tracked runs,
plain tmux rows can coexist with bounded live reads. They remain
outside the sample. The complete terminal structure, identities, run
membership and late conflicts are still checked. Unconfirmed samples
cannot move the revision cursor. A mixed set grants no exemption from
the five-second full probe and listing, and cannot defer a retry.
Eligible journal batches can use the existing bounded refresh path.

Two C runs followed the paired hook tests. Times are milliseconds
from group input to the last requested Watch status. CPU is process
seconds over the active interval for Watch plus the foreground worker.
It excludes hooks, tmux and the final idle drain.

| Host | Build | Median | p95 | Maximum | CPU seconds |
| --- | --- | ---: | ---: | ---: | ---: |
| Arch | A | 567 / 469 | 2821 / 2745 | 5021 / 3146 | 8.06 / 7.53 |
| Arch | B | 519 / 499 | 2611 / 2867 | 4897 / 4035 | 9.59 / 9.38 |
| Arch | C | 400 / 360 | 644 / 529 | 761 / 631 | 4.19 / 4.81 |
| Mac | A | 1112 / 1155 | 4478 / 9156 | 4478 / 9156 | 10.95 / 14.66 |
| Mac | B | 1100 / 1106 | 10271 / 10213 | 10271 / 10213 | 16.02 / 13.99 |
| Mac | C | 620 / 637 | 1370 / 1550 | 1370 / 1550 | 2.55 / 3.44 |

With only 16 groups the Mac nearest-rank p95 is the maximum. Index
generation churn varied across runs. B on Mac copied 20,020 and 10,010
saved and tracked rows. Both C runs copied zero. Faster completion
also leaves less wall time for periodic work. These are observations
of the complete scenario. They cannot establish a CPU rate reduction,
a latency bound or the individual contribution of each schedule change.
Watch published six interim updates per C run on Arch and one per C run
on Mac. Both A and B published zero.

A separate check with **one** unrelated terminal used 16 groups without
hook lock profiling. The Arch Watch median / maximum fell from
426 / 1839 ms to 253 / 509 ms. The same comparison on Mac was
1048 / 3863 ms to 517 / 1114 ms. Order was AC on Arch and CA on Mac.
The last hook exit median on Arch increased from 131 to 144 ms in
this pair. There is no evidence for a general hook speedup on small
servers.

For a separate recovery check, use one unrelated terminal and eight
groups with `--start-during-walk --revision-gap` and an idle drain of
10 seconds on Arch or 12 on Mac. The driver advances the private
revision floor. Two groups on Arch and three on Mac arrived during
replacement. Both systems accepted the final listing and the driver
observed no late status rollback.

The remaining Mac tail is long enough to investigate. Repeat with
sustained traffic, several unrelated real windows and a visible desktop
badge before estimating interactive latency. Measure generation churn
and the fallback cost above the 20-run sampling limit separately.

The [continuous load study](2026-12-21-live-load.md) adds an independent
background schedule and times the visible selected row on both hosts.
