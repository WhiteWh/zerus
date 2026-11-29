#!/usr/bin/env python3
"""Kill only a private app's WebKit renderer and verify bounded native recovery.

Build the frontend, then the app without live data:
  npm --prefix client run build
  cargo +1.99.1 build --locked --manifest-path client/src-tauri/Cargo.toml \
    --no-default-features --features tauri/custom-protocol
  python3 client/scripts/webkit-recovery-smoke.py \
    --app client/src-tauri/target/debug/zerus-client --output FRESH_DIRECTORY

The outer command always uses gui_sandbox, a private D-Bus and Xvfb. The app has
no live source, tray, service or native agents. Renderer kill authority comes
only from direct ancestry beneath the app PID retained by this harness.
"""
import argparse
import ctypes
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
import gui_sandbox  # noqa: E402  (shared GUI isolation, zerus-5a99f)


def process_table():
    output = subprocess.check_output(
        ["/usr/bin/ps", "-eo", "pid=,ppid=,stat=,comm="], text=True, timeout=3
    )
    rows = []
    for line in output.splitlines():
        pid, ppid, stat, command = line.split(None, 3)
        rows.append((int(pid), int(ppid), stat, command))
    return rows


def renderers(app_pid):
    rows = process_table()
    children = {}
    for pid, ppid, _, _ in rows:
        children.setdefault(ppid, []).append(pid)
    descendants = set()
    pending = [app_pid]
    while pending:
        for child in children.get(pending.pop(), []):
            if child not in descendants:
                descendants.add(child)
                pending.append(child)
    def is_renderer(pid, stat):
        if not stat.startswith("Z"):
            try:
                return os.path.basename(os.readlink(f"/proc/{pid}/exe")) == "WebKitWebProcess"
            except OSError:
                return False
        return False

    return sorted(
        pid for pid, _, stat, _ in rows if pid in descendants and is_renderer(pid, stat)
    )


def window(env, title):
    tree = subprocess.check_output(
        ["/usr/bin/xwininfo", "-root", "-tree"], env=env, text=True, timeout=3
    )
    for line in tree.splitlines():
        stripped = line.strip()
        if stripped.startswith("0x") and f'"{title}"' in stripped:
            return int(stripped.split()[0], 16)
    return None


def visible(env, window_id):
    if window_id is None:
        return False
    info = subprocess.run(
        ["/usr/bin/xwininfo", "-id", str(window_id)],
        env=env,
        capture_output=True,
        text=True,
        timeout=3,
        check=True,
    )
    return "Map State: IsViewable" in info.stdout


def capture(env, window_id, path):
    subprocess.run(
        ["/usr/bin/import", "-window", str(window_id), str(path)],
        env=env,
        check=True,
        timeout=8,
    )
    colors = int(
        subprocess.check_output(
            ["/usr/bin/convert", str(path), "-format", "%k", "info:"],
            text=True,
            timeout=5,
        )
    )
    deviation = float(
        subprocess.check_output(
            ["/usr/bin/convert", str(path), "-format", "%[fx:standard_deviation]", "info:"],
            text=True,
            timeout=5,
        )
    )
    return colors, deviation


def worker(app, output):
    env = {"PATH": "/usr/bin:/bin", "LANG": "C.UTF-8"}
    for key, name in [
        ("HOME", "home"),
        ("XDG_CONFIG_HOME", "config"),
        ("XDG_DATA_HOME", "data"),
        ("XDG_CACHE_HOME", "cache"),
        ("XDG_STATE_HOME", "state"),
        ("XDG_RUNTIME_DIR", "runtime"),
        ("HGS_CONFIG_DIR", "hgs-config"),
        ("HGS_STATE_DIR", "hgs-state"),
        ("TMPDIR", "tmp"),
    ]:
        path = output / name
        path.mkdir(mode=0o700)
        env[key] = str(path)
    for key in ("DISPLAY", "DBUS_SESSION_BUS_ADDRESS", "XAUTHORITY"):
        if key in os.environ:
            env[key] = os.environ[key]
    env.update(
        GDK_BACKEND="x11",
        WAYLAND_DISPLAY="zerus-none",
        WEBKIT_DISABLE_DMABUF_RENDERER="1",
        NO_AT_BRIDGE="1",
        GSETTINGS_BACKEND="memory",
        ZERUS_CLIENT_HEADLESS="1",
        ZERUS_CLIENT_HGS="/bin/false",
        ZERUS_CLIENT_PERF="smoke",
    )
    gui_sandbox.refuse_reachable_guard()
    log_path = output / "app.log"
    def private_subreaper():
        # WebKit may double-fork. Keep its renderer beneath this retained app
        # rather than an outer sandbox reaper; PR_SET_CHILD_SUBREAPER is 36.
        assert ctypes.CDLL(None).prctl(36, 1, 0, 0, 0) == 0

    with log_path.open("wb") as log:
        process = subprocess.Popen(
            [str(app), "--sessions"],
            env=env,
            cwd=output,
            stdout=log,
            stderr=subprocess.STDOUT,
            preexec_fn=private_subreaper,
        )
        xlib = ctypes.CDLL("libX11.so.6")
        xtst = ctypes.CDLL("libXtst.so.6")
        xlib.XOpenDisplay.restype = ctypes.c_void_p
        display = xlib.XOpenDisplay(None)
        assert display
        xlib.XFlush.argtypes = [ctypes.c_void_p]
        xlib.XCloseDisplay.argtypes = [ctypes.c_void_p]
        xlib.XSetInputFocus.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_ulong]
        xlib.XStringToKeysym.argtypes = [ctypes.c_char_p]
        xlib.XStringToKeysym.restype = ctypes.c_ulong
        xlib.XKeysymToKeycode.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
        xlib.XKeysymToKeycode.restype = ctypes.c_uint
        xtst.XTestFakeKeyEvent.argtypes = [ctypes.c_void_p, ctypes.c_uint, ctypes.c_int, ctypes.c_ulong]

        def wait_for(check, why, timeout=30):
            deadline = time.monotonic() + timeout
            while time.monotonic() < deadline:
                if process.poll() is not None:
                    raise AssertionError(f"private app exited {process.returncode}: {why}")
                value = check()
                if value:
                    return value
                time.sleep(0.05)
            raise AssertionError(f"{why}\n{log_path.read_text()[-4000:]}")

        def main_window():
            return window(env, "Zerus Next")

        def renderer():
            found = renderers(process.pid)
            if not found:
                return None
            assert len(found) == 1, found
            return found[0]

        def reload_count():
            return log_path.read_text().count("reloading main window after WebKit termination")

        def capture_ready(path, title="Zerus Next"):
            def painted():
                target = window(env, title)
                if not visible(env, target):
                    return False
                colors, deviation = capture(env, target, path)
                return colors > 20 and deviation > 0.01

            wait_for(painted, f"{title} did not repaint")

        try:
            wait_for(lambda: visible(env, main_window()), "initial main window did not appear")
            current = wait_for(renderer, "initial WebKit renderer did not appear")
            capture_ready(output / "before.png")
            recovered = []
            for attempt in range(1, 4):
                os.kill(current, signal.SIGKILL)
                current = wait_for(
                    lambda: (lambda found: found[0] if found and found[0] != current else None)(
                        renderers(process.pid)
                    ),
                    f"renderer did not recover after crash {attempt}",
                )
                wait_for(
                    lambda: reload_count() >= attempt,
                    f"automatic reload {attempt} was not recorded",
                )
                wait_for(lambda: visible(env, main_window()), "reloaded main window disappeared")
                path = output / f"recovered-{attempt}.png"
                capture_ready(path)
                recovered.append(current)

            os.kill(current, signal.SIGKILL)
            dialog = wait_for(
                lambda: window(env, "Zerus window needs to reload"),
                "fourth crash did not show the native recovery action",
            )
            assert visible(env, dialog)
            assert reload_count() == 3, "automatic retry budget was exceeded"
            capture_ready(output / "recovery-action.png", "Zerus window needs to reload")

            xlib.XSetInputFocus(display, dialog, 1, 0)
            key = xlib.XKeysymToKeycode(display, xlib.XStringToKeysym(b"Return"))
            xtst.XTestFakeKeyEvent(display, key, 1, 0)
            xtst.XTestFakeKeyEvent(display, key, 0, 0)
            xlib.XFlush(display)
            wait_for(
                lambda: (lambda found: found[0] if found and found[0] != current else None)(
                    renderers(process.pid)
                ),
                "the native Reload action did not restore the renderer",
            )
            wait_for(lambda: visible(env, main_window()), "manual reload lost the main window")
            capture_ready(output / "manual-recovery.png")
            assert process.poll() is None
            result = {
                "app_pid_unchanged": process.pid,
                "automatic_reloads": reload_count(),
                "native_recovery_action": True,
                "manual_reload": True,
                "live_data": False,
            }
            (output / "result.json").write_text(json.dumps(result, indent=2) + "\n")
            print(json.dumps(result), flush=True)
        finally:
            xlib.XCloseDisplay(display)
            if process.poll() is None:
                process.terminate()
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait(timeout=5)
                raise AssertionError("private app did not quit normally")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--app", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--worker", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.worker:
        worker(args.app, args.output)
        return
    assert sys.platform == "linux" and os.geteuid() != 0
    for tool in ("bwrap", "dbus-run-session", "xvfb-run", "xwininfo", "import", "convert", "ps"):
        assert shutil.which(tool), f"missing prerequisite: {tool}"
    app = args.app.resolve(strict=True)
    output = args.output.absolute()
    output.mkdir(mode=0o700, parents=True, exist_ok=False)
    output = output.resolve()
    command = gui_sandbox.sandboxed(
        [
            "dbus-run-session",
            "--",
            "xvfb-run",
            "-a",
            "-s",
            "-screen 0 1440x900x24",
            sys.executable,
            str(Path(__file__).resolve()),
            "--worker",
            "--app",
            str(app),
            "--output",
            str(output),
        ],
        keep=[output],
    )
    result = subprocess.run(command, timeout=120)
    raise SystemExit(result.returncode)


if __name__ == "__main__":
    main()
