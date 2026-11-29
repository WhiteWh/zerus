# Member requalification and coordinator landing

This opt-in recipe prepares an exact source for an ordinary review PR. It is
guidance for members and the separately authorized coordinator, **not engine
enforcement**. A Land verdict still contains ordinary findings. It does not
attest test execution, approve a PR, prove a merge, or grant Git authority.
The kernel-attested qualified-commit/main-base receipt is separate future work.

The lead queues and coordinates work. A member merges and tests in its own
worktree; the coordinator keeps publication, PR review and merge decisions.
Neither the service nor the readiness checker fetches, pushes, opens a PR or
merges into main through this recipe. Existing task, holder, stage-generation,
acceptance and integration guards continue to apply.

## Choose the recipe explicitly

The example [template bundle](examples/team-landing-bundle.json) adds a final
Land stage held by a landing preparer after independent review and testing.
Review it before importing through the existing Team catalog UI or CLI. It is
not a built-in default and does not modify existing teams. Its example settings
enable Land stages but grant no standing delegations; the person reviews those
choices when creating a team. Existing teams enable Land stages through the
person's normal settings action. A lead cannot enable the switch.

The task must name the coordinator with a durable session reference and state
the coordinator's publication scope. The coordinator is separate from the Team
lead; naming the lead as coordinator grants it no Git authority. A missing
coordinator is a question for
the lead/person, not permission to guess a destination. Independent-agent
handoffs use the existing scoped `hgs wait` and guarded-send protocol. Preserve
the task's original acknowledgment/report/verdict command and attempt identity.

## The member prepares an immutable source

1. Read the original implementation report and current integration state.
   Pin the team ID, stage node and generation, reported commit, and integration
   commit for this batch. These are identities, not names or mutable labels.
2. Obtain the admitted current main through the coordinator's approved process.
   Use exactly `refs/heads/main` or `refs/remotes/origin/main` in the local
   repository. The checker does not fetch or establish that a cached ref is
   the latest remote main. Refreshing and checking remote identity remain the
   coordinator's responsibility; no new network or push authority is granted.
3. Use a private member worktree/branch, not the integration branch or an
   owner's checkout. Keep the integration history, include the reported commit,
   and merge the pinned main. Never reset or rewrite either history. Resolve
   conflicts only within the assigned write scope and disclose them for the
   coordinator's fresh review.
4. Pin the resulting full commit hash as the qualified source. Run the relevant
   maintained package checks there, or reuse confirmed evidence for that exact
   source. Do not start a second full matrix for a source already under full
   verification. A different source or main tuple cannot silently borrow those
   gate records. An interrupted merge or publication needs inspection of its
   original outcome, never blind replay.
5. Record a bounded manifest and the actual gate logs in private evidence
   storage. Keep credentials, private transcripts and owner state out of them.
   Report failures and unavailable platforms honestly. The checker reads these
   records; it never runs a command taken from them.

Choose checks from the repository's maintained CI entry points for every touched
package, including strict compiler/lint checks where applicable. For example,
replica changes need the replica crate's maintained checks, not merely the CLI's
tests. Review merged conflict resolutions as new code. A successful pre-merge
test on the original implementation is not qualification of a later merge.

The checker groups changed files by the closest regular tracked manifest
(`Cargo.toml`, `package.json`, `Package.swift`, `pyproject.toml`, `CMakeLists.txt`
or Gradle build file). It considers both source and main trees so a deleted
package is not lost. Unclassified paths belong to `.`. Every touched group
needs a gate report. This checks declared coverage, not whether the chosen test
is sufficient: the coordinator reviews the changed paths and check selection.
Gitlink changes remain in that inventory even when local Git configuration
ignores submodules; a root-level gitlink requires `.` coverage.
Fixture manifests can create additional inventory groups. One maintained check
may cover several groups; the coordinator reviews that claim rather than
assuming each manifest names a separately executable project.

## Record and check the tuple

The manifest schema is version 1. Replace the example hashes with full lowercase
commit hashes and the log digest with its SHA-256. All records refer to the same
qualified source and main. The `check` string is descriptive data and is never
executed by the checker.

```json
{
  "schema": 1,
  "team": "00000000-0000-4000-8000-000000000170",
  "node": 7,
  "generation": 2,
  "source_commit": "<qualified source>",
  "main_base": "<main included in that source>",
  "main_ref": "refs/remotes/origin/main",
  "reported_commit": "<original implementation report>",
  "integration_commit": "<integration snapshot for this batch>",
  "gates": [{
    "id": "replica-focused",
    "check": "the maintained replica checks actually run",
    "packages": ["crates/replica"],
    "source_commit": "<qualified source>",
    "main_base": "<main included in that source>",
    "exit_code": 0,
    "log_file": "replica.log",
    "log_sha256": "<SHA-256 of those log bytes>"
  }]
}
```

The coordinator supplies the expected identities from the original handoff,
not by trusting replacements in a changed manifest. For example, with ordinary
task-specific shell variables already set, `landing_checker` is the absolute
path of the reviewed checker in the coordinator's trusted checkout, not a file
from the unreviewed candidate. `landing_git` is the absolute path of trusted
installed Git, selected independently by the coordinator, never supplied by a
member, read from its evidence or discovered through a candidate-controlled PATH.
The checker requires that explicit executable and never searches PATH or the
current directory for Git. Keep publication credentials out of this read-only
step. Candidate code and evidence text must never select executables or commands
for the coordinator.

```sh
python3 -I "$landing_checker" \
  --git-executable "$landing_git" \
  --repo "$landing_repo" --manifest "$landing_manifest" \
  --evidence-root "$landing_evidence" \
  --team "$landing_team" --node "$landing_node" --generation "$landing_generation" \
  --source "$landing_source" --main "$landing_main" \
  --reported "$landing_reported" --integration "$landing_integration" \
  --main-ref refs/remotes/origin/main
```

The selected repository must be the actual Git worktree root, not a subdirectory
from which Git discovers an enclosing checkout. The checker first requires that
root's own `.git` directory or bounded regular worktree gitfile as a preflight;
that marker alone cannot prove a root. Only the coordinator's independently
pinned Git is launched to confirm the exact root, even for an invalid marker.
The read-only check requires
the source to contain the pinned main, original report and integration commits.
It compares the selected literal main ref before
and after validation. Stale main refuses, including a change during the read.
It checks each successful member gate record's exact source/main tuple, package
coverage and log hash. Original evidence descriptors stay held through final
hash/identity checks; linked, special, replaced, truncated or oversized inputs
refuse. No partial readiness is printed on a refusal.
Git transports are disabled, and credentials and SSH authentication environment
variables are not forwarded to its local metadata queries.

Bounds are a 64 KiB manifest, 32 gates, 16 MiB per log and 64 MiB of logs in total;
at most 2,048 changed paths, and 8 MiB/100,000 entries per source/main tree;
a shared 15-second read budget with shorter Git query deadlines and bounded
child settlement. These cooperative limits do not
preempt a blocked kernel/filesystem call. Unknown reads are not success.

## The coordinator owns the PR boundary

Success is `ready_for_coordinator_review` with `evidence_kind: member_report`.
It is not a trusted execution certificate, current-holder proof, acceptance or
merge receipt. Independently review the current Team attempt/authority through
the normal protocol, the source diff, conflicts, gate choice and actual evidence.
The checker cannot tell whether a member lied about execution or chose an
inadequate check. It does not replace ordinary PR review, CI or release gates.

Refresh/compare the actual remote main and source branch through the approved
coordinator workflow before publication and again before merge. The selected
local ref must represent that reviewed main. If main or source changed, do not
publish or merge on the old tuple: give the member fresh qualification work.
If remote publication had an unknown outcome, inspect that original request,
ref and PR first; never publish it again automatically.

Open the ordinary review PR on the qualified source branch only after those
checks, clearly naming its source and main base. A previous review of the
implementation does not approve new conflict resolution in the qualified source.
The coordinator follows the repository's normal review and merge policy; the
lead never builds, tests, merges or pushes the member's work. Report preparation,
an opened PR and an actual main merge as distinct outcomes. A generic Land pass
must never be presented as kernel proof that main was updated.

The preparer does not give a Land pass merely because the coordinator
acknowledged the handoff. Wait for the normal guarded result confirming that the
exact-source review PR was opened, then report that outcome with the original
stage verdict command. A refusal or stale main needs new qualification work;
an unknown publication outcome needs inspection, not another publication.

## What the synthetic witness covers

`tests/test_team_landing_recipe.py` creates a private Git fixture. A synthetic
member implements, merges a newer main and actually runs a small package test;
the coordinator then invokes the production checker without changing refs or
evidence. An independent main advance during that read refuses without a second
merge/test. Other controls reject stale source/task tuples, failed or mismatched
gate evidence and unsafe files. This is a repository-recipe witness, not an
installed Team, real provider, remote publication or engine-attested verdict.
