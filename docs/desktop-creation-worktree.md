# Service-owned creation worktree

The second creation effect owned by the desktop actor is the local
worktree checkout that the native creation reducer requests after its catalog
step. It follows the [creation clone](desktop-creation-clone.md) leaf. Its own
kind, binding, ledger and result stay separate from clone and from task-start
reconciliation. G1 agreed this per-kind split on 2026-11-03.

## Current state

The closed `CreationWorktree` frontend request and its wire types live in
`client/core/src/desktop/creation_worktree.rs`. As for clone, native Service
mode and the exact configuration authenticate it. Generic `into_request`
refuses it, and it has its own ordering lane. On Linux, macOS and Windows the service advertises
`Desktop creation worktree ABI: desktop-creation-worktree-v1`, and the
admitted desktop actor executes it.

In desktop-service mode the native creation host
routes a local, receipt-backed `CreateWorktree` and its `status` reads to the
service
(`client/src-tauri/src/desktop_service/creation_worktree.rs`):
- **Fresh intent.** Only native consent in the current host sends a fresh
  intent, each consumed once and separately from clone's:
  - a Submit, direct or from the task executor's Start (the same New session
    button, with a reserved identity);
  - the worktree step of an explicit Continue setup's chain over the
    remaining steps ([Continue](desktop-creation-clone.md#continue)), bound
    to a request reserved after that Continue. An Unknown original refuses
    Continue and stays lookup-only.
- **Never sent.** The reducer emits a create only for a request it reserved
  and persisted in this process. A create without fresh consent, or one that
  stops before its admission request is written, was never sent: it fails as
  definitely effect-free, its UUID is retired, and the creation stays
  resumable, never Unknown.
- **Lookup results.** A missing or Unknown lookup of a sent original is
  unconfirmed. It never resends and never falls back to the direct path.
- **Older CLI.** When a completed probe finds that the selected service does
  not advertise the kind, the create and its status reads take the unchanged
  direct `worktrees` path, as before the service; nothing of this kind reached
  that service. A probe that fails is not such proof.
- **Stable plan.** When it reserves the request, the reducer records its
  source folder as `worktree_source`. Preparation later moves `target` to the
  checkout, and the final receipt read, a resume or a restart still derive the
  exact admitted plan and hash from that source.
- **Status reads.** A settled Failed original answers a status read as the
  direct `worktrees status` read does, with the failed receipt as its data, so
  a definitely effect-free failure is recorded as Failed and its UUID retired.
  The original create still answers it as an error.

The local cancellation request follows the same service selection as creation.
Remote creations and creations outside desktop-service mode keep the existing
direct `worktrees` calls.

## Actor

The actor (`src/desktop/creation_worktree`) mirrors the clone leaf. It shares
clone's machine-source and lease guard; its consent, ledger, ticket and result
are worktree-specific.

- **Admission.** The opaque native permit is rechecked after `BEGIN
  IMMEDIATE`, together with the current writer epoch, the local native machine
  source, the original service owner and the handoff exclusion. Admission then
  durably retains the immutable source, the fixed plan and the consent binding.
  The one live consent value exists only in the running actor. A restarted or
  imported original becomes Unknown and is never executed.
- **Custody and steps.** One worker commits the original inherited-lock
  custody with its exact ticket before any effect. It then runs the owned
  effect, `worktree_requests::create_owned`. Each step needs a fresh actor
  transaction with the same lease, consent, ticket and next step: Reserve,
  Destination, Checkout, Verify, Track, Own.
- **Settlement.** The result settles only after a read-only worker observes
  the original custody lock released. A lost result is read from the original
  CLI receipt and is never re-run.
- **Storage.** The ledger has its own tables, `desktop_creation_worktrees`
  and `desktop_creation_worktree_budget`, added at Store schema 23 by merge
  order. The bounds are the same as clone's: 4096 IDs, 16 MiB, 32 unsettled
  charges and one effect worker.
- **Accounting.** Its undrained charges join `operation_undrained` and the
  takeover, revoke, startup, recovery and status accounting.
- **Lookup.** `creation_worktree_result` is the bounded read-only
  original-result lookup.

## Exact input

`Intent` carries the current configuration and service epoch, the creation
UUID, the worktree request UUID, the checkpoint revision and the original
reducer checkpoint bytes, at most 32 KiB. Verification accepts only a fresh,
local, unambiguous checkpoint that meets all of these:

- state `worktree`, an empty host and a verified expected machine;
- `worktree_receipts` true;
- no `worktree_done`, `launch_dispatched` or `stop_requested`;
- no bound session, creation owner, acquisition confirmation or resource error;
- a settled clone, or no clone at all;
- canonical UUIDs only, and no duplicate keys.

The fixed plan is the checkpoint's working folder (`target`), `worktree_common`,
`branch`, `destination`, request UUID and expected machine. All paths are
absolute native paths without control characters. Windows accepts drive paths here. UNC shares use the direct route. The branch is non-empty, at
most 1024 bytes, has no whitespace or control characters and does not start
with `-`. The base is always `HEAD`, as on the direct path.

The binding records the source, plan and consent digests. Its consent digest
covers the exact original bytes, so unknown checkpoint fields are retained and
bound. `Plan::arguments` reproduces the exact `worktrees create` arguments
after `create` (without `--receipt`). `Plan::request_fingerprint` is the
existing CLI receipt fingerprint over those arguments. That fingerprint
identifies the original request and receipt. It is neither execution authority
nor a physical repository or destination identity.

## Owned effect

`worktree_requests::create_owned` is the only owned entry. The actor's Reserve
check runs before the original receipt is reserved. The same receipt store as
the direct path (request UUID plus argument fingerprint) keeps an original
from ever being replayed. The direct CLI path keeps its behavior.

Every Git command runs through the repository worker under the effect's
close-only custody lock and cancellation lifeline. Each command is anchored in
a pinned directory object.

- **Pins.** The repository folder, the destination's parent and the
  repository's common Git directory are pinned by identity (no-follow
  component walks). Each pin is re-verified around every Git command and step.
- **Linux binding.** Git never receives a pathname for an object it writes. The
  checkout runs with the pinned destination as its working directory (path
  `.`) and the pinned common directory as Git's own inherited descriptor,
  `--git-dir=/proc/self/fd/N`. The descriptor stays open only after the
  custody whitelist, through the worker into Git. A swap of either pathname
  after the final identity checks therefore cannot redirect Git; the checks
  after the command then leave the result unconfirmed. `worktree add` would
  start its own checkout child (`reset
  --hard`) with an absolute `GIT_DIR`, so the owned path runs it with
  `--no-checkout`, which creates only the branch, the metadata entry and the
  gitfile. After pinning that entry, it checks the tree out itself: `read-tree
  --reset -u --no-recurse-submodules <head>`, then the `post-checkout` hook
  through `git hook run`. Both run with `GIT_DIR` and `GIT_COMMON_DIR` bound to
  the pinned entry and common directory as `/proc/self/fd/N`. The binding
  does not cover refs: for a linked worktree, Git's files ref backend re-reads
  the entry's `commondir` and resolves its real path at startup, so a swap
  during a command could redirect a ref write. The checkout therefore updates
  no ref (unlike `reset --hard`); `read-tree` writes only the index, through
  the entry, and the work tree. Hooks and filters are the repository's own
  code: Git commands they start inherit the binding but resolve refs the same
  way, so a ref-writing hook is not bound. This needs Git 2.44 or later, the
  first whose `worktree add` creates the new HEAD in-process (2.36 to 2.43
  still run `git symbolic-ref` through the gitfile's real path); older Git is
  refused before any effect. The checkout forces `worktree.useRelativePaths=false`, so the
  links Own checks are absolute. Because the path is `.`, Git names the
  linked-worktree metadata entry `-` (then `-1`, ...); nothing derives meaning
  from that name.
- **Windows binding.** Git starts suspended inside a job. Before resuming it,
  the service gives the process a non-inheritable custody handle and checks
  cancellation. It retains the source, destination parent, reserved checkout
  and metadata directories without delete sharing. Git for Windows needs
  write sharing on the Git directories to publish the index and config.
  Their regular HEAD files remain pinned through this interval. The service
  verifies the gitfile, backlink, common directory and branch before checkout
  and checks the metadata again before publishing the ownership record.
- **macOS binding.** Darwin cannot walk a directory through `/dev/fd/N`.
  Each Git write runs in one directory selected by `fchdir`. Git creates a
  non-tracking branch from the resolved commit in the pinned common directory.
  Zerus publishes only new files for the linked entry and its backlink through
  the held directories. It checks both directions, the HEAD reference and the
  identity of the entry. Git builds the index in that entry using `read-tree`
  without a working-tree update. [checkout-index](https://git-scm.com/docs/git-checkout-index)
  without `-u` then writes the files in the pinned destination. The normal
  post-checkout hook runs once. Hooks and filters are repository code on both
  systems. This is a directory binding for Zerus writes, not hook isolation.
  The Mac path requires the [files layout](https://git-scm.com/docs/gitrepository-layout)
  and Git that reports the ref format. It refuses incompatible formats,
  active sparse checkouts, unsupported per-checkout settings and a registered
  missing destination before publishing a directory or creating a branch.
  Repositories using relative worktree links can use an absolute new backlink.
  The new entry copies only validated line-ending, file mode, symlink, case,
  Unicode and inactive sparse settings. It never inherits a source worktree
  path or includes. Existing worktrees remain selectable.
- **Destination.** A private staging folder is published with a no-replace
  rename; Git then creates the checkout inside that published object.
- **Steps.** Destination, Checkout, Verify, Track and Own are separate actor
  checks, with checks around each Git operation.
- **Track.** Always a checked step. With a safe inherited upstream, its
  writes run inside the pinned common directory (`--git-dir=.`, so Git
  resolves the held object's own path), with no checkout or path indirection.
  Without one it writes nothing, so every repository passes the same six steps.
- **Metadata entry.** The new entry is pinned
  by descriptor: named by the gitfile read through the pinned destination,
  opened through the pinned common directory's `worktrees`, and accepted only
  when its `gitdir` backlink, `HEAD` branch and `commondir` link, read through
  the entry itself, are that checkout's.
- **Own.** Own re-reads those links through the pinned entry, requires Git's
  own `--absolute-git-dir` for the checkout to be that same object, and writes
  `zerus-owner.json` through the entry with a no-replace rename: an existing
  owner file is never overwritten. Every pin is re-verified afterwards. The
  record itself is returned as the receipt's ownership evidence; no later
  plain-Git lookup runs.

After effects start, any refusal, pin or identity mismatch, or read or write
failure records the original receipt as `unconfirmed`, never `created` or
`failed`. Branches and partial files are kept, with no cleanup and no new
UUID.

## Result and recovery

The original CLI worktree request receipt is the original result and is never
replayed. `Receipt::result` advances the reducer only after an actual resource
drain, and only for a `created` or `failed` receipt whose request ID and
request fingerprint match the plan. A created receipt then passes the same
`worktrees::created` check as the direct path, and its path must equal the
destination. Queued, running and Unknown never mean success or failure.

A result carries a bounded projection of that receipt (`project`): only the
fields the reducer checks (request ID, fingerprint, status, path, common
directory, branch, `effects_started`, `detail` and `resource_error`), with each
free text bounded to 2 KiB of encoded JSON. The full receipt, including its
ownership record, stays in the CLI receipt store. Admission (`Intent::verify`)
refuses, before anything starts, a plan whose projection with its own paths and
the longest texts would exceed the 16 KiB result bound. If an original still
cannot be represented, its result is Unknown with
`worktree_result_unrepresentable`. Storing a result therefore never fails on
size, and a physically released charge always drains.

`Query` and `Lookup` form a bounded read-only original-result lookup bound to
the fresh configuration and service epoch. A missing or Unknown result never
authorizes a resend or a fall back to the direct worker in Service mode.
Imported or restarted records never reconstruct consent.
