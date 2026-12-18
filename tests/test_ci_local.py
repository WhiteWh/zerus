"""The local CI command must expose failures without borrowing a live profile."""
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch


ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location("local_linux_ci", ROOT / "scripts/ci/local-linux.py")
CI = importlib.util.module_from_spec(SPEC)
with patch.object(sys, "path", [str(ROOT / "scripts/ci"), *sys.path]):
    SPEC.loader.exec_module(CI)


class WorkflowBodies(unittest.TestCase):
    def test_only_linux_uses_the_mounted_diagnostic_harness(self):
        for opts, expected in [({}, 'python3 -B scripts/ci/'),
                               ({'windows': True}, 'python -B scripts/ci/'),
                               ({'linux': True}, 'python3 -B /mnt/runner/')]:
            report = {}
            CI.focus_plan(report, '{}', **opts)
            step = report['jobs'][0]['steps'][0]
            self.assertTrue(step['body'].startswith(expected + 'release_focus.py '))
            self.assertEqual(step['body_sha256'], CI.digest(step['body'].encode()))

    def test_windows_timestamp_fallback_refuses_links_and_changes_plain_files(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(os, 'supports_follow_symlinks', set()):
            source = Path(tmp) / 'source'
            source.write_bytes(b'plain')
            stamp = 1_700_000_000_000_000_000
            CI.stamp_source(source, stamp)
            self.assertEqual(source.stat().st_mtime_ns, stamp)
            link = source.with_suffix('.hardlink')
            os.link(source, link)
            with self.assertRaises(ValueError):
                CI.stamp_source(link, stamp + 1000000000)
            self.assertEqual(source.stat().st_mtime_ns, stamp)
            if os.name == 'posix':
                link.unlink()
                link.symlink_to(source)
                with self.assertRaises(ValueError):
                    CI.stamp_source(link, stamp + 1000000000)

    def test_only_the_same_unfiltered_linux_suite_can_be_shared(self):
        with tempfile.TemporaryDirectory() as tmp:
            runner = SimpleNamespace(pristine=ROOT, output=Path(tmp))
            log = runner.output / 'units.log'
            log.write_text('test result: ok')
            root = dict(body=f'cargo +{CI.RUST} test --locked', directory='.', index=8,
                        status='pass', exit_code=0, execution_started=True, log=log.name,
                        log_sha256=CI.file_digest(log), env={'CARGO_INCREMENTAL': '0',
                            'CARGO_PROFILE_DEV_DEBUG': '0', 'CARGO_PROFILE_TEST_DEBUG': '0'})
            report = dict(jobs=[dict(id='quick', steps=[root])])
            debug = dict(directory='.', body='bash scripts/ci/cli.sh debug\n')
            self.assertEqual(CI.shared_linux_units(runner, report, debug)['status'], 'pass')
            with patch.dict(root, status='fail', exit_code=101):
                self.assertIsNone(CI.shared_linux_units(runner, report, debug))
                log.write_text('test result: FAILED. 1 passed; 1 failed')
                root['log_sha256'] = CI.file_digest(log)
                self.assertEqual(CI.shared_linux_units(runner, report, debug)['status'], 'fail')
            log.write_text('test result: ok')
            for change in (dict(execution_started=False), dict(exit_code=124), dict(env={}),
                           dict(body=root['body']+' -- --skip example'), dict(directory='other')):
                with patch.dict(root, change):
                    self.assertIsNone(CI.shared_linux_units(runner, report, debug))
            log.write_text('replaced')
            self.assertIsNone(CI.shared_linux_units(runner, report, debug))

    def test_explicit_docker_subnet_only_applies_to_new_labelled_networks(self):
        subnet = CI.docker_subnet("192.168.77.0/28")
        for invalid in ("192.168.1.1/28", "fd00::/64", "10.0.0.0/8", "192.168.0.0/31",
                        "127.0.0.0/24", "169.254.0.0/24", "192.0.2.0/24", "host"):
            with self.subTest(invalid=invalid), self.assertRaises((ValueError, CI.argparse.ArgumentTypeError)):
                CI.docker_subnet(invalid)
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            info = root / ".git/objects/info"
            info.mkdir(parents=True)
            (info / "alternates").write_text(str(root / "objects"))
            runner = SimpleNamespace(output=root, workspace=root)
            for service in (CI.Postgres(root, "postgres:17@sha256:fixture"),
                            CI.Container(runner, "archlinux@sha256:fixture")):
                for value in (None, subnet):
                    with patch.object(service, "docker", side_effect=RuntimeError("network refused")) as docker:
                        with self.assertRaisesRegex(RuntimeError, "network refused"):
                            service.start(value)
                        args = ["--subnet", value] if value else []
                        docker.assert_called_once_with("network", "create", *args, "--label",
                                                       "dev.zerus.local-ci=" + service.token, service.network)

    @unittest.skipUnless(sys.platform == "linux", "Linux checkout preparation")
    def test_candidate_history_excludes_unrelated_local_refs_and_unreachable_objects(self):
        with tempfile.TemporaryDirectory(prefix="local-ci-history-") as tmp:
            root = Path(tmp).resolve()
            source, checkout = root / "source", root / "checkout"
            source.mkdir()

            def commit(text):
                (source / "file").write_text(text)
                CI.git(source, "add", "file")
                CI.git(source, "-c", "user.name=fixture", "-c", "user.email=ci@example.invalid",
                       "-c", "commit.gpgSign=false", "commit", "-m", text)
                return CI.git(source, "rev-parse", "HEAD")

            CI.git(source, "init", "-b", "main")
            base = commit("base")
            selected = commit("selected")
            CI.git(source, "checkout", "-b", "other", base)
            other = commit("unrelated")
            CI.git(source, "tag", "local-only")
            (source / "file").write_text("uncommitted")
            CI.checkout_candidate(source, selected, checkout, root)
            self.assertEqual(CI.git(checkout, "rev-parse", "HEAD"), selected)
            self.assertEqual(set(CI.git(checkout, "rev-list", "--all").splitlines()), {base, selected})
            self.assertEqual((checkout / "file").read_text(), "selected")
            objects = (checkout / ".git/objects/info/alternates").read_text().splitlines()
            self.assertEqual(objects, [str(root / "history.git/objects")])
            self.assertNotEqual(subprocess.run(["git", "-C", checkout, "cat-file", "-e", other]).returncode, 0)

    @unittest.skipUnless(sys.platform == 'linux', 'Arch shared scripts require Linux executables')
    def test_shared_scripts_propagate_client_format_and_replica_feature_off_failures(self):
        with tempfile.TemporaryDirectory(prefix='local-ci-shared-') as temporary:
            home = Path(temporary)
            cargo = home / 'cargo'
            cargo.write_text(
                f'#!{sys.executable}\nimport json,os,pathlib,sys\n'
                'with pathlib.Path(os.environ["CALLS"]).open("a") as out:out.write(json.dumps(sys.argv[1:])+"\\n")\n'
                'raise SystemExit(19 if os.environ["FAIL_ON"] in " ".join(sys.argv[1:]) else 0)\n')
            cargo.chmod(0o700)
            rustup = home / 'rustup'
            rustup.write_text('#!/bin/sh\nexit 0\n')
            rustup.chmod(0o700)
            for script, failure in [('client-core.sh', 'fmt --check'),
                                    ('replica.sh', '--features test-without-team')]:
                with self.subTest(script=script):
                    calls = home / script
                    result = subprocess.run(['bash', str(ROOT / 'scripts/ci' / script)],
                        cwd=ROOT, env=dict(PATH=f'{home}:/usr/bin:/bin', HOME=str(home),
                                          CALLS=str(calls), FAIL_ON=failure), capture_output=True)
                    self.assertEqual(result.returncode, 19, result.stderr.decode())
                    commands = [json.loads(line) for line in calls.read_text().splitlines()]
                    self.assertIn(failure, ' '.join(commands[-1]))
                    if script == 'replica.sh':
                        self.assertIn(['+1.100.1', 'test', '--locked', '--manifest-path',
                                       'crates/replica/Cargo.toml', '--target-dir', 'target'], commands)

    def test_fast_job_keeps_the_hosted_source_steps_in_the_local_plan(self):
        workflow = CI.load_workflow((ROOT / '.github/workflows/checks.yml').read_bytes())
        plan = CI.plan(workflow, '', selected={'fast'}, online=True)
        fast, = [job for job in plan if job['id'] == 'fast']
        expected = {step['name']: step['run'] for step in workflow['jobs']['fast']['steps'] if 'run' in step}
        self.assertIn('Source and privacy contracts', expected)
        self.assertIn('Validate GitHub Actions', expected)
        self.assertEqual({step['name']: step.get('body') for step in fast['steps'] if step['name'] in expected},
                         expected)

    def test_critical_crate_and_native_checks_use_the_workflows_shared_scripts(self):
        workflow = CI.load_workflow((ROOT / '.github/workflows/checks.yml').read_bytes())
        plan = CI.plan(workflow, (ROOT / 'scripts/ci/cli.sh').read_text(), selected={'cli'}, online=True,
                       source_commit='a' * 40)
        cli, = [job for job in plan if job['id'] == 'cli']
        resolver, = [step for step in cli['steps'] if step['name'] == 'Resolve the latest official Hermes release']
        self.assertEqual(resolver['status'], 'local')
        self.assertNotIn('body', resolver)
        hermes, = [step for step in cli['steps'] if 'qwen-hermes.py --hgs' in step.get('body', '')]
        self.assertNotIn('ZERUS_CI_HERMES_RELEASE', hermes['env'])
        self.assertNotIn('GITHUB_TOKEN', hermes['env'])
        self.assertIn('resolve latest Hermes inline', hermes['local_provisioning'])
        self.assertEqual([row.get('body') for row in cli['steps'] if 'Codex, Claude Code' in row['name']],
                         ["bash scripts/ci/native-compatibility.sh '" + 'a' * 40 + "'"])
        expected = {
            'Replica crates (format, lints, tests, golden vectors, the mobile binding surface)':
                'bash scripts/ci/replica.sh',
            'Desktop client core crate (format, lints, tests)': 'bash scripts/ci/client-core.sh',
            'Keyless latest Codex, Claude Code and OpenCode compatibility':
                "bash scripts/ci/native-compatibility.sh '${{ needs.source.outputs.commit }}'",
        }
        found = {step.get('name'): step.get('run', '').strip()
                 for key in ('quick', 'client-core', 'cli') for step in workflow['jobs'][key].get('steps', [])}
        for name, body in expected.items():
            with self.subTest(check=name):
                self.assertEqual(found[name], body)

    def test_exact_source_commit_is_supplied_to_the_mandatory_native_step(self):
        with tempfile.TemporaryDirectory(prefix='local-ci-native-plan-') as temporary:
            root = Path(temporary)
            sha = CI.git(ROOT, 'rev-parse', 'HEAD')
            with patch.object(CI.sys, 'platform', 'linux'):
                self.assertEqual(CI.main(['--sha', sha, '--repo', str(ROOT), '--online', '--plan',
                                         '--jobs', 'cli', '--output', str(root / 'plan'),
                                         '--cache', str(root / 'cache')]), 2)
            report = json.loads((root / 'plan/report.json').read_text())
            job, = [job for job in report['jobs'] if job['id'] == 'cli']
            contracts = [step for step in job['steps'] if step['name'].startswith('Keyless latest')]
            expected = {
                'Keyless latest Codex, Claude Code and OpenCode compatibility':
                    f"bash scripts/ci/native-compatibility.sh '{sha}'",
                'Keyless latest Cursor CLI and Grok Build ACP compatibility':
                    'python3 scripts/ci/cursor-native.py --hgs "$GITHUB_WORKSPACE/target/debug/hgs"',
                'Keyless latest Antigravity terminal compatibility':
                    'scripts/ci/agy-native.py --hgs "$PWD/target/debug/hgs"',
                'Keyless latest Qwen Code and Hermes Agent compatibility':
                    'scripts/ci/qwen-hermes.py --hgs "$PWD/target/debug/hgs"',
            }
            self.assertCountEqual([step['name'] for step in contracts], expected.keys())
            for step in contracts:
                with self.subTest(contract=step['name']):
                    self.assertIn('body', step, 'the mandatory latest-agent contract was left not run')
                    self.assertNotIn('${{', step['body'])
                    self.assertIn(expected[step['name']], step['body'])

    def test_arch_plan_defaults_to_four_workers_and_rejects_more(self):
        with tempfile.TemporaryDirectory(prefix='local-ci-worker-plan-') as temporary:
            root = Path(temporary)
            sha = CI.git(ROOT, 'rev-parse', 'HEAD')
            args = ['--sha', sha, '--repo', str(ROOT), '--output', str(root / 'plan'),
                    '--cache', str(root / 'cache'), '--plan']
            with patch.object(CI.sys, 'platform', 'linux'):
                self.assertEqual(CI.main(args), 2)
                self.assertEqual(json.loads((root / 'plan/report.json').read_text())['workers'], 4)
                with self.assertRaises(SystemExit):
                    CI.main([*args, '--workers', '5'])

    def test_cli_continues_after_smoke_and_keeps_exact_python_preparation(self):
        body = (ROOT / "scripts/ci/cli.sh").read_text()
        units = dict(CI.cli_units(body))
        command = "bash scripts/ci/cli.sh all ${{ inputs.parallel_cli_tests && 'separate' || 'inline' }}"
        workflow = {"jobs": {"cli": {"runs-on": "ubuntu-24.04", "steps": [{"run": command}]}}}
        steps = CI.plan(workflow, body)[0]["steps"]
        self.assertIn("bash scripts/ci/cli.sh debug\n", [row.get("body") for row in steps])
        self.assertFalse(any("parallel_cli_tests" in row.get("body", "") for row in steps))
        self.assertIn("bash tests/test_hgs.sh", units["CLI shell smoke"])
        self.assertNotIn("tests/test_hgs.sh", units["CLI Python integration"])
        self.assertIn('export HGS_TEST_BIN="$PWD/target/debug/hgs"', units["CLI Python integration"])
        self.assertIn("--test voice_recovery_fixture --no-run", units["CLI Python integration"])
        self.assertIn("export HGS_TEST_SPEECH_RECOVERY_BIN", units["CLI Python integration"])
        self.assertIn("python3 scripts/ci/python-tests.py", units["CLI Python integration"])
        self.assertIn("cargo build --release --locked", units["CLI release build"])
        changed = body.replace("python3 scripts/ci/python-tests.py", "python3 scripts/ci/replacement.py")
        with self.assertRaises(ValueError):
            CI.cli_units(changed)

    def test_release_slice_keeps_the_callers_phase_in_a_new_shell(self):
        body = (ROOT / "scripts/ci/cli.sh").read_text()
        # Exercise the actual shell guard, with no build or live fixture.
        commands = """cargo() { echo "cargo $*"; }
python3() { echo "verify $*"; }
"""
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / 'artifacts/test-results').mkdir(parents=True)
            for phase in ("all", "remaining"):
                release = dict(CI.cli_units(body, phase=phase))["CLI release build"]
                output = subprocess.check_output(
                    ["bash", "-euo", "pipefail", "-c", commands + release],
                    cwd=tmp, env={"PATH": os.environ["PATH"]}, text=True)
                self.assertIn("cargo build --release --locked", output)
                self.assertEqual("verify scripts/ci/check-no-person-fixture.py" in output, phase == "all")
        with self.assertRaises(ValueError):
            CI.cli_units(body, phase="unknown")

    def test_cli_checks_the_requested_interpreter_inside_the_job(self):
        setup = {'uses': 'actions/setup-python@' + 'a' * 40, 'with': {'python-version': '3.14'}}
        steps = [setup, {**setup, 'uses': 'actions/setup-python@main'},
                 {**setup, 'with': {'python-version': '3.14', 'cache': 'pip'}},
                 {**setup, 'with': {'python-version': '3.15'}}]
        rows = CI.plan({'jobs': {'cli': {'runs-on': 'ubuntu-24.04', 'steps': steps}}}, '')[0]['steps']
        self.assertIn('sys.exit(sys.version_info[:2] != (3, 14))', rows[0]['body'])
        self.assertIn('python3 -I -m venv "$RUNNER_TEMP/python-3.14"', rows[0]['body'])
        self.assertIn('"$RUNNER_TEMP/python-3.14/bin/python" -I -m pip --version', rows[0]['body'])
        self.assertTrue(rows[0]['body'].endswith('echo "$RUNNER_TEMP/python-3.14/bin" >> "$GITHUB_PATH"\n'))
        install = {'run': rows[0]['body'] + "python -m pip install example\n"}
        self.assertEqual(CI.infrastructure(install, online=False)[0], "not run")
        for row in rows[1:]:
            self.assertNotIn('body', row)
            self.assertEqual(row['status'], 'not run')

    def test_native_checks_require_private_python_and_the_current_cli(self):
        acp = {"run": "python3 scripts/ci/cursor-native.py --hgs ./target/debug/hgs"}
        self.assertEqual(CI.infrastructure(acp, online=False)[0], "not run")
        self.assertIsNone(CI.infrastructure(acp, online=True))
        for build, setup, path, expected in (
            ("fail", "pass", True, []),
            ("pass", "fail", True, ["acp", "agy"]),
            ("pass", "pass", False, ["acp", "agy"]),
            ("pass", "pass", True, ["acp", "agy", "qwen"]),
        ):
            with self.subTest(build=build, setup=setup, path=path), tempfile.TemporaryDirectory() as temp:
                root = Path(temp)
                (root / "debug").mkdir()
                (root / "debug/hgs").write_bytes(b"fixture")
                runner = SimpleNamespace(target=root, output=root)
                called = []

                def execute(job, step):
                    if step["name"] == "Rebuild exact-SHA CLI":
                        step["status"] = build
                    elif step["body"] == CI.PYTHON_314_SETUP:
                        step["status"] = setup
                        if path:
                            runner.github_path.append("/home/test/runner-temp/python-3.14/bin")
                    else:
                        called.append(step["name"])
                        step["status"] = "pass"

                runner.run = execute
                steps = [("Rebuild exact-SHA CLI", "cargo build --locked"),
                         ("acp", "python3 scripts/ci/cursor-native.py"),
                         ("agy", "python3 scripts/ci/agy-native.py"),
                         ("setup", CI.PYTHON_314_SETUP),
                         ("qwen", "python scripts/ci/qwen-hermes.py")]
                job = dict(id="cli", steps=[dict(name=n, body=b, status="not run") for n, b in steps])
                CI.run_job(runner, SimpleNamespace(plan=False, match=None), {}, job)
                self.assertEqual(called, expected)
                self.assertEqual(job["status"] == "pass", "qwen" in expected)

    @unittest.skipUnless(sys.platform == "linux", "Arch container output")
    def test_arch_ccache_start_requires_one_bounded_regular_output(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            job = CI.Container(SimpleNamespace(output=root), "archlinux@sha256:fixture")
            output = job.metadata / "output"
            self.assertIsNone(job.ccache_start())
            output.write_bytes(b"month=2026-12\nstarted=1234567890\n")
            self.assertEqual(job.ccache_start(), "1234567890")
            for data in (b"started=1\nstarted=2\n", b"started=1+1\n", b"started=1\n" + b"x" * 4096):
                output.write_bytes(data)
                self.assertIsNone(job.ccache_start())
            output.unlink()
            (root / "other").write_bytes(b"started=1\n")
            output.symlink_to(root / "other")
            self.assertIsNone(job.ccache_start())
            output.unlink()
            os.mkfifo(output)
            self.assertIsNone(job.ccache_start())

    def test_arch_ccache_statistics_require_the_original_reset(self):
        source = CI.load_workflow((ROOT / CI.WORKFLOW).read_bytes())["jobs"]["arch-package"]
        reset, stats = [s for s in source["steps"] if s.get("id") in ("ccache-start", "ccache")]

        def plan(steps):
            return CI.plan({"jobs": {"arch-package": dict(source, steps=steps)}}, "", online=True)[0]

        for outcome, match, expected in [
                ("pass", None, "pass"), ("fail", None, "fail"),
                ("pass", "^ccache statistics$", "not run")]:
            with self.subTest(outcome=outcome, match=match), tempfile.TemporaryDirectory() as temp:
                calls = []

                def execute(job, step):
                    calls.append(step["body"])
                    step["status"] = outcome if len(calls) == 1 else "pass"

                job = plan([reset, stats])
                runner = SimpleNamespace(output=Path(temp), container=object(), run=execute)
                CI.run_job(runner, SimpleNamespace(plan=False, match=match), {}, job)
                self.assertEqual(job["status"], expected)
                self.assertEqual(calls, [] if match else
                                 [reset["run"]] + ([stats["run"]] if outcome == "pass" else []))
        for changed in [dict(stats, **{"if": stats["if"] + " || true"}), dict(stats, id="other")]:
            self.assertNotIn("body", plan([reset, changed])["steps"][-1])

    def test_unknown_jobs_and_partial_coverage_cannot_be_green(self):
        workflow = {"jobs": {
            "quick": {"runs-on": "ubuntu-24.04", "steps": [
                {"name": "real check", "run": "exit 9"},
                {"name": "needs network", "run": "curl https://example.invalid"}]},
            "new-linux-job": {"runs-on": "ubuntu-24.04", "steps": [{"run": "true"}]}}}
        jobs = CI.plan(workflow, "")
        self.assertEqual(jobs[0]["steps"][0]["body"], "exit 9")
        self.assertNotIn("body", jobs[0]["steps"][1])
        jobs[0]["steps"][0]["status"] = "pass"
        self.assertEqual(CI.summarize(jobs[0]["steps"]), "not run")
        jobs[0]["steps"][0]["status"] = "fail"
        self.assertEqual(CI.summarize(jobs[0]["steps"]), "fail")
        self.assertEqual(jobs[1]["status"], "not run")

    def test_sha_must_not_be_a_moving_branch_or_option(self):
        for value in ("main", "HEAD~1", "--help", "1234567;echo bad"):
            with self.subTest(value=value), self.assertRaises(ValueError):
                CI.resolve(ROOT, value)

    def test_workflow_bodies_remain_exact_and_unknown_conditions_refuse(self):
        body = "printf '%s\\n' a\nexit 7\n"
        workflow = {"jobs": {"quick": {"runs-on": "ubuntu-24.04", "steps": [
            {"run": body}, {"run": "true", "if": "some.new.condition"},
            {"uses": "unknown/action@123"}]}}}
        rows = CI.plan(workflow, "")[0]["steps"]
        self.assertEqual(rows[0]["body"], body)
        self.assertEqual(rows[0]["body_sha256"], CI.digest(body.encode()))
        self.assertNotIn("body", rows[1])
        self.assertNotIn("body", rows[2])

    def test_online_runs_the_pinned_tmux_body_instead_of_the_host_version(self):
        step = {"run": 'bash scripts/ci/install-tmux.sh "$RUNNER_TEMP/tmux"\n'}
        self.assertIsNone(CI.infrastructure(step, online=True))
        self.assertEqual(CI.infrastructure(step, online=False)[0], "not run")

    def test_hosted_tmux_dependency_setup_never_installs_packages_locally(self):
        for suffix in ('', ' fish'):
            body = 'bash scripts/ci/install-tmux-deps.sh' + suffix
            self.assertEqual(CI.infrastructure({'run': body}, online=True)[0], 'local')
            self.assertEqual(CI.infrastructure({'run': body + ' unknown'}, online=True)[0], 'not run')

    def test_only_complete_known_infrastructure_bodies_are_substituted(self):
        known = [
            'python3 scripts/ci/ubuntu-disk.py prepare',
            'python3 scripts/ci/ubuntu-disk.py report after-root-tests',
            CI.RUST_CACHE.format(toolchain=' +1.100.1'),
            'rustup toolchain install 1.100.1 --profile minimal --component clippy',
            *CI.APT_PREREQUISITES,
        ]
        for body in known:
            self.assertEqual(CI.infrastructure(dict(run=body), online=True)[0], 'local')
            for suffix in ('; printf MISSED; exit 19', '\nprintf MISSED\nexit 19\n'):
                with self.subTest(body=body, suffix=suffix):
                    result = CI.infrastructure(dict(name='Rust cache identity', run=body + suffix), online=True)
                    self.assertTrue(result is None or result[0] == 'not run', result)
        self.assertIsNone(CI.infrastructure(dict(name='Rust cache identity', run='printf MISSED; exit 19'), online=True))
        mixed = dict(uses='actions/setup-node@123', run='exit 19', with_={})
        self.assertEqual(CI.infrastructure(mixed, online=True)[0], 'not run')

    @unittest.skipUnless(sys.platform == "linux", "Arch container uses GNU coreutils")
    def test_arch_cargo_wrapper_leaves_a_real_target_in_the_extracted_source(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            source = root / 'workspace/pkg/src/zerus'
            source.mkdir(parents=True)
            cache = root / 'cache'
            (cache / 'release').mkdir(parents=True)
            (cache / 'release/hgs').touch()
            wrapper = (CI.Container.cargo_wrapper().replace('/mnt/workspace', str(root / 'workspace'))
                       .replace('/mnt/build', str(cache)).replace('/usr/bin/cargo', '/usr/bin/printenv'))
            def invoke(target):
                return subprocess.run(['bash', '-c', wrapper, 'cargo', 'CARGO_TARGET_DIR'], cwd=source,
                                      env=dict(PATH=os.defpath, CARGO_TARGET_DIR=str(target)),
                                      capture_output=True, text=True)
            target = source / 'target'
            for _ in range(2):
                result = invoke(target)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(result.stdout.strip(), str(cache))
                self.assertEqual(target.resolve(strict=True), target)
                self.assertTrue((target / 'release/hgs').samefile(cache / 'release/hgs'))
            (target / 'release').unlink()
            (target / 'release').symlink_to(root)
            self.assertNotEqual(invoke(target).returncode, 0)
            self.assertNotEqual(invoke(source / '../../../../target').returncode, 0)
            target.rename(source / 'saved')
            target.symlink_to(cache)
            self.assertNotEqual(invoke(target).returncode, 0)
            with tempfile.TemporaryDirectory(dir='/tmp') as frozen:
                private = Path(frozen) / 'target'
                result = invoke(private)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(result.stdout.strip(), str(private))
                self.assertFalse(private.exists())
                private.symlink_to(cache)
                self.assertNotEqual(invoke(private).returncode, 0)
                self.assertNotEqual(invoke(Path(frozen) / 'missing/target').returncode, 0)
            self.assertNotEqual(invoke(root / 'outside/target').returncode, 0)

    def test_container_does_not_inherit_the_namespace_only_home_paths(self):
        with tempfile.TemporaryDirectory(prefix='container-ci-') as temporary:
            root = Path(temporary)
            runner = SimpleNamespace(output=root)
            container = CI.Container(runner, 'archlinux@sha256:fixture')
            container.identity = 'original-private-container'
            script = root / 'step.sh'; script.write_text('true\n')
            argv = container.command(script, Path('.'), dict(XDG_STATE_HOME='/home/test/.local/state',
                                     XDG_RUNTIME_DIR='/tmp/r', RUSTUP_HOME='/must-not-inherit'))
            env = dict(arg.split('=', 1) for i, arg in enumerate(argv) if i and argv[i - 1] == '--env')
            self.assertEqual(env['XDG_STATE_HOME'], '/home/user/.local/state')
            self.assertEqual(env['XDG_RUNTIME_DIR'], '/home/user/.runtime')
            self.assertNotIn('RUSTUP_HOME', env)


@unittest.skipUnless(sys.platform == "linux" and shutil.which("bwrap") and shutil.which("dbus-run-session")
                     and hasattr(os, "sched_getaffinity"), "requires unprivileged Linux namespaces")
class RealIsolation(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="lci-")
        self.addCleanup(self.temporary.cleanup)
        self.base = Path(self.temporary.name)
        self.args = SimpleNamespace(output=self.base / "out", cache=self.base / "cache",
                                    target=None, workers=1, max_load=99999, min_free_gib=0,
                                    online=False, slirp=None, android_cache=None, tool_bin=[])
        self.args.plan, self.args.match = False, None
        self.args.heavy = self.base / 'heavy'
        self.heavy_events = self.base / 'heavy-events.jsonl'
        self.args.heavy.write_text(
            f'#!{sys.executable}\nimport json,pathlib,subprocess,sys,time\n'
            f'path=pathlib.Path({str(self.heavy_events)!r})\n'
            'def event(kind):\n'
            ' with path.open("a") as log:log.write(json.dumps(dict(kind=kind, at=time.monotonic_ns()))+"\\n")\n'
            'event("enter")\n'
            'result=subprocess.run(sys.argv[1:])\n'
            'event("exit")\n'
            'raise SystemExit(result.returncode)\n')
        self.args.heavy.chmod(0o700)
        self.report = {"jobs": [], "completed": False}
        self.runner = CI.Runner(self.args, self.report)
        for folder in (self.runner.output, self.runner.cache / "cargo", self.runner.workspace,
                       self.runner.target, self.runner.home, self.runner.tools, self.runner.output / "harness"):
            folder.mkdir(parents=True, exist_ok=True)
        self.runner.rustup = self.base / "rustup"
        self.runner.rustup.mkdir()
        self.runner.rustup_source = self.runner.rustup

    def test_fast_inspects_its_own_generated_files_without_other_builds(self):
        self.runner.pristine.mkdir()
        self.runner.new_checkout(dict(id='fast'))
        (self.runner.target / 'old.rmeta').write_text('unrelated build')
        (self.runner.workspace / 'target' / 'generated').write_text('from this job')
        step = dict(name='source isolation', index=0, directory='.', env={}, timeout=10,
                    body='test -f target/generated && test ! -e target/old.rmeta && test ! -e /mnt/build/old.rmeta')
        self.runner.run(dict(id='fast'), step)
        self.assertEqual(step['status'], 'pass', step)

    def test_private_host_umask_does_not_change_permissions_inside_the_fixture(self):
        self.runner.pristine.mkdir()
        self.runner.new_checkout(dict(id='quick'))
        step = dict(name='fixture modes', index=0, directory='.', env={}, timeout=10,
                    body='mkdir public && test "$(stat -c %a public)" = 755')
        previous = os.umask(0o077)
        try:
            self.runner.run(dict(id='quick'), step)
            self.assertEqual(step['status'], 'pass', step)
            self.assertEqual(os.umask(0o077), 0o077)
        finally:
            os.umask(previous)

    def test_root_cargo_target_is_a_real_directory_for_no_follow_fixtures(self):
        self.runner.pristine.mkdir()
        nested = self.runner.pristine / "crate"
        nested.mkdir()
        (nested / "Cargo.toml").write_text("")
        job = dict(id="quick", steps=[])
        self.runner.new_checkout(job)
        self.assertEqual(list((self.runner.workspace / 'crate').iterdir()),
                         [self.runner.workspace / 'crate/Cargo.toml'])
        body = """test -d target && test ! -L target
test "$(realpath "$CARGO_TARGET_DIR")" = "$PWD/target"
echo mounted > target/receipt
"""
        row = dict(name="target identity", index=0, body=body, directory=".", env={}, timeout=10)
        job["steps"].append(row)
        self.runner.run(job, row)
        self.assertEqual(row["status"], "pass", row)
        self.assertEqual((self.runner.target / "receipt").read_text(), "mounted\n")
        self.runner.new_checkout(dict(id="cli"))
        self.assertFalse((self.runner.workspace / "crate/target").is_symlink())
        self.assertFalse((self.runner.workspace / "target").is_symlink())
        self.runner.new_checkout(dict(id="arch-package", container_image="archlinux"))
        self.assertTrue((self.runner.workspace / "target").is_dir())
        self.assertFalse((self.runner.workspace / "target").is_symlink())

    def test_only_the_requested_mobile_package_has_a_local_target_link(self):
        packages = ("services/mobile/connector", "services/mobile/relay", "archive/client/core")
        for path in packages:
            package = self.runner.pristine / path
            package.mkdir(parents=True)
            (package / "Cargo.toml").touch()
        for job in ("connector", "relay", "client-native-linux"):
            self.runner.new_checkout(dict(id=job))
            for path in packages:
                target = self.runner.workspace / path / "target"
                if path == f"services/mobile/{job}":
                    self.assertEqual(os.readlink(target), "/mnt/build")
                else:
                    self.assertFalse(os.path.lexists(target))

    def test_each_check_holds_the_shared_wrapper_until_its_body_settles(self):
        job = dict(id='quick', steps=[])
        for index in range(2):
            # Shell quoting is part of this synthetic command, not the runner.
            body = f"python3 -c 'import pathlib,time;pathlib.Path(\"body-{index}\").write_text(str(time.monotonic_ns()))'"
            row = dict(name=f'check {index}', index=index, body=body, directory='.', env={}, timeout=10)
            job['steps'].append(row)
            self.runner.run(job, row)
            self.assertEqual(row['status'], 'pass')
        self.assertTrue(self.heavy_events.exists(), 'the shared heavy wrapper was bypassed')
        events = [json.loads(line) for line in self.heavy_events.read_text().splitlines()]
        self.assertEqual([e['kind'] for e in events], ['enter', 'exit', 'enter', 'exit'])
        for index in range(2):
            entered = int((self.runner.workspace / f'body-{index}').read_text())
            self.assertLessEqual(events[index * 2]['at'], entered)
            self.assertLessEqual(entered, events[index * 2 + 1]['at'])

    def test_a_refused_shared_slot_never_enters_the_check(self):
        self.args.heavy.write_text('#!/bin/sh\nexit 73\n')
        job = dict(id='quick', steps=[])
        row = dict(name='must not start', index=0, body='touch body-started', directory='.', env={}, timeout=10)
        job['steps'].append(row)
        self.runner.run(job, row)
        self.assertEqual(row['status'], 'not run')
        self.assertFalse((self.runner.workspace / 'body-started').exists())

    def test_resource_refusal_is_retained_for_later_checks(self):
        job = dict(id='quick', steps=[])
        for index in range(2):
            row = dict(name=f'check {index}', index=index, body='touch body-started',
                       directory='.', env={}, timeout=10)
            job['steps'].append(row)
        with patch.object(CI.os, 'getloadavg', return_value=(100000, 0, 0)), \
             patch.object(CI.time, 'monotonic', side_effect=[0, 601]):
            self.runner.run(job, job['steps'][0])
        self.runner.run(job, job['steps'][1])
        self.assertEqual([row['status'] for row in job['steps']], ['not run', 'not run'])
        self.assertFalse((self.runner.workspace / 'body-started').exists())
        self.assertIn('load', job['steps'][1]['reason'])

    def test_load_is_rechecked_after_the_shared_slot_queue(self):
        row = dict(name='queued load change', index=0, body='touch body-started',
                   directory='.', env={}, timeout=10)
        with patch.object(CI.os, 'getloadavg', side_effect=[(0, 0, 0), (100000, 0, 0)]):
            self.runner.run(dict(id='quick'), row)
        self.assertEqual(row['status'], 'not run')
        self.assertFalse((self.runner.workspace / 'body-started').exists())
        self.assertIn('load', row['reason'])

    def test_disk_is_rechecked_after_the_shared_slot_queue(self):
        self.args.min_free_gib = 1
        row = dict(name='queued disk change', index=0, body='touch body-started',
                   directory='.', env={}, timeout=10)
        with patch.object(CI.shutil, 'disk_usage', side_effect=[SimpleNamespace(free=10**12),
                    *[SimpleNamespace(free=0)] * 3]):
            self.runner.run(dict(id='quick'), row)
        self.assertEqual(row['status'], 'not run')
        self.assertFalse((self.runner.workspace / 'body-started').exists())
        self.assertIn('disk', row['reason'])

    def test_real_failure_does_not_hide_later_check_and_logs_are_hashed(self):
        job = {"id": "quick", "steps": []}
        for body, expected in (("printf 'first-failure\\n'; exit 19", "fail"),
                               ("printf 'later-check\\n'", "pass")):
            row = dict(name=expected, index=len(job["steps"]), body=body, directory=".", env={}, timeout=10)
            job["steps"].append(row)
            self.runner.run(job, row)
            self.assertEqual(row["status"], expected)
            self.assertEqual(row["log_sha256"], CI.digest((self.runner.output / row["log"]).read_bytes()))
        self.assertEqual(job["steps"][0]["exit_code"], 19)
        self.assertEqual(CI.summarize(job["steps"]), "fail")

    def test_a_compound_cache_step_executes_and_cannot_make_a_job_pass(self):
        workflow = {'jobs': {'quick': {'runs-on': 'ubuntu-24.04', 'steps': [
            {'name': 'real check', 'run': 'printf first > first'},
            {'name': 'Rust cache identity', 'run': 'echo cache-identity; printf MISSED-CHECK > missed; exit 19'},
            {'name': 'later check', 'run': 'printf later > later'},
        ]}}}
        job = CI.plan(workflow, '')[0]
        CI.run_job(self.runner, self.args, self.report, job)
        self.assertEqual(job['status'], 'fail')
        self.assertEqual(job['steps'][1]['exit_code'], 19)
        self.assertEqual((self.runner.workspace / 'missed').read_text(), 'MISSED-CHECK')
        self.assertEqual((self.runner.workspace / 'later').read_text(), 'later')

    def test_private_home_pid_net_and_bus_without_inherited_selection(self):
        canary = self.base / "owner-canary"
        canary.write_text("must not appear inside private /tmp")
        host = {name: os.readlink(f"/proc/self/ns/{name}") for name in ("pid", "net")}
        body = """python3 - <<'PY'
import json,os,pathlib
assert not pathlib.Path(CANARY).exists()
assert not any(k.startswith('HGS_') for k in os.environ)
assert 'ZERUS_CLIENT_DESKTOP_SERVICE' not in os.environ
assert os.environ['HOME']=='/home/test'
assert os.environ['TMUX_TMPDIR']=='/tmp/t'
assert pathlib.Path('/tmp/t').is_dir()
assert os.environ['DBUS_SESSION_BUS_ADDRESS'].startswith('unix:')
s=pathlib.Path('/proc/self/status').read_text()
assert 'NoNewPrivs:\\t1' in s
assert 'CapEff:\\t0000000000000000' in s
assert os.getuid()==EXPECTED_UID
print(json.dumps({k:os.readlink('/proc/self/ns/'+k) for k in ('pid','net')}))
PY
""".replace("CANARY", repr(str(canary))).replace("EXPECTED_UID", str(os.getuid()))
        row = dict(name="isolation", index=0, body=body, directory=".", env={}, timeout=10)
        with patch.dict(os.environ, HGS_STATE_DIR="/must-not-inherit", ZERUS_CLIENT_DESKTOP_SERVICE="1"):
            self.runner.run({"id": "quick"}, row)
        self.assertEqual(row["status"], "pass", (self.runner.output / row["log"]).read_text())
        observed = json.loads((self.runner.output / row["log"]).read_text().splitlines()[-1])
        self.assertNotEqual(host["pid"], observed["pid"])
        self.assertNotEqual(host["net"], observed["net"])

    def test_android_gradle_metadata_and_notices_share_the_private_home(self):
        self.runner.android_enabled = True
        self.runner.android_cache.mkdir(parents=True)
        self.runner.rustup_source = self.runner.rustup
        (self.runner.workspace / "notices.py").write_bytes((ROOT / "scripts/android-notices.py").read_bytes())
        body = """python3 - <<'PY'
import importlib.util,json,os,pathlib
home = pathlib.Path(os.environ['HOME'])
assert os.environ.get('GRADLE_USER_HOME') == str(home / '.gradle')
cache = pathlib.Path(os.environ['GRADLE_USER_HOME']) / 'caches/modules-2/files-2.1'
module = cache / 'org.example/metadata/1.0/fixture/metadata-1.0.module'
module.parent.mkdir(parents=True)
module.write_text(json.dumps({'variants': [{'name': 'common'}]}))
spec = importlib.util.spec_from_file_location('notices', 'notices.py')
notices = importlib.util.module_from_spec(spec)
spec.loader.exec_module(notices)
entries = notices.Libraries(home / '.gradle/caches/modules-2/files-2.1', True).components(
    {'configuration': notices.CONFIGURATION, 'components': [
        {'id': 'org.example:metadata:1.0', 'categories': ['library'], 'files': [], 'redirects': []}]})
assert 'org.example:metadata:1.0' in entries
print('Gradle and notices use the same private metadata cache')
PY
"""
        row = dict(name="Android private metadata", index=0, body=body, directory=".", env={}, timeout=10)
        self.runner.run({"id": "android"}, row)
        self.assertEqual(row["status"], "pass", (self.runner.output / row["log"]).read_text())

    def test_timeout_reaps_the_original_namespace_and_never_touches_other_child(self):
        unrelated = subprocess.Popen(["sleep", "20"])
        def settle():
            if unrelated.poll() is None:
                unrelated.kill()
                unrelated.wait(timeout=5)
        self.addCleanup(settle)
        row = dict(name="timeout", index=0, body="sleep 20 & wait", directory=".", env={}, timeout=0.3)
        self.runner.run({"id": "quick"}, row)
        self.assertEqual(row["exit_code"], 124)
        self.assertIsNone(unrelated.poll())
        unrelated.terminate()
        unrelated.wait(timeout=5)

    def test_synthetic_root_is_trusted_without_mapping_host_root_or_reading_owner_files(self):
        installer = ROOT / "scripts/install-mobile-connector-binary.py"
        (self.runner.workspace / "installer.py").write_bytes(installer.read_bytes())
        canary = self.base / "outside-selected-binds"
        canary.write_text("Private fixture data must not appear inside the namespace")
        host_root = Path("/").stat()
        body = """python3 - <<'PY'
import importlib.util,os,pathlib
s=importlib.util.spec_from_file_location('installer','installer.py')
m=importlib.util.module_from_spec(s);s.loader.exec_module(m)
m.trusted_parents(pathlib.Path('/mnt/workspace'))
assert pathlib.Path('/').stat().st_uid in (0,os.geteuid())
inside_root = pathlib.Path('/').stat()
assert (inside_root.st_dev, inside_root.st_ino) != HOST_ROOT
assert not pathlib.Path(CANARY).exists()
assert all(line.split()[4] != '/w' for line in pathlib.Path('/proc/self/mountinfo').read_text().splitlines())
PY
""".replace("HOST_ROOT", repr((host_root.st_dev, host_root.st_ino))).replace("CANARY", repr(str(canary)))
        row = dict(name="root permissions", index=0, body=body, directory=".", env={}, timeout=10)
        self.runner.run({"id": "quick"}, row)
        self.assertEqual(row["status"], "pass", (self.runner.output / row["log"]).read_text())

    def test_synthetic_root_contract_accepts_a_private_toolchain_mount_under_w(self):
        # Only the namespace destination changes; the source stays in our private fixture.
        self.runner.rustup = Path("/") / "w" / "fixture-private-toolchain"
        self.test_synthetic_root_is_trusted_without_mapping_host_root_or_reading_owner_files()

    def test_synthetic_root_contract_refuses_a_broad_mount_under_w(self):
        # Expose only synthetic fixture data, never the host's /w tree.
        source = self.base / "unselected-w"
        source.mkdir(mode=0o700)
        (source / "unselected-file").write_text("Private synthetic mount")
        original = self.runner.command
        def broad_mount(*args, **kwargs):
            command = original(*args, **kwargs)
            index = command.index("--")
            return command[:index] + ["--ro-bind", str(source), "/w"] + command[index:]
        with patch.object(self.runner, "command", broad_mount):
            with self.assertRaisesRegex(AssertionError, "'fail' != 'pass'") as refusal:
                self.test_synthetic_root_is_trusted_without_mapping_host_root_or_reading_owner_files()
        self.assertIn("Traceback (most recent call last)", str(refusal.exception))

    def test_job_checkouts_do_not_share_mutable_files(self):
        self.runner.pristine.mkdir()
        (self.runner.pristine / "source").write_text("original")
        self.runner.new_checkout({"id": "first"})
        first = self.runner.workspace / "source"
        first.write_text("mutated by test")
        self.runner.new_checkout({"id": "second"})
        self.assertEqual((self.runner.workspace / "source").read_text(), "original")
        self.assertEqual((self.runner.pristine / "source").read_text(), "original")
        self.assertNotEqual(first.stat().st_ino, (self.runner.workspace / "source").stat().st_ino)

    def test_new_job_does_not_inherit_another_jobs_tools_or_agent_receipt(self):
        self.runner.pristine.mkdir()
        self.runner.github_path = ['/home/test/runner-temp/previous-node/bin']
        self.runner.github_env = dict(ZERUS_TEST_DSH_RECEIPT='/home/test/previous-receipt.json')
        self.runner.new_checkout({'id': 'next-job'})
        self.assertEqual(self.runner.github_path, [])
        self.assertEqual(self.runner.github_env, {})

    def network_fixture(self, refuse_first):
        self.args.online = True
        helper = self.base / "setup-helper"
        helper.write_text("""#!/usr/bin/python3
import os,pathlib,sys
p=pathlib.Path(__file__).with_suffix('.count')
n=int(p.read_text())+1 if p.exists() else 1
p.write_text(str(n))
if REFUSE and n==1:sys.exit(7)
def fd(name):return int(next(a.split('=',1)[1] for a in sys.argv if a.startswith(name+'=')))
os.write(fd('--ready-fd'),b'1')
os.read(fd('--exit-fd'),1)
""".replace("REFUSE", repr(refuse_first)))
        helper.chmod(0o700)
        self.args.slirp = helper
        (self.runner.output / "resolv.conf").write_text("nameserver 10.0.2.3\n")
        return helper.with_suffix(".count")

    def test_pre_entry_setup_refusal_never_runs_the_body_twice(self):
        count = self.network_fixture(True)
        row = dict(name="pre-entry refusal", index=0, body="echo entry >> entered", directory=".", env={}, timeout=10)
        self.runner.run({"id": "quick"}, row)
        self.assertEqual(row["status"], "pass", (self.runner.output / row["log"]).read_text())
        self.assertEqual(count.read_text(), "2")
        self.assertEqual((self.runner.workspace / "entered").read_text(), "entry\n")
        self.assertEqual(len(row["preparation_refusals"]), 1)
        self.assertTrue(row["preparation_refusals"][0]["before_release"])

    def test_failure_after_release_is_uncertain_and_never_retried(self):
        count = self.network_fixture(False)
        original = CI.Network.connect
        def fail_after_release(network):
            original(network)
            raise RuntimeError("injected after the real release write")
        row = dict(name="post-release failure", index=0, body="echo entry >> entered", directory=".", env={}, timeout=10)
        with patch.object(CI.Network, "connect", fail_after_release):
            self.runner.run({"id": "quick"}, row)
        self.assertEqual(row["status"], "fail")
        self.assertTrue(row["execution_started"])
        self.assertEqual(count.read_text(), "1")
        self.assertFalse(row["preparation_refusals"][0]["before_release"])


if __name__ == "__main__":
    unittest.main()
