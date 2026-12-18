"""Own the lazy listing publisher of one Linux or macOS InputTransport fixture."""

from contextlib import suppress
import json
import os
import subprocess
import threading
import time


class ListingWorker:
    WAIT_SECONDS = 5

    def __init__(self, binary, state, env):
        import fcntl

        self.binary, self.state = binary, state
        self.env = dict(env, HGS_STATE_DIR=str(state))
        self.watch_processes = []
        self.process = None
        self._stop = threading.Event()
        self._worker_error = None
        coverage = state / "listing-coverage-v1"
        coverage.mkdir(mode=0o700)
        self.gate_path = coverage / "launch.lock"
        self.gate = os.open(self.gate_path, os.O_CREAT | os.O_EXCL | os.O_RDWR, 0o600)
        try:
            fcntl.flock(self.gate, fcntl.LOCK_EX | fcntl.LOCK_NB)
            worker_env = {key: value for key, value in self.env.items() if not key.startswith("HGS_")}
            for name in ("XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME", "XDG_STATE_HOME"):
                worker_env.pop(name, None)
            worker_env["HGS_STATE_DIR"] = str(state)
            self._monitor = threading.Thread(
                target=self._supervise, args=(worker_env,), daemon=True,
            )
            self._monitor.start()
        except BaseException:
            os.close(self.gate)
            raise

    def _enabled_stamp(self):
        index = self.state / "listing-metadata"
        if os.path.lexists(index / "disabled"):
            return None
        try:
            with (index / "enabled").open("rb") as marker:
                if marker.read(3) != b"1\n":
                    return None
                stamp = os.fstat(marker.fileno())
                return stamp.st_dev, stamp.st_ino, stamp.st_ctime_ns
        except FileNotFoundError:
            return None

    def _supervise(self, env):
        # The launch gate excludes detached writers. Keep lazy activation,
        # and reap each direct child before a newly enabled index gets one.
        launched = None
        try:
            while not self._stop.is_set():
                enabled = self._enabled_stamp()
                if enabled is None:
                    launched = None
                status = self.process.poll() if self.process is not None else 0
                if status not in (None, 0):
                    raise RuntimeError(f"Fixture listing worker exited {status} in {self.state}")
                if status == 0 and enabled is not None and enabled != launched:
                    self.process = subprocess.Popen(
                        [self.binary, "__state", "listing-metadata-worker"], cwd=self.state, env=env,
                        stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                    )
                    launched = enabled
                self._stop.wait(0.02)
        except Exception as error:
            self._worker_error = error

    def verify_gate(self):
        opened = os.fstat(self.gate)
        named = self.gate_path.stat(follow_symlinks=False)
        if (opened.st_dev, opened.st_ino) != (named.st_dev, named.st_ino):
            raise RuntimeError(f"Fixture listing launch gate changed in {self.state}")

    def settle(self):
        self.verify_gate()
        disabled = subprocess.run(
            [self.binary, "listing-index", "disable", "--json"], env=self.env,
            capture_output=True, text=True, timeout=5, check=True,
        )
        if json.loads(disabled.stdout).get("state") != "disabled":
            raise RuntimeError(f"Fixture listing index did not disable in {self.state}")
        deadline = time.monotonic() + self.WAIT_SECONDS
        self._stop.set()
        for watch in self.watch_processes:
            with suppress(BrokenPipeError):
                watch.stdin.close()
        # Close admission before observing the last child. A launch may be
        # in progress when disable returns, even if its lease is still free.
        self._monitor.join(timeout=max(0, deadline - time.monotonic()))
        if self._monitor.is_alive():
            raise TimeoutError(f"Fixture listing launch did not settle in {self.state}")
        if self.process is not None and self.process.wait(timeout=max(0, deadline - time.monotonic())) != 0:
            raise RuntimeError(f"Fixture listing worker failed in {self.state}")
        # A live Watch can initialize listing again during rmtree.
        for watch in self.watch_processes:
            watch.wait(timeout=max(0, deadline - time.monotonic()))
        if self._worker_error is not None:
            raise RuntimeError(f"Fixture listing supervisor failed in {self.state}") from self._worker_error
        self.verify_gate()

    def release(self):
        if self.gate is not None:
            self._stop.set()
            os.close(self.gate)
            self.gate = None

    def close(self):
        """Settle a child if fixture setup failed before tearDown could run."""
        if self.gate is not None:
            try:
                self.settle()
            finally:
                self.release()
