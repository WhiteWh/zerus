# Z.ai GLM Coding Plan usage design

Date: 2026-12-11, revised the same day after two independent reviews. Approved
by the owner on 2026-12-12 with its calls; implementation had not started
then. Research reports: Zerus tasks `zerus/T-w3y2t7` (options) and
`zerus/T-11bw4q` (harness).

## Goal

Show the GLM Coding Plan's live limits in Zerus for sessions that spend that
plan, whichever harness runs them. Today a Claude account pointed at Z.ai
reports "limits n/a", because account inspection only knows Anthropic's usage
endpoint, and OpenCode sessions report that usage is not available. The person
sees the plan's two windows (5 hours and one week) in the session footer and in
Accounts, with the meters, pace forecast and limit chip that Claude, Codex and
Kimi already use.

## Owner direction (2026-12-11)

- "I want to see the Z.ai subscription limits in Zerus", for non-native
  harnesses too.
- Chosen approach: poll Z.ai by the plan key ("давай делать опрос по ключу").
- Keys for this live in a store Zerus owns, built to be reused: "давай делать
  хранилище в зерусе, еще пригодится точно".
- Keys are managed from Zerus: "это как раз будет проще менеджить из зеруса".
- A native harness is a separate want: the owner wants to run GLM through
  ZCode in Zerus for its tooling. That is its own deliverable. It does not
  change this design: a ZCode session binds to the plan like any other harness.

Everything under "Calls" below was the author's call, proposed with its
reason. The owner approved them with this document on 2026-12-12 ("давай,
делай дальше").

## Current state

- `hgs account inspect ID [--session NAME] [--refresh]` finds the account of a
  session through `state::account_context`, inspects it per provider, caches
  the public result in `account-status/` under the account and writes it back.
  The session footer and Accounts read it; `account ls` projects the cache and
  never contacts a provider.
- Claude inspection calls Anthropic's OAuth usage endpoint. An account without
  an Anthropic identity returns `status: unavailable`, which is what both Z.ai
  accounts on the owner's computer show today. The two carry different keys.
- OpenCode inspection returns `status: configured` and the reason "OpenCode
  uses its native inference-provider configuration; quota inspection is not
  available". Zerus reads OpenCode's model catalog without credentials, so it
  knows a session's model provider (`zai-coding-plan`) but never its key. A
  session row for OpenCode already carries `model_provider`.
- `claude_usage.rs` is the shared quota cache for Claude: one request per key,
  a lock that spans the request, a five-minute fresh interval, a 60-second
  failure retry, a 300-second reservation before each request, `Retry-After`
  on 429, at most 256 entries and eviction of expired entries only.
- `account set-key native-dsh --json` with the key on stdin, the Accounts
  dialog's API-key variant and the GUI core's `set_key` are the existing path
  for a key the person enters in the GUI. Zerus holds no provider key of its
  own today: that key is written into DeepSeek's native configuration.
- The mobile connector runs `hgs account inspect ID` for listed accounts and
  forwards an allowlist of display fields: identity (name, email, organization,
  plan, auth method, account ID), known `source` values and quota windows.
- The session footer keeps its last good reply when an inspection answers
  `status: unavailable` (`SessionUsageState::finish` in
  `client/core/src/views/session_usage.rs`). It replaces it for a changed
  Claude identity only, and that test needs a non-empty email. Accounts, New
  session and phones drop old data when `auth_revision` changes instead.

## Verified Z.ai behavior (2026-12-11)

Observed with the owner's plan key unless marked otherwise.

- `GET https://api.z.ai/api/monitor/usage/quota/limit` answers in about 0.5 s
  with `code` 200, `success` true and `data.level` (`lite`, `pro`, `max`) and
  `data.limits[]`. The China host `https://open.bigmodel.cn` is documented in
  ZCode's repository with the same path and reply shape; it was not probed.
- Rows are identified by `type`, `unit` and `number`, not by position:
  `CREDIT_LIMIT` with unit 3 and number 5 is the 5-hour pool; `CREDIT_LIMIT`
  with unit 6 and number 1 is the weekly pool and may be absent. Each carried
  `usage` (the pool size), `currentValue` (used), `remaining`, `percentage`
  (the used share, floored) and `nextResetTime` (epoch milliseconds, optional).
  Legacy plans report `TOKENS_LIMIT` rows with `percentage` only. A monthly MCP
  pool arrives as `TIME_LIMIT`.
- The header is `Authorization: <key>` without `Bearer`, as ZCode's desktop host
  and Z.ai's official Claude Code plugin (`zai-org/zai-coding-plugins`) send
  it. `Bearer` was also accepted by `api.z.ai` on that day; ZCode's contract
  document says it fails on the China host.
- Failures can arrive with HTTP 200: `code` 1001 without a key, `code` 500 with
  the message that the user has no coding plan.
- ZCode's desktop host refreshes at most once a minute, with 30, 60, 120 and
  300 s error backoff and a 15 s timeout. Z.ai's official plugin reads
  `ANTHROPIC_BASE_URL` and `ANTHROPIC_AUTH_TOKEN`, calls the same endpoint once
  and stops.
- Officially: one quota is shared by every supported tool; Lite, Pro and Max
  allow 2,000, 12,000 and 28,000 credits per 5 hours and 10,000, 60,000 and
  140,000 per week. The endpoint is absent from the public API reference, so it
  carries no stability guarantee. The subscription terms restrict spending the
  quota to supported tools and say nothing about reading one's own usage.

## Goals

1. A session that spends the GLM Coding Plan shows both live windows in its
   footer, on any harness, and the plan itself appears in Accounts.
2. One quota request per key per interval, however many sessions, accounts or
   GUI clients use that key.
3. Claude accounts use the key they already carry; nothing to configure.
4. Other harnesses use a key saved once in Zerus, from Zerus.
5. A changed or removed key never shows the previous plan's windows.
6. When Z.ai changes or withdraws the endpoint, the last good windows stay
   with the existing "unavailable" and "rate limited" states and sessions are
   not affected.
7. The store and its management are built to hold other vendors' keys later
   without a new place to manage them.

## Non-goals

- Estimating credits from transcripts, or a local metering proxy.
- Managing OpenCode providers or credentials; reading OpenCode's key.
- Spending quota with a stored key, or handing it to a harness.
- Copying a stored key to another computer.
- Team plans (they need organization and project headers), usage history and
  the monthly MCP pool.
- In-band recovery from Z.ai's 429 code 1308: a separate task in review
  (`zerus/T-nvdlmb`).
- Changing what a session does at the limit. This design only displays.
- Showing subscriptions on phones. The connector ignores the new data.

## Anti-goals

- The key in argv, logs, caches, GUI payloads, the connector projection or any
  host other than the Z.ai monitor host.
- A quota request more often than the Claude cache allows, or one started by an
  account-list read.
- Treating a Z.ai failure as a sign-out or as a reason to touch credentials.

## Constraints

- Keep `hgs` commands, `HGS_*` variables and paths compatible; new commands,
  fields and directories are additive.
- Existing secret hygiene: curl reads its configuration from stdin, cached and
  key files are private regular files, links and special files are refused.
- The connector allowlist and API v1 stay as they are.
- The desktop UI never separates values with dots
  (`scripts/check-ui-separators.py`), and removing a key is a destructive
  action that needs explicit confirmation.

## Approaches

- **A. Poll the quota endpoint by plan key (chosen).** Exact, shared by every
  harness and machine, and it fits the existing window model without a UI
  model change. It depends on an undocumented endpoint, so it needs the
  degradation in goal 6.
- **B. Estimate credits from local transcripts by the published formula.**
  Shows one session's share, but only an estimate: other machines, tools and
  promotions are invisible. Possible later addition; never a replacement.
- **C. A local metering proxy.** Sees everything that passes through it, but
  every harness must be reconfigured and the work is large. Not taken.
- **D. Read the reset time from the in-band 429.** Cheap and immediate once the
  limit is hit, silent before. It complements A through the separate recovery
  task; it does not show limits.

## Design

### Calls

1. **Claude accounts are recognized by their own settings; other harnesses use
   a key from the Zerus store.** Zerus already keeps the Claude account's
   `settings.json`, and Z.ai's own plugin reads the same two variables.
   OpenCode's key stays in OpenCode's store, as the OpenCode providers design
   decides.
2. **A stored key belongs to a subscription, not to a harness.** One quota is
   shared by every tool, so the person saves it once and each harness binds to
   it. A key per harness would mean saving the same key again.
3. **Subscriptions are their own list in Accounts, next to the agent
   accounts.** They are not agent accounts: nothing launches with them, so they
   must not appear in the account picker, defaults or teams. A separate list
   is also where the next vendor goes.
4. **The store has a purpose and an id.** The first purpose is usage. Another
   purpose later needs a new directory, not a new store.
5. **The China host is left out of this delivery.** It is documented but was
   not probed; it is one more row in the source table once it is verified.
6. **Two deliveries.** The Claude part is small and independent of the store.
7. **A reply says which plan credential it describes.** The footer keeps an
   unavailable reply's predecessor, so without a marker a removed or replaced
   key would leave the old plan's windows in the footer. A non-secret
   fingerprint lets the GUI core tell "same plan, failed refresh" from
   "another plan, or none".
8. **The account's settings decide what a Claude account spends.** When a
   profile carries a Z.ai base URL and token, its sessions spend the Z.ai plan
   whatever else Claude reports about a claude.ai sign-in.

### Shared quota cache

A new module beside `claude_usage.rs` owns the Z.ai snapshot, with the same
structure: `account-status/zai-usage.json` and a lock file, both private
regular files; the lock spans the request; the same intervals, 429 handling,
entry limit and eviction. The cache key is the SHA-256 of
`["zai-usage-v1", host, SHA-256(key)]`, so every session, account or
subscription with one key shares a snapshot and another key or host never
inherits it. The key itself is not stored there.

### Request

- `GET https://api.z.ai/api/monitor/usage/quota/limit`. The host comes from the
  source table and never from text a person or a tool supplies.
- Headers: `Authorization: <key>` without `Bearer`, and
  `Accept-Language: en-US,en` so a detail reads in English.
- curl as Claude inspection runs it: configuration on stdin, `--proto =https`,
  a 3 s connect and 6 s total limit, a 1 MiB body cap, no redirects. The
  response body and headers are never logged or cached beyond the fields
  below.

### Reply to windows

- Success is HTTP 200 with `code` 200, `success` true and an array `limits`.
  Anything else is a failure; a bounded detail (at most 160 characters, no
  control characters) is kept for the two known body codes.
- A row becomes the window `five_hour` (300 minutes) when its `unit` is 3 and
  its `number` is 5, and `seven_day` (10080 minutes) when its `unit` is 6 and
  its `number` is 1, for types `CREDIT_LIMIT` and `TOKENS_LIMIT`. Rows are
  never taken by position. A missing weekly row leaves one window.
- `used_percent` is 100 × `currentValue` ÷ `usage` when both are finite,
  non-negative and `usage` is at least `currentValue`; otherwise the row's
  `percentage`. `resets_at` is `nextResetTime` in Unix seconds when present.
- `identity.plan` is "GLM Coding Plan" followed by `Lite`, `Pro` or `Max` for
  a known `level`, and "GLM Coding Plan" otherwise.
- No other field of the reply is kept. HTTP 429 keeps the last windows with
  `Retry-After` and the 60-second floor the Claude cache applies.

### The binding marker

The field `usage_binding` on an inspection reply has three states.

- An object, `{"source": "zai", "credential": "<16 hex characters>"}`: the
  reply describes that plan credential. `credential` is the start of the
  SHA-256 of the key, a fingerprint and not the key, and the same value the
  shared cache key is built from. It is there whatever the usage status: an
  unavailable or rate-limited reply for the same plan carries it too, so a
  failed refresh is told apart from a changed plan.
- Absent: the reply is about no plan. A session that was determined to run on
  another provider answers this way.
- `null`, with `status: "unavailable"`: the binding could not be determined.
  The service that knows the session's provider did not answer.

The GUI core keeps the marker with the footer's retained reply and needs no
change in what it sends to the frontend. In `SessionUsageState::finish`, a
reply replaces the retained one when the retained reply has a marker and the
new reply carries a different marker or leaves the field out, even if the new
reply is unavailable. A reply whose marker is `null` is a failed refresh and
leaves the retained reply as it is. Every other case keeps today's rule.

### Claude accounts on Z.ai (delivery 1)

- Claude inspection reads `settings.json` in the account's home, takes
  `env.ANTHROPIC_BASE_URL` and `env.ANTHROPIC_AUTH_TOKEN`, or
  `env.ANTHROPIC_API_KEY`. When the URL's host is `api.z.ai` and the token is
  non-empty, at most 4096 bytes and free of whitespace and control characters,
  the inspection adds the plan usage from the shared cache and the marker.
- The branch runs before the returns that depend on Claude's own sign-in,
  and it wins over a claude.ai OAuth identity in the same profile: Claude
  reports what it reports, and the settings say what the sessions spend.
- `source` stays "Claude Code" and `auth_status` stays what Claude reports,
  including "signed_out" when Claude says so. `status` describes the plan
  usage, as it describes the quota for every other provider. The plan tier is
  what `identity.plan` says. The connector forwards both already.
- Plan usage never makes an account signed in. `member()` in the GUI core
  derives `signed_in` from `status` being `ok`; for a reply that carries a
  marker it follows `auth_status` alone, and the row's sign-in state and text
  come from `auth_status` as before. The Teams member picker and the launch
  writer then keep agreeing, as they do today.
- The account-status signature of a Claude profile additionally hashes the
  host and the SHA-256 of the token, so a replaced key discards the cached
  windows at once.
- Only the account's own `settings.json` is read. A project-level override of
  the base URL or the token is not detected; such an account shows what its
  account settings say.

### The key store (delivery 2)

- A private directory `keys` in the `hgs` configuration directory, with one
  directory per purpose. The first is `keys/usage/`, holding one private JSON
  file per source: `zai.json` with `{"api_key": "…", "label": "…"}`. The label
  is a name the person chooses, to tell keys apart; it replaces any part of
  the key in the interface.
- Files are written atomically as private regular files and read with the
  same refusal of links, special files and non-private files that the account
  cache uses. A file is at most 8 KiB.
- The store is per computer. It is not part of a profile home, so account
  export and copy never include it, and the connector projection does not
  include it.
- Code reaches it through one module with set, get, remove and list for a
  purpose, and a SHA-256 fingerprint for cache keys. Nothing else reads the
  directory.
- A source table names each source once: its id, display name, host, the
  reply parser and the OpenCode provider IDs that bind to it. Delivery 2 has
  one row, `zai`: "Z.ai GLM Coding Plan", `api.z.ai`, `zai-coding-plan`.

### Commands (delivery 2)

- `hgs account usage-key set zai --json [--revision R]` reads
  `{"api_key": "…", "label": "…"}` from a stdin that is not a terminal, as
  `set-key` does. It validates the key's shape and the label, makes one quota
  request and stores the file only when that request returns usage; a key
  without a plan is refused with that reason.
- `hgs account usage-key rm zai --revision R` removes the file. Its cached
  snapshot is not served again, because the signature below changes.
- Both take the catalog revision the other account edits take and print the
  account listing.
- `hgs account ls` adds a top-level `subscriptions` array with one row per
  source in the table: `id`, `name`, `host`, `key_saved`, `label` when saved,
  `usage_binding` when saved (amended on 2026-12-12 while delivery 2 ran), and
  `usage` with the public snapshot from the shared cache when one exists
  for the saved key. It makes no request, like the rest of the listing.
  `usage_binding` is the saved key's marker, the same object as on an
  inspection reply and there whatever the usage status and whether or not a
  snapshot is cached; the snapshot inside `usage` keeps its own. A replaced
  key has no snapshot until its first read, so only this field lets the GUI
  core see the new key at once and drop the previous key's windows.
- `hgs account inspect --usage-key zai [--refresh]` returns that source's
  usage through the shared cache, as `{"id", "kind": "subscription", "name",
  "source": "Z.ai", "status", "windows", "identity", "checked_at",
  "attempted_at", "retry_at", "usage_binding"}`. It excludes the other
  `inspect` arguments.

### Binding a session to a subscription (delivery 2)

- An OpenCode session's model provider selects the source through the source
  table: `zai-coding-plan` maps to `zai`; any other provider maps to none.
- `account_context` for an OpenCode session adds `usage_source` when the
  session's current model provider maps to a source that has a saved key. It
  reads the session through the read-only service call the other OpenCode
  readers use and never starts the service. The service is often not running
  while a session is idle, and the plan does not depend on it. So when the
  service does not answer, the inspection answers `status: "unavailable"`
  with a `null` marker: the footer keeps its last values and says the update
  failed.
- When the service answers and the session is bound, the inspection returns
  the subscription's usage with `source` "OpenCode", the plan in
  `identity.plan`, the windows, the status and the marker. A session on
  another provider keeps today's reply, which replaces the plan in the
  footer, so a session on an unrelated model never shows it.
- That reply is cached under a key that includes the source. It never lands in
  the OpenCode account's own entry, so the OpenCode card keeps saying
  "Configured" and its row state does not follow Z.ai's health.
- The signature of the subscription's cached snapshot includes the source and
  the SHA-256 of the key, so a replaced or removed key discards the previous
  windows.

### GUI (delivery 2)

- The session footer and the existing usage panel need no new view: the
  windows and the plan arrive through the same projection. Outside the
  Subscriptions block the GUI core changes by two rules: the retention rule
  under "The binding marker" and the sign-in rule under "Claude accounts on
  Z.ai".
- Accounts gets a **Subscriptions** block beside the agent accounts of each
  computer. It shows one row per source from `account ls`: the plan name and
  the person's label, the plan tier, the meters from the cached usage, and
  the key state (amended on 2026-12-12 while delivery 2 ran: the row's title
  is the person's label, or the plan's name without one, and the plan tier
  is its own line under it, since with one source the plan's name never
  differs). A row without a key offers **Add key**; (amended on 2026-12-12 at
  the owner's direction, "show only what exists and is configured": a plan
  source without a key adds no row; **Add key** is a button in the pane's
  header, offered while a filtered machine's plan source has none) a row with
  one offers **Replace**, **Remove** and the usual Refresh usage. The
  five-minute refresh runs `account inspect --usage-key ID --refresh` through
  the existing usage slots.
- A row's state is its own: no key, or the usage status. A failed or
  rate-limited refresh keeps the last windows and says so in the row's own
  words; the sign-in texts of agent accounts do not apply. When a replaced
  key changes the marker, the row drops its old windows first.
- Add and Replace open the existing API-key dialog in a new variant, "Z.ai
  Coding Plan key on <machine>", with an optional name and a password field:
  "Sessions that use the Z.ai Coding Plan show its limits. The key stays on
  this computer and is not given to any agent." Remove asks for confirmation.
- The key travels from the dialog to the `hgs` child's stdin only, as the
  DeepSeek key does, through a GUI core call beside `set_key`.
- An edit is pinned to the row as the dialog opened it (added on 2026-12-12
  while delivery 2 ran): the saved key's marker as the dialog opened it, and
  before the key reaches a child the fresh listing must carry that same
  marker for a Replace or a Remove, and no saved key for an Add. A key
  replaced from a terminal or by another Zerus in between is refused as
  changed, never overwritten or removed unseen.
- Phones stay read-only and unchanged.

## Delivery

1. **Delivery 1, small:** the shared cache, the request and reply rules, the
   Claude account branch with its signature and the binding marker, and in
   the GUI core the footer's retention rule and the sign-in rule. CLI, GUI
   core and tests.
2. **Delivery 2, medium:** the key store, the source table, the commands and
   the `subscriptions` listing, the OpenCode binding, the Subscriptions block
   with its dialog, and the GUI core calls.

## Verification

- A loopback stand-in serves the endpoint to unit tests, through the same
  pattern as Claude and Kimi inspection. Cases: credit rows; a legacy reply
  with `percentage` only; a missing weekly row; rows in another order;
  HTTP 200 with code 500 and code 1001; 429 with and without `Retry-After`;
  an oversized body; a non-JSON body.
- The stand-in sees `Authorization` without `Bearer`, and the key appears in
  no child argv, cache file, listing or command output.
- Two Claude accounts with one key, and a Claude account plus a saved
  subscription with that key, share a snapshot and make one request; a
  different key or host makes another; cooldowns and eviction follow the
  Claude cache's tests.
- A Claude account on another base URL never calls the endpoint; a changed
  token changes the signature; a token with whitespace or a control character
  is refused without a request.
- The branch also runs when Claude reports signed out, when `auth status`
  cannot run, and beside a claude.ai OAuth identity; `auth_status` still says
  what Claude said in each case.
- A Claude account on the plan with `auth_status: "signed_out"` and plan
  usage `ok` does not count as signed in in `member()`, while its meters show
  the plan. A Claude account on the plan that Claude reports signed in counts
  as signed in as before.
- The marker is absent from every reply that is about no plan, is the same
  for an unavailable reply as for a good one, is `null` only on an
  unavailable reply, and holds the fingerprint start, never the key.
- The footer in the GUI core: an unavailable reply with the same marker keeps
  the old windows; a reply with another marker, or without the field, replaces
  them, even when unavailable; a reply with a `null` marker keeps the retained
  reply and marks the refresh failed; a reply without a predecessor that had a
  marker keeps today's rule; a changed Claude identity still replaces as
  before.
- OpenCode with a service that does not answer answers `unavailable` with a
  `null` marker.
- The store: a private regular file after `set`; a link, a special file or a
  non-private file is refused; an oversized file is refused; `rm` leaves no
  file and the listing no longer shows a key.
- `usage-key set` refuses a terminal stdin, a malformed key, an invalid label,
  a revision mismatch and a key Z.ai answers "no plan" for, and leaves no file
  behind; `set`, `rm`, `ls` and `inspect` print no key.
- `account ls` makes no request and lists `zai` with and without a key.
- OpenCode, against the stand-in the adapter's tests already use: the provider
  mapping; a session on a plan provider without a saved key; a session on
  another provider; the reply never reaching the OpenCode account's cache
  entry; the OpenCode account-level reply unchanged.
- GUI core: `subscriptions` projects into rows; the block calls `hgs` with
  the key on stdin; `inspect --usage-key` projects into `Usage`; the
  separator check passes; Remove cannot fire without its confirmation.
- The connector's projection is unchanged; a test shows `subscriptions` and
  the key are not forwarded.

## Documentation

- `docs/reference.md`, account inspection: a paragraph on Coding Plan usage
  for Claude accounts, the cache and its failure states.
- `docs/reference.md`, accounts: the key store, where it lives, the
  `usage-key` commands, `inspect --usage-key` and the Subscriptions block.
- `docs/mobile-architecture.md`: the listing's `subscriptions` array and that
  neither it nor a key passes the connector.

## Risks

- **The endpoint is undocumented.** It may change. Zerus then shows the last
  windows with the existing failure states, and nothing else depends on it.
- **Subscription terms.** Zerus reads the person's own usage with the person's
  own key from Z.ai's own host, as Z.ai's official plugin does, at most once
  per minute per key. Zerus does not spend quota through this path.
- **A saved key can differ from the one OpenCode uses.** The row shows the
  person's own label and the plan tier; Zerus cannot compare the two without
  reading OpenCode's store.
- **A new place that holds secrets.** The store is limited to usage keys by
  its purpose directory, and the anti-goals above keep it out of every other
  path.

## Owner confirmation

The owner approved the whole document on 2026-12-12, including the two points
that were asked about explicitly:

1. Subscriptions are their own list in Accounts (call 3), not a row on the
   OpenCode card. This follows from reusing the store for other vendors.
2. A saved key gets a name the person chooses, and no part of the key is
   shown.

## Left to the builder

Module, function, command argument and field names inside the shapes above;
error and detail texts; test names; the block's placement and strings in each
interface language; whether the stand-in seam is shared with the Claude or
the Kimi tests; and how the usage slots schedule subscription rows.

## Follow-ups, not in this design

- Other vendors' coding plans as new rows of the source table.
- The China host, once verified.
- Subscriptions on phones.
- Copying a saved key to another computer.
- The monthly MCP pool and usage history; team plans.
- A hint when an OpenCode session uses a plan provider without a saved key.
- The same binding for Codex and for a ZCode harness.
