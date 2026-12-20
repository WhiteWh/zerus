# macOS listing writer contention

## Where generation copies begin

The [Watch recovery study](2026-12-20-watch-recovery.md) measured overlap
between delivery and full listings. This study follows the earlier decision
by the resident index worker to abandon a small update. A generation copy
in that worker and a full listing in Watch are separate operations.

A private release build based on Dev 6079 sampled elapsed time from
acquisition of the shared writer gate to its release, including SQLite
cleanup. It recorded the active revision, step type, number of keys,
point rejection branches, marker time and copies per step. The worker
wrote the sample after unlocking. The driver aligned samples to input
and Watch delivery times on the same host. No source names or binding
contents were collected. The second probe retained the sequence of
failures within one slice and which directory stamps differed. Only
aggregate results are retained here.

The commands below reproduce the workloads with ordinary counters.
Use separate release binaries on the same Mac. Each run creates a fresh
private state root and synthetic agents using the real hooks, native
file stream, listing worker and Watch.

```sh
python3 -B scripts/bench/live-status.py --watch-only --journal --stages \
  --jitter --count-clones --trace-publishers --history-events 50000 \
  --idle-before 5 --saved 10000 --live 1 --events 64 --hgs "$bin"
python3 -B scripts/bench/live-status.py --watch-only --journal --stages \
  --jitter --count-clones --trace-publishers --history-events 50000 \
  --idle-before 5 --saved 2000 --live 10 --events 40 --tool-events --hgs "$bin"
```

Groups start at tmux input. Each waits for the expected activity on
every run key. The next group adds 0–500 ms of deterministic jitter.
The driver checks the journal, tool state and final publication.
Timing ends at the Watch delta and excludes initial loading, transport
to another machine and rendering.

### One live agent with 10,000 saved rows

Each of two 64-group runs copied two generations of 10,001 rows.
All four first slices started without a native binding key. The first
pair held the shared writer gate for 253 and 237 ms. The second pair
held it for 100 and 105 ms and observed a changed root stamp. The
saved bindings in this fixture live in that directory. A membership
check can visit every saved file even when an unrelated cache changed
the timestamp. The hook can wait only 50 ms for its reservation.
The first run also recorded two exhausted writer retries.

### Ten tool agents with 2,000 saved rows

The two runs with complete attempt traces copied nine and ten
generations. Of the 19 first slices, ten encountered a directory change
after staging, eight saw another native key during the last delivery
barrier and one found an unchanged binding stamp. In the first ten
cases the next attempt in the same slice ran out of budget. Its final
failure alone would have hidden the earlier directory change. Eighteen
of the 19 copies started on the one permitted continuation. Successful
point updates held the gate for median times of 30 and 31 ms.

## Changes and diagnostic comparison

The macOS worker releases the writer gate before checking membership
on a pinned reader when an empty native batch encounters changed
directory stamps. A fresh native barrier and ordinary writer admission
follow. Only the exact checked pair of directory stamps at the same
certified cut can be accepted. New keys go through normal processing.

The second change affects only an incomplete batch with multiple keys.
At the single yield before retrying it, the worker can wait for 70 ms
of quiet, capped at 200 ms. Writers can reserve and settle during this
wait. The time limit cannot authorize a publication. The release
candidate waits at the yield so a busy database reopen cannot repeat
the delay. The prototype waited before the continuation marker.

Times below are median / p95 / max from the same private build. The
middle ten-agent arm disabled the additional quiet wait. All three kept
the membership check outside the gate.

| Live | Saved | Quiet wait | Delivery, ms | Copied rows | Extra Watch walks | Active Watch CPU, s |
| ---: | ---: | --- | --- | ---: | ---: | ---: |
| 10 | 2,000 | On | 611 / 796 / 921 | 6,030 | 0 | 2.11 |
| 1 | 10,000 | Ineligible | 351 / 442 / 697 | 0 | 0 | 7.58 |
| 10 | 2,000 | Off | 668 / 1,153 / 1,890 | 16,080 | 10 | 4.61 |
| 10 | 2,000 | On | 627 / 1,181 / 1,382 | 8,040 | 10 | 3.96 |

With 10,000 saved rows the worker again observed two unkeyed root
changes. It held the gate for 5.9 and 4.3 ms before checking membership,
then started the next slice 28 and 171 ms after release. Both subsequent
slices published one live update without copying the generation.
This moves time off the writer path. It does not eliminate the cost of
checking membership.

With ten active agents fewer copies did not consistently reduce Watch
p95. The arm with the wait disabled also included one 1,027 ms gate
hold, of which 1,006 ms fell within the post-staging marker call.
The cooperative deadline only limits the wait for the notification.
This observation does not isolate a particular system call or establish
that the extra quiet wait can prevent the outlier.

## Release candidate without gate tracing

The comparison uses the [Dev 6079](2026-12-20-watch-recovery.md)
post-install runs on the same Mac earlier in the session. The last
three rows below are in run order. No worker switch or per-step trace
was present. All groups passed the activity, journal and publication
checks.

| Build | Live | Saved | Delivery, ms | Copied rows | Revisions | Extra walks |
| --- | ---: | ---: | --- | ---: | ---: | ---: |
| Dev 6079 | 1 | 10,000 | 408 / 513 / 923 | 20,002 | 62 | 0 |
| Dev 6079 | 10 | 2,000 | 629 / 1,130 / 1,186 | 16,080 | 478 | 5 |
| Candidate | 10 | 2,000 | 631 / 925 / 1,051 | 14,070 | 447 | 1 |
| Candidate | 1 | 10,000 | 370 / 479 / 758 | 0 | 64 | 0 |
| Candidate | 10 | 2,000 | 631 / 1,198 / 1,577 | 4,020 | 2,442 | 8 |

The repeat advanced by 2,442 revisions across three generations.
Two were copied. The other included a full census. The last journal
timestamp alone reached 642 and 622 ms at p95 in the two ten-agent
runs. These are paced tests, and a smaller copy count alone cannot
guarantee delivery latency.

## Combined load

Repeat the ten-agent command above with `--saved 10000`. The two Mac
binaries ran in both orders with fresh fixtures. The table counts only
extra walks after the catalog was usable. Active CPU is
Watch process time in seconds. It excludes the separate worker and
hook processes.

| Host and build | Delivery, ms | Copied rows | Revisions | Extra walks | Active CPU, s |
| --- | --- | ---: | ---: | ---: | ---: |
| Arch Dev 6079 | 331 / 476 / 634 | 0 | 567 | 0 | 2.69 |
| Mac Dev 6079 | 608 / 990 / 2,705 | 90,090 | 418 | 3 | 5.87 |
| Mac candidate | 592 / 875 / 1,119 | 0 | 409 | 0 | 6.07 |
| Mac candidate | 630 / 970 / 2,206 | 20,020 | 10,375 | 1 | 5.19 |
| Mac Dev 6079 | 573 / 1,044 / 1,063 | 60,060 | 425 | 0 | 3.92 |

Across both pairs, copies fell from 150,150 to 20,020 and extra walks
from three to one. The second candidate also performed a full census.
Both pairs had a lower p95. Median, maximum and Watch CPU did not
improve consistently. The walk in the second candidate overlapped a
delivery by 1,937 ms. Arch received ten late updates for the same keys
and expected activity. All groups passed, including journal order, tool
membership and the final published state.

The main finding is lower copy volume and less time with the writer
blocked by an idle roster check. The next measurement should distinguish
published cuts invalidated by a new canonical writer from true gaps that
require a census. Track the post-staging marker substeps alongside that
trace. The data still show occasional delays above two seconds.
