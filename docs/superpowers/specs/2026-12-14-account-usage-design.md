# Account token usage

Desktop design, 2026-12-14. See the [shipped desktop scope](../../analytics.md#desktop-token-usage)
for current controls, privacy and limitations. The desktop supports
read-only reporting across configured computers, recorded profile IDs,
bounded local ledgers and worker-side grouping. Login generations,
comparisons and additional storage owners below remain proposals.

The [interactive example](../../../design/account-usage/index.html)
uses fictitious data and runs offline. No collection or protocol change is
enabled by this design.

### Try the example

Open the HTML file in a browser or [see the preview](../../../design/account-usage/preview.png).
The fixture has 36 accounts plus Unassigned, 32 projects and 360 sessions.
It opens on the **last 24 hours** ending 14 December 2026 at 14:20 UTC+03:00.
Use EN to switch from Russian to English.

1. All accounts records 2,523,632 tokens. Input has 465,967, Output 374,188,
   Cache read 1,572,116 and Cache write 111,361. Selecting Input keeps
   its 18.5% share visible. The 105,442 known reasoning tokens belong to Output.
2. Select the first hour, then group by Sessions. The worker-index session
   contributes 348,078 of 424,877 tokens. Clear the hour and open catalog-sync
   to see a single session spanning two accounts.
3. Try **Yesterday** for a visible 03:00 gap. Open the calendar, change the
   draft and press Escape. Try a seven-day view and select a day.
4. Search the [filter picker](../../../design/account-usage/filters.png)
   for a session, switch pages, select multiple items and review Selected.
   Search the table independently. Neither search changes the total.
5. The storage icon opens [Settings → Storage](../../../design/account-usage/storage.png).
   Try a shorter history or clear detail on Arch, then return to the chart.
   All changes exist only in the demo tab and reload restores the fixture.

The prototype uses two fixed time offsets and up to 30 days of sample data.
Comparisons, multi-day hourly windows, live session navigation, collection,
disk inventory and real deletion are outside this prototype.

## Product decision

Give **Analytics** a dedicated sidebar entry after **Accounts**. Open on
**All accounts**, **24 hours**, on this computer. The installed desktop
enables local collection by default and respects saved opt-outs.
Keep the existing limit and balance meters in Overview. An account's
**View usage** and a session inspector's **View in usage** open the same
page with visible filters. Manage local collection, retention and purge actions in **Settings → Storage**.
Daily reports share the Analytics page with Tokens.

The headline answers “How many tokens did Zerus observe in this period?”
It cannot answer how much an entire subscription consumed outside Zerus.
Display the exact recorded count, coverage, last refresh and the share that
can be assigned to accounts. Explain what's missing on the same screen.
Keep a visible sample size when comparing providers. A token is a provider's
reported unit. Model tokenizers, pricing and plan limits differ.

### A typical investigation

1. See totals and the ranked **Accounts** table. Compare Input, Output,
   Cache read and Cache write. A high token count alone says little about cost.
2. Select a day, then a peak hour. The interval narrows every result. The
   surrounding bars stay visible as context with the chosen interval marked.
   Switch the stack to **Sessions** to see who drove the spike.
3. Choose an account row to see its **Sessions** for exactly that interval.
   Open one row to see its share, project, computers, account splits and
   known reasoning tokens. Jump to the live session or archive only with a
   verified reference. Keep an unresolved row when the reference is gone.
4. Remove the hour, remove the account, or go Back. Restore the prior
   grouping, filters, scroll position and selection without losing the date.

### Controls and denominators

| Control | Effect |
| --- | --- |
| Date picker | Rolling 24 hours (default), today, yesterday, last 7 or 30 calendar days including today, or inclusive custom dates within retained detail. Always show zone and partial final bucket. |
| Granularity | Hours for one day, days for a wider range. Offer actual hourly bins across multiple days with bounded windows and day navigation. Never average 7 days into a single 24-hour curve by default. |
| Scope | One or more accounts, computers, providers, projects, models, sessions and supported producer types. Include explicit Unknown and archived sessions by default. Only offer dimensions the source can supply. |
| Token component | Select one or more disjoint components. Recompute amounts and shares. Preserve a visible “of all components” denominator. Reasoning is a nested detail of output when verified. |
| Color by | Components, accounts or sessions. Keep four largest series for the whole displayed interval, then Others. Keep series colors and membership stable across bars. The table still exposes every row. |
| Group by | Accounts, sessions, projects, computers, providers or models. Changing grouping, sorting or pages preserves every total. Search in a picker narrows options only. Applying a selection creates a removable chip. |
| Compare | Previous equivalent calendar range through the same elapsed local time. Reuse all dimensions and the same computers. Suppress change when coverage differs, history is missing or the denominator is zero. Show both ranges and counts. |

Values within a filter are OR, dimensions are AND. An empty selection means
all. Preserve incompatible choices visibly and explain an empty intersection.
Clearing the account picker removes the account constraint only. Reset clears all facets
and time focus, preserving dates and zone. Every group share uses the same
filtered total across **all** pages. Never use a subtotal of the visible top
rows. Use exact integers for totals, compact labels for axes and tooltips
with precise counts. Provide keyboard equivalents to bar and legend clicks,
text values independent of color and a list for small screens.

Explain observations using the data itself. For instance, “Build checks
accounted for 61% of the selected hour” should open that session. Show
“cache reads / input with known cache split” alongside the amount of input
without that split. Show how much output has a reasoning breakdown. Avoid
a generic efficiency score, inferred savings, or treating all automated
usage as waste. Later, add **trigger** only where an explicit structured
source identifies it. Do not parse private prompt text to infer intent.

### Shared calendar and stable layout

Use the Archive's anchored range panel as the common desktop date control.
The [existing Archive picker](../../../client/src/ui/sessions/ArchiveBar.tsx)
and [range helpers](../../../client/src/ui/sessions/archive-dates.ts) already
separate draft and applied values. Extract the shared view, positioning,
keyboard handling and validation when integrating the desktop screen.
Keep the Archive's All dates, local boundaries, saved values and presets.
Pass available presets, date bounds, zone control and range conversion
from each caller. Never reinterpret an existing Archive period identifier.

- A fixed-width calendar button opens a small interactive popover anchored
  below or above it, clamped to the viewport. It needs focusable dialog
  semantics. Apply commits once. Outside click, Escape and Cancel discard
  the draft and restore focus. Date edits select Custom. Quick buttons on
  the page apply immediately. Presets inside the panel edit only the draft.
- **24 hours** means the half-open interval ending at the pinned snapshot,
  split into 24 elapsed hours. Show exact times on hover or focus. Refresh
  advances the whole interval at once. Today and Yesterday use calendar
  boundaries in the chosen zone. Switching zones keeps rolling instants
  fixed and recomputes calendar ranges.
- Use **Input → Output → Cache read → Cache write** in filters, stacks,
  hover details, ring, legend, table and session detail. Keep a single
  color per component. Input excludes both cache components. Reasoning
  stays under Output and has no slice of its own.
- The ring retains the full component split for the selected entities and
  time. Selecting a subset dims excluded slices and keeps their original
  amounts and percentages as context. The center shows the subset total
  and its share of the full amount. All four segments sum to the full
  amount before rounding. Only the highlighted segments contribute to
  the headline, chart and table. The reasoning percentage uses the same
  full denominator. Report unknown detail via the information icon.
- Reserve the same slots for Back, calendar, filter strip, ring, five legend
  lines, chart and column headers through selection, empty and loading states.
  Keep the original table columns in place and dim excluded ones. Use
  width-based breakpoints only. Preserve focus and the scroll anchor.
  Keep instructions off the chart. Expose explanations through labelled
  information icons and accessible hover/focus details.

### Entity selection at scale

Use the same [machine labels](../../../client/src/ui/components/MachineLabel.tsx),
[project chips](../../../client/src/ui/components/ProjectLabel.tsx), and
[provider tiles and account marks](../../../client/src/ui/sessions/SessionCard.tsx)
in pickers, applied filters and breakdowns. Session rows pair the provider
logo and name with machine, project and historical account marks. Match
existing vivid preferences. Keep separate IDs for equal labels. Disambiguate
with computer and profile tags before selection.

One popover holds a facet rail with counts, search within the current
facet, a Selected toggle and a bounded multi-select list. Preserve draft
choices across searches, pages and facets. Clear affects one facet, Reset
all clears the draft, and only Apply changes the query. A long selection
collapses to the first mark and a count. Keep the table's search separate.
Use indexed lookup and cancellable, revision-bound pages in the application.
Resolve labels for visible rows only. A selection stores opaque IDs and
survives renames. Never materialize the full catalog as checkboxes.

## Counting contract

One admitted usage delta has a source computer, source epoch, native scope,
counter epoch or request identity, observation time, provider, producer,
optional verified dimensions and nullable components. Keep independent
flags for coverage, time precision, account attribution and component detail.
A known total can have incomplete attribution or breakdown.

- **Codex.** Use consecutive compatible cumulative observations in one native
  scope and counter epoch. The first is a baseline. Replay, a counter reset,
  a skipped interval, or a discontinuity must never add a lifetime total.
  Rebaseline after an untrusted boundary. For inclusive input of 1,000,
  cached input of 800, output of 200 and reasoning of 60, show **1,200**.
  The stack is 200 Input, 200 Output and 800 Cache read. Reasoning occupies
  60 of those 200 output tokens. Do not imply a separately observed cache
  write when none was supplied.
- **Claude.** Deduplicate by verified native request scope. Normalize
  exclusive input, cache read and cache creation before aggregating. With
  120 Input, 200 Output, 600 Cache read and 80 Cache write, show **1,000**. Preserve
  separate read and write values before the existing daily adapter folds
  them. A repeated report cannot create a second request.
- **Reconciliation.** Per observation, construct disjoint Input, Output,
  Cache read, Cache write, unresolved input and unclassified total
  residual only where the provider contract permits. A missing component is
  unknown. Never infer Input from an absent cache counter. If only a
  total is trustworthy, put it in Unclassified. If only disjoint components
  are known, count those as a lower bound and flag partial. Quarantine
  contradictions such as cached input exceeding inclusive input. Avoid
  subtracting counters whose baselines cover different intervals. A measured
  zero, an unsupported value and no observations need distinct display.
- **Time.** Use the authoritative observation or request completion time.
  A cumulative delta crossing an hour is recorded at its later observation,
  with that convention in the tooltip. Never spread a delta evenly across
  idle hours. Convert calendar boundaries to half-open UTC intervals on the
  viewer, using one named zone for all computers. Handle 23/25-hour days,
  repeated-hour offset labels, fractional offsets and partial current hours.
  Keep UTC minute resolution for observed counts so zone changes never
  require splitting an already aggregated UTC hour. Mark any unavailable
  finer detail explicitly.
- **Account.** Attach a machine-local opaque profile generation at event
  time, with proof of the active binding. A profile reused for a different
  login starts a new generation. Require a proven boundary for a handoff.
  If a valid delta crosses an ambiguous account switch, count it once under
  Unassigned. Do not reassign history to the current login. A verified old
  identity with a missing label remains a separate retired account.
  Consolidate distinct profiles across machines only with verified matching
  provider, account and organization identity. Names, marks and emails alone
  cannot establish a historical match. Otherwise display separate profiles
  with computer labels. Counting requests and choosing one quota snapshot
  are different operations.
- **Sessions.** Use stable source-scoped session identity through renames and
  resumes. A session can have rows under two accounts. Count it once in the
  overall distinct session count. Keep independent child usage separate.
  A tree view may roll up each descendant once. Do not sum parent rollups
  with leaves. Ignore inherited history on forks, copied logs and replays.
  Require authoritative source ownership or mark ambiguous copies excluded.
  Deduplicate routes by stable computer UUID before adding unique work.

For a fixed query and revision, the sum of selected buckets, the sum of
group rows including unknowns and the sum of disjoint components must equal
the headline. With the two examples above the headline is **2,200**. With
the second request unassigned, known account attribution is **1,200 / 2,200**
and the total stays **2,200**. This fraction measures attribution of recorded
tokens only. No percentage can infer unobserved work.

## What Zerus can support today

Reviewed against main `9b4cd8f31`. See [Private analytics](../../analytics.md).

| Existing source | Safe use and missing evidence |
| --- | --- |
| [Private analytics producer](../../../src/analytics/native.rs) and [store](../../../src/analytics/store.rs) | Per computer. Partial Codex and Claude usage, with baselines and request handling. Schema 1 groups by UTC day, provider and producer, combines cache values and omits account and session identities. No historical hourly or account split can be recovered from it. |
| [Session inspector](../../../src/state/usage.rs) | Native counters for several providers are useful for spot checks. Lifetime snapshots cannot locate usage inside a range. Never walk every session inspector to build this page. |
| [DeepSeek local usage](../../../src/accounts/deepseek_usage.rs) and [balance journal](../../../src/accounts/deepseek_spend.rs) | The existing 31-day local model/day projection and balance changes have different scopes. Retain them in Overview. Do not add them to hourly observations or infer tokens from spending. |
| [Accounts catalog](../../../client/core/src/views/accounts.rs) | Reuse authorized display labels and marks. Current profile grouping can fall back to email and chooses one quota snapshot. Historical attribution needs its own proof. |

### Coverage and privacy

Keep the existing daily contract and its privacy promises intact. The
installed desktop initializes local detail and daily counters at startup
when no opt-out or saved detail policy exists. Collection starts at that
boundary. No automatic history import or new side effects on page open.
No changes to mobile, the relay or schema 1 exports.

Use local, keyed, domain-separated opaque references scoped to the source
epoch. Resolve labels against already authorized catalogs on the viewer.
Store no prompts, replies, filenames, account names, addresses, API keys or
raw native identities. Detail across SSH requires a separate capability,
permission and privacy review. Use bounded aggregate rows and opaque
references only. Keep remote reads disabled until that boundary is verified.
No raw event dump, default export or analytics upload. Disable closes pending
baselines. Purge clears linked facts, indexes, label mappings, dedup records
and cached views. Never repopulate from pre-purge data.

Show fresh sources included, last observation, oldest available detail,
unassigned count, component gaps and excluded computers with reasons.
Replace stale snapshots on refresh and discard stale responses after a
filter change, reset or purge. Exclude stale computers from desktop totals.
Daily-only sources remain separately viewable. Never mix them into detailed
totals. Mark a known gap on the affected interval even when another source
reported usage. Future time is blank. A fully disabled setup offers a link
to Settings. A supported empty interval reads “No observations”. Filtered
empty results offer Reset. Partial data never silently becomes zero.

## Storage and maintenance

**Settings → Storage** is a local inventory and policy view. The computer
label is part of every review. List only measured categories in the total.
Track logical records separately from allocated file bytes. A pending
inventory is unknown. Show its last refresh and any protected or skipped
bytes. Get sizes from each owning subsystem's index in background batches.
Opening Settings must never walk every worktree, provider log or file.

| Category | Proposed policy | Eligible data |
| --- | --- | --- |
| Downloaded copies | Existing Never clear default, optional size limit | Use the [download cache owner](../../../client/core/src/download_cache.rs) and its existing least-recently-used policy. Preserve manual, edited, moved, unverified, in-flight and recently used copies. |
| Preview cache | 256 MiB example cap | Only indexed, regenerable thumbnails after active references release. Never remove the original. |
| Diagnostic history | 7 days or 64 MiB | Only closed Zerus diagnostic segments. Exclude active logs, native logs, audit and recovery journals. |
| Hourly usage and session detail | Enabled on first installed desktop startup unless opted out, 14 days initially, 1–1,024 MiB (default 64) | Expire oldest complete partitions and mark the first usable boundary. Clearing detail leaves daily summaries intact. The demo shows the optional 30-day policy. |
| Private analytics | Existing 1–90 UTC days, default 90. Shared 1,152 MiB database page cap. | Show daily and shared metadata bytes separately from detail. Full purge includes detail. Never count the same bytes twice. |

These are proposed controls. Route existing [Files](../../../client/src/ui/screens/settings/Files.tsx)
and [Private analytics](../../../client/src/ui/screens/settings/Analytics.tsx)
settings through one policy owner per category. Show a new category only
when its owner can enumerate and verify eligible records. Speech statistics
have a separate owner. Native conversation history, archives, attachments,
drafts, credentials, worktrees, delivery receipts and security records are
protected. Clearing cached data must never clear a conversation or invalidate
replay protection. A user who wants to manage original history should go
to the owning history view and review the exact items separately.

1. **Review.** Before enabling deletion, tightening a rule or clearing a
   category, obtain a fresh local preview with policy revision, source epoch,
   affected categories, cutoff, estimated reclaimable bytes and protected
   count. Lowering daily retention clamps detail too. Show both effects.
   Never offer a global irreversible “clear everything” action.
2. **Confirm.** Bind consent to that computer, policy and preview. Reject
   stale epochs and recheck ownership, leases and edits before each batch.
   If file identity changed, skip it. Resolve unknown outcomes by reading
   status. Never replay a destructive request on timeout.
3. **Maintain.** Apply age and size independently. Either constraint can
   expire data. Use bounded oldest-first batches with a low-water mark,
   pause under foreground pressure and resume after interruption. A blocked
   eviction reports over-limit usage. Show actual freed bytes after cleanup.
   SQLite free pages can be reusable while file size stays constant.
   Do not run full compaction on an interactive path.

### Isolating the main application

- Feed a dedicated low-priority worker with numeric metadata from reviewed
  producers. Use a bounded queue and nonblocking admission. No new native
  log scans, locks or synchronous storage calls in session rendering,
  launch, delivery, list refresh, account polling or status processing.
  On saturation, record a gap, invalidate the affected baseline and resume
  from a verified boundary. Never block ordinary work to rescue statistics.
- Use sparse minute increments keyed by time and compact dimension IDs.
  Maintain small time and account rollups for the common summary. Index
  session and account drill-down by identity and time. Avoid a precomputed
  cross-product of dimensions. Commit increments, deduplication, cursor and
  revision atomically. Keep private detail behind its own consent boundary.
  Count indexes and rollups against the detail allowance. Reserve headroom
  for existing aggregates and deduplication. The configured detail allowance sits
  inside the shared budget. Never evict replay guards to make room.
  Bound transient transaction files separately and test a full disk.
- Start with one writer and one cancellable query per source. Yield between
  batches, prioritize ingestion over cleanup, coalesce rapid filter changes
  and stop refreshing hidden views. Read only the pinned aggregates and the
  visible page. Drop superseded responses before decoding large payloads.
  Limit cached pages by bytes and revision. A purge rotates the applicable
  epoch, clears queued observations and invalidates reader snapshots.
- Compare collection off, collection on, open dashboard and concurrent cleanup
  on the same fixtures. Include a stalled writer, low disk, a slow remote,
  100k registered sessions and sustained bursts during navigation. Track
  foreground input-to-frame and status-to-frame p95/p99, CPU, peak RSS,
  bytes written, queue depth, missed samples and pause time. Treat any
  repeatable foreground regression as a release blocker. The in-memory
  prototype tests presentation only.

### Delivery and acceptance

1. **Prove the counters locally.** Local Codex and Claude adapters, fixed
   fixtures and replay tests before drawing a graph. Start with detail for
   up to 14 days or the shorter configured retention. Use sparse minute
   aggregates and indexed time, account and session queries updated with
   deduplication in one transaction. Respect the existing analytics storage
   quota and bounded cleanup. Surface pressure as coverage loss. Extend to
   30 days only after measuring capacity. Keep longer daily history separate.
2. **Ship a desktop slice.** All accounts on the local computer, range,
   hours, account and session drill-down, category filters and coverage
   panel together. Reuse one pinned revision for all projections. Include
   keyboard navigation, localization, compact widths and explicit unknowns.
3. **Qualify fleet reads and other adapters.** Merge one accepted snapshot
   per computer using epoch and revision guards. For global ranks, page a
   consistent merge or request exact counts for candidate keys with a proven
   bound. Never present the sum of per-host top tens as the global top ten.
   Add projects, models, source-specific triggers and comparisons only as
   their bindings and coverage can be verified.

Proposed desktop gates, still unmeasured. Test at 50k and 100k registered
sessions with sparse and busy histories plus live updates. No analytics I/O
on session-list refresh, per-session polling, or full log reads on open.
Bound pages to 50 rows, time bins to 168 per request and responses to
1 MiB. Use background queries with cancellation, stable sort ties, bounded
caches and revision-pinned cursors. Reject an expired cursor and refresh the
whole result. Target warm local filter-to-paint p95 below 200 ms, first
useful local screen below 1 s and no analytics UI task above 50 ms on Arch
and Mac. Measure ingestion overhead on ordinary sessions too.

Acceptance fixtures include replay, out-of-order counters, same timestamp,
account switch, rename, archived rows, child/fork overlap, missing components,
DST transitions, fractional offsets, disabled collection, offline machines,
duplicate routes, quota exhaustion, purge during paging and late replies.
Use both worked examples as conservation checks after every filter and
grouping change. The prototype demonstrates the interaction with synthetic
data, two fixed offsets and up to 30 days. It does not validate these gates.
