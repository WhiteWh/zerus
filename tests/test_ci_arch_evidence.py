"""Private fixtures for the passive Arch package log observer."""
from contextlib import redirect_stdout
import importlib.util
import io
import json
from pathlib import Path
import tempfile
import threading
import unittest
from unittest.mock import patch


SCRIPT = Path(__file__).resolve().parents[1] / "scripts/ci/arch-package-evidence.py"
SPEC = importlib.util.spec_from_file_location("arch_package_evidence", SCRIPT)
ARCH = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(ARCH)


CARGO_SIGKILL = (
    "process didn't exit successfully: `/toolchain/bin/rustc --crate-name hgs src/main.rs "
    "--test --target=x86_64-unknown-linux-gnu -C opt-level=3 -Clto=thin "
    "--emit=dep-info,link --cfg 'feature=\"fixture\"' -L /private/fixture` "
    "(signal: 9, SIGKILL: kill)\n"
)


class ArchPackageEvidence(unittest.TestCase):
    def test_selects_the_cgroup_behind_a_namespaced_mount(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            mount = root / "cgroup data"
            mount.mkdir()
            (root / "cgroup").write_text("0::/\n")
            escaped = str(mount).replace(" ", r"\040")
            (root / "mountinfo").write_text(
                f"32 24 0:27 /docker/private-job {escaped} ro - cgroup2 cgroup rw\n")
            (mount / "memory.current").write_text("3145728\n")
            (mount / "memory.events").write_text("max 4\noom 1\noom_kill 1\n")

            group = ARCH.cgroup_v2(root)
            self.assertEqual(group, mount)
            sample = ARCH.memory_sample(group)
            self.assertEqual(sample["memory.current"], "3145728")
            self.assertIsNone(sample["memory.peak"])
            self.assertEqual(sample["memory.events"]["oom_kill"], 1)
            (root / "cgroup").write_text("0::/docker/private-job/build\n")
            self.assertEqual(ARCH.cgroup_v2(root), mount / "build")
            (root / "cgroup").write_text("0::/unrelated\n")
            self.assertIsNone(ARCH.cgroup_v2(root))

    def test_attributes_the_cargo_diagnostic_without_copying_arbitrary_args(self):
        self.assertEqual(ARCH.rustc_kill(CARGO_SIGKILL), {
            "signal": 9, "test": True, "target": "x86_64-unknown-linux-gnu",
            "crate-name": "hgs", "opt-level": "3", "lto": "thin", "emit": "dep-info,link",
        })
        self.assertIsNone(ARCH.rustc_kill(CARGO_SIGKILL.replace("signal: 9", "signal: 15")))
        self.assertIsNone(ARCH.rustc_kill(CARGO_SIGKILL.replace("/bin/rustc", "/bin/ar")))

    def test_stream_samples_a_quiet_check_before_seeing_the_kill(self):
        sampled = threading.Event()
        emit = ARCH.Evidence.emit

        def notify(evidence, event, **fields):
            emit(evidence, event, **fields)
            if event == "sample" and evidence.phase == "check":
                sampled.set()

        def output():
            yield "==> Starting build()...\n"
            yield "==> Starting check()...\n"
            yield "\x1b[32m   Compiling hgs v1.58.0\x1b[0m\n"
            self.assertTrue(sampled.wait(5), "the compiler was quiet and no check sample arrived")
            yield CARGO_SIGKILL
            yield "error: A failure occurred in check().\n"

        output_log = io.StringIO()
        with (redirect_stdout(output_log), patch.object(ARCH.Evidence, "emit", notify),
              patch.object(ARCH, "SAMPLE_SECONDS", .01),
              patch.object(ARCH, "cgroup_v2", return_value=None),
              patch.object(ARCH, "kernel_oom", return_value={"status": "permission_denied"})):
            ARCH.observe_stream(output())
        lines = output_log.getvalue().splitlines()
        records = [json.loads(line.split(" ", 1)[1]) for line in lines
                   if line.startswith("ARCH_PACKAGE_EVIDENCE ")]
        self.assertEqual(records[0]["event"], "start")
        self.assertEqual(records[-1]["event"], "stream-end")
        check_sample = next(row for row in records if row["event"] == "sample" and row["phase"] == "check")
        self.assertEqual(check_sample["check_stage"], "compile")
        kill = next(row for row in records if row["event"] == "rustc-sigkill")
        self.assertEqual(kill["recent_compiles"], ["hgs 1.58.0"])
        self.assertEqual(kill["kernel"], {"status": "permission_denied"})
        self.assertIsNone(kill["cgroup"])
        self.assertLessEqual(check_sample["elapsed_s"], kill["elapsed_s"])
        self.assertIn(CARGO_SIGKILL.strip(), lines)
