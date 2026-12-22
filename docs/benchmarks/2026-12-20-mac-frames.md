# From a session status change to a visible badge

## What the timer sees

The fixture starts synthetic agents in private tmux sessions. It warms
the catalog, alternates prompt and stop, waits for each group and adds
0–500 ms of deterministic jitter. Each group checks all live run keys
in the desktop database. One fixed key also supplies the stage timings.
The final certified state is checked outside the timer.

```sh
python3 -B scripts/bench/live-status.py --hgs "$binary" --jitter \
  --saved 2000 --live 10 --events 30 --stages --verbose
xvfb-run -a -s '-screen 0 1440x960x24' python3 -B scripts/bench/live-status.py \
  --hgs "$binary" --gui "$client" --jitter --saved 10000 --live 5 --events 40 --stages
```

Use an isolated, uninstalled client with its own application identity.
On an unlocked Mac, run the second command without Xvfb. The Mac screen
was locked during these tests. The client paused hidden rendering, so
the Mac measurements end at the desktop service. Arch ran real WebKit
under Xvfb. Two animation callbacks with the expected badge inside the
viewport verify UI progress. Physical display latency remains unknown.

All times are milliseconds. The driver starts before sending tmux input.
`hook` and `catalog` sample the binding and desktop row every 5 ms.
`all_catalog` includes the last key in a group. With `--stages`, a
service probe records only local catalog transitions for one synthetic
run. The report contains a cursor, activity bit and timings. It is
disabled by default and adds no fields to normal packets.

* `watch` ends at receipt of the complete Watch line. `service_queue`
  includes decoding, ingress and queueing. `service_write` covers the
  service's apply call. `service_end` is cumulative from tmux input.
* `hook_to_index` ends on the first sampled certified row matching the
  opened file's stamp, run and activity. `index_to_watch` is the remaining
  time to receipt. A live read can finish before publication. Only
  observed matches contribute to these two distributions (`index_samples`).
  Sampling can produce a slightly negative interval.
* `apply` runs from service completion to the Solid update with stages
  enabled. `frames` covers both animation callbacks from that update.
  `total` covers the entire group start to the second callback for the
  selected key. Stage percentiles cannot be added.

## Why waiting for a writer changes the next refresh

Dev 6061 at 2,000 saved sessions took 430 ms p95 to update one live row
in 24 groups and 1,303 ms to update all ten in 30 groups. In a separate
diagnostic build of the same source, one row took 1,081 ms from an
observed matching index row to Watch receipt. The service applied that
packet in 2.5 ms. This first diagnostic checked run and activity before
the benchmark gained its stricter file stamp check.

Watch used the whole previous elapsed time to limit the next refresh.
In 34 groups of ten, the first candidate measured 1,717 ms blocked on
the state lock within 4,864 ms of refresh time. With 400 ms blocked and
100 ms of work, the old rule waited until 2,000 ms from the start. The
new deadline is 800 ms for eligible live rows. Only a contended lock
on a successful Mac read qualifies. Opening, recovery, normal work and
the minimum interval still count. `refresh_lock_wait` is included in
`refresh_work` in the optional Watch counters.

The second change brings forward the existing small terminal probe
from 500 ms to 250 ms on macOS when a known journal change still awaits
publication. The 100 ms retry still comes first when eligible. Probes
read at most 20 verified terminals, respect the normal 500 ms minimum
between probes and leave the revision cursor and required walks intact.
Idle polling and the publication deadline stay the same.

With just the pacing change, ten live sessions at 2,000 saved rows took
672 / 1,217 / 1,249 ms (median / p95 / max) over 30 staged groups.
Adding the earlier probe gave 626 / 869 / 2,216 ms during a separate
compilation. The slowest group spent 596 ms reaching the selected
binding and another 1,615 ms reaching Watch receipt. The service applied
that packet in 3.2 ms. In separate Watch-only runs the two candidates
performed 37 refreshes in 34 groups and 55 in 40. An earlier probe can
mean more reads. These runs mix different host loads.

## Repeating the comparison

Run both binaries on each workload. The Watch-only test counts row
copies in a foreground index worker. The service test uses its normal
background worker and omits the extra stage queries.

```sh
python3 -B scripts/bench/live-status.py --watch-only --jitter --count-clones \
  --trace-publishers --tool-events --saved 10000 --live 2 --events 32 --hgs "$binary"
python3 -B scripts/bench/live-status.py --jitter --saved 2000 --live 10 \
  --events 40 --hgs "$binary"
```

## Mac release comparison

The paired runs began after local compilation finished. Dev 6063 ran
first for Watch, the candidate first for the service. The candidate
used the CLI from Dev 6061 plus both changes. The intervening main
change affected Android and its related tests and documentation.

| Workload and endpoint | Build | Median | p95 | Max |
| --- | --- | ---: | ---: | ---: |
| 10,000 saved, two live, tools, 32 groups to Watch | Dev 6063 | 432.7 | 799.3 | 863.1 |
| Same | Candidate | 399.8 | 550.4 | 551.5 |
| 2,000 saved, ten live, 40 groups to all desktop rows | Dev 6063 | 734.3 | 1,110.5 | 1,568.3 |
| Same | Candidate | 595.2 | 666.4 | 768.2 |

Both tool runs had 36 row refreshes, zero extra full walks, two exhausted
writer retries and 20,004 copied rows. The cumulative interval awaiting
publication fell from 7.52 to 5.71 seconds and queued refresh time from
2.23 to 1.48 seconds. The changes do not eliminate generation copies.
The ten-agent runs each advanced seven generations. All expected group
states arrived. The selected binding's p95 increased from 510 to 561 ms
even as the p95 for the last desktop row fell by 40%. The hook still
serializes state writes. These short runs do not establish a bound on
latency under load or continuously arriving events.

In a separate staged repeat at 2,000 saved rows the candidate took
429 ms p95 to commit the selected row for one agent (24 groups) and
1,084 ms for ten (30 groups). The latter reached all ten in 1,091 ms
p95, with a 1,116 ms maximum. The queue and apply p95 were 0.3 and
4.3 ms. Only 12/24 and 9/30 groups respectively sampled a matching
index stamp by the time the desktop row arrived. Do not extrapolate
the index intervals to every update or attribute the difference
between runs solely to instrumentation.

## Arch visible row

A longer run of the Xvfb command above with `--events 100` confirmed
all 500 expected key changes at 10,000 saved rows and five live sessions.
The selected badge matched in all 100 groups. The index advanced 500
revisions without changing generation. The driver sampled 71 exact index
matches before observing the desktop commit.

| Interval | Median | p95 | Max |
| --- | ---: | ---: | ---: |
| Input to binding | 34.9 | 51.7 | 58.0 |
| Input to Watch receipt | 194.5 | 283.5 | 308.4 |
| Service queue | 0.3 | 0.6 | 1.5 |
| Service apply | 1.6 | 2.3 | 3.8 |
| Input to service completion | 196.7 | 285.8 | 310.5 |
| Service completion to Solid | 38.7 | 47.7 | 49.3 |
| Solid to second callback | 29 | 37 | 39 |
| Input to second callback | 263.9 | 356.0 | 387.1 |

The timing changes target macOS. This Arch run validates the driver
and measures the local UI path on a warm catalog. Cold start, a remote
transport, continuous arrivals and the Mac renderer require separate
measurements.
