"""Windows-only portable update check with a real broker and an offline peer.

The normal case waits for the real two-minute idle exit. The timeout case
holds a request through the real 190-second deadline. Both use fresh profiles
and Windows desktops that are never switched to the interactive screen.
"""
import argparse
import base64
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack
import ctypes
from ctypes import wintypes
import json
import os
from pathlib import Path
import re
import runpy
import shutil
import struct
import subprocess
import sys
import tempfile
import time
import uuid

import _winapi

HERE = Path(__file__).resolve()
fixture = runpy.run_path(str(HERE.with_name("check-windows-terminal-upgrade.py")))
require = fixture["require"]
wait_for = fixture["wait_for"]
digest = fixture["digest"]
sys.path.insert(0, str(HERE.parents[1] / "tests"))
from test_windows_lifecycle import CREATE_UNICODE_ENVIRONMENT, KERNEL32, PROCESS_INFORMATION, STARTUPINFOW


def loopback():
    """HGS_SSH receives just the broker's binary stream. No network or credentials."""
    require("__peer" in " ".join(sys.argv[2:]) and "serve" in " ".join(sys.argv[2:]), "Unexpected SSH fallback")
    prefix = os.environ["FIXTURE_PREFIX"]

    def event(name):
        return _winapi.OpenEventW(_winapi.SYNCHRONIZE | 2, False, prefix + name)

    def emit(value):
        data = json.dumps(value).encode()
        sys.stdout.buffer.write(struct.pack("<I", len(data)) + data)
        sys.stdout.buffer.flush()

    emit({"hello": 1})
    _winapi.SetEvent(event("connected"))
    header = sys.stdin.buffer.read(4)
    size, = struct.unpack("<I", header)
    require(0 < size <= 65536, "Invalid request length")
    request = json.loads(sys.stdin.buffer.read(size))
    require(request["args"][0] == "ls", "Expected one listing")
    _winapi.SetEvent(event("received"))
    require(_winapi.WaitForSingleObject(event("answer"), 260000) == 0, "No reply signal")
    listing = {"ok": True, "host": "fixture", "sessions": [], "receipt": prefix}
    emit({"id": request["id"], "code": 0, "stderr": "",
          "stdout": base64.b64encode(json.dumps(listing).encode()).decode()})
    # The normal broker gets to close its own transport on idle. If the update
    # timed out the peer closes only after the client confirms its response.
    _winapi.WaitForSingleObject(event("peer_close"), 170000)


class PrivateDesktop:
    """Start unmodified WinForms code off the interactive desktop and read its labels."""

    def __init__(self, stack, args, env, root):
        user = ctypes.WinDLL("user32", use_last_error=True)
        self.user = user
        user.CreateDesktopW.argtypes = (wintypes.LPCWSTR, ctypes.c_void_p, ctypes.c_void_p,
                                        wintypes.DWORD, wintypes.DWORD, ctypes.c_void_p)
        user.CreateDesktopW.restype = wintypes.HANDLE
        user.CloseDesktop.argtypes = (wintypes.HANDLE,)
        name = "upgrade-" + uuid.uuid4().hex
        self.desktop = user.CreateDesktopW(name, None, None, 0, 0x1ff, None)
        if not self.desktop:
            raise ctypes.WinError(ctypes.get_last_error())
        stack.callback(user.CloseDesktop, self.desktop)
        start = STARTUPINFOW()
        start.cb = ctypes.sizeof(start)
        start.lpDesktop = name
        info = PROCESS_INFORMATION()
        command = ctypes.create_unicode_buffer(subprocess.list2cmdline(list(map(str, args))))
        block = "".join(f"{key}={value}\0" for key, value in sorted(env.items()))
        variables = ctypes.create_unicode_buffer(block + "\0")
        if not KERNEL32.CreateProcessW(None, command, None, None, False,
                                       subprocess.CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT, variables,
                                       str(root), ctypes.byref(start), ctypes.byref(info)):
            raise ctypes.WinError(ctypes.get_last_error())
        _winapi.CloseHandle(info.hThread)
        self.pid, self.process = info.dwProcessId, info.hProcess
        stack.callback(_winapi.CloseHandle, self.process)

    def labels(self):
        texts = []
        user = self.user

        @ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
        def read(hwnd, _):
            pid = wintypes.DWORD()
            handle = wintypes.HWND(hwnd)
            user.GetWindowThreadProcessId(handle, ctypes.byref(pid))
            if pid.value == self.pid and user.IsWindowVisible(handle):
                text = ctypes.create_unicode_buffer(512)
                result = ctypes.c_size_t()
                # WM_GETTEXT works across processes. Bound even a stalled UI.
                if user.SendMessageTimeoutW(handle, 13, len(text), text, 2, 250, ctypes.byref(result)):
                    texts.append(text.value)
            return True

        @ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
        def visit(hwnd, _):
            user.EnumChildWindows(wintypes.HWND(hwnd), read, 0)
            return True

        user.EnumDesktopWindows(wintypes.HANDLE(self.desktop), visit, 0)
        return texts

    def label(self, pattern, timeout=20):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            texts = self.labels()
            for text in texts:
                if match := re.search(pattern, text):
                    return match
            if _winapi.WaitForSingleObject(self.process, 150) == 0:
                break
        raise RuntimeError(f"No visible {pattern!r}. Last labels {texts}")

    def exit_code(self, seconds):
        require(_winapi.WaitForSingleObject(self.process, seconds * 1000) == 0, "Installer exceeded deadline")
        return _winapi.GetExitCodeProcess(self.process)


def exercise(previous, candidate, root, timeout, stack):
    env = fixture["isolated_environment"](root)
    config = Path(env["HGS_CONFIG_DIR"])
    (config / "machine-platforms.json").write_text('{"fixture":"windows"}')
    shim = root / "fixture.cmd"
    shim.write_text(f'@echo off\n"{sys.executable}" -I -B "{HERE}" --loopback %*\n', encoding="utf-8")
    env.update(HGS_SELF="localtest", HGS_PEERS="fixture", HGS_SSH=str(shim), FIXTURE_REOPEN="1",
               FIXTURE_PREFIX="broker-" + uuid.uuid4().hex)
    options = dict(cwd=root, env=env, creationflags=subprocess.CREATE_NO_WINDOW)
    ps = [Path(env["SYSTEMROOT"]) / "System32/WindowsPowerShell/v1.0/powershell.exe",
          "-NoProfile", "-NonInteractive", "-File"]
    helper, gone = fixture["build_fixture"](root, ps, options, False)
    install, rollback, stage = root / "app", root / "app.previous", root / "app.update"
    new = stage / "zerus-windows-x86_64"
    log = root / "zerus-fork-update.log"
    for source, target in [(previous, install), (candidate, new)]:
        fixture["package"](source, target, root / "fixture.exe")
    cli, staged = install / "hgs.exe", new / "hgs.exe"
    old_hash, new_hash = digest(cli), digest(staged)
    require(old_hash != new_hash, "Use different CLI builds")
    # A caller outside the package leaves the broker as its only holder.
    client = root / "hgs.exe"
    shutil.copyfile(cli, client)
    events = {}
    for name in ("working", "finish", "finished", "started", "qualify", "quit", "closed", "reopened",
                 "connected", "received", "answer", "peer_close"):
        events[name] = _winapi.CreateEventW(0, True, False, env["FIXTURE_PREFIX"] + name)
        stack.callback(_winapi.CloseHandle, events[name])

    def signal(name):
        _winapi.SetEvent(events[name])

    def wait(name, seconds=25):
        require(_winapi.WaitForSingleObject(events[name], seconds * 1000) == 0, f"No signal for {name}")

    def start(*args):
        return subprocess.Popen(args, **options, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                stderr=subprocess.PIPE)

    broker = start(cli, "__peer", "broker", "fixture")
    for name in ("quit", "qualify", "finish", "peer_close", "answer"):
        stack.callback(signal, name)
    wait("connected")
    caller = start(client, "@fixture", "ls", "--json")
    wait("received")
    parent = start(install / "hgs-tray.exe", "job")
    wait("working")
    args = [*ps, helper, "-Install", install, "-New", new, "-Previous", rollback, "-Stage", stage, "-Build", "102"]
    update = PrivateDesktop(stack, [*args, "-ParentPid", parent.pid], env, root)
    update.label(r"\d+ s remaining\. Choose Quit")
    signal("finish")
    require(parent.wait(timeout=10) == 0, "Original desktop did not quit")
    since_quit = time.monotonic()
    countdown = rf"(\d+) s remaining\. Waiting for hgs\.exe \(PID {broker.pid}\)"
    first = int(update.label(countdown)[1])
    time.sleep(1.5)
    second = int(update.label(countdown)[1])
    require(0 < second < first <= 190, "Broker countdown did not decrease")
    require(broker.poll() is None and caller.poll() is None, "Peer request ended during Quit")
    overlap = subprocess.run([*args, "-ParentPid", str(gone), "-Quiet"], **options,
                             stdin=subprocess.DEVNULL, capture_output=True, timeout=15)
    details = log.read_text()
    require(overlap.returncode == 1 and "Another installer is already updating" in details,
            f"Second installer did not refuse: {details[-500:]}")
    require(digest(cli) == old_hash and digest(staged) == new_hash and not rollback.exists(),
            "Concurrent installer changed the installation or its stage")
    creation = [wintypes.FILETIME() for _ in range(4)]
    require(KERNEL32.GetProcessTimes(wintypes.HANDLE(int(broker._handle)), *map(ctypes.byref, creation)),
            "Cannot verify fixture broker birth")
    birth = (creation[0].dwHighDateTime << 32) | creation[0].dwLowDateTime
    require(f"PID {broker.pid}, birth {birth}, image {cli}" in details, f"Inexact holder: {details[-500:]}")
    print(f"Broker {broker.pid}, birth {birth}, visible countdown {first} -> {second}, second installer refused",
          flush=True)

    if timeout:
        update.label(rf"Update timed out\. hgs\.exe \(PID {broker.pid}\)", timeout=200)
        elapsed = time.monotonic() - since_quit
        require(189 <= elapsed < 210, f"Unexpected timeout at {elapsed:.1f} s")
        require(update.exit_code(20) == 1, "Timeout reported success")
        wait("reopened")
        require(digest(cli) == old_hash and digest(staged) == new_hash and not rollback.exists(),
                "Timeout changed the old installation or discarded the staged build")
        require(broker.poll() is None and caller.poll() is None, "Timeout terminated the broker or its client")
    signal("answer")
    output, error = caller.communicate(timeout=20)
    require(caller.returncode == 0 and json.loads(output)["receipt"] == env["FIXTURE_PREFIX"],
            f"Original request lost: {output[:300]} {error[:300]}")
    details = log.read_text()
    if timeout:
        require("Timed out after 190 s" in details and "Updated to the build" not in details, details[-500:])
        signal("peer_close")
        require(broker.wait(timeout=15) == 0, "Broker did not exit after peer EOF")
        result = f"safe refusal after {elapsed:.1f} s, previous build reopened"
    else:
        idle = time.monotonic()
        require(broker.wait(timeout=155) == 0, "Broker did not leave after idle")
        elapsed = time.monotonic() - idle
        require(118 <= elapsed < 155, f"Unexpected idle exit after {elapsed:.1f} s")
        wait("started")
        require(digest(cli) == new_hash and digest(rollback / "hgs.exe") == old_hash, "Incorrect package swap")
        signal("qualify")
        require(update.exit_code(20) == 0 and not stage.exists(), "Update did not finish")
        require("Updated to the build" in log.read_text(), "No completion log")
        result = f"idle exit after {elapsed:.1f} s, previous build retained"
    # The closing event comes from Main, just before Windows releases the
    # mapped image. Wait on the process handle before removing the package.
    desktop_pid = int((Path(env["LOCALAPPDATA"]) / "desktop.pid").read_text())
    desktop = _winapi.OpenProcess(_winapi.SYNCHRONIZE, False, desktop_pid)
    stack.callback(_winapi.CloseHandle, desktop)
    signal("quit")
    wait("closed")
    require(_winapi.WaitForSingleObject(desktop, 10000) == 0, "Desktop process did not exit")
    print(f"PASS: broker {broker.pid}, original response delivered, {result}", flush=True)


def check(previous, candidate, timeout):
    root = Path(tempfile.mkdtemp(prefix="zerus-peer-upgrade-")).resolve()
    print("Timeout" if timeout else "Idle", root, flush=True)
    try:
        with ExitStack() as stack:
            exercise(previous, candidate, root, timeout, stack)
    except Exception:
        if (log := root / "zerus-fork-update.log").is_file():
            print(log.read_text()[-800:], flush=True)
        raise
    shutil.rmtree(root)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("previous", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("--case", choices=("idle", "timeout", "both"), default="both")
    args = parser.parse_args()
    with ThreadPoolExecutor(max_workers=2) as pool:
        pending = [pool.submit(check, args.previous.resolve(strict=True), args.candidate.resolve(strict=True),
                               case == "timeout") for case in ("idle", "timeout") if args.case in ("both", case)]
        for future in pending:
            future.result()


if __name__ == "__main__":
    if sys.argv[1:2] == ["--loopback"]:
        loopback()
    else:
        main()
