#!/usr/bin/env python3
"""Read-only readiness for coordinator review, not an engine-attested verdict.

This checks a member's bounded evidence against exact Git objects and the
coordinator's expected tuple. It never runs gates, fetches, writes refs, opens
a PR, or claims that member-supplied test reports are independently verified.
"""
import argparse
import contextlib
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import re
import signal
import stat
import subprocess
import sys
import threading
import time
import uuid

MIB = 1024 * 1024
MAIN_REFS = ("refs/heads/main", "refs/remotes/origin/main")
MARKERS = {"Cargo.toml", "package.json", "Package.swift", "pyproject.toml",
           "CMakeLists.txt", "build.gradle", "build.gradle.kts"}
OID = re.compile(r"(?:[0-9a-f]{40}|[0-9a-f]{64})\Z")
DIGEST = re.compile(r"[0-9a-f]{64}\Z")
IDENTIFIER = re.compile(r"[A-Za-z0-9][A-Za-z0-9_.:-]{0,79}\Z")
GIT_ENVIRONMENT = {"PATH", "HOME", "SYSTEMROOT", "WINDIR", "COMSPEC", "PATHEXT", "SYSTEMDRIVE",
                   "TEMP", "TMP", "TMPDIR", "USERPROFILE", "HOMEDRIVE", "HOMEPATH",
                   "LANG", "LC_ALL", "LC_CTYPE", "TZ"}


class Refused(ValueError):
    pass


def require(condition, message):
    if not condition:
        raise Refused(message)


class Budget:
    def __init__(self):
        self.deadline = time.monotonic() + 15
        self.bytes = 0

    def left(self):
        remaining = self.deadline - time.monotonic()
        require(remaining > 0, "The readiness read exceeded its deadline.")
        return remaining

    def read(self, count):
        self.left()
        self.bytes += count
        require(self.bytes <= 130 * MIB, "Evidence exceeds the total read budget.")


def stamp(info):
    return info.st_dev, info.st_ino, info.st_size, info.st_mtime_ns


class Evidence:
    """Keep the original descriptor through the final namespace/hash check."""
    def __init__(self, path, limit, budget, stack):
        self.path, self.limit, self.budget = path, limit, budget
        before = path.lstat()
        require(stat.S_ISREG(before.st_mode), "Evidence must be a regular file, never a link.")
        require(before.st_size <= limit, "An evidence file exceeds its byte bound.")
        flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0)
        descriptor = os.open(path, flags)
        self.file = stack.enter_context(os.fdopen(descriptor, "rb"))
        opened = os.fstat(self.file.fileno())
        require(stat.S_ISREG(opened.st_mode) and stamp(opened) == stamp(before),
                "An evidence object changed while it was opened.")
        self.original = stamp(opened)
        self.sha = None

    def read(self, keep=False):
        self.budget.left()
        self.file.seek(0)
        digest = hashlib.sha256()
        result, count = [], 0
        while True:
            chunk = self.file.read(min(64 * 1024, self.limit + 1 - count))
            self.budget.read(len(chunk))
            if not chunk:
                break
            count += len(chunk)
            require(count <= self.limit, "An evidence file grew beyond its bound.")
            digest.update(chunk)
            if keep:
                result.append(chunk)
        require(count == self.original[2]
                and stamp(os.fstat(self.file.fileno())) == self.original
                and stamp(self.path.lstat()) == self.original,
                "An evidence object or its named version changed.")
        value = digest.hexdigest()
        require(self.sha is None or self.sha == value, "Evidence changed during readiness validation.")
        self.sha = value
        return b"".join(result) if keep else value


class Git:
    def __init__(self, repo, budget, executable):
        self.repo, self.budget = Path(repo).resolve(strict=True), budget
        self.admit_root()
        self.environment = {key: value for key, value in os.environ.items()
                            if key.upper() in GIT_ENVIRONMENT}
        self.environment.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull,
                                GIT_CONFIG_COUNT="0", GIT_TERMINAL_PROMPT="0",
                                GIT_OPTIONAL_LOCKS="0", GIT_NO_LAZY_FETCH="1",
                                GIT_GRAFT_FILE=os.devnull, GIT_ALLOW_PROTOCOL="", LC_ALL="C")
        selected = Path(executable)
        require(selected.is_absolute(), "Pin the coordinator's trusted installed Git by absolute path.")
        selected = selected.resolve(strict=True)
        require(selected.is_file() and os.access(selected, os.X_OK)
                and not selected.is_relative_to(self.repo),
                "Use trusted installed Git outside the selected repository.")
        self.executable = str(selected)
        _, root = self.run(["rev-parse", "--show-toplevel"])
        require(root.endswith(b"\n")
                and Path(os.fsdecode(root[:-1])).resolve(strict=True) == self.repo,
                "Select the actual Git worktree root, never an enclosing checkout discovered from a subdirectory.")

    def admit_root(self):
        # Cheap preflight only. An invalid marker may still allow discovery;
        # exact-root confirmation uses the coordinator's independently pinned
        # Git, never a tool discovered from PATH or a candidate repository.
        marker = self.repo / ".git"
        try:
            info = marker.lstat()
        except OSError as error:
            raise Refused("Select the actual Git worktree root with its own .git directory or gitfile.") from error
        if stat.S_ISDIR(info.st_mode):
            return
        with contextlib.ExitStack() as stack:
            raw = Evidence(marker, 4096, self.budget, stack).read(keep=True)
        require(raw.startswith(b"gitdir: ") and raw.endswith(b"\n")
                and raw.count(b"\n") == 1 and len(raw[8:].strip()) > 0 and b"\0" not in raw,
                "Select the actual Git worktree root with an ordinary worktree gitfile.")

    def run(self, args, limit=64 * 1024, allowed=(0,)):
        self.budget.left()
        command = [self.executable, "--no-pager", "--no-replace-objects", "--no-optional-locks",
                   "-c", "core.fsmonitor=false", "-c", "gc.auto=0",
                   "-c", "maintenance.auto=false", "-C", str(self.repo), *args]
        process = subprocess.Popen(command, stdin=subprocess.DEVNULL,
                                   stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                   env=self.environment, start_new_session=os.name != "nt")
        outputs, overflow, unreadable = [bytearray(), bytearray()], threading.Event(), threading.Event()

        def stop():
            if process.poll() is None:
                try:
                    if os.name == "nt":
                        process.kill()
                    else:
                        os.killpg(process.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass

        def drain(pipe, index, cap):
            try:
                with pipe:
                    while True:
                        chunk = pipe.read(64 * 1024)
                        if not chunk:
                            return
                        if len(outputs[index]) + len(chunk) > cap:
                            overflow.set()
                            stop()
                            return
                        outputs[index].extend(chunk)
            except Exception:
                unreadable.set()
                stop()

        readers = [threading.Thread(target=drain, args=(process.stdout, 0, limit), daemon=True),
                   threading.Thread(target=drain, args=(process.stderr, 1, 32 * 1024), daemon=True)]
        for reader in readers:
            reader.start()
        try:
            process.wait(timeout=min(4, self.budget.left()))
        except (subprocess.TimeoutExpired, Refused) as error:
            stop()
            process.wait(timeout=2)
            raise Refused("A read-only Git query did not finish; no readiness was established.") from error
        finally:
            stop()
            process.wait(timeout=2)
            for reader in readers:
                reader.join(timeout=0.5)
        require(not any(reader.is_alive() for reader in readers), "Git output custody did not settle.")
        require(not unreadable.is_set(), "Git output was not read completely.")
        require(not overflow.is_set(), "Git metadata exceeds its output bound.")
        require(process.returncode in allowed, "A required read-only Git query refused.")
        self.budget.left()
        return process.returncode, bytes(outputs[0])

    def main_oid(self, reference):
        code, _ = self.run(["symbolic-ref", "--quiet", reference], allowed=(0, 1))
        require(code == 1, "The selected main ref must be direct, never a symbolic alias.")
        _, raw = self.run(["show-ref", "--verify", "--hash", reference])
        value = raw.decode("ascii").strip()
        require(OID.fullmatch(value), "The selected main ref is unavailable.")
        return value

    def commit(self, value):
        require(isinstance(value, str) and OID.fullmatch(value), "Use a full lowercase commit hash.")
        _, kind = self.run(["cat-file", "-t", value])
        require(kind == b"commit\n", "The pinned object must be a commit, never a tag or expression.")

    def contains(self, ancestor, source):
        code, _ = self.run(["merge-base", "--is-ancestor", ancestor, source], allowed=(0, 1))
        require(code == 0, "The qualified source does not contain the pinned main, report or integration commit.")

    def package_roots(self, commit):
        _, raw = self.run(["ls-tree", "-r", "-z", "--full-tree", commit], limit=8 * MIB)
        require(not raw or raw.endswith(b"\0"), "The tree inventory is incomplete.")
        require(raw.count(b"\0") <= 100000, "The tree inventory exceeds its entry bound.")
        rows = raw[:-1].split(b"\0") if raw else []
        roots = {"."}
        for row in rows:
            metadata, path = row.split(b"\t", 1)
            mode, kind, _ = metadata.split(b" ")
            path = PurePosixPath(path.decode("utf-8"))
            if mode in (b"100644", b"100755") and kind == b"blob" and path.name in MARKERS:
                roots.add(str(path.parent))
        return roots

    def paths(self, main, source):
        _, raw = self.run(["diff", "--no-ext-diff", "--no-textconv", "--no-renames",
                           "--ignore-submodules=none", "--name-only", "-z", main, source, "--"], limit=MIB)
        require(raw and raw.endswith(b"\0"), "There is no complete nonempty landing diff.")
        require(raw.count(b"\0") <= 2048, "The landing diff exceeds its path bound.")
        paths = raw[:-1].decode("utf-8").split("\0")
        require(all(path and not path.startswith("/") and ".." not in path.split("/") for path in paths),
                "The landing diff contains an unsupported path.")
        return sorted(paths)


def object_fields(value, required):
    require(isinstance(value, dict) and set(value) == set(required), "The evidence schema has missing or unknown fields.")


def no_duplicates(pairs):
    result = {}
    for key, value in pairs:
        require(key not in result, "Duplicate evidence fields are refused.")
        result[key] = value
    return result


def package_for(path, roots):
    for directory in PurePosixPath(path).parents:
        if str(directory) in roots:
            return str(directory)
    return "."


def check(repo, manifest_path, evidence_root, expected, *, git_executable):
    """All expected identity fields come from the coordinator, not the file."""
    budget = Budget()
    require(expected["main_ref"] in MAIN_REFS, "Select one explicit local main ref.")
    require(str(uuid.UUID(expected["team"])) == expected["team"], "Use the canonical team ID.")
    require(type(expected["node"]) is int and 0 < expected["node"] <= 2**32 - 1
            and type(expected["generation"]) is int and 0 <= expected["generation"] <= 2**32 - 1,
            "Use the exact task node and generation.")
    repo, evidence_root = Path(repo).resolve(strict=True), Path(evidence_root).resolve(strict=True)
    repo_object = repo.stat().st_dev, repo.stat().st_ino
    root_version = stamp(evidence_root.stat())
    require(evidence_root.is_dir(), "The evidence root must be a directory.")
    git = Git(repo, budget, git_executable)
    with contextlib.ExitStack() as stack:
        manifest = Evidence(Path(manifest_path).absolute(), 64 * 1024, budget, stack)
        raw_manifest = manifest.read(keep=True)
        try:
            data = json.loads(raw_manifest, object_pairs_hook=no_duplicates)
        except Refused:
            raise
        except (ValueError, RecursionError) as error:
            raise Refused("The evidence JSON is malformed, ambiguous or too deeply nested.") from error
        object_fields(data, {"schema", "team", "node", "generation", "source_commit", "main_base",
                             "main_ref", "reported_commit", "integration_commit", "gates"})
        require(type(data["schema"]) is int and data["schema"] == 1, "Unsupported evidence schema.")
        require(all(type(data[name]) is type(value) and data[name] == value for name, value in expected.items()),
                "Evidence belongs to a different source/main tuple or task generation.")
        for name in ("source_commit", "main_base", "reported_commit", "integration_commit"):
            git.commit(data[name])
        require(git.main_oid(data["main_ref"]) == data["main_base"],
                "Main changed: requalify and review a new source/main tuple.")
        for name in ("main_base", "reported_commit", "integration_commit"):
            git.contains(data[name], data["source_commit"])
        paths = git.paths(data["main_base"], data["source_commit"])
        roots = git.package_roots(data["source_commit"]) | git.package_roots(data["main_base"])
        packages = {package_for(path, roots) for path in paths}
        gates = data["gates"]
        require(isinstance(gates, list) and 1 <= len(gates) <= 32, "Use 1 to 32 explicit gate reports.")
        seen, covered, logs, summaries, total = set(), set(), [], [], 0
        for gate in gates:
            object_fields(gate, {"id", "check", "packages", "source_commit", "main_base",
                                 "exit_code", "log_file", "log_sha256"})
            identifier = gate["id"]
            require(isinstance(identifier, str) and IDENTIFIER.fullmatch(identifier) and identifier not in seen,
                    "Gate identifiers must be bounded and unique.")
            seen.add(identifier)
            require(isinstance(gate["check"], str) and 0 < len(gate["check"]) <= 1024
                    and all(char.isprintable() for char in gate["check"]), "Name the reported check as bounded plain text.")
            require(gate["source_commit"] == data["source_commit"] and gate["main_base"] == data["main_base"],
                    "A gate report belongs to another qualified source/main tuple.")
            require(type(gate["exit_code"]) is int and gate["exit_code"] == 0, "A required gate did not report success.")
            claimed = gate["packages"]
            require(isinstance(claimed, list) and claimed and all(isinstance(item, str) for item in claimed)
                    and len(claimed) == len(set(claimed)) and set(claimed) <= packages,
                    "Gate package coverage must name the actual touched packages.")
            covered.update(claimed)
            leaf = gate["log_file"]
            require(isinstance(leaf, str) and re.fullmatch(r"[A-Za-z0-9_-][A-Za-z0-9_.-]{0,127}", leaf)
                    and "/" not in leaf and "\\" not in leaf, "Use one ordinary evidence filename, never a path.")
            require(isinstance(gate["log_sha256"], str) and DIGEST.fullmatch(gate["log_sha256"]),
                    "A gate needs its exact SHA-256 log digest.")
            log = Evidence(evidence_root / leaf, 16 * MIB, budget, stack)
            total += log.original[2]
            require(total <= 64 * MIB, "Gate logs exceed their aggregate byte bound.")
            require(log.read() == gate["log_sha256"], "A gate log does not match its recorded digest.")
            logs.append(log)
            summaries.append({key: gate[key] for key in ("id", "check", "packages", "log_sha256")})
        require(covered == packages, "A touched package has no successful gate report.")
        for log in logs:
            log.read()
        manifest.read()
        require(stamp(evidence_root.stat()) == root_version, "The evidence namespace changed during the read.")
        require((repo.stat().st_dev, repo.stat().st_ino) == repo_object, "The selected repository object changed.")
        require(git.main_oid(data["main_ref"]) == data["main_base"],
                "Main changed during readiness validation; requalify before a PR.")
        budget.left()
        return {"status": "ready_for_coordinator_review", "evidence_kind": "member_report",
                **expected, "manifest_sha256": manifest.sha,
                "changed_paths": paths, "touched_packages": sorted(packages), "gates": summaries}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--git-executable", type=Path, required=True,
                        help="absolute trusted installed Git selected independently by the coordinator")
    parser.add_argument("--repo", type=Path, required=True)
    parser.add_argument("--manifest", type=Path, required=True)
    parser.add_argument("--evidence-root", type=Path, required=True)
    parser.add_argument("--team", required=True)
    parser.add_argument("--node", type=int, required=True)
    parser.add_argument("--generation", type=int, required=True)
    parser.add_argument("--source", required=True)
    parser.add_argument("--main", required=True)
    parser.add_argument("--reported", required=True)
    parser.add_argument("--integration", required=True)
    parser.add_argument("--main-ref", choices=MAIN_REFS, required=True)
    args = parser.parse_args()
    expected = {"team": args.team, "node": args.node, "generation": args.generation,
                "source_commit": args.source, "main_base": args.main, "main_ref": args.main_ref,
                "reported_commit": args.reported, "integration_commit": args.integration}
    try:
        result = check(args.repo, args.manifest, args.evidence_root, expected,
                       git_executable=args.git_executable)
    except (Refused, OSError, ValueError, UnicodeError, subprocess.SubprocessError) as error:
        print(f"Landing readiness refused: {error}", file=sys.stderr)
        return 2
    print(json.dumps(result, sort_keys=True))
    return 0


if __name__ == "__main__":
    sys.exit(main())
