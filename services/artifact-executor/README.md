# Zerus artifact executor (Windows x86_64)

`hgs-executor.exe` receives a verified build and a versioned scenario bundle,
runs an explicit PowerShell or native entry point, and returns logs, observations
and hashed evidence. It runs without Zerus's GUI, a model, a conversation, a
source checkout, Go, Python or Node on the test host. Windows PowerShell or the
scenario's native runtime must already be available. Console runs use a small
Windows host with the vendor SDK installed; no executor binary is installed on
the console itself.

The source and synthetic qualification harness live in
`scripts/experiments/desync-artifact/`. The fork's CLI integration is in
`src/state/teams/artifacts.rs`. It is not a physically qualified console
release.

## Released layout

WhiteWh fork releases (`whitewh-<build>`, docs/fork-updates.md) ship it twice,
built by `scripts/build-artifact-executor.py` from pinned Go 1.27.4 and desync
`717d63b1756554abc470671ea591ad6d25e6059d`:

- inside `zerus-windows-x86_64.zip`, as `hgs-executor.exe` beside `hgs.exe`,
  with this README and the examples under `executor\` and its linked-license
  notices under `licenses\executor\`. `build-info.json` names its
  `artifact_executor` binary and source SHA-256 and desync revision;
- as the standalone `hgs-executor-windows-x86_64.zip` release asset, for a test
  host that needs no desktop.

A builder profile may omit `helper`: `hgs` then uses the `hgs-executor.exe`
installed beside itself. An explicit absolute `helper` still selects another
installed copy. Neither package contains identities, state or payloads.

## Delivery and disk use

The only backend is pinned desync. The publisher indexes original files and
serves requested ranges directly; it creates neither an archive nor a complete
chunk store. The receiver changes owned files in place. File extensions have no
meaning to this protocol: pak, ucas, DLL and other containers are opaque bytes.
Identical renamed files move on the same volume, with no payload copy. Added,
changed, removed and file/directory transitions belong to one durable target.

There is one payload tree on each side. Small indexes, receipts and bounded
scratch data are additional. Growth of the final build still needs real disk
space. Interrupted updates repair toward the pinned target; they do not provide
rollback to an older build. Ready requires the entire expected file set, exact
hashes and supported Windows attributes/last-write times. Unknown extra files
or replaced native objects are preserved and block admission.

Current admission limits: 4096 files, 4 MiB tree metadata, 500000 chunks and
32 MiB index per file. A 4 MiB average chunk is the example for very large
containers; memory and chunk-count limits are checked before writes. A build
outside these bounds is refused. The approximately 400 GB use case still needs
a complete hardware qualification; metadata-scale tests do not establish its
wall time or disk/memory peak.

## Pairing and starting

1. Extract the package on both Windows computers. Use a dedicated local state
   directory on a fixed disk. Keep state, source indexes and evidence outside
   source repositories and external sync folders.
2. On each computer, create a new private identity by placing `{}` in
   `identity-init.json` in its configuration directory and running:

   ```powershell
   .\hgs-executor.exe identity-init C:\ZerusExecutor\identity-init.json
   ```

   This creates sibling `identity/`. `identity/public.json` holds its public
   certificate fingerprint. Pair the public fingerprints through your existing
   trusted channel. Keep `identity.key` on its originating computer. Existing
   identities are never silently replaced. Certificates currently expire after
   one year; renew and pair explicitly.
3. Create the executor's `state/` directory. Copy `examples/executor.json`, set
   its local paths, builder fingerprint, private IPv4 listener and resource
   budgets. Remove the example console device if unused. Start:

   ```powershell
   .\hgs-executor.exe executor-serve C:\ZerusExecutor\executor.json
   ```

   One service owns this state root. The example runs up to seven days, then
   drains the active scenario while keeping observation/result requests alive.
   A host supervisor may restart it after exit; restart reconciles durable jobs
   and never reruns an admitted script automatically.
4. Configure the builder's local profile from `examples/profile.json` under
   Zerus's existing state root, `artifact-executors/profiles/stand.json`. Set the
   exact executor fingerprint, endpoint and builder identity. The example omits
   `helper`, so a fork installation uses its own `hgs-executor.exe`. The executor must
   be able to reach both builder publication listeners. With port `0`, Windows
   assigns private ephemeral ports; configure the local firewall for this
   executable and paired private hosts. No firewall rule or public service is
   installed automatically.

The protocol uses mutually pinned TLS 1.3, literal private IPv4 addresses,
bounded authenticated requests, no proxies, DNS, redirects or public CA lookup.
The unauthenticated-to-TLS loopback HTTP mode exists only in lower-level local
qualification commands. `controller-*` and the service require pairing.
A receiver's per-file `result.json` names the transport its bytes used, derived
from the validated offer: `paired-tls-private-network` (`external_network`
true) for a private IPv4 peer, `paired-tls-loopback` for 127.0.0.0/8 and
`authenticated-loopback-only` for the local plain qualification modes.

Paired clients fail a blocked read after 30 seconds without incoming bytes.
Set `peer.read_idle_seconds` locally to 1..300 seconds; omitted or `0` uses
30 seconds. The executor setting applies to its downloads of both the build
and scenario bundle, including separately approved data peers. The builder
profile setting applies to its control and result reads from the executor.
Neither setting is sent in publication offers or selected by the sender.
Listeners validate the value but do not apply a server-side inactivity timer.
The lower-level plain loopback mode refuses a nonzero setting.

Each TCP read with data starts a new interval, so a progressing transfer may
last longer than this bound. The existing five-second connection/TLS handshake
limits and 15-minute overall client request limit also apply. A timeout leaves
delivery incomplete; it never authorizes a scenario launch or automatic replay.
Reconnect through the existing explicit publication repair flow.

Windows metadata replacement can temporarily be refused while an observer
holds the old record open. The adapter waits at most two seconds for an exactly
bound metadata commit, with its source pinned against writers and both native
name bindings rechecked after refusal. Changed or unknown bindings stop the
commit. This mechanism never retries a scenario launch or a payload operation.

## Several people (in development, epic zerus-un7n)

Milestone 1 of `docs/superpowers/specs/2026-11-26-shared-host-personal-accounts-design.md`
adds an `access` section that lets one executor serve several people. It is
not ready for use yet: it requires an isolation backend that runs each
person's jobs under their own security principal, and this build provides
none. A configuration with `access` refuses to start, and refuses before the
executor writes anything, until such a backend exists.

```json
"access": {
  "policy": "C:\\ZerusOperator\\access-policy.json",
  "operator": "S-1-5-21-<domain>-<rid>",
  "isolation_backend": "<a qualified backend>",
  "per_person_jobs": 3
}
```

`policy` is the host operator's private policy file, in the shared contract
`contracts/host-access-v1` (also implemented by `src/host_access` in full
Zerus). It must be an absolute path outside the executor root and every shared
tree. It is read through one handle opened without following a link or
reparse point, while its ancestor folders are held open against renaming. A
link, a junction on the path, a second hard link or a final path other than
the configured one is refused. The policy must be on a fixed NTFS or ReFS
volume.

Multi-person mode starts only through its own service entry,
`executor-serve-shared <config>`. `executor-serve` refuses a configuration
with an `access` section, and `executor-serve-shared` refuses one without it,
so editing the configuration never moves a service between the modes. The
shared entry reads its configuration through one held handle (no link, one
hard link, within the control size bound, at exactly the configured final
path) and verifies that file and its folders against the fixed installer trust
(Administrators, SYSTEM and TrustedInstaller) before it uses any field; only
the bytes read through the checked handle are parsed. The configuration's
folder may receive the executor's own offer file, so it is held to the
higher-folder rule below.

`operator` is the SID of the named host operator. It is pinned in that
installer-protected configuration, never in the policy it authenticates, so a
configuration cannot make its own writer trusted by naming it. The operator
must resolve to an individual local or domain user account; groups, aliases,
well-known and capability SIDs and unresolved SIDs are refused. The executor's
own account may not be the operator (compared whatever the token's attributes:
a restricted token is still that account), Administrators, SYSTEM or a member
of them. The executor refuses to start, before it writes anything, rather than
adopt the account it runs under. Trusted principals for the policy are the
operator, Administrators, SYSTEM and TrustedInstaller. Through the held
handles, on every read:

- every object's owner must be trusted;
- the policy file grants no untrusted principal write, append, attribute,
  extended attribute, delete, permission or ownership rights;
- its folder grants no untrusted principal new entries, child deletion,
  deletion, permission or ownership rights;
- every higher folder grants no untrusted principal child deletion, deletion,
  permission or ownership rights (deleting a volume root is moot); adding
  unrelated entries beside the held chain replaces nothing;
- allow entries count even when a deny entry narrows them, entries of other
  kinds are refused, and a missing DACL is refused;
- finally Windows `AccessCheck` with the executor's own token must grant none
  of those rights, which covers inheritance, deny entries and owner rights.

A refusal names the object's role and the principal in the start log. A
missing, unreadable, invalid,
replaced (same revision, other content) or rolled-back policy refuses every
request. The highest accepted revision is kept in the executor root and in
memory, so a rollback stays refused after a restart. A lost or unreadable mark
on a root that already served several people refuses every policy until the
operator restores it. The mark, the mode record and the in-memory floor are
checked on every policy read, including when the policy bytes are unchanged
and their earlier verification is reused; a missing, unreadable, replaced or
rolled-back mark or mode record refuses. Once a root has run in this mode, it
never returns to the single paired client.

In this mode:

- The executor accepts any client certificate the current policy enrolls: a
  person's key signs each device's enrollment for this host, and the operator's
  policy grants project membership. Every request is authorized again against
  a freshly checked policy, so revoking a device or person takes effect on
  connections that are already open. A person, owner or role field in a
  request is refused, never trusted.
- Each job belongs to the person who submitted it, for one project. Status,
  logs, evidence, publication refresh, observations, acknowledgements and
  release answer only that person; to anyone else the job does not exist. The
  list shows only the caller's jobs in projects they may still read, and
  capabilities name only the caller. A
  job ID that another person already used is refused without its receipt.
- Mutations carry `Zerus-Policy-Revision` (the current revision) and
  `Zerus-Request-Deadline` (Unix milliseconds, at most five minutes ahead). A
  stale revision is refused; earlier receipts stay valid.
- A queued job is authorized again before it deploys, after each delivery,
  and at the launch boundary: after the scenario's verification and quiet wait,
  and inside the process creation callback before `CreateProcess`. A revoked
  device, person, membership or execution context marks it `access_refused`
  before launch (or `not_run` with an access reason at the boundary). Its owner,
  or an operator with `resource-cancel`, may release an `access_refused`
  receipt.
- Each person has a bounded queue (`per_person_jobs`, at most the executor's
  six) and the worker serves people in turn.
- Delivery slots belong to the job's project (`project-slots/<project>/<slot>`):
  members of one project share one managed copy, and another project's slot
  of the same name is a different folder. There is still only one installed
  tree per slot.
- Generation leases: before a job's delivery reads or advances a slot, a
  lease naming the slot, the generation it reads and the job is written under
  the slot's lock (`leases/<job>.json`). Jobs reading the same generation
  share it. The tree is never advanced to another generation while another
  job's lease names a different one: the later job is `held`. A lease is
  released only after its job's final receipt and verified whole-tree
  settlement; `unknown`, creation-issued, `awaiting_observation` and
  `cancel_unconfirmed` receipts keep it, also across restarts. Nothing is
  released by age.
- Cancellation: `POST /executor/v1/jobs/<id>/cancel` with a `request_id`
  (UUID), by the owner or by an operator with `resource-cancel`. A queued or
  held job becomes `cancelled` at once; a deploying job stops before launch; a
  running job's whole Job tree is terminated and the receipt says `cancelled`
  only after zero processes are verified, otherwise `cancel_unconfirmed`
  (never replayed, resources stay pinned). A repeated request returns the
  first request's identity. The answer carries only the job's phase; the
  operator's right never reads logs or results.
- Revocation takes effect at once for new requests, deployments and launches.
  A job already running is not killed for it (that would be a new kill
  authority); its receipt records `revoked_while_running` with the refusal,
  and the revoked person cannot read its results.

Isolation backend `windows-appcontainer-v1` (implemented, not qualified). Each
job runs in an AppContainer named for (executor root, host, person, context),
derived only from the current verified policy. Inputs (the project's
generation and scenario bundle) are readable through a per-project capability;
the job's runtime and output folders are its only writable places (Low label,
no permission or ownership rights); executor, operator, key, other people's
and human-profile objects carry no contained entry, and nothing is granted to
ALL APPLICATION PACKAGES. A regular AppContainer can still read objects that
grant ALL APPLICATION PACKAGES (much of Windows and Program Files); LPAC is
not supported. The suspended process's token, package SID, capabilities,
integrity, privileges and Job membership are verified before it resumes, and
its container must equal what the current policy gives the job's owner,
context and project. There is no uncontained fallback.

The backend registers only when `appcontainer-qualification.json`, placed
beside the binary by trusted packaging and protected by the installer, names
this exact binary, its source identity, grant matrix and configuration, a
`win25` runner on Windows 10.0 build 26100 or later, a non-administrator
service account and a pass for each of Q0-Q10, produced by the binary's own
`appcontainer-qualify` command on a disposable runner. This host must also be
Windows 10.0 build 26100 or later. The record's runner field is asserted by
the CI job, not signed; the packaging step and the installer's protection are
what vouch for it. Without such a record multi-person mode refuses to start.

Qualification status (disposable windows-2025 runner, 2026-11-26): every
isolation case Q0-Q9 passes (protected files, processes, IPC, handles,
environment, network, executor death, settled cancel, policy trust, leases).
Q10, real builds, does not: PowerShell scripts and MSBuild projects run, but a
C++ CMake build fails because MSBuild runs its build events as
`cmd /c <temporary .cmd>`, and a new `cmd.exe` running a batch file is refused
inside the container (`call` of the same file from a running `cmd` works).
Until that is solved the backend stays unregistered. Findings recorded for
contained jobs:

- Windows rewrites TEMP and LOCALAPPDATA of a contained process to the
  container's own storage (under the job-local LOCALAPPDATA) and refuses to
  create it without them; the executor points TMP there too.
- Windows PowerShell does not autoload modules such as
  Microsoft.PowerShell.Utility inside the container; the language and the
  built-in host work. The scenario environment carries `PSModulePath`.
- Named objects (`Local\...`) resolve in the container's private namespace.
- Contained processes run with strict handle checks.
- Network isolation drops connections to listeners silently (a timeout, not a
  refusal); a closed port is still refused.

Administration of people and devices (run explicitly; the service never
writes the policy):

- `access-request-device` (on the person's device) signs a device enrollment
  request for one host with the person's local key, which never leaves it.
- `access-admit-device` (operator) checks a request against the current
  policy, admits it once (a ledger refuses replays), adds project roles and a
  context from the operator's input only, optionally revokes devices it
  replaces (rotation), and writes the next policy revision to a new file.
- `access-revoke` revokes devices or people in the next revision.
- `access-show` prints the verified host and every person's devices, projects,
  roles, operator rights and context, without keys or signatures.

Data publishers (`data_peers`) remain a separate authorization from people's
devices. A Windows Job Object limits a process tree's lifetime and resources;
it is not a security boundary between people, and neither is a separate HOME.

### Operator setup, migration and rollback (multi-person)

`install-shared-executor.ps1` (in the executor package) performs this setup
from an elevated PowerShell and `-Uninstall` removes it again:

```
pwsh -File install-shared-executor.ps1 -Package hgs-executor-windows-x86_64.zip
```

It prints the host fingerprint people verify before signing a device request,
the endpoint, and whether the service started (`error.json` otherwise). It
creates a non-administrator operator account (default `zerus-operator`) when
the named one is missing and stores its password in a file only the person
running setup can read. `scripts/ci/shared-executor-e2e.ps1` installs a
package, admits two synthetic people and runs one job for each; the fork
release runs it on every numbered build.

On a Windows 11 host older than the qualified kernel (build 22000 up to
26100) the service also runs the kernel-dependent qualification cases on
that host at every start (`appcontainer-host-probe` runs them on demand) and
enables multi-person mode only when they all pass.

A person's controller (or Zerus executor profile `controller` object) names the
shared project with `"project": "<name>"` and pins the host fingerprint in
`peer.fingerprint`; its own device identity publishes the trees, so the operator
needs no `data_peers` entry for it. Mutations are bound to the current policy
revision automatically.

The objects setup creates, and removes on uninstall, are exactly:

1. a dedicated non-administrator service account that runs
   `hgs-executor executor-serve-shared <config>` (distinct from the named
   operator; never in Administrators);
2. the operator folder (for example `C:\ProgramData\ZerusOperator`) with a
   protected DACL: the named operator, Administrators and SYSTEM write; the
   service account reads; nobody else, and no ALL APPLICATION PACKAGES entry;
3. the executor configuration (installer-owned, same rules) naming the policy
   and the operator SID; see `examples/executor-shared.json`;
4. the policy, written only through `access-admit-device`, `access-revoke` and
   the operator's own reviewed edits; every change is a higher revision;
5. the qualification record beside the binary, copied by trusted packaging
   only, never edited.

The executor itself creates, inside its root only: `access-mode.json`,
`access-high-water.json`, `appcontainers/` (profile origin records and probe
folders) and per-job folders. AppContainer profiles it created are listed by
their origin records; remove them with the executor stopped and no unknown,
running or unconfirmed receipt, or leave them (they hold no data).

Migration and rollback:

- A root that has served several people never returns to single-person mode
  (`access-mode.json`; `executor-serve` refuses it). Roll back by stopping the
  shared service and starting a single-person executor on a NEW root.
- Rolling the policy back is refused (`access-high-water.json`); publish a
  new revision with the earlier content instead. A lost mark stops the
  service until the operator restores it.
- Single-person jobs must be collected or released before a root enables
  multi-person mode; ownerless receipts are never adopted.
- Upgrading the binary invalidates the qualification record (it names the
  binary's SHA-256): multi-person mode refuses to start until the new binary
  has its own record.

## Broker pull: outputs for people without Zerus

`hgs-executor broker-*` commands publish build outputs from a build computer and
let people fetch them with the same desync engine, without Zerus, a model or a
source checkout on their side. The design is
`docs/superpowers/specs/2026-11-30-broker-pull-design.md`. Agents that build,
publish or test through a broker read `AGENT.md` beside this file: the traps
met in real use and how to avoid them. The tool is generic:
outputs, parts, projects and labels are local configuration, and nothing names
a project, studio service or platform.

For each file of a published generation the broker answers the client with
`same` (the client's file already matches), `delta` (only the chunks the client
lacks travel; its own file is the seed and is rebuilt in place) or `full` (the
whole file travels: no local file, a small file, or less reusable data than
`full_below_reuse`, 0.3 by default). Small files travel in bundles of up to
64 MiB, so a cook output of many small files does not need a request per file.
Interrupted whole-file transfers resume. A pull repeats a request that could
not connect or broke off (a broker restart, a dropped connection) for about two
minutes of failures in a row, logging each retry; it breaks off and resumes a
connection that carries nothing for two minutes or slowed to a crawl. A
partial file continues only for the content it was started for. Every chunk is
verified by its hash on the broker and on the client, and every file by its
SHA-256. A pull logs, with UTC times, how much of the generation is new
against its parent, what will travel for each large file (its delta, or why it
is downloaded whole) and a progress line every 30 seconds (files and bytes
done, received of what the files under way need, the rate and the time left);
while no generation is ready it says whether a publication of the output is
running and since when.

The broker listens only on configured literal private addresses (RFC 1918,
100.64.0.0/10, loopback, IPv6 unique-local), so it works over any overlay
network: Nebula, Firezone, Tailscale or a plain LAN. It never relies on the
overlay's identity. Transport is TLS 1.3 with pinned certificates on both sides.

### Broker computer

Create an identity (`identity-init`, as above), then a configuration:

```json
{
  "state": "D:\\Broker\\state",
  "identity": "D:\\Broker\\identity",
  "listen": ["10.0.0.5:7450"],
  "outputs": [
    {"name": "game-staged", "path": "D:\\Project\\Saved\\StagedBuilds\\TargetA", "average": 1048576,
     "parts": [{"name": "chapter-1", "prefixes": ["Content/Chapter1"]}], "exclude": ["Logs"]}
  ],
  "retain": 10,
  "store": "E:\\BrokerStore",
  "store_limit_gb": 800,
  "modules": {"ue": {}}
}
```

```powershell
hgs-executor broker-publish D:\Broker\broker.json game-staged commit=abc123
hgs-executor broker-access D:\Broker\broker.json add alex FINGERPRINT
hgs-executor broker-connection D:\Broker\broker.json
hgs-executor broker-serve D:\Broker\broker.json
```

`broker-publish` indexes the folder into a new generation; files whose object,
size and last write are unchanged reuse the previous index, so a republish of a
mostly unchanged 400 GB output reads only what changed.

Each publication compares its files with the same files of the previous
generation (the newest of the same branch and `average`), as a client holding
that generation would: the log line `against generation P: ... reused (N%),
... new data for a client holding it` and the result's `parent`,
`reused_bytes`, `new_bytes` and `reuse` say how much a client will download,
and the generation records `parent` and `new_bytes` for clients and the page.
`stored_new` is something else: how much the chunk store grew, after
compression and sharing with every output. A large file that kept less than 5%
of its previous version gets a warning, which says when its bytes look
encrypted or compressed as a whole (a sampled entropy near 8 bits a byte): a
small change inside such a file rewrites all of it, so publish what goes into
it and build it on the receiving side (`after_pull`). A generation reusing
less than 5% of its parent gets a warning too. `hold_new_gb` and
`hold_reuse_below` (a percentage) on an output hold a publication that brings
more new data, or reuses less: its state is `held`, clients keep getting the
previous generation (the pull says so) and a pull pinned to it is refused,
until `broker-confirm CONFIG OUTPUT GENERATION`. A held generation never
pushes the ready ones out of `retain` or the store limit.

An output has a `kind`, which the status faces group by:

- `build`: builds made on this computer (a staged or packaged build);
- `binaries`: compiled binaries of a project or of its engine, for people who
  do not compile;
- `cooked`: cooked content for making a build;
- `other` (default).

`include` keeps only matching files of the folder, so one output can be "the
project's binaries" (`["Binaries/**", "Plugins/*/Binaries/**"]`) or "the
engine's binaries" (`["Engine/Binaries/**", "Engine/Plugins/**/Binaries/**"]`).
`exclude` takes folders or patterns (`["**/*.pdb"]`). `*` matches within one
path segment, `**` any number of segments.

Every generation records the sources it was built from: for each, the branch,
the commit and whether the checkout had local changes, read with git.
`sources` names them, the primary first, e.g. `[{"name": "project", "repo":
"D:\\Project"}, {"name": "engine", "repo": "D:\\Engine"}]` for binaries built
against a source engine; without it the checkout holding the output folder (or
the output's `repo`) is the one source. A `branch=NAME` (and
`commit=SHA`) label given to `broker-publish`, or to `broker-ue follow`, names
the primary source's branch outright, as a CI step that knows its branch does;
`NAME.branch=` and `NAME.commit=` name another source's. Generations are kept per
branch of the primary source: `retain` (2 by default) of each, so a build of another branch never
pushes the main branch's output out, and the store limit keeps every branch's
newest generation. Clients pick a branch with `"branch"` in their pull
configuration.

An output's `storage` decides where served bytes come from:

- `store` (default): the published chunks go into the broker's chunk store
  (`store`, default `STATE\store`, any local drive), compressed and shared
  by every generation and output, so each publication adds only the chunks
  that are new. Generations stay fetchable while the next build rewrites the
  folder, which is what a computer that builds all the time needs. Chunks no
  retained generation uses are removed after pruning; above `store_limit_gb`
  the oldest generations go first, and each output keeps its newest one.
  `store_compress: false` stores chunks uncompressed.
- `snapshot`: hard links of the published files in the state folder (same
  volume as the output). Useful only for producers that replace files.
- `live`: the folder itself, no extra space; any change of a published file
  retires the generation (status `stale` with a reason) and clients are told to
  pull after the next publication.

Publishing during a build: a file written less than `settle_seconds` ago (10 by
default; -1 turns the rule off) or changing while it is read is taken as still
being written. In a chunk store the previous generation's version of that file
is carried into the new generation (`carried` in the result) and a new file is
left for the next publication (`skipped`), so publishing between cook parts
never serves a torn file. One publication runs at a time per broker; another
waits for it.

Access: by default `clients.json` in the state folder lists admitted client
certificate fingerprints (`broker-access add|revoke|list`); changes apply to the
next request without a restart. A client not on the list may ask once with
`broker-request PULLCONFIG NAME`: the broker keeps its key, the name it gives,
its address and when (at most 50 requests, five new keys per address, for 14
days) and serves it nothing else. Admin clients see the requests on their page
and admit (choosing the name) or dismiss them; the person who asked sees the
start of their key, so the admin can ask for it before admitting. With an `"access": {"policy": ..., "operator":
SID}` section the broker uses the host access contract above instead: any
device enrolled in the operator's current policy may connect, and reading an
output needs `artifacts.read` on the output's `project` (every output then
names one). Policy rollback and replacement are refused across restarts.

Outside jobs report into the same status: `broker-job CONFIG start NAME
[KEY=VALUE]` prints a job ID, then `update ID KEY=VALUE...` and `finish ID
succeeded|failed`.

### Module `ue`

With `"modules": {"ue": {}}`:

- `broker-ue CONFIG detect ROOT` lists Unreal projects below ROOT with their
  engine association, packaging settings and the staged and cooked folders
  that exist, and suggests outputs. It is input for the setup agent, which
  chooses names, parts and paths and writes the configuration.
- `broker-ue CONFIG follow JOB LOG [idle=MINUTES] [publish=OUTPUT]` follows a
  cook or automation log (UTF-8 or UTF-16) into the job: the automation stage
  (`COOK`, `STAGE`, `PACKAGE`, ... `COMMAND STARTED`), cooked, remaining and
  total packages, a percentage and the exit code. When the log reports success
  and `publish` names an output, the output is published with the job's ID as a
  label. A log silent for `idle` minutes (60 by default) fails the job.

Zen is optional. Without it the cook writes loose files and the cooked folder is
an ordinary output. When a project cooks into Zen, an output may name its
oplog; before each publication the broker refills that output's folder (a
folder it made, never another one) with `zen oplog mirror --decompress` and then
publishes it like a loose cook:

```json
{"name": "game-cooked", "path": "E:\\BrokerZen\\TargetA",
 "zen": {"exe": "D:\\Engine\\Engine\\Binaries\\Win64\\zen.exe", "project": "PROJECT-ID", "oplog": "OPLOG-ID",
         "host": "http://127.0.0.1:8558"}}
```

The broker's chunk store keeps every generation of it either way, so Zen is
never required to keep or serve cooked data.

In Teams, `ue-build`, `ue-cook` and `ue-stage` of an Unreal project queue
through the build broker's shared-folder lock, so cooks and stages never race
agent builds. `ue-cook` takes `platform` and optional `cookdirs` (one part:
only those folders); `ue-stage` takes `platform` and optional `config`
(`Development` by default) and stages what was cooked.

### Client computer

Create an identity and send its `identity/public.json` fingerprint to the broker
operator, who admits it. Receive the broker's connection details (endpoint and
fingerprint) through a trusted channel. Pull configuration:

```json
{
  "identity": "C:\\Pull\\identity",
  "endpoint": "https://10.0.0.5:7450",
  "broker_fingerprint": "BROKER-FINGERPRINT",
  "output": "game-staged",
  "parts": [],
  "destination": "D:\\Builds\\game",
  "state": "D:\\Builds\\.game-pull",
  "remove_extra": false
}
```

```powershell
hgs-executor broker-status C:\Pull\pull.json text     # once; "watch" redraws every 5 s
hgs-executor broker-pull C:\Pull\pull.json            # prints same/delta/full counts and bytes
hgs-executor broker-web C:\Pull\pull.json             # status page on http://127.0.0.1:7451/
```

`broker-web` is the face for people. It takes a pull configuration or a client
configuration listing several brokers with one key:

```json
{"identity": "C:\\BrokerClient\\identity", "state": "C:\\BrokerClient\\state",
 "brokers": [{"name": "build-pc-1", "endpoint": "https://10.0.0.5:7450", "broker_fingerprint": "BROKER-FINGERPRINT"}]}
```

It creates the key when missing, listens on this computer's loopback only and
opens the default browser with a one-time launch address; without that
address's secret (kept as an HttpOnly cookie) the page serves nothing, so
another account or program on the computer cannot use the key, and actions
also need the page's own token and origin. The page lists the brokers with
their state; for the selected one: builds, binaries and cooked content with
their branches and sources, test runs, jobs, and "Fetch by hand or from a
script". A person fetches an output into a folder (with parts, progress and
stop), browses a build's files and downloads single files, adds or removes
brokers, and copies a pull configuration. `#broker=NAME&fetch=OUTPUT` (or
`&browse=OUTPUT`) opens a dialog directly.

In Zerus the same page is the Build brokers tab, shown where `hgs-executor`
sits beside `hgs`. Zerus starts `broker-web` with this computer's client
configuration (`%LOCALAPPDATA%\ZerusBrokerClient\brokers.json`, or
`~/.local/share/zerus-broker-client/brokers.json`, created empty), a free
loopback port and `parent=PID`, so the page ends with Zerus. It shows the page
from `/embed?k=SECRET`: the page then sends the launch secret as a header,
since a framed page gets no cookie, and only the Zerus window may frame it.

Deleting published builds: `broker-access CONFIG add NAME FINGERPRINT admin`
lets that client delete a build or all builds of a branch from the page (under
an access policy: the contributor role of the output's project). The broker
runs the deletion under the publication lock and records it as a job naming
the client.

Test runs: a job with `kind=test` naming the build it tested (`output`,
`branch`, `generation`) is finished from a report with `broker-test CONFIG JOB
REPORT` (JUnit XML, or an automation `index.json`), which prints the finished
job; `broker-ue follow` also
counts automation results in a log. The page shows passed, failed and skipped
counts, the failed tests, and the latest result on the build it tested.

Devices: `"devices": [{"name": "...", "kind": "console|computer|mobile|other",
"label": "...", "serial": "...", "address": "...", "owner": "...", "note":
"..."}]` in the broker configuration lists what tests run on. `serial`,
`address` and `owner` say which physical device it is and whose, since alike
devices often share a network; the page marks a device without them.
`"restricted": true` marks a device "ask first": agents use it only with a
person's permission (a job or reservation names `allowed_by=PERSON`), while a
person may still reserve it from the page after a warning. An admin lifts or
restores the mark from the page; that choice is kept apart from reservations.
`"group"` lists alike devices together (a console family); `"device_groups"` in
the configuration names groups the page shows even while they are empty. A device is free, busy (holder, purpose, since, expected end, overdue),
in maintenance or offline. A person reserves one from the page or with
`broker-device CONFIG reserve NAME holder= purpose= minutes=`; only the holder
or an admin releases it. A job started with `device=NAME` holds the device
until it finishes and is refused while someone else holds it, or another job
of the same holder; its expected end
is the median of the same job's earlier runs, or `expected_minutes=`. A job
that holds a device longer than its limit (`limit_minutes=` at start or in an
update, else the device's `job_limit_minutes`, else 240 minutes, counted from
the start) is ended as failed with a message saying so, and the device is
released: a script that died or never reached its cleanup does not keep the
device from everyone. The running broker checks every minute; a reservation and
`broker-device list` check first. A device still held by a finished or missing
job is released the same way. For a busy device, `broker-device list` and the
page also show the holding job's `job_updated` and `job_silent_minutes` (its
last start, update or finish and how long ago) and `ends_by` (when its limit
ends it); the page marks a job silent for 15 minutes or more, the usual sign of
a script that was killed before its cleanup. The
Tests Broker tab shows the devices, the latest result per tested build and
every run.

`generation` pins a generation instead of the newest ready one; `parts` limits a
pull to named parts; `remove_extra` (whole outputs only) deletes local files the
generation does not contain; `full` disables deltas. `seed_from` lists local
folders holding earlier builds (another output's destination, for example; a
list also for one folder): a file missing from the destination is built from
the file with the same relative path there, or else the same name, so only its changed chunks travel; the seeds
are only read. The state folder must be
outside the destination; it keeps file digests so an unchanged file is not
hashed again.

`set` pulls other outputs with this one, for outputs that must match, such as
code and the data built with it:

```json
"set": {"label": "build", "outputs": [{"output": "game-data", "destination": "D:\\Builds\\data",
                                       "parts": [], "remove_extra": false, "seed_from": []}]}
```

The configuration's own `output`, `destination`, `parts`, `remove_extra` and
`seed_from` are the set's first output and `outputs` lists the others; or the
configuration names no output and `outputs` lists them all, the first one
taking the place of the configuration's own. An output named twice is refused.
Publish each output of the set with the same `build=VALUE` label. The pull
takes the newest generation of its own output whose value every other output
has in a ready generation, so a client never gets code of one build with data
of another; while the newest value is missing somewhere (not published, or
held), it pulls the previous complete set and says so in its log and in
`set_note` (`the newest set build=B2 is incomplete (data ready, code missing);
pulling build=B1`), and with none it says which output lacks the value.
`"require_newest": true` in the set fails such a pull instead. A held output
keeps a set at its previous value until `broker-confirm`, which then says
whether the set is complete: publish every output of the build anyway, and
the new set reaches clients whole once it is confirmed.
Destinations must not overlap. `after_pull` is a command (program and
arguments) run in the destination once the whole pull, set included,
succeeded, for example a packager that builds a local package from the pulled
inputs: `"after_pull": ["D:\\Tools\\pack.cmd", "D:\\Builds\\game.pkg"]`. It gets
`HGS_PULL_OUTPUT`, `HGS_PULL_GENERATION`, `HGS_PULL_DESTINATION`,
`HGS_PULL_BRANCH`, `HGS_PULL_COMMIT` and `HGS_PULL_RESULT` (a JSON file with
the pull's result, the set included), and its output goes to the pull's log.
It runs again only when a later pull changed something or it failed before;
`after_pull_minutes` (120 by default) stops it when it runs longer (the command
itself: one that starts other programs ends them). A failure fails the pull;
the pulled files stay.

`broker-pull PULLCONFIG status` prints how a running or the last pull of that
configuration goes, from its state folder: files and bytes done, bytes
received, what the files under way still need, the rate and an estimate of
the time left; a pull whose process ended without finishing shows `stopped`.
A large file's size on disk lags far behind what was written into it, so tell
a pull's progress by this, by the log's progress lines or by the page.

## Teams and test broker

The profile selects `source: snapshot` for the member's existing build-broker
snapshot, or `source: shared` for an output below the shared folder.
`artifact_relative` names that output; it is not copied. Build first with the
existing build template. Then use the normal guarded member run:

```json
{"team":"TEAM","attempt":"ATTEMPT","request_id":"NEW-LOWERCASE-UUID","template":"artifact-test","args":{"profile":"stand","job":"unique-build-test-job"}}
```

Submit this JSON to `hgs team run --json`. `hgs run` can also use the template
with a shared-output profile. Validation creates no directories or payloads.
The dispatcher locks the relevant build queues until both input trees are
verified on the executor. It releases those queues before waiting for the test.
The session retains the existing Building status for its active run. Teams >
Builds displays the bounded last twenty delivery pointers, selected device and
phase, including waiting for observation and Unknown.

A queued `.zerus/tests.toml` provider may use
`command = "zerus-artifact:stand"`. Its selected profile takes precedence over
OS-based source-runner routing; it is never passed to a shell or silently run
on the builder. Such providers use `source: shared`, run the profile's complete
scenario, have no local-result reuse and no automatic test retries. Parameters
are pinned in the profile, so use distinct profiles for distinct cases. Remote
host performance providers use the executor-side admission described below;
builder CPU samples are not remote evidence.

Every new intended execution needs a new job label. Reconnect with the same
label to inspect, finish delivery or collect an existing job. Reusing a job
with different inputs is refused. A controller timeout ends only its wait; the
remote test continues. Never interpret that timeout as a failed assertion.

## Executor-host performance admission

Queued providers marked `performance` use the local executor's load evidence.
The controller checks the `host-performance-v1` capability before publication.
This admission currently supports `device_id: host`. A console requires its
own SDK load adapter: CPU and disk activity of the small Windows host do not
qualify the console's load.

The controller profile may declare this policy:

```json
"performance": {
  "cpu_percent": 70,
  "disk_percent": 90,
  "disk_busy_percent": 20,
  "wait_seconds": 600,
  "on_busy": "run_loaded"
}
```

`cpu_percent` limits overall host CPU activity. `disk_percent` retains the
existing meaning of used capacity, taking the largest percentage across the
executor, artifact and scenario volumes under the executor account's quota.
`disk_busy_percent` separately limits the busiest local physical disk. All
three percentages must be explicitly supplied in a profile policy. Without
one, the queued route uses the project's CPU/capacity/wait settings and a
20 percent physical-disk activity limit. The service runs one scenario at a
time; builder-side build counts do not establish executor load.

After both input trees are verified, the executor waits for two consecutive
one-second quiet samples. Additional waiting is bounded by `wait_seconds` and
the executor's local overall scenario budget. The receipt records the effective
wait bound. `on_busy: not_run` refuses execution after that bound; `run_loaded`
explicitly permits execution with a loaded flag. Missing counters and invalid
samples are never interpreted as idle or as permission to run loaded.

The native sampler uses local language-neutral PDH counters, with at most
64 physical disk instances and 64 KiB counter data, plus fixed local volume
capacity reads. It starts no monitoring shell, WMI process, agent or model.
See Microsoft's [English counter API](https://learn.microsoft.com/en-us/windows/win32/api/pdh/nf-pdh-pdhaddenglishcounterw)
and [rate-counter sampling contract](https://learn.microsoft.com/en-us/windows/win32/perfctrs/collecting-performance-data).

The final hashed receipt includes before/after samples, sampled running peaks,
sample counts, validity, scope, limits and native execution duration. A short
scenario with no complete running interval has no running sample. Missing data
stays unavailable. The controller keeps this summary after verified collection;
the test record and Tests view carry executor load and label capacity and
activity separately. Performance duration excludes artifact delivery, the quiet
wait and result collection. A counter failure during execution preserves the
test's one-time execution but marks its performance result unavailable.

Restart during `waiting_for_quiet` remains Unknown and does not launch the
scenario on resume. A known refusal before native creation produces a
collectable `not_run` receipt and can release its generated result spool.

## Scenario and console adapter contract

Start from `examples/scenario/`. `scenario.json` and its entry point must be
members of the verified scenario tree. Scripts receive a sanitized environment:

| Variable | Meaning |
| --- | --- |
| `ZERUS_ARTIFACT_ROOT` | Verified installed build, read as input |
| `ZERUS_SCENARIO_ROOT` | Verified versioned scripts |
| `ZERUS_RESULT_DIR` | Evidence to return |
| `ZERUS_PARAMETERS_FILE` | Pinned JSON parameters |
| `ZERUS_DEVICE_ID` | Exact locally configured device |
| `ZERUS_OBSERVATION_FILE` | Explicit human verdict, when guided |

The runtime current directory and HOME, USERPROFILE, TEMP, TMP, APPDATA and
LOCALAPPDATA point to the job's generated runtime folder. The environment is
built from an explicit allowlist and nothing else: `SystemRoot`, `WINDIR`,
`COMSPEC`, a `PATH` of the system and Windows PowerShell folders, those
job-local folders, the variables above and the `GOTELEMETRY`/`OTEL_SDK_DISABLED`
opt-outs. The executor's own environment is never inherited, so provider keys
and homes, HGS account state, SSH agent sockets and proxy settings do not reach
a scenario. Names are unique regardless of case, contain no `=` or NUL, and
names, values and the whole block are bounded. The child inherits exactly two
handles, the log pipe's writer (standard output and error) and NUL (standard
input); policy, key, control, Job and process handles of the executor stay in
the executor. Scenario Job objects carry a protected DACL granting the
executor's account and SYSTEM only. All of this is hygiene under one account,
not isolation: scripts are trusted programs under the configured Windows
account, not a security sandbox. The account and local firewall must provide any required
isolation from other data or services. The transport itself has no telemetry
exporter or cloud store.

For a console, configure a device ID and adapter in executor `devices`, set the
same `adapter` in the scenario, and select that device in the builder profile.
The versioned script invokes the locally installed vendor SDK by explicit path,
deploys the verified build, runs it, and collects evidence into RESULT_DIR.
Device custody prevents updating its build during that scenario. This generic
adapter contract has no vendor SDK implementation or hardware qualification
bundled; use an actual SDK-specific scenario before claiming console support.

For user instructions, write the concrete steps in `instructions`, set
`guided: true`, and have the script wait for/read OBSERVATION_FILE as needed.
`controller-status` writes `controller-status.json`; its remote result contains
the exact job and request hash. Supply an `observation` object in a sibling copy
of the controller config, then run `controller-observe` on that copy:

```json
{"request_id":"32-LOWERCASE-HEX-DIGITS","job_id":"REMOTE-JOB-ID","request_sha256":"EXACT-REMOTE-REQUEST-HASH","verdict":"passed","notes":"The person's actual observation"}
```

Only `passed` or `failed` is accepted. No model invents a verdict. A script
exiting zero without its required observation is an infrastructure error.

## Results, recovery and bounds

The API is mutually authenticated under `/executor/v1`. It exposes capabilities,
bounded retained jobs, per-ID status, publication refresh, observation,
acknowledgement, admission release, log pages (64 KiB) and hashed evidence pages (4 MiB). There is no
arbitrary file-read or arbitrary shell endpoint. Payload publication credentials
may be refreshed only for the same held job and artifact identities.

The controller persists `controller-state.json` and the complete remote receipt
in its private job directory, downloads evidence under hashed local names,
verifies full evidence and log hashes, flushes them, and only then acknowledges
the result. ACK removes only exact unchanged generated objects on the executor,
retaining a compact deduplication receipt. A lost ACK reply can be reconciled.
Modified or unknown outputs are preserved for local review.
An infrastructure refusal proven to precede core execution admission can release
its queue capacity with a durable bound receipt; the job identity is retained.
Active or Unknown jobs cannot use that release operation.

At most six jobs with retained output are admitted. Logs retain 8 MiB while
continuing to drain excess output; evidence is capped at 128 files/64 MiB.
Runtime/output enumeration is bounded at 512 objects/80 MiB and sampled during
execution. These are admission/monitoring limits, **not an instantaneous disk
quota**. Native Job Objects enforce configured memory, child count and timeout,
and terminate only the executor's owned job tree. Root process exit alone does
not prove that its descendants finished.

Process creation starts suspended inside the native job. Durable creation-issued
and accepted PID/birth receipts precede execution. An unresolved creation window
is quarantined; an absent process name, timeout or restarted service does not
authorize replay. Unknown jobs and uncertain custody require local review. Do
not delete state or reuse their job IDs to bypass it.

## Build, license gate and qualification

Use `scripts/experiments/desync-artifact/build.py` with the pinned public desync
source, local Go executable and isolated work directory. It builds offline by
default, records the source identity, and collects notices from the **actual
linked binary**. New or changed license texts fail the reviewed-hash gate.
Package the resulting binary and notices with:

```powershell
python services/artifact-executor/package.py --binary PATH\artifact-sync-prototype.exe --notices PATH\licenses\desync-artifact --output PATH\hgs-executor-windows-x86_64.zip
```

The packager verifies binary/inventory/notice hashes, writes only a new archive,
and includes no local configuration, payload, certificate keys, toolchain or
runtime job data. Zerus remains MIT; desync's BSD-3-Clause and all linked
dependency notices remain in `licenses/`. No project relicensing is necessary.
Only the explicit reviewed example files are included; a local identity or
runtime file created beside an example is not traversed into the package.

Synthetic native tests cover tree generations, renames, corruption repair,
interruption boundaries, paired TLS, one-time execution, guided observation,
timeouts, restart reconciliation and verified collection. A physical weak host,
slow LAN, full-size installed build, physical power loss and actual console SDK
are separate qualification requirements. No private build data is needed in
source, task reports or public CI.
