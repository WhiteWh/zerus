# Native macOS leftover-removal qualification

## Protected directory removal

The Mac CLI removes a reviewed file by its single name under a pinned parent.
For directories it runs the system `/bin/rmdir` under `/usr/bin/sandbox-exec`.
The fixed policy denies file unlink and permits directory unlink only.
The child changes to the held parent with `fchdir`, clears the inherited
environment and receives one relative component. Both the nested and root
paths use this helper. There is no unsandboxed fallback.

The reason for isolating the last step is the kernel's
[AppleDouble sweep](https://github.com/apple-oss-distributions/xnu/blob/main/bsd/vfs/vfs_subr.c#L11042).
It can issue additional unlink operations in the caller's context after
an apparently empty directory changes. The helper is deliberately unable
to perform those additional file removals. A late empty-directory swap
can still remove an empty replacement. The helper never walks its contents.

Before recording the person's single-use attempt the CLI performs two
controls in a private temporary directory. The helper must remove an empty
directory and refuse a directory containing an ordinary `._payload` file
with its bytes intact. Missing system tools, an unexpected diagnostic or
a failed control yields the existing kept/v1 outcome. A failure during
removal keeps the original attempt record for review and cannot trigger
a retry. The full permission, ownership, mount, process and session checks
still apply.

### Native result on 16 December 2026

On macOS 27.2.1, Apple Silicon, the protected helper removed the empty
controls. It preserved the exact bytes inserted into an already checked
directory and the bytes in an unreviewed replacement directory. Both
results held at the root and at a nested name. On the same system the
raw control removed the synthetic payload in all four cases.

## Earlier raw syscall qualification

No replacement-preserving raw removal guard was established on 14 November
2026 for zerus-ty94.6 and zerus-ty94.6.2.

The qualification used macOS 27.2 / Darwin 27.2.0 on arm64, with source
`cabae1c85`, a private clone, synthetic directories, the shared heavy lock and
immediate removal of private targets. The raw controls checked the named inode
against a held directory fd and enumerated that held directory as empty. The
swap or insertion occurred after those final checks, immediately before the
syscall. No real worktree or existing user folder was a removal target.

| Candidate | Valid empty control | Late root and nested replacement |
| --- | --- | --- |
| `unlinkat(parent, name, AT_REMOVEDIR)` after identity and empty census | Removed | Removed arbitrary `._payload` bytes and the replacement |
| The same call with `AT_NODELETEBUSY` | Removed | Also removed the unreviewed bytes and replacement |
| `unlinkat(held, ".", AT_REMOVEDIR)` | `EINVAL` | Refused; cannot perform the required empty removal |
| `unlinkat(held, "", AT_REMOVEDIR)` | `ENOENT` | Refused; cannot perform the required empty removal |
| The empty-path call with `AT_FDONLY` | `EINVAL` | Refused; cannot perform the required empty removal |

An ordinary nonempty file was preserved with `ENOTEMPTY`, establishing the
contrast with the arbitrary AppleDouble-prefixed name. Adding `._payload` to
the same reviewed inode after an empty census also lost its bytes at both
root and nested names. A final census therefore does not close the gap, and
an fd-only operation that cannot remove a valid empty directory is not a
usable deletion guard. These observations do not claim that every possible
native strategy has been ruled out; they do not justify re-enablement.

## Repeating the native checks

Use an explicitly authorized native window, a private clone below
`~/zerus-dev`, synthetic temporary directories and the shared
`~/zerus-dev/.heavy.lock`. Check free space first. Clear inherited `HGS_*`, use
four Cargo jobs and a private target and temporary directory, and remove the
target immediately after the native run. Never displace another lock holder
or use an existing worktree or folder as the canary.

Select the protected and raw controls separately with
`cargo test --locked --bin hgs -- <name> --exact --ignored --nocapture`.

- `state::worktree_cleanup::tests::macos_late_swap_preserves_appledouble_payload_at_root_and_nested_names`
  checks both removal sites after a late root or nested swap and after
  insertion into the held object. It also requires successful empty removal.
- `state::worktree_cleanup::tests::macos_raw_appledouble_observations_do_not_qualify_deletion`
  intentionally invokes unprotected syscalls on fresh synthetic directories.
  Inspect `payload_intact` in `APPLEDOUBLE_KERNEL_OBSERVATIONS` independently
  of the test exit status. Never use raw removal in production on macOS.
- `tests/test_worktrees.py` seeds a private legacy partial-removal record.
  It checks that stale consent preserves data, permissions and the record.
  Fresh confirmation removes the reviewed folder and keeps the branch.
  The Rust refusal fixture independently forces an unavailable guard and
  checks that it spends no attempt.
