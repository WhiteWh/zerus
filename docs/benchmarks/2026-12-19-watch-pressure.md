# Session catalog performance under sustained writes, 2026-12-19

## What matters during cold loading

The [desktop staging study](2026-12-19-desktop-staging.md) found a
125.8 ms gap after 64,098 rows. In another Dev 6028 run at 100,000 rows
the largest gap was 162.8 ms after 65,084 rows. The reader waited
144.3 ms for the next line. Complete delivery took 25.51 s. Even removing
that gap in isolation would save less than 1% of this run.

Two exploratory runs repeated an independent substring search for an
already staged row through the private relay. From one sixth to 90% of
the load, the reader opened and closed a fresh search cursor at most
every 50 ms. Both runs completed 138 searches in one request each.
The p95 response times were 24.2 and 27.0 ms. While the staged count
held at the row preceding the largest gap, responses took 1.15–1.71 ms.
The extra requests changed the workload. Those gaps were 59.5 and
44.3 ms. This probes service availability only. It cannot find an
unreceived row or make a preview actionable.

The cost of an empty index remains substantial. In the first run the
32-row sample arrived at 0.63 s, the first loading page at 10.34 s and
the first published page at 20.75 s. A cold 10,000-row run with the
extra searches reached these stages at 0.72, 1.38 and 2.27 s. After
publication, reading the first 128 rows on a resident relay took
7.8–8.5 ms p95 over 40 reads per run at both sizes.

## Sustained prompt changes

On Arch, each wave atomically replaced 1,000 distinct saved prompts
on a clock. There were 10,000 saved sessions with separate transcripts
and 24 synthetic jobs per session. A private Watch and publisher served
the test. A Python driver forwarded every frame to a passive desktop
service and verified every final key and prompt through the relay.
Times include that forwarding, ending at service acknowledgement.
The machines also ran other development workloads.

```sh
agent-tmp run -- nice -n 8 taskset -c 10-15 python3 -B scripts/bench/watch-refresh.py \
  --hgs "$binary" --scratch-parent /tmp --rows 10000 --distinct-transcripts \
  --desktop-startup --paced 20 100
```

In the timed control runs the command loop kept answering pings even
when updates stalled. In one diagnostic repeat the certified worker
reported WAL quota exhaustion six times during snapshot cloning.
A pinned read transaction prevented a truncating checkpoint. Losing
the native feed forced fresh discovery. Each rebuild added roughly
10,000 revisions to the bounded journal. Watch can inspect only 128
progress hints per attempt while a complete walk is being superseded.

The Linux certified worker now uses the existing 4 MiB reserve before
consuming events. When a checkpoint is busy it yields the writer gate,
retains the pending scan and sleeps 50 ms. The next slice runs the
usual checks again. The 64 MiB limit still applies. An oversized
transaction, a lost feed or a changed namespace still requires normal
recovery. A regression test pins a reader, verifies an unchanged partial
clone across two retries, adds a session and checks both new rows after
the reader leaves.

| Build | Runs | 20 writes/s p95 | 100 writes/s p95 |
| --- | ---: | ---: | ---: |
| Dev 6028 | 2 | 18.15–38.18 s | 4.86–6.82 s |
| Dev 6030 | 1 | 5.77 s | 1.84 s |
| Candidate on 6030 | 4 | 1.07–1.60 s | 1.35–1.96 s |

These are ranges of per-wave percentiles from complete runs. One
additional 6030 control and one diagnostic 6028 run stopped at the
driver's frame or cursor guard. Neither supplies a latency sample.
Two candidate runs used CPUs 2–7. One of those also sampled the scan
state once per second. All eight candidate waves reached all 1,000
markers and retained the entire catalog. The short 100/s wave is over
in ten seconds, giving the worker a quiet interval much sooner.

In the consecutive 6030 and candidate pair on CPUs 10–15, publisher
revisions during the 20/s wave fell from 20,941 to 1,000. Cloned rows
fell from 304,080 to 280,000. At 100/s both recorded 1,000 revisions
and 180,000 clones. The driver now samples these counters from the
last observed publisher commit on either side of the wave. It reports
null if the observations are missing or refer to different stores or
epochs. The counters need not align exactly with the Watch cursor.

In one larger candidate run with 50,000 rows on CPUs 2–7, both waves
retained all keys and produced exactly 1,000 revisions each. At 20/s,
the publisher cloned 600,000 rows and feed p95 reached 7.24 s. At
100/s it cloned 250,000 rows and p95 reached 11.92 s. Watch ping p99
stayed below 15 ms in both waves. This workload still falls short of
the [refresh targets](2026-12-13-refresh.md#proposed-acceptance-criteria).

With `--repeat 70 --generations 1` in place of the desktop and pacing
options, sequential updates reached Watch in 252 ms p95 on the candidate
and 264 ms on 6028. Separate bursts of one, two and twenty changes took
245–251 ms on the candidate. Neither run required a full Watch walk
or generation clone for these changes.

## Where to stop

In the [mounted WebKitGTK harness](../../client/bench/README.md#session-catalog-pages)
on Dev 6028, use 500 projects and the mixed, scattered, live, adaptive
and Git options with an 8,192-row lookahead. On private Xvfb, the
first viewport took 89 ms at 10,000 and 83 ms at 100,000. During
loading, an already mounted badge reached its first animation callback
in 38 and 47 ms p95 respectively. After loading, 1,000 Git updates
at each size took 1 ms p95 synchronously and under 18 ms p95 through
the callback. Three separate mixed 100,000-row runs with the project
menu enabled gave 32–35 ms p95 for a filter switch to first callback.
Two runs still had an outlier over 100 ms through the second callback
after a selection.

These stages overlap in production. The harness excludes native IPC,
Activity and screen presentation. It cannot prove a frame deadline.
Keep the current delivery bounds. For sustained writes, investigate
the cost of cloning the generation when distinct sources fill the
32-revision proof. The [follow-up measurements](2026-12-19-index-generations.md)
separate that cost from reading a superseded snapshot. For ordinary
interactions, correlate a real change
with its visible status on Linux and macOS before tuning the renderer.
