"""Private member-to-coordinator Git flow; no live Team, provider or PR calls."""
import copy
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts/teams/landing-ready.py"
SPEC = importlib.util.spec_from_file_location("team_landing_ready", SCRIPT)
READY = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(READY)
TEAM = "00000000-0000-4000-8000-000000000170"
# Resolve the installed test tool before creating or entering any candidate.
# Production requires this independent coordinator input, never a PATH search.
GIT = Path(shutil.which("git")).resolve(strict=True)


class LandingRecipe(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="zerus-team-landing-")
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.repo = self.root / "repo"
        self.repo.mkdir()
        self.logs = self.root / "evidence"
        self.logs.mkdir(mode=0o700)
        self.environment = {key: value for key, value in os.environ.items()
                            if not key.startswith(("GIT_", "HGS_"))}
        self.environment.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull,
                                GIT_TERMINAL_PROMPT="0", PYTHONDONTWRITEBYTECODE="1",
                                GIT_AUTHOR_NAME="Example", GIT_AUTHOR_EMAIL="test@example.com",
                                GIT_COMMITTER_NAME="Example", GIT_COMMITTER_EMAIL="test@example.com")
        self.events = []
        self.git("init", "-b", "main")
        self.git("config", "core.autocrlf", "false")
        self.write("component/pyproject.toml", "[project]\nname='example'\nversion='0.1.0'\n")
        self.write("component/value.py", "def answer(): return 1\n")
        self.write("component/test_value.py", "import unittest\nfrom value import answer\nclass Answer(unittest.TestCase):\n def test_answer(self): self.assertEqual(answer(), 1)\n")
        self.git("add", ".")
        self.git("commit", "-m", "base")
        self.integration = self.git("rev-parse", "HEAD")
        self.git("checkout", "-b", "member/implementation")
        self.write("component/value.py", "def answer(): return 2\n")
        self.write("component/test_value.py", "import unittest\nfrom value import answer\nclass Answer(unittest.TestCase):\n def test_answer(self): self.assertEqual(answer(), 2)\n")
        self.git("add", ".")
        self.git("commit", "-m", "implementation")
        self.reported = self.git("rev-parse", "HEAD")
        self.git("checkout", "main")
        self.write("README.md", "New main work.\n")
        self.git("add", ".")
        self.git("commit", "-m", "main advanced")
        self.main = self.git("rev-parse", "HEAD")
        self.git("checkout", "member/implementation")
        self.events.append(("member", "merge"))
        self.git("merge", "--no-ff", "main", "-m", "member requalification")
        self.source = self.git("rev-parse", "HEAD")
        self.events.append(("member", "test"))
        gate = subprocess.run([sys.executable, "-m", "unittest", "discover", "-s", "component"],
                              cwd=self.repo, env=self.environment, capture_output=True, timeout=10)
        self.assertEqual(gate.returncode, 0, gate.stderr)
        log = gate.stdout + gate.stderr
        (self.logs / "component.log").write_bytes(log)
        self.expected = dict(team=TEAM, node=7, generation=2, source_commit=self.source,
                             main_base=self.main, main_ref="refs/heads/main",
                             reported_commit=self.reported, integration_commit=self.integration)
        self.data = dict(schema=1, **self.expected, gates=[dict(
                             id="component-focused", check="python -m unittest discover -s component",
                             packages=["component"], source_commit=self.source, main_base=self.main,
                             exit_code=gate.returncode, log_file="component.log",
                             log_sha256=hashlib.sha256(log).hexdigest())])
        self.manifest = self.root / "landing.json"
        self.save()

    def git(self, *args, input=None):
        return subprocess.check_output([str(GIT), "-C", str(self.repo), *args],
                                       env=self.environment, stderr=subprocess.PIPE,
                                       input=input, timeout=10).decode().strip()

    def write(self, path, text):
        file = self.repo / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(text)

    def save(self, data=None):
        self.manifest.write_text(json.dumps(self.data if data is None else data))

    def check(self):
        return READY.check(self.repo, self.manifest, self.logs, self.expected, git_executable=GIT)

    def cli(self, cwd=None):
        return subprocess.run([sys.executable, "-I", str(SCRIPT), "--git-executable", str(GIT),
                               "--repo", str(self.repo),
                               "--manifest", str(self.manifest), "--evidence-root", str(self.logs),
                               "--team", TEAM, "--node", "7", "--generation", "2", "--source", self.source,
                               "--reported", self.reported, "--integration", self.integration,
                               "--main", self.main, "--main-ref", "refs/heads/main"],
                              cwd=cwd, env=self.environment, capture_output=True, text=True, timeout=20)

    def test_member_requalifies_and_coordinator_reads_the_exact_tuple_without_writes(self):
        refs = self.git("show-ref")
        head = self.git("rev-parse", "HEAD")
        files = {path.relative_to(self.root): path.read_bytes()
                 for path in [self.manifest, self.logs / "component.log"]}
        repository_files = {path.relative_to(self.repo): path.read_bytes()
                            for path in self.repo.rglob("*") if path.is_file()}
        observed = []
        run = READY.Git.run

        def query(git, args, *rest, **kwargs):
            observed.append(args)
            return run(git, args, *rest, **kwargs)

        with patch.object(READY.Git, "run", query):
            result = self.check()
        self.events.append(("coordinator", "readiness"))
        self.assertEqual(result["status"], "ready_for_coordinator_review")
        self.assertEqual(result["evidence_kind"], "member_report")
        self.assertEqual({key: result[key] for key in self.expected}, self.expected)
        self.assertEqual(result["touched_packages"], ["component"])
        self.assertEqual(result["changed_paths"], ["component/test_value.py", "component/value.py"])
        self.assertEqual(result["reported_commit"], self.reported)
        self.assertEqual(self.events, [("member", "merge"), ("member", "test"), ("coordinator", "readiness")])
        self.assertEqual(self.git("show-ref"), refs)
        self.assertEqual(self.git("rev-parse", "HEAD"), head)
        self.assertEqual({path: (self.root / path).read_bytes() for path in files}, files)
        self.assertEqual({path.relative_to(self.repo): path.read_bytes()
                          for path in self.repo.rglob("*") if path.is_file()}, repository_files)
        self.assertTrue(observed)
        self.assertTrue(all(args[0] in {"rev-parse", "cat-file", "symbolic-ref", "show-ref", "merge-base", "diff", "ls-tree"}
                            for args in observed), observed)
        cli = self.cli()
        self.assertEqual(cli.returncode, 0, cli.stderr)
        self.assertEqual(json.loads(cli.stdout), result)

    def test_main_moving_inside_the_read_refuses_without_replaying_any_member_step(self):
        tree = self.git("rev-parse", self.main + "^{tree}")
        next_main = self.git("commit-tree", tree, "-p", self.main, input=b"next main\n")
        original = READY.Git.main_oid
        calls = []

        def advance(git, reference):
            result = original(git, reference)
            calls.append(result)
            if len(calls) == 1:
                # An independent writer's fast-forward, after the first read.
                self.git("update-ref", "refs/heads/main", next_main, self.main)
            return result

        with patch.object(READY.Git, "main_oid", advance):
            with self.assertRaisesRegex(READY.Refused, "Main changed during"):
                self.check()
        self.assertEqual(calls, [self.main, next_main])
        self.assertEqual(self.git("rev-parse", "HEAD"), self.source)
        self.assertEqual(self.events, [("member", "merge"), ("member", "test")])

    def test_a_cli_refusal_emits_no_partial_ready_result(self):
        data = copy.deepcopy(self.data)
        data["gates"][0]["exit_code"] = 1
        self.save(data)
        refs = self.git("show-ref")
        result = self.cli()
        self.assertEqual(result.returncode, 2)
        self.assertEqual(result.stdout, "")
        self.assertIn("did not report success", result.stderr)
        self.assertEqual(self.git("show-ref"), refs)

    def test_main_has_no_symbolic_or_similarly_named_fallback(self):
        self.expected["main_ref"] = "refs/heads/main-copy"
        self.data["main_ref"] = self.expected["main_ref"]
        self.save()
        with self.assertRaisesRegex(READY.Refused, "explicit local main"):
            self.check()
        self.expected["main_ref"] = self.data["main_ref"] = "refs/heads/main"
        self.save()
        self.git("update-ref", "refs/heads/main-target", self.main)
        self.git("symbolic-ref", "refs/heads/main", "refs/heads/main-target")
        with self.assertRaisesRegex(READY.Refused, "symbolic alias"):
            self.check()

    def test_wrong_source_task_package_and_failed_gate_are_refused(self):
        mutations = [lambda x: x.update(source_commit=self.reported),
                     lambda x: x.update(reported_commit=self.integration),
                     lambda x: x.update(integration_commit=self.reported),
                     lambda x: x.update(node=True), lambda x: x.update(generation=3),
                     lambda x: x["gates"][0].update(source_commit=self.reported),
                     lambda x: x["gates"][0].update(main_base=self.integration),
                     lambda x: x["gates"][0].update(exit_code=1),
                     lambda x: x["gates"][0].update(exit_code=False),
                     lambda x: x["gates"][0].update(packages=["other"]),
                     lambda x: x["gates"][0].update(log_file="../landing.json"),
                     lambda x: x["gates"][0].update(log_sha256="0" * 64)]
        for mutate in mutations:
            with self.subTest(mutation=mutate):
                data = copy.deepcopy(self.data)
                mutate(data)
                self.save(data)
                with self.assertRaises(READY.Refused):
                    self.check()

    def test_an_implementation_without_current_main_cannot_replace_qualification(self):
        self.expected["source_commit"] = self.reported
        self.data["source_commit"] = self.reported
        self.data["gates"][0]["source_commit"] = self.reported
        self.save()
        with self.assertRaisesRegex(READY.Refused, "does not contain"):
            self.check()

    def test_a_deleted_manifest_keeps_its_package_in_required_coverage(self):
        self.git("checkout", "main")
        self.write("old/Cargo.toml", "[package]\nname='old'\nversion='0.1.0'\n")
        self.git("add", ".")
        self.git("commit", "-m", "another package on main")
        self.main = self.git("rev-parse", "HEAD")
        self.git("checkout", "member/implementation")
        self.git("merge", "--no-ff", "main", "-m", "include newer main")
        self.git("rm", "old/Cargo.toml")
        self.git("commit", "-m", "remove package manifest")
        self.source = self.git("rev-parse", "HEAD")
        self.expected.update(source_commit=self.source, main_base=self.main)
        self.data.update(source_commit=self.source, main_base=self.main)
        self.data["gates"][0].update(source_commit=self.source, main_base=self.main)
        self.save()
        with self.assertRaisesRegex(READY.Refused, "touched package"):
            self.check()

    def test_local_submodule_ignore_cannot_hide_required_package_coverage(self):
        self.git("update-index", "--add", "--cacheinfo", f"160000,{self.reported},vendor")
        self.git("commit", "-m", "change a root gitlink")
        self.source = self.git("rev-parse", "HEAD")
        self.expected["source_commit"] = self.data["source_commit"] = self.source
        self.data["gates"][0]["source_commit"] = self.source
        self.save()
        for ignore in ("none", "all"):
            with self.subTest(local_ignore=ignore):
                self.git("config", "diff.ignoreSubmodules", ignore)
                with self.assertRaisesRegex(READY.Refused, "touched package"):
                    self.check()
        self.data["gates"][0]["packages"].append(".")
        self.save()
        result = self.check()
        self.assertEqual(result["changed_paths"],
                         ["component/test_value.py", "component/value.py", "vendor"])
        self.assertEqual(result["touched_packages"], [".", "component"])

    def test_a_subdirectory_cannot_substitute_for_the_selected_repository_root(self):
        with self.assertRaisesRegex(READY.Refused, "actual Git worktree root"):
            READY.check(self.repo / "component", self.manifest, self.logs, self.expected,
                        git_executable=GIT)

    @unittest.skipIf(os.name == "nt", "Private executable canary uses a POSIX shebang")
    def test_a_refused_nested_selection_never_starts_enclosing_candidate_tooling(self):
        marker = self.root / "candidate-git-started"
        binary = self.repo / "bin/git"
        binary.parent.mkdir()
        binary.write_text(f"#!{sys.executable}\nfrom pathlib import Path\nPath({str(marker)!r}).write_text('started')\nraise SystemExit(1)\n")
        binary.chmod(0o700)
        for own_marker in ("absent", "empty_directory"):
            with self.subTest(marker=own_marker):
                if own_marker == "empty_directory":
                    (self.repo / "component/.git").mkdir()
                with patch.dict(os.environ, {"PATH": str(binary.parent) + os.pathsep + os.environ["PATH"]}):
                    with self.assertRaises(READY.Refused):
                        READY.check(self.repo / "component", self.manifest, self.logs, self.expected,
                                    git_executable=GIT)
                self.assertFalse(marker.exists(), "A refused nested selection executed the enclosing candidate's Git")

    def test_a_linked_worktree_gitfile_is_admitted_as_its_own_root(self):
        worktree = self.root / "member-worktree"
        self.git("worktree", "add", "--detach", str(worktree), self.source)
        self.assertTrue((worktree / ".git").is_file())
        result = READY.check(worktree, self.manifest, self.logs, self.expected, git_executable=GIT)
        self.assertEqual(result["status"], "ready_for_coordinator_review")
        self.assertEqual(result["source_commit"], self.source)

    @unittest.skipIf(os.name == "nt", "Windows evidence handles may prevent the rename itself")
    def test_same_byte_log_replacement_inside_the_read_never_substitutes_for_the_open_original(self):
        original = READY.Evidence.read
        replaced = []

        def replace(evidence, *args, **kwargs):
            result = original(evidence, *args, **kwargs)
            if evidence.path.name == "component.log" and not replaced:
                old = evidence.path.with_suffix(".retained")
                evidence.path.rename(old)
                evidence.path.write_bytes(old.read_bytes())
                replaced.append(old)
            return result

        with patch.object(READY.Evidence, "read", replace):
            with self.assertRaises(READY.Refused):
                self.check()
        self.assertEqual(len(replaced), 1)
        self.assertEqual(replaced[0].read_bytes(), (self.logs / "component.log").read_bytes())

    def test_git_output_is_bounded_and_credentials_are_not_forwarded(self):
        with patch.dict(os.environ, {"EXAMPLE_TOKEN": "synthetic-secret", "SSH_AUTH_SOCK": "example-socket",
                                     "OPENAI_API_KEY": "synthetic", "UNKNOWN_LANDING_VALUE": "synthetic"}):
            git = READY.Git(self.repo, READY.Budget(), GIT)
        self.assertNotIn("EXAMPLE_TOKEN", git.environment)
        self.assertNotIn("SSH_AUTH_SOCK", git.environment)
        self.assertNotIn("OPENAI_API_KEY", git.environment)
        self.assertNotIn("UNKNOWN_LANDING_VALUE", git.environment)
        self.assertEqual(git.environment["GIT_ALLOW_PROTOCOL"], "")
        with self.assertRaisesRegex(READY.Refused, "output bound"):
            git.run(["ls-tree", "-r", "HEAD"], limit=1)

    def test_candidate_programs_are_data_not_coordinator_code(self):
        marker = self.root / "candidate-started"
        payload = f"from pathlib import Path\nPath({str(marker)!r}).write_text('started')\nraise SystemExit(1)\n"
        self.write("json.py", payload)
        self.write("scripts/teams/landing-ready.py", payload)
        self.write("git.exe" if os.name == "nt" else "git", payload)
        result = self.cli(cwd=self.repo)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse(marker.exists())
        fake_bin = self.repo / "bin"
        fake_bin.mkdir()
        fake = fake_bin / ("git.exe" if os.name == "nt" else "git")
        fake.write_text(payload)
        fake.chmod(0o700)
        with patch.dict(os.environ, {"PATH": str(fake_bin) + os.pathsep + os.environ["PATH"]}):
            self.assertEqual(self.check()["status"], "ready_for_coordinator_review")
        with self.assertRaisesRegex(READY.Refused, "outside the selected repository"):
            READY.Git(self.repo, READY.Budget(), fake)
        with self.assertRaisesRegex(READY.Refused, "absolute path"):
            READY.Git(self.repo, READY.Budget(), "git")
        self.assertFalse(marker.exists())

    @unittest.skipIf(os.name == "nt", "Private executable helper fixture uses a POSIX shebang")
    def test_git_transport_refusal_never_starts_a_remote_helper(self):
        bin_dir = self.root / "bin"
        bin_dir.mkdir()
        marker = self.root / "remote-started"
        remote = bin_dir / "git-remote-landingfixture"
        remote.write_text(f"#!{sys.executable}\nfrom pathlib import Path\nPath({str(marker)!r}).write_text('started')\nraise SystemExit(1)\n")
        remote.chmod(0o700)
        self.git("remote", "add", "origin", "landingfixture::example.invalid")
        with patch.dict(os.environ, {"PATH": str(bin_dir) + os.pathsep + os.environ["PATH"]}):
            git = READY.Git(self.repo, READY.Budget(), GIT)
        with self.assertRaises(READY.Refused):
            git.run(["ls-remote", "origin"])
        self.assertFalse(marker.exists())

    @unittest.skipUnless(hasattr(os, "mkfifo"), "POSIX nonblocking evidence guard")
    def test_links_fifos_and_oversized_logs_never_become_ready(self):
        log = self.logs / "component.log"
        log.unlink()
        os.mkfifo(log, 0o600)
        with self.assertRaises(READY.Refused):
            self.check()
        log.unlink()
        log.symlink_to(self.manifest)
        with self.assertRaises(READY.Refused):
            self.check()
        log.unlink()
        with log.open("wb") as file:
            file.truncate(16 * READY.MIB + 1)
        with self.assertRaises(READY.Refused):
            self.check()


if __name__ == "__main__":
    unittest.main()
