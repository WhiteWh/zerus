# macOS listing publication during bursts of hooks

## What the timer includes

The fixture creates private tmux sessions with a synthetic Codex and
uses the real CLI hooks, index worker and Watch stream. Each group
starts at tmux input and ends when Watch reports the requested activity
for every run key. The next group waits for the last one and adds
0–500 ms of deterministic jitter. Tool groups alternate between
PreToolUse and PostToolUse followed by Stop. The harness checks tool
keys, identity, activity regressions within a group and the final
certified activity outside the timer.

Times below are milliseconds per group. Copies count rows copied between
certified generations after initial publication. Extra walks count full
Watch listings beyond startup. A new census can do substantial work even
when it copies zero rows. The counters measure different paths.

This is a local, sequential workload. It does not time the desktop frame,
simultaneous sustained arrivals or a remote connection. A single slow
group can shift p95 in these short runs.

## Locating the stalls

Temporary diagnostics in an isolated release build of `aa7c4a436`
classified each transition from a small update to reconciliation. With
2,000 saved sessions, ten concurrent agents and 40 groups, 17 of 38
transitions reached the shared settlement check with an incomplete
match. Another 14 failed the post-staging stability check. With 10,000
saved sessions and two agents using tools, two of eight transitions
started with a changed directory and **no** native key. A writer can
finish before FSEvents delivers the corresponding file change.

| Diagnostic build | Saved | Live | Groups | Median | p95 | Max | Copied rows | Extra walks |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Baseline | 2,000 | 10 | 40 | 787.2 | 2,076.2 | 2,835.8 | 76,380 | 10 |
| Earlier delivery and one redrain | 2,000 | 10 | 40 | 743.6 | 1,779.3 | 2,360.2 | 36,180 | 17 |
| Also batch before the gate and skip signal sync | 2,000 | 10 | 40 | 661.7 | 1,017.1 | 1,531.1 | 4,020 | 0 |
| Baseline with tools | 10,000 | 2 | 30 | 404.1 | 818.3 | 851.7 | 80,016 | 0 |
| Earlier delivery and one redrain | 10,000 | 2 | 30 | 400.3 | 862.4 | 884.9 | 70,014 | 0 |
| Also batch before the gate and skip signal sync | 10,000 | 2 | 30 | 421.8 | 861.2 | 892.6 | 40,008 | 0 |

The second candidate ran during a separate local compilation. Treat the
above runs as diagnostics. Fewer copies alone did not guarantee shorter
waits. On ten active sessions the first candidate still had seven
exhausted writer retries. The second had none. Its median post-staging
marker call took 11.9 ms across 63 attempts, down from 16.3 ms across 85
attempts in the first candidate. The measurements combine scheduling
and marker changes and cannot isolate a single change's effect.

## Reproduction

Use an installed baseline and a release candidate on the same host.
Run each command with both binaries before moving to the next workload.

```sh
python3 -B scripts/bench/live-status.py --watch-only --jitter --count-clones \
  --hgs "$binary" --saved 2000 --live 10 --events 40
python3 -B scripts/bench/live-status.py --watch-only --jitter --count-clones \
  --hgs "$binary" --saved 10000 --live 2 --events 30 --tool-events
python3 -B scripts/bench/live-status.py --watch-only --jitter --count-clones \
  --hgs "$binary" --saved 2000 --live 1 --events 30
```

The optional publisher trace now works on macOS and Linux. It uses a
private datagram listener and aggregates fixed-size observations of
retries and gaps. Delivery is best effort. Use a held writer gate to
check that a true publication gap still triggers reconciliation.

```sh
python3 -B scripts/bench/live-status.py --watch-only --jitter --count-clones \
  --hgs "$binary" --saved 2000 --live 2 --events 8 \
  --trace-publishers --hold-publisher-ms 140
```

## Paired release builds on macOS

The installed Dev 6057 and candidate used the same base `f44af18e3`.
Both had normal release optimization. No diagnostic print statements
or publisher listener ran in these comparisons. Each pair used fresh
fixtures and ran the baseline first. The harness rejected the first
10,000-row baseline attempt because a late catalog delta arrived at the
final counter barrier. The table uses the repeated pair with the same
strict check. The rejected attempt does not provide latency numbers.

| Saved | Live | Groups | Build | Median | p95 | Max | Copied rows | Extra walks |
| ---: | ---: | ---: | --- | ---: | ---: | ---: | ---: | ---: |
| 2,000 | 10 | 40 | Dev 6057 | 824.2 | 2,275.4 | 3,352.1 | 58,290 | 9 |
| 2,000 | 10 | 40 | Candidate | 723.8 | 928.7 | 1,989.0 | 10,050 | 2 |
| 10,000 | 2 tools | 30 | Dev 6057 | 413.0 | 958.0 | 2,430.0 | 90,018 | 1 |
| 10,000 | 2 tools | 30 | Candidate | 402.9 | 827.4 | 842.8 | 30,006 | 0 |
| 2,000 | 1 | 30 | Dev 6057 | 468.3 | 898.3 | 900.5 | 26,013 | 0 |
| 2,000 | 1 | 30 | Candidate | 354.7 | 484.6 | 678.2 | 2,001 | 0 |

Single-agent p95 fell from 898.3 to 484.6 ms. With ten agents it fell
from 2,275.4 to 928.7 ms. The two-agent tool workload still copied three
generations. Its median moved by just 10.1 ms. The ten-agent maximum
remained close to two seconds. Repeated tails merit measuring from each
canonical write through Watch publication to the rendered row, before
further changes to the batching window.

In the 140 ms held-gate control the Mac reported one exhausted retry,
one generation copied (2,002 rows), no additional Watch walk and all
eight groups completed. The Arch control also copied one generation.
A separate Arch run with 10,000 saved, five live and 40 tool groups
had p95 384.2 ms with no copies or additional walks.

The Darwin tests hold back a native key after the real writer commits.
They verify that neither an empty nor a partial drain publishes a subset,
a late key still permits an in-place update and a permanently missing
key triggers a census that recovers every changed value. The publication
fault test checks that an ordinary certificate still reports sync failure
when the ephemeral FSEvents marker succeeds.
