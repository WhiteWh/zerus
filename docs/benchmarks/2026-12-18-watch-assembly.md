# Watch row assembly and source verification, 2026-12-18

After [index admission](2026-12-18-cold-census.md), Watch still builds a
complete catalog on each new connection. Temporary release instrumentation
on Arch at 600fc6092 measured two warm restarts with 10,000 saved sessions.
Assembly took 518–545 ms. Reading and decoding the index pages took 49 ms,
source selection 98–99 ms, saved projection 111–120 ms, final enrichment
62–65 ms, page encoding 64–69 ms and packing 72–76 ms. The full catalog
then spent another 91–93 ms in final verification. These timers were removed.

Both source selection and final verification reopened the binding directory
and checked its path for every file. Watch now holds one directory for at
most 512 file checks. It reopens every leaf without following links and
checks the regular file's full native version each time. It verifies the
held directory against its path at a folder change, batch rollover and end
of pass. Selection, preview verification and final verification each start
fresh. No source version is reused across checks. The public listing,
canonical overlay, live recheck and publication fences retain their original
checks. A replacement directory fails the pass.

Rows with the same working folder now share one path resolution alongside
their existing Git metadata within each enrichment call. Live pane selection
still precedes the lookup. The next page resolves the folder again.

## Reproduction

Use release binaries on a shared Arch host, with at least 35 GB free on
tmpfs for the largest run. The reference here is Dev 5981 (600fc6092).

```sh
cargo build --locked --release --bin hgs
taskset -c 2-7 python3 -B scripts/bench/watch-git.py \
  --hgs target/release/hgs --compare-hgs "$REFERENCE_HGS" \
  --scratch-parent /tmp --rows 100000 10000 --startup-runs 2 --preview
taskset -c 2-7 python3 -B scripts/bench/watch-git.py \
  --hgs target/release/hgs --scratch-parent /tmp --rows 100 10000
```

The first command compares the reference, candidate, candidate and
reference on identical synthetic files, with 48 checkouts and 24 shell
jobs per record. Each trial starts with fresh listing indexes and a fresh
Git metadata cache, followed by one restart. Previously a short trial
could reuse the previous binary's 15-second Git cache. The reader now
checks an ordered digest of the keys, names, state, activity, phase,
canonical folders, Git roots, branches and metadata states across all
eight catalogs. Frame boundaries and observation times can vary.

Times start at Watch launch. They include the Python reader, with the
status digest computed as pages arrive after the first page timestamp.
Completion includes this additional work. These are local synthetic
measurements through Watch. They exclude the desktop relay and rendering.

## Results on Arch

An unrelated CPU workload started during the first series. First regular
page times for 100,000 warm rows were 6.77 and 10.97 s for the reference,
5.67 and 8.90 s for the candidate. At 10,000 rows the same series was
inconclusive. Warm times were 0.96–1.00 s and 0.87–1.31 s respectively,
and cold times were 2.54–2.63 s and 2.90–3.63 s. Verification alone was
consistently faster, from 101–107 to 45–64 ms for 10,000 rows and from
899–1,164 to 384–535 ms for 100,000 rows across cold and warm runs.

We ran the entire comparison again after the unrelated workload stopped.
Each range spans two trials in seconds. Admission includes any wait for
a cold index. The first regular page follows the complete proof.

| Sessions | Start | Build | Admission | Assembly | Verification | First page | Completion |
| ---: | :--- | :--- | ---: | ---: | ---: | ---: | ---: |
| 10,000 | cold | baseline | 0.999–1.000 | 0.734–0.739 | 0.093–0.094 | 1.869–1.870 | 2.019–2.026 |
| 10,000 | cold | candidate | 1.000 | 0.653–0.681 | 0.034–0.036 | 1.727–1.756 | 1.874–1.906 |
| 10,000 | warm | baseline | 0.001 | 0.503–0.506 | 0.085 | 0.624–0.629 | 0.767–0.782 |
| 10,000 | warm | candidate | 0.001 | 0.438–0.506 | 0.037 | 0.507–0.585 | 0.652–0.734 |
| 100,000 | cold | baseline | 10.743–10.843 | 5.224–5.741 | 0.913–1.080 | 17.412–18.335 | 18.912–20.232 |
| 100,000 | cold | candidate | 10.743–11.063 | 4.783–5.438 | 0.375–0.391 | 16.782–17.037 | 18.317–18.604 |
| 100,000 | warm | baseline | 0.001 | 4.985–6.066 | 0.890–0.945 | 6.322–7.622 | 7.842–9.157 |
| 100,000 | warm | candidate | 0.001 | 4.485–4.544 | 0.386–0.392 | 5.315–5.399 | 6.819–6.919 |

For 100,000 warm rows the first regular page arrived in 5.315–5.399 s
versus 6.322–7.622 s on Dev 5981. The candidate's earlier display-only
preview arrived in 47–53 ms warm and 411–412 ms cold. Peak Watch RSS was
751–753 MB versus 750 MB for the reference. All 32 catalogs across both
series passed the identity and status checks. With only two observations
per cell these ranges describe the runs, without a tail latency guarantee.

The separate Git check subscribed to 48 folders on each of 100 and 10,000
sessions. A staged change in one folder caused one additional status call,
zero walks and zero packed rows. It appeared after 0.85–0.87 s. Startup
changes leave that background refresh interval in place.
