# Watch recovery under concurrent activity, 2026-12-19

Follow-up to [live publication](2026-12-19-live-publication.md) on Arch.
The control is Dev 6043 (`14c16c088`). Each round sends one group of real
tmux commands to isolated synthetic Codex panes. Watch timing starts before
the send and stops when the last expected run key reports the requested
activity. The harness also requires a matching final indexed activity for
every run. The next group waits for the previous one and a deterministic
0–500 ms pause. Eighty groups of 20 give 1,600 row transitions but only
80 latency samples.

## Findings

In one 80-round control a publisher exhausted its 50 ms gate wait. The
index advanced one generation and Watch dispatched two extra walks. The
slowest group took 10.73 s. A compatibility worker could see an active
publisher's reservation and start a scan after the publisher settled it.
Rechecking under the gate prevented that race in a deterministic test.
It did not eliminate stalls by itself. A separate 80-round run showed
SQLite contention in preparation and a 10.15 s maximum.

Watch stopped retaining invalidations after 750 ms even when the previous
walk's cost kept a new walk queued for several seconds. During that wait a
new journal event could arrive before the index was ready, leaving the live
row unchanged until another event or the five-second terminal probe. In an
instrumented experiment the walk spent 8.65 s queued and 6.94 s on the
worker. Several groups completed while it was queued. These durations
overlap the group measurements.

Retrying only during the enforced wait removed extra walks in one run.
After 40 seconds idle, however, the same injected collision cost 7.69 s
in one group, including 7.11 s on the walk worker. The final version
also allows recovery when a costly walk is already eligible. The same
bounded live terminal checks remain available during that interval.
See the [retry and fallback rules](../reference.md#event-stream).

## Reproduction

Run from the repository root with each release CLI. All writes and the
injected lock belong to the temporary fixture. The second and third runs
hold its publisher gate once, at the beginning of round three. The trace
is a best-effort Linux datagram stream. Check the observed gaps, since
one hold can affect multiple publishers and spontaneous collisions can
also occur.

```sh
export HGS_TEST_BIN="$PWD/target/release/hgs"
measure_watch() {
  python3 -B scripts/bench/live-status.py --hgs "$HGS_TEST_BIN" \
    --watch-only --jitter --saved 50000 --live 20 --trace-publishers --verbose "$@"
}
measure_watch --events 80
measure_watch --events 30 --hold-publisher-ms 140
measure_watch --events 24 --hold-publisher-ms 140 --idle-before 40
```

Verbose Watch runs add a counter barrier after timing each group and
print cumulative counter differences plus the number of walks dispatched
since the last sample. Queue time is charged on dispatch, worker time on
completion, and publication wait on the next check. These include work
between rounds. They cannot be added to reconstruct a single event.
Older binaries omit the timing fields. The private trace aggregates
only counts by event, phase and cause, plus maximum wait.

## Results

Watch with 50,000 saved rows and 20 live agents. Times are median / p95 /
maximum in milliseconds. Gaps and extra Watch walks are control → updated.
Walk counts exclude startup. The ordinary control used an equivalent
in-process collector before the trace option was added.

| Scenario | Groups | Dev 6043 | Updated | Gaps | Extra walks |
|---|---:|---:|---:|---:|---:|
| Ordinary | 80 | 475 / 792 / 10,730 | 422 / 620 / 836 | 1 → 0 | 2 → 0 |
| Gate held once | 30 | 661 / 4,047 / 8,828 | 418 / 861 / 1,726 | 2 → 4 | 2 → 0 |
| Gate held once after 40 s idle | 24 | 601 / 4,420 / 14,689 | 439 / 630 / 2,263 | 2 → 2 | 3 → 0 |

All groups reached the requested activity. The two updated collision
series advanced two and one index generations respectively. Zero extra
Watch walks does not imply zero index work. The ordinary series had
different collision counts, so the two injected comparisons are better
evidence of recovery. The control could also finish 50 ordinary groups
with no gaps and a p95 of 567 ms in a separate probe with extra metadata
readers. The runs shared the machine with other jobs and are too short
to claim a sustained 500 ms p95 or a bound on the worst case.

The separate [WebKit test](2026-12-19-live-publication.md#reproduction)
used the same embedded client with both CLIs, one active pane, 10,000 saved
rows and 40 transitions. Input to visible badge on two animation callbacks
was 287 / 404 / 416 ms on Dev 6043 and 258 / 338 / 390 ms here. This is
a frame proxy under Xvfb. It does not cover 20 simultaneous visible UI
updates, physical presentation, remote hosts or attention transitions.

In the updated ordinary run, 93 row refreshes used 10.39 s on the worker
and spent 10.45 s queued in aggregate. Publication rechecks span 14.97 s
and overlap other stages. Investigate the cost of deriving the terminal
rows before further changes to scheduling. Keep the four-times-cost
spacing until measurements cover CPU, interactive input and slow hosts.

## Follow-up on journal identity

A longer run of `measure_watch --events 150` during the local Dev 6045
build recorded one `journal_lookup_failed` walk. Group 74 took 8.10 s,
including 7.60 s on the walk worker. The counter identifies the failure
stage but does not distinguish an obsolete stamp from other read errors.

A deterministic reader test replaces the file after the revision page
passes validation. The pinned snapshot can no longer identify the
journal safely. Watch now holds the source cursor until every identity
resolves. A replacement stamp or transient SQLite contention retries
the complete interval with a fresh reader. Missing files, oversized
identities and hard failures still require a walk. Live parent and
terminal lookups keep their original failure behavior.

Both 150-group runs delivered 3,000 requested transitions. Dev 6045
measured 414 / 665 / 1,150 / 8,101 ms for median / p95 / p99 / maximum.
The follow-up measured 423 / 658 / 859 / 1,048 ms with zero extra walks.
Five publisher gaps occurred in the first run and two in the second.
Four transient SQLite opens recovered in the second run. Different
contention and the rarity of the fallback preclude a general latency
guarantee. The repeat did not show a material change in typical latency.
