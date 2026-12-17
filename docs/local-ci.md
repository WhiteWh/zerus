# Local CI before GitHub

## Rehearse a release across three computers

Run `scripts/ci/local_matrix.py` from the coordinating Arch checkout. It
resolves one reviewed commit already contained in the local `origin/main`,
starts the selected adapters concurrently and writes a private
`summary.json` as each finishes. There is no workflow dispatch, signing or
publication. The final release still needs its own hosted qualification.

```sh
sha=$(git rev-parse origin/main)
python3 -B scripts/ci/local_matrix.py --sha "$sha" --plan
python3 -B scripts/ci/local_matrix.py --sha "$sha"
python3 -B scripts/ci/local_matrix.py --sha "$sha" --base BASE_COMMIT
python3 -B scripts/ci/local_matrix.py --sha "$sha" --job client-native-macos-core
python3 -B scripts/ci/local_matrix.py --sha "$sha" --platform windows \
  --case python:test_ci_local_windows.WorkflowBodies.test_private_python_decodes_utf8_cli_error_output
```

By default the command requests the local matrix, including the host-only
ZerusKit tests. `--base` compares the two commits, including both sides of
renames. Known platform-only paths narrow the jobs. Shared or unknown inputs
retain full coverage. Repeat `--platform` to select machines explicitly.
Repeat `--job` for missing Linux or Mac jobs or independent Windows
`rust-*` and `native-*` steps. Mac CLI consumers include the exact-source
debug producer. Windows package checks share one guest and its producer
chain. The VM controller accepts repeated `--check` arguments for the
independent steps. A partial selection cannot qualify a full matrix.
`--case` selects exact diagnostics and can be repeated to group failures.
The plan shows each machine's selection. Windows and macOS Python suites
and Arch-specific Rust tests stay on their respective platforms. Shared
cases run on all selected machines. An incompatible filter is rejected
if it would drop an explicit case. Use the disposable Windows matrix for
installer survival, which needs the freshly verified ZIP and setup program.
Use `--repeat 2` to check order or scheduling effects. A plan or incomplete
selection returns 2, a detected failure returns 1, and a successful requested
selection returns 0. Review exclusions separately from the result.
Each platform records time spent inside completed checks in `check_seconds`.
Linux reports time waiting for the shared slot separately in `queue_seconds`.
The controller keeps reports private. Unix step shells use `umask 022`
inside their isolated workspaces so that permission fixtures can create
both public and private directories with the requested modes.
The separate `elapsed` value covers the coordinator call, including any
queueing and VM startup. For imported reports it measures only the import.
Retries retain their own durations.

Keep the machine inventory private. Pass `--config PATH` or create
`~/.config/zerus/local-matrix.toml` with absolute paths appropriate to each
computer. For example, a preprovisioned lab could use

```toml
results = "/srv/example/diagnostics"
[linux]
cache = "/srv/example/ci-cache"
online = true
slirp = "/srv/example/private-bin/slirp4netns"
tool_bin = "/srv/example/private-bin"
android_cache = "/srv/example/android"
[macos]
host = "example-mac"
root = "/Users/example/ci"
repo = "/Users/example/zerus"
python = "/Users/example/ci/venv/bin/python3"
[windows]
lab = "/srv/example/windows-lab"
```

The Linux section also accepts `heavy`, `kernel` and `docker_subnet` under the same
constraints as the individual adapter. The Mac must already have an SSH
alias, a local public repository and an isolated Python environment with
PyYAML. The coordinator transfers the selected commit's CI helpers with
batch-mode SSH. The Mac verifies their bytes and keeps the original logs.
Before starting the Mac adapter the coordinator waits up to 20 minutes for
another local build to release the shared slot. The adapter still acquires
the lock itself. The connector smoke suite receives its explicit build path
in the private checkout. Historical fixture manifests receive no cache links.

The Windows entry selects a provisioned VM controller on Arch. Its
`check REPO SHA --receipt NEW_FILE` command writes one job ID and accepts
`--mode matrix` or repeated exact cases. It owns overlay creation,
offline dependencies, limited-user submission, evidence collection and
rollback. The controller must return the request, process exit, guest report
and confirmed rollback in `runs/ID`. The disposable guest runs
`scripts/ci/disposable-windows.py` only from a new instance with a dedicated
profile. It checks hashes of the CLI, GUI, ZIP and installer before handing
them to subsequent steps, and exercises registration and installer survival.
Provision both `python.exe` and `python3.exe` in the guest. The latter must
run the same pinned interpreter for the legacy pipe fixture. A missing
command presents as a timeout while waiting for the synthetic child process.
For the full Windows rehearsal or `rust-14` and `native-9`, start a single
limited worker in an interactive session on that disposable guest. Clear
any temporary logon configuration before testing. The coordinator also
requests `--interactive` for focused desktop, Windows platform and Tauri
cases. The controller records
`interactive: true` in the request and captures `desktop.json` with the
same run ID, `interactive: true` and a positive integer `session`. The
worker independently checks its process session and interactive status.
After verification, it logs `Verified limited desktop SESSION for ID` in
the first 64 KiB of `run.log`. A missing or mismatched proof invalidates
desktop success. Never configure a persistent desktop login on the host.

The standalone Windows core checks exclude the hosted frontend adversary.
The local shell checks retain the native runtime tests and exclude the
three hosted adversaries and failure-only hosted loader. The adapter pins
the source recipe and refuses unknown edits. It never sets a hosted
identity. The original scripts and release requirements remain unchanged.
Keep the ordinary owner-machine exclusions below. Hosted membership,
authenticated agents and system-wide runtime installation stay separate.

To collect results already being produced, supply `--evidence linux=REPORT`,
`--evidence macos=REPORT` and `--evidence windows=REPORT` as appropriate.
Omitted selected platforms start a new local job. Use `--linux-retry REPORT`
with original Linux evidence to attach a later exact-step retry. The report
keeps recovered jobs separate from first-attempt passes. A different SHA,
workflow, step body, missing log or unexecuted step cannot clear a failure.

On Arch, run the command from the checkout containing the runner, choosing an
exact commit hash. The checked commit does not itself need to contain the runner.
The runner fetches the commit and its full ancestry into a private bare
repository. Job checkouts share that object store read-only. This keeps local
branches, unrelated tags and uncommitted files out of the history scan.

```sh
python3 scripts/ci/local-linux.py --sha COMMIT \
  --output /path/to/new-private-results \
  --cache /path/to/private-local-ci-cache \
  --online --workers 4 --heavy /path/to/shared-heavy
```

The host needs Python with PyYAML, bubblewrap with unprivileged user namespaces,
D-Bus, Fish, the Rust 1.100.1 toolchain including rustfmt/clippy, and
the native build dependencies documented in installation.md. Online mode also
needs slirp4netns (a private executable can be selected with `--slirp`). The
CLI job builds its workflow's exact tmux in its private home. For the pinned
Python 3.14 setup step, it checks the host interpreter version, creates a
private environment with venv and checks its bundled pip before adding it
to the job's PATH. The system Python does not need a global pip installation.
Use `--tool-bin` for additional private fixture executables, including Fish.
Without Fish, the report marks the CLI job as not run.
PostgreSQL checks use Docker, the workflow's pinned official image, a unique
private network and an original labelled container, without published host ports.
They never connect to a pre-existing database. Package installation on the host
is not part of this command.

When Docker's default address pools are exhausted, choose an unused RFC 1918
IPv4 subnet (/24 through /29) after checking host and VPN routes and existing
Docker networks. Pass it as `--docker-subnet CIDR`. The two container jobs use
separate labelled networks in sequence. A conflict fails the job. The runner
never prunes networks or changes daemon settings.

The default and maximum worker limit is four. CPU affinity, Cargo/libtest and Python worker
counts are capped. Before starting each check, the runner waits if the one-minute
host load exceeds 20; ten minutes above that ceiling leaves the remaining checks not run.
It lets an already running check finish. A 40 GiB free-space floor stops new work.
Neither resource refusal restarts the waiting budget for every remaining check.
Use `--workers` and `--max-load` to lower those limits for a busy host.

`--heavy` names the operator's shared build wrapper (or `heavy` on PATH).
Every check acquires one slot before starting its namespace, then retains it
until that original namespace and its network helper settle. Queue time does
not consume the check's execution timeout. The wrapper and its control files
stay outside the test namespace. A refused or prematurely ended slot cannot
produce a passing check. Load and disk space are checked again after queuing;
a changed resource limit refuses new work before any check body starts.
Checks run one at a time.

Each job uses its own detached clean checkout, private home, PID/network/IPC
namespaces, short temporary socket directory and D-Bus session. It inherits no
`HGS_*`, desktop-service, agent-account or display selection. Online mode gives
the namespace outbound access with host loopback disabled. No host credentials,
agent homes, tmux socket or Docker daemon socket are mounted into the checks.
Headless Xvfb uses software Mesa; the owner's display and GPU are not used.
Network setup may be recreated at most twice after a verified refusal before
the test-entry write. The old namespace/helper must settle first. The entry is
latched before writing; any uncertainty after it, or any test failure, is never
retried. These preparation refusals stay visible in the report.

Only public tool/cache data are seeded. The cache and Cargo target are
locked for the run. `--target /path/to/exclusively-used-target` can reuse a build
tree; do not select a target another build is using. The exact CLI and fake agent
are rebuilt before Python integration; failure refuses reuse of an older binary.
The CLI's debug, shell smoke, Python and release-build bodies are read from its
own script. Shell failure does not conceal the later Python failures. An unknown
script layout refuses rather than guessing how to split it.
When the same run has already executed the pinned root Rust suite in
`quick`, the CLI uses the script's separate debug phase. Its receipts link
to the original unit log hash. A shared failure remains red. A filtered
request, missing receipt, changed log or different recipe keeps the inline
suite. Both paths retain the dedicated one-shot CLI probes.
Replica (including `test-without-team`), the parallel `client-core` format/lint/test
job and latest-agent steps call the same scripts as GitHub. The runner substitutes
only the resolved source commit in that native step; unknown workflow expressions remain not run.

On Linux the namespace mounts the Cargo cache at the root target directory.
The fast source checks have their own checkout without that mount. Scanning
compiled Rust metadata from another job can flag embedded test fixtures.
Keep the full scan of source, history and files generated in the same job.
The Arch package builder creates a second source tree inside its container.
There the Cargo wrapper keeps the target directory real and links only the
debug and release profiles to the cache. The previous-version verifier
uses the builder's own temporary target inside the container so it cannot
reuse objects from the current source. Both arrangements let tests open
their fixture directories without following links. Only the mobile jobs need
a package-relative cache link. Historical source fixtures stay unchanged.
A private PID namespace can still change process ancestry
and ownership as observed by the program. For failures at that boundary, keep
the failing report and check the same binary in an isolated VM with its own
kernel, a disk-backed temporary filesystem and the same fixture tools. Never
disable caller checks or expose live sessions to make these tests pass.
Use a unique guest machine ID, devpts, a working C toolchain and the
complete verified fixture receipts. Confirm a tiny C program links before
starting tests that compile their own native helpers.
Set `kernel = "installed"` under `[linux]` or pass `--kernel installed`
to `local-linux.py` to use an isolated KVM guest for exact selections,
root units, CLI integration and native agents, the relay compatibility
step and Tauri tests. The installed Arch `linux` package must resolve to
one module tree with a matching kernel. To select a specific installed
release, supply the directory name under `/usr/lib/modules`. The profile
requires UID and GID 1000, access to KVM, QEMU with virtio-9p, cpio,
zstd, kmod, e2fsprogs, 12 GiB guest RAM and a sparse 12 GiB scratch disk.
The existing bubblewrap mounts, CPU limit, network policy and shared
build slot remain in effect. The guest sees its private checkout and
build cache, a read-only system tree, a fresh machine ID and its own
disk-backed temporary filesystem. The Codex compatibility step stages a
private 2 GiB ext4 source volume so its time-bounded Git check runs on a
local filesystem. Test commands run unprivileged.
The report includes kernel and initramfs hashes. A successful QEMU
exit without a single valid guest exit record is inconclusive.
For example, the root-owned connector fixture needs a real UID 0 for
`/bin/echo`. A single-user namespace can report the overflow UID instead
and show its own PID 1 as the user running the tests.

`report.json` is saved after checks, with the commit, workflow/runner hashes,
step bodies and hashes, tool versions, exit codes and raw-log SHA256 values.
The exact runner/helper source is retained in `harness/` alongside its hashes.
Every job in `checks.yml` has a pass, fail or not-run status. A partially executed
job is not run unless a check actually failed, in which case it is fail. Logs
and the checkout remain in the private output directory for diagnosis. Namespace
children and network helpers physically exit before their check returns. A job
container retains its descendants until the job ends; timeout stops that original
container and never adopts a replacement. Owned service containers/networks are
removed at job completion. Never delete evidence
still cited in a report.

Phase 1 supports frontend, Quick, CLI, native Linux, connector, PostgreSQL,
Android and Arch package checks. Android installs public JDK 17, command-line
tools and the workflow's SDK/NDK/target versions into private caches. It never
changes the host JDK, Rust toolchain or SDK. `--android-cache` can select space on
another filesystem. The Arch package job runs its pinned container and preserves
its original unprivileged builder and installed-package verification.
It collects ccache statistics in that container only after the reset step
succeeds and supplies a single numeric start time. Local checks never publish
the cache. A missing reset or invalid output leaves the job incomplete.

GitHub checkout/cache/upload operations and hosted-machine disk cleanup
are replaced by local infrastructure, not executed on the host. Downloaded Node
uses the workflow's declared major and official checksums. Relay image/memory
qualification stays **not run locally, GitHub only**, by owner decision on
2026-11-07: rootless Docker has no delegated cgroups here. The host daemon socket
is not exposed to tests and the 256 MiB check is not weakened. Other actions,
unknown expressions and other platforms remain explicitly not run until their
local adapters are supplied. This is a local preflight, not
a release candidate builder or a substitute for GitHub's final clean matrix.

Exit 1 means a failed check; exit 2 means incomplete coverage or a refused local
prerequisite. An incomplete plan cannot report a fully green matrix. `--plan`
writes the exact job inventory without starting checks. `--jobs quick,client-core,cli` and
`--match REGEX` narrow a diagnostic run; exclusions remain visible in the report.

For the original 0.48.3 regression control, use commit
`83b4c5f21569c6a3ee12f9d47243e667c547e361` (the Fish picks on the 0.48.2 main
base). One run must expose the `creation_binding.rs` format diff, the
`test_hgs.sh` exact-ended-row failure and `test_pause.Recipes`' obsolete dry-run
parser. Do not fix the checked source to obtain the control result.

Native macOS and Windows adapters follow the Arch command. Their jobs stay
not run here; Linux fixture success is not native Mac or Windows qualification.

## Focused release checks

The diagnostic worker skips the CLI and fake agent builds for reviewed
controller-only Python suites. Unknown modules and mixed integration
selections retain their required binaries. On Windows, repeat `--focus` on
the native adapter for up to 16 independent groups in a single guest. Each
gets a new checkout and process tree. A locked receipt permits reuse of
source file timestamps only after success with the same commit, helper
hashes, compiler environment, tool versions and target volume. Consume the
receipt before execution. Failure, interruption or a full run invalidates it.
The Linux `fast` job gets its own target directory so the source scanner
still sees files created by the job without unrelated build metadata.

Set `PRIVATE_ROOT` to a persistent private directory outside the checkout.
Use a reviewed commit on the current computer. Each invocation gets a clean
checkout, independent results and a selection record. The local wrapper uses
the same platform prerequisites and isolation as the adapters below.

```sh
python3 -B scripts/ci/release.py local --root "$PRIVATE_ROOT" --jobs quick,client-core
python3 -B scripts/ci/release.py recheck --run "$RUN_ID" --root "$PRIVATE_ROOT" --watch 900
python3 -B scripts/ci/release.py recheck --root "$PRIVATE_ROOT" --repeat 2 \
  --case python:test_ci_health.Report.test_missing_cache_data_is_not_counted_as_a_miss
```

Use `--plan` to inspect the command, `--sha` to pin a full commit, or
`--watch SECONDS` to run once on the next local commit on your trusted
branch. The watcher stops on a merge, branch switch, rewrite or multiple
new commits. It never fetches code. Combine several `--run` and `--case`
arguments to consolidate failures. For Rust use `cli:`, `core:`, `tauri:`,
`arch-cli:` or `arch-tauri:` and the full libtest name. For a core integration
test use `core-test:TARGET::CASE` with the Cargo test target and the exact
libtest name in that target. For focused checks the Linux and Windows
adapters stage the reviewed diagnostic worker separately from the source
under test and record both identities. The Mac uses the worker from the
selected revision, so a new selector requires a revision that supports it.
Python takes a
discovered unittest method. Related checks include the Rust module, Python
class and changed Python test modules with their import and literal users
on both sides of the fix. `--exact-only` narrows this to named failures.
Even repetitions run Rust serially and reverse the Python order. Any failed
repetition fails the selection. Missing, ignored and skipped required cases
cannot pass. Dedicated native or worktree harnesses remain separate.

Exit 2 means a plan or incomplete coverage. Review outstanding jobs even
when the selected cases passed. Use the original job for ambiguous output
and other platforms. Full jobs keep exclusions in their own reports.
Windows requires `--until` and `--node-directory` inside the assigned guest.
Linux uses a configured heavy wrapper or a per-user local slot. Use the
default private cache exclusively with the runner. After a successful
focused run, the same source, runner and target can reuse Cargo timestamps.
An interrupted run or a different checkout invalidates this optimization.
See [Stable diagnostics and recovery](ci-and-aur.md#stable-diagnostics-and-recovery).

## Native Mac preflight

Run `scripts/ci/local-macos.py` on the Mac, selecting a full commit hash and a
new result directory below one private root. It takes the shared
`~/zerus-dev/.heavy.lock` without displacing another holder and releases only
its own lock. The Mac adapter reports every workflow job, including other
platforms and GitHub aggregates as not run.

```sh
python3 scripts/ci/local-macos.py --repo /path/to/public-source-cache \
  --sha FULL_COMMIT --root /path/to/private-mac-ci \
  --output /path/to/private-mac-ci/new-results --workers 4
```

The host supplies Xcode and Homebrew Python, tmux and build libraries. The
runner supplies a checksum-verified Node 24 and copies only the pinned public
Rust toolchain and registry into private caches. Rust components/targets are
added to that private copy. It does not install packages, select global Xcode,
accept licenses or use signing identities. Mac filesystem and signal isolation
uses Seatbelt, private homes and short temporary directories. This is not a
Linux PID or network namespace: ordinary outbound IP is available. Before any
test body, real synthetic controls must prove that file contents and process
signals outside the sandbox are refused, while an owned child can be reaped.

The system's setuid `ps` cannot run in Seatbelt. A private copy keeps its code,
removes setuid/private entitlements and receives an ad-hoc signature. The report
records the system and copied hashes and mode. It queries actual current-user
kernel data; it is not a fake process table or an installed helper observation.
The startup canary is created with exclusive, no-follow creation inside an atomically created private directory outside the test sandbox. Cleanup verifies the original directory and leaf identities, retaining replacements. Before any check, the runner also verifies its own Seatbelt policy denies SecurityServer and the securityd/secd credential-service namespaces. That control uses `sandbox_check` only: it makes no service lookup or keychain-item request. A check that needs these denied services stays unavailable; the runner never widens the boundary for it.

Worktree removal tests can require an inner `sandbox-exec` to protect
AppleDouble files. On a restricted Mac the outer Seatbelt policy can refuse
this second sandbox and strip the setuid bit from a synthetic lock file.
Reproduce on an empty private directory with the original profile before
attributing those failures to the product. Keep failures visible until
the cases are checked on an independent Mac runner.

Run the affected cases in a fresh macOS clone with the same controller.

```bash
python3 scripts/ci/local_matrix.py --sha FULL_COMMIT --mac-guest --platform macos \
  --case cli:state::worktree_cleanup::tests::a_search_only_ancestor_does_not_stop_the_deletion
python3 scripts/ci/local_matrix.py --sha FULL_COMMIT --mac-guest --job ios-kit
```

In the Mac adapter root, provision a private `isolated/` directory with a
verified Tart executable named `tart`, a reviewed copy of
`scripts/ci/local_mac_guest.py`, and an Xcode template with Tart Guest
Agent named `zerus-mac-base` under `TART_HOME=isolated/tart-home`.
Keep accounts and signing assets out of the template. The coordinator
verifies the installed helper's hash against its own copy. The helper
uses the shared build lock, checks the public commit, and stages a
read-only share containing that source, the private pinned Rust toolchain
and public registry inputs. Each clone runs without a network uplink,
clipboard, audio or shared writable directory. No test code runs in the
Mac host process. The report requires actual case results or a positive
Swift test count and confirmation of clone deletion. The package check
does not cover simulators, signing or upload.

The system binary and keychains stay untouched. Native original-child/signature
controls continue to select their own original executables.

The private Bash launcher preserves real login startup and the original command
and positional arguments. After startup, it restores only the private `ps`
directory ahead of system tools: macOS `path_helper` otherwise moves the
unusable setuid `/bin/ps` ahead of it. Explicit shell choices remain explicit.
The `mktemp` shim preserves explicit template paths and `-p` parents; only an
implicit parent is redirected to the private job directory. Neither routing
change adds Seatbelt permissions.

For a reviewed runner fix against frozen product source, select the separately
reviewed runner with `--runner-sha FULL_RUNNER_COMMIT`, while `--sha` remains the
product commit. Supply the unchanged `local*.py` helpers from that runner commit.
Preparation verifies their bytes against the immutable runner tree before any
helper executes, then compiles those captured bytes directly. Cached bytecode
and caller package paths cannot supply helper code. The command selects the
same interpreter in isolated mode before its other imports. The workflow and
job checkouts still come from the product tree. The
report records both `runner_commit` and `source_commit`, plus helper hashes.
This does not establish trust in an unreviewed runner: review is a prerequisite.
Compare affected target results with the original run rather than replacing its
failures. For CLI targets, include `cli-macos-debug` as their required exact-source
binary producer.

Self-contained Git snapshots require no external object directory grant.
The private Mac snapshot uses the public upstream URL for `origin` so
historical source checks can retrieve pinned commits missing from a shallow
cache without access to the owner's checkout.
Mac CLI jobs link the debug and release profiles inside the ignored root
target directory. The debug script's known allocation under `/tmp` uses
the existing private short directory instead. The runner records that
command's hash separately and retains the executed script with the report.

Run the ordinary units first. Cargo can relink the debug CLI during unit
compilation. The separate debug phase then builds both executables and
runs the one-shot checks even after a unit failure. Only that successful
phase records executable hashes for integration and real-agent tests.
The original unit failure still fails its job.
GitHub artifact admission/download/sealing is explicitly local infrastructure,
not a claimed artifact acceptance. The source script's remaining shell, Python
and release bodies run independently. Build/test results, sandbox prerequisite
failures, ignored controls and missing platforms remain distinct in the report.

The default Mac worker limit is six, the load ceiling ten and the disk floor
10 GiB. Use four workers on the 16 GiB machine, and lower limits when needed.
No installed GUI, LaunchAgent, agent home or existing tmux server is selected.
Display tests require the coordinator's current window. GitHub remains the final
clean matrix and sole release-candidate producer.

Apple's compiler/Python shims also use the OS per-user temporary directory even
when `TMPDIR` is private. Seatbelt permits only its `xcrun_db` cache names there,
plus nonrecursive reads of their ancestors. This is public compiler-cache data;
the rest of that directory, owner preferences and credentials are excluded.
The private Rustup copies disable self-update, so target installation cannot
try to replace the read-only runner proxies or the owner's Rustup.


## Native Windows preflight

`scripts/ci/local-windows.py` reads the selected exact source's workflow and
materializes clean Git checkouts from that immutable commit, excluding staged,
untracked and ignored files, then runs supported Bash bodies with private profiles and verified
Python3.13.15, Node24 and Rust1.100.1 tools. The private root supplies public tool
copies; no installer, global PATH or default-toolchain mutation is performed.
The controller needs PyYAML. For example, within a coordinator-admitted slot:

```powershell
python scripts/ci/local-windows.py --sha FULL_COMMIT --repo PRIVATE_SOURCE `
  --root PRIVATE_ROOT --output PRIVATE_ROOT/new-results `
  --node-directory node-v24.22.2-win-x64 --until $SlotEndUtc
```

The MSVC environment comes from the existing Visual Studio tools, with owner
user PATH entries removed and the actual MSVC linker selected ahead of Git's
unrelated `link.exe`. The adapter resolves the build volume before it sets
`CARGO_TARGET_DIR`. Starting a worker through the cache junction can trigger
the product's reparse-point refusal even when the binary is current. Keep
that refusal enabled. Four workers and a 10 GiB free-space floor bound each run.
`PRIVATE_ROOT/STOP` pauses before the next command and stops only the current
original private job. Each gated worker joins a non-breakaway kill-on-close job
before release. An assignment refusal closes the unreleased gate and settles
the same original worker. Completion waits for that job's physical settlement; no WMI,
PID adoption, path wildcard cleanup or existing scheduled task is used.

This is a private-profile preflight, not a Windows security sandbox. Use only
reviewed source under the coordinator's machine slot. Installer/runtime setup,
hosted frontend adversaries, shared desktop/registration checks and outside-job
bodies stay **not run**, with their reasons. No local result qualifies an
installed pair, public package or hosted adversarial check. A failed exact-source
build cannot hand an older cached executable to its later integration suite.
The report retains all workflow jobs, unchanged bodies/hashes, tool versions,
logs and the exact helper source. Remove private build trees when returning the
slot and retain cited reports/logs separately.


Mac checks default to `TZ=UTC` so Rust and Node agree on day boundaries under
Seatbelt. A step can still select another time zone explicitly.
Mac fixture runs receive `ZERUS_TEST_SHORT_TMPDIR` pointing at the job's owned,
short private temporary directory. The test fixtures otherwise keep their
existing `/tmp` defaults; the native worker's 104-byte socket check is unchanged.
OpenCode's private fixture explicitly supplies its own TMPDIR as well. The
installed Arch bundle check resets XDG roots along with HOME, so its fake manager
and the tested setup command inspect the same private drop-ins. No owner or
container-builder profile is used as fixture state.

The full iOS job stays on GitHub because global Xcode selection and device
services lack local isolation. An explicit `--jobs ios-kit` runs the host
Swift package tests and their pinned replica build when the exact job steps,
installed toolchain and SDK support them. Simulator, signing and upload
remain excluded. The runner refuses mixed commands that select global Xcode.
The other Mac jobs use the supplied SDK through a private DEVELOPER_DIR, without
changing global tool selection or accepting a licence.
The host test requires the five Rust targets listed in
`mobile/ios/scripts/build-replica.sh` in the runner's private Rustup cache.
On hosts that refuse nested Seatbelt profiles, the SwiftPM manifest
compilation can fail even after the replica has built. Keep the isolation
in place and record this as missing Swift test coverage. Verify the host
package in a disposable Mac environment before relying on its results.
