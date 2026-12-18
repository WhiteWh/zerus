"""Private ownership and refused cleanup for the InputTransport publisher."""

import gc
import json
import os
import select
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import threading
import unittest
from unittest.mock import patch

import test_input as fixtures
import test_watch as watch


@unittest.skipUnless(sys.platform in ("linux", "darwin") and fixtures.TMUX, "requires a private Linux or macOS tmux")
class InputListingCustody(unittest.TestCase):
    def test_claude_inspect_helpers_settle_before_removing_the_receipt_database(self):
        from test_claude_settings import ClaudeSettings

        case = ClaudeSettings("test_inspect_offers_the_pickers_catalog_and_its_notice")
        case.setUp()
        self.addCleanup(case.doCleanups)
        run = subprocess.run
        writers = []

        def observe(argv, **kwargs):
            if argv == [str(fixtures.HGS), "inspect", case.name]:
                # Retain exactly the lifetime descriptor a detached receipt
                # indexer would inherit, including before it takes its lease.
                for fd in kwargs.get("pass_fds", ()):
                    writers.append(os.dup(fd))
            return run(argv, **kwargs)

        try:
            with patch.object(subprocess, "run", side_effect=observe):
                case.inspect()
            self.assertEqual(len(writers), 1)
            helpers = case._input_helpers
            # The actual inspect writer still keeps the channel open after
            # the fixture closes its own end. Clearing it permits teardown.
            helpers.close_writer()
            self.assertFalse(select.select([helpers.reader], [], [], 0)[0])
            os.close(writers.pop())
            remove = shutil.rmtree
            observed = []

            def before_remove(path, *args, **kwargs):
                if Path(path) == case.root:
                    observed.append(helpers.settled)
                return remove(path, *args, **kwargs)

            with patch.object(shutil, "rmtree", side_effect=before_remove):
                case.tearDown()
            self.assertEqual(observed, [True])
        finally:
            for writer in writers:
                os.close(writer)
            if case._listing_worker.gate is not None:
                case.tearDown()

    @unittest.skipUnless(sys.platform == "linux", "checks the worker's open descriptors through /proc")
    def test_raw_watch_uses_the_owned_publisher_reaped_before_root_removal(self):
        case = watch.WatchStream("test_hello_catalog_snapshot_and_meta_match_the_listing_then_eof_ends_the_stream")
        case.setUp()
        self.addCleanup(case.doCleanups)
        worker = case._listing_worker
        self.assertFalse((case.state / "listing-metadata/enabled").exists())
        stream, _, snapshot, _ = case.start()
        self.assertEqual([item["key"] for item in snapshot["items"]], [case.key()])
        # A failed assertion in a Watch test can leave the stream open until
        # unittest cleanup. Teardown must establish exit before that cleanup.
        self.assertIsNone(stream.process.poll())
        coverage = case.state / "listing-coverage-v1"
        lease = (coverage / "certified-worker.lock").stat()
        descriptors = Path(f"/proc/{worker.process.pid}/fd")
        for descriptor in descriptors.iterdir():
            try:
                metadata = descriptor.stat()
            except FileNotFoundError:
                continue  # The worker may close unrelated descriptors between reads.
            if (metadata.st_dev, metadata.st_ino) == (lease.st_dev, lease.st_ino):
                break
        else:
            self.fail("the fixture child does not hold the listing publisher lease")
        self.assertFalse((coverage / "certified-attempt.json").exists(), "raw Watch spawned a detached worker")

        remove = shutil.rmtree
        removed = []

        def verify_before_removal(path, *args, **kwargs):
            if Path(path) == case.root:
                self.assertEqual(worker.process.returncode, 0)
                self.assertEqual(stream.process.returncode, 0, "Watch is still live at root removal")
                self.assertTrue((case.state / "listing-metadata/disabled").exists())
                worker.verify_gate()
                removed.append(path)
            return remove(path, *args, **kwargs)

        try:
            with patch.object(shutil, "rmtree", side_effect=verify_before_removal):
                case.tearDown()
        finally:
            self.assertTrue(case.doCleanups())
            if case.root.exists() and worker.process.returncode is not None and stream.process.returncode is not None:
                shutil.rmtree(case.root)
        self.assertEqual(removed, [case.root])
        self.assertFalse(case.root.exists())
        self.assertIsNone(worker.gate)

    def test_unconfirmed_watch_exit_retains_the_root(self):
        case = watch.WatchStream("test_hello_catalog_snapshot_and_meta_match_the_listing_then_eof_ends_the_stream")
        case.setUp()
        self.addCleanup(case.doCleanups)
        worker = case._listing_worker
        stream, *_ = case.start()
        # A second writer prevents EOF even when teardown closes its own end.
        writer = os.dup(stream.process.stdin.fileno())
        wait = stream.process.wait
        try:
            with patch.object(stream.process, "wait", side_effect=lambda timeout: wait(timeout=min(timeout, 0.02))):
                with patch.object(shutil, "rmtree") as remove:
                    with self.assertRaises(subprocess.TimeoutExpired) as error:
                        case.tearDown()
                    remove.assert_not_called()
            self.assertEqual(error.exception.cmd, stream.process.args)
            self.assertTrue(stream.process.stdin.closed)
            self.assertIsNone(stream.process.poll())
            self.assertEqual(worker.process.returncode, 0)
            self.assertIsNone(worker.gate)
            self.assertTrue(case.root.is_dir())
        finally:
            os.close(writer)
            self.assertTrue(case.doCleanups())
            if case.root.exists() and worker.process.returncode is not None and stream.process.returncode is not None:
                shutil.rmtree(case.root)

    def test_enable_after_reaping_replaces_the_owned_publisher(self):
        case = watch.WatchStream("test_hello_catalog_snapshot_and_meta_match_the_listing_then_eof_ends_the_stream")
        case.setUp()
        self.addCleanup(case.doCleanups)
        worker = case._listing_worker

        def publisher_after(previous):
            self.assertIn(case.name, {row["name"] for row in case.listing()["sessions"]})
            # A complete listing can precede the monitor's return from Popen.
            case.wait_for(lambda: worker.process is not None and worker.process is not previous)
            current = worker.process
            self.assertIsNone(current.poll())
            worker.verify_gate()
            return current

        previous = publisher_after(None)
        for _ in range(2):
            disabled = subprocess.check_output(
                [fixtures.HGS, "listing-index", "disable", "--json"], env=case.env, timeout=5,
            )
            self.assertEqual(json.loads(disabled)["state"], "disabled")
            self.assertEqual(previous.wait(timeout=5), 0)
            subprocess.run([fixtures.HGS, "listing-index", "enable", "--json"], env=case.env,
                           capture_output=True, check=True, timeout=5)
            previous = publisher_after(previous)
            self.assertFalse((case.state / "listing-coverage-v1/certified-attempt.json").exists())
        case.tearDown()
        self.assertEqual(previous.returncode, 0)
        self.assertFalse(case.root.exists())

    def test_unconfirmed_launch_retains_the_root_before_any_child_is_observed(self):
        case = fixtures.InputTransport("test_empty_claude_prompt_is_supported")
        case.setUp()
        self.addCleanup(case.doCleanups)
        worker = case._listing_worker
        arrived, release = threading.Event(), threading.Event()
        popen = subprocess.Popen

        def held_launch(args, *rest, **kwargs):
            if list(args[1:]) == ["__state", "listing-metadata-worker"]:
                arrived.set()
                if not release.wait(5):
                    raise TimeoutError("private launch gate was not released")
            return popen(args, *rest, **kwargs)

        try:
            with patch.object(subprocess, "Popen", side_effect=held_launch):
                subprocess.run([fixtures.HGS, "listing-index", "enable", "--json"], env=case.env,
                               capture_output=True, check=True, timeout=5)
                self.assertTrue(arrived.wait(5))
                self.assertIsNone(worker.process)
                with patch.object(worker, "WAIT_SECONDS", 0.02):
                    with self.assertRaisesRegex(TimeoutError, "Fixture listing launch did not settle"):
                        case.tearDown()
                self.assertTrue(case.root.is_dir())
                self.assertTrue((case.state / "listing-metadata/disabled").is_file())
        finally:
            release.set()
            worker._monitor.join(timeout=5)
            self.assertFalse(worker._monitor.is_alive())
            if worker.process is not None:
                worker.process.wait(timeout=5)
            self.assertTrue(case.doCleanups())
            if case.root.exists():
                shutil.rmtree(case.root)

    def test_unconfirmed_publisher_exit_retains_the_root_after_fixture_release(self):
        with tempfile.TemporaryDirectory(prefix="hgs-input-worker-hold-") as directory:
            wrapper = Path(directory) / "hgs"
            release = Path(directory) / "release"
            wrapper.write_text(f"""#!{sys.executable}
import os, sys, time
from pathlib import Path

if sys.argv[1:] == ["__state", "listing-metadata-worker"]:
    Path("fixture-worker-ready").touch()
    release = Path({str(release)!r})
    deadline = time.monotonic() + 10
    while not release.exists() and time.monotonic() < deadline:
        time.sleep(0.01)
    if not release.exists():
        sys.exit(1)
    Path("listing-metadata/late-publication").touch()
else:
    os.execv({str(fixtures.HGS)!r}, [{str(fixtures.HGS)!r}, *sys.argv[1:]])
""")
            wrapper.chmod(0o700)
            case = fixtures.InputTransport("test_empty_claude_prompt_is_supported")
            with patch.object(fixtures, "HGS", wrapper):
                case.setUp()
            worker = case._listing_worker
            root, state = case.root, case.state
            index = state / "listing-metadata"
            try:
                index.mkdir(mode=0o700)
                (index / "enabled").write_text("1\n")
                (index / "enabled").chmod(0o600)
                case.wait_for((state / "fixture-worker-ready").exists)
                gate = worker.gate
                wait = worker.process.wait
                with patch.object(worker.process, "wait", side_effect=lambda timeout: wait(timeout=min(timeout, 0.02))):
                    with self.assertRaises(subprocess.TimeoutExpired):
                        case.tearDown()
                self.assertTrue((index / "disabled").exists())
                self.assertIsNone(worker.process.poll())
                with self.assertRaises(OSError):
                    os.fstat(gate)
                self.assertTrue(case.doCleanups())
                del case
                gc.collect()
                self.assertTrue(root.is_dir())
                release.touch()
                self.assertEqual(worker.process.wait(timeout=5), 0)
                self.assertTrue((index / "late-publication").is_file())
            finally:
                release.touch()
                worker.process.wait(timeout=5)
                if root.exists():
                    shutil.rmtree(root)
