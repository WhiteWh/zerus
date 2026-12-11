#!/usr/bin/python3
"""Private X11 walk of the real Saved-row Archive menu via --undo-ui --service-hgs."""
import hashlib
import json
import os
from pathlib import Path
import pwd
import re
import subprocess
import sys
import tempfile
import time
import uuid

from accessibility_smoke import private_bus
import gui_sandbox


UNDO_SECONDS = 3
TAGS = ("undo-cancel", "undo-expire", "undo-changed")


def wait_for(label, probe, seconds=10):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if result := probe():
            return result
        time.sleep(0.04)
    raise AssertionError(f"Timed out waiting for {label}")


def tail(path):
    with path.open("rb") as stream:
        stream.seek(max(0, path.stat().st_size - 4000))
        return stream.read(4000).decode(errors="replace")


def run(app, hgs):
    app, hgs = (path.resolve(strict=True) for path in (app, hgs))
    with tempfile.TemporaryDirectory(prefix="zu-", dir="/tmp") as name:
        root = Path(name)
        dirs = {}
        for key in ("home", "config", "cache", "data", "state", "runtime", "tmp", "tmux", "bin", "project"):
            directory = root / key
            directory.mkdir(mode=0o700)
            dirs[key] = str(directory)
        env = {
            "PATH": dirs["bin"] + ":/usr/bin:/bin", "LANG": "C.UTF-8",
            "HOME": dirs["home"], "XDG_CONFIG_HOME": dirs["config"],
            "XDG_CACHE_HOME": dirs["cache"], "XDG_DATA_HOME": dirs["data"],
            "XDG_STATE_HOME": dirs["state"], "XDG_RUNTIME_DIR": dirs["runtime"],
            "TMPDIR": dirs["tmp"], "TMUX_TMPDIR": dirs["tmux"],
            "HGS_CONFIG_DIR": dirs["config"], "HGS_STATE_DIR": dirs["state"],
            "HGS_SELF": "example", "HGS_PEERS": "",
            "DBUS_SYSTEM_BUS_ADDRESS": f"unix:path={root}/no-system-bus",
            "GDK_BACKEND": "x11", "WEBKIT_DISABLE_DMABUF_RENDERER": "1",
            "GSETTINGS_BACKEND": "memory", "PYTHONDONTWRITEBYTECODE": "1",
            "ZERUS_MENU_A11Y_PARENT_BUS": "", "ZERUS_CLIENT_HEADLESS": "1",
            "ZERUS_CLIENT_DESKTOP_SERVICE": "1", "ZERUS_CLIENT_PERF": "smoke",
            "ZERUS_CLIENT_HGS": str(root / "bin/hgs"),
        }
        tmux = root / "bin/tmux"
        tmux.write_text(f'#!/bin/sh\nexec /usr/bin/tmux -S "{root}/tmux/socket" -f /dev/null "$@"\n')
        tmux.chmod(0o700)
        bus = root / "bus.conf"
        bus.write_text(f"""<busconfig><type>session</type><listen>unix:tmpdir={dirs['runtime']}</listen>
<auth>EXTERNAL</auth><policy context="default"><allow send_destination="*"/>
<allow receive_sender="*"/><allow own="*"/></policy></busconfig>""")
        command = gui_sandbox.sandboxed([
            "/usr/bin/unshare", "--user", "--map-current-user", "--pid", "--fork", "--kill-child", "--mount-proc",
            "/usr/bin/dbus-run-session", "--config-file", bus, "--",
            "/usr/bin/xvfb-run", "-a", "-s", "-screen 0 1440x900x24",
            "/usr/bin/python3", Path(__file__).resolve(), root, app, hgs,
        ], keep=[root], read_only=sorted({Path.home(), Path(pwd.getpwuid(os.getuid()).pw_dir)}))
        result = subprocess.run(command, env=env, cwd=root, stdin=subprocess.DEVNULL, timeout=70)
        if result.returncode:
            for name in ("service.log", "app.log"):
                if (root / name).is_file():
                    print(f"{name}\n{tail(root / name)}", file=sys.stderr)
        return result.returncode


def seed(root, hgs):
    records = {}
    for tag in TAGS:
        name = f"codex/example/{tag}"
        run_id = str(uuid.uuid4())
        conversation_id = str(uuid.uuid4())
        transcript = root / "home" / f"{conversation_id}.jsonl"
        meta = {"type": "session_meta", "payload": {"id": conversation_id, "cwd": str(root / "project")}}
        transcript.write_text(json.dumps(meta) + "\n")
        record = {
            "version": 1, "name": name, "agent": "codex", "base": ["codex"],
            "run_id": run_id, "conversation_id": conversation_id, "transcript": str(transcript),
            "cwd": str(root / "project"), "launch_dir": str(root / "project"), "hgs": str(hgs),
            "created": 1700000000, "updated": 1700000010, "phase": "ended",
            "activity": "idle", "paused": True, "prompt": tag,
        }
        path = root / "state" / (hashlib.sha256(name.encode()).hexdigest() + ".json")
        path.write_text(json.dumps(record) + "\n")
        records[tag] = (path, record)
    return records


def wrap_cli(root, hgs):
    # Forward every command to the real binary. Keep only the catalog
    # subscription and action envelopes needed by the oracle.
    proxy = root / "bin/hgs"
    proxy.write_text(f"""#!/usr/bin/python3
import json, os, subprocess, sys, time
cli = {str(hgs)!r}
args = sys.argv[1:]
if "session-action" in args or "archive" in args:
    data = sys.stdin.buffer.read(8193) if "session-action" in args else None
    with open({str(root / 'actions.jsonl')!r}, "a") as out:
        out.write(json.dumps({{"args": args, "input": json.loads(data) if data else None,
                              "at": time.monotonic()}}) + "\\n")
    sys.exit(subprocess.run([cli, *args], input=data, timeout=35).returncode)
if args == ["desktop", "watch", "--json"]:
    open({str(root / 'subscribed')!r}, "w").close()
os.execv(cli, [cli, *args])
""")
    proxy.chmod(0o700)


class Window:
    def __init__(self, pid):
        import gi
        gi.require_version("Atspi", "2.0")
        from gi.repository import Atspi, GLib

        self.api = Atspi
        self.error = GLib.Error
        self.pid = pid
        self.observed = []
        Atspi.set_timeout(250, 500)

    def find(self, match):
        api = self.api
        self.observed = []
        deadline = time.monotonic() + 0.6

        def visit(node, depth):
            if node is None or depth > 24 or len(self.observed) >= 450 or time.monotonic() >= deadline:
                return None
            role, name = node.get_role(), node.get_name() or ""
            self.observed.append((str(role.value_nick), name))
            if match(node, role, name):
                return node
            for index in range(min(node.get_child_count(), 450)):
                if found := visit(node.get_child_at_index(index), depth + 1):
                    return found
                if time.monotonic() >= deadline:
                    break
            return None

        try:
            desktop = api.get_desktop(0)
            for index in range(min(desktop.get_child_count(), 16)):
                node = desktop.get_child_at_index(index)
                if node is not None and node.get_process_id() == self.pid:
                    return visit(node, 0)
        except self.error:
            # AT-SPI can lose a node when the service updates the catalog.
            return None
        return None

    def await_node(self, label, match, seconds=10):
        try:
            return wait_for(label, lambda: self.find(match), seconds)
        except AssertionError as error:
            raise AssertionError(f"{error}. Visible names: {self.observed[:120]}") from error

    def click(self, node, button=1):
        api = self.api
        point = node.get_component_iface().get_extents(api.CoordType.SCREEN)
        assert point.width > 0 and point.height > 0, point
        at = time.monotonic()
        assert api.generate_mouse_event(point.x + point.width // 2, point.y + point.height // 2, f"b{button}c")
        return at

    def archive(self, tag):
        row = self.await_node(tag, lambda _, role, name: role == self.api.Role.TREE_ITEM and name.startswith(tag + ","))
        self.click(row, button=3)
        menu = self.await_node("Archive menu item", lambda _, role, name: role == self.api.Role.MENU_ITEM and name == "Archive")
        at = self.click(menu)
        undo = self.await_node("Undo (3)", lambda _, role, name: role == self.api.Role.PUSH_BUTTON and name == "Undo (3)", 1)
        return at, undo

    def notice(self, name):
        def matches(node, role, text):
            if text == name:
                return True
            api = self.api
            if role in (api.Role.STATIC, api.Role.TEXT, api.Role.PARAGRAPH, api.Role.SECTION):
                content = node.get_text_iface()
                if content is not None:
                    return api.Text.get_text(content, 0, min(api.Text.get_character_count(content), 160)) == name
            return False

        self.await_node(name, matches)


def exercise(root, pid, records, machine_id):
    window = Window(pid)
    # Saved is the fourth of the five state chips, before the scope filters.
    def saved_filter(node, role, name):
        if role != window.api.Role.TOOL_BAR or name != "State filter":
            return False
        saved = node.get_child_at_index(3)
        return saved is not None and saved.get_name().partition(" ")[0] == str(len(records))

    toolbar = window.await_node("Saved filter with three service rows", saved_filter, 20)
    window.click(toolbar.get_child_at_index(3))

    def selected_saved_filter(node, role, name):
        if not saved_filter(node, role, name):
            return False
        states = node.get_child_at_index(3).get_state_set()
        return any(states.contains(state) for state in (window.api.StateType.CHECKED, window.api.StateType.PRESSED))

    window.await_node("selected Saved filter", selected_saved_filter)
    wait_for("the GUI's service catalog subscription", lambda: (root / "subscribed").is_file())
    print("Service-backed catalog populated the real Saved filter.", flush=True)

    def calls():
        path = root / "actions.jsonl"
        if not path.exists():
            return []
        return [json.loads(line) for line in path.read_text().splitlines()]

    def archives():
        return list((root / "state/archives").glob("*.json"))

    cancel, _ = records["undo-cancel"]
    original = cancel.read_bytes()
    at, undo = window.archive("undo-cancel")
    assert not calls()
    assert window.click(undo) < at + UNDO_SECONDS
    window.notice("Archive cancelled")

    expiry, binding = records["undo-expire"]
    at, _ = window.archive("undo-expire")
    assert not calls()
    wait_for("expired Archive to persist", lambda: archives() and not expiry.exists())
    [call] = calls()
    assert call["at"] >= at + UNDO_SECONDS, call
    assert call["args"] == ["--expect-machine", machine_id, "session-action", binding["name"], "--json"], call
    payload = call["input"]
    assert payload["action"] == "archive", call
    assert payload["expected_run_id"] == binding["run_id"], call
    assert payload["expected_conversation_id"] == binding["conversation_id"], call
    assert payload["request_id"] == str(uuid.UUID(payload["request_id"])), call
    [archive] = archives()
    archived = json.loads(archive.read_bytes())
    for identity in ("name", "run_id", "conversation_id"):
        assert archived[identity] == binding[identity]
    assert cancel.read_bytes() == original
    print("Undo: zero Archive calls and unchanged saved record. Expiry: one scoped Archive with the captured identity.", flush=True)

    changed, binding = records["undo-changed"]
    at, _ = window.archive("undo-changed")
    # Same name, run and conversation, with a different canonical lifecycle state.
    staged = root / "state/.hgs-test-change"
    new = (json.dumps(dict(binding, paused=False)) + "\n").encode()
    staged.write_bytes(new)
    staged.replace(changed)
    assert time.monotonic() < at + UNDO_SECONDS
    window.notice("Archive cancelled: the session changed.")
    wait_for("changed row's original deadline", lambda: time.monotonic() >= at + UNDO_SECONDS + 0.25, 4)
    assert calls() == [call] and archives() == [archive]
    assert changed.read_bytes() == new
    print("State change: paused to stopped during Undo, cancelled with no action call or archive.", flush=True)


def worker(root, app, hgs):
    # Refuse direct execution outside the outer smoke's isolation.
    if (os.environ.get("HOME") != str(root / "home")
            or os.environ.get("HGS_CONFIG_DIR") != str(root / "config")
            or os.environ.get("HGS_STATE_DIR") != str(root / "state")
            or os.environ.get("TMUX_TMPDIR") != str(root / "tmux")
            or not os.environ.get("DBUS_SESSION_BUS_ADDRESS", "").startswith(f"unix:path={root}/runtime/")
            or not re.fullmatch(r":[0-9]+(?:\.0)?", os.environ.get("DISPLAY", ""))
            or not Path(os.environ.get("XAUTHORITY", "/")).resolve().is_relative_to(root / "tmp")):
        raise SystemExit("Service Undo requires the smoke's private HOME, X11 and D-Bus")
    gui_sandbox.refuse_reachable_guard()
    os.umask(0o077)
    records = seed(root, hgs)
    wrap_cli(root, hgs)

    def cli(*args):
        result = subprocess.run([hgs, *args], check=True, capture_output=True, timeout=3)
        return json.loads(result.stdout)

    machine_id = cli("swarm", "export", "--json")["node_id"]
    children = []
    try:
        with (root / "service.log").open("wb") as log:
            children.append(subprocess.Popen([hgs, "desktop", "serve", "--background"], stdout=log, stderr=log))

        def ready():
            return (cli("desktop", "status", "--json").get("background_runtime") or {}).get("transport_ready")

        wait_for("private desktop service", ready, 15)
        a11y = root / "a11y"
        a11y.mkdir(mode=0o700)
        with private_bus(a11y), (root / "app.log").open("wb") as log:
            gui = subprocess.Popen([app, "--sessions"], stdout=log, stderr=log)
            children.insert(0, gui)
            exercise(root, gui.pid, records, machine_id)
    finally:
        for child in children:
            if child.poll() is None:
                child.terminate()
                try:
                    child.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.wait(timeout=3)


if __name__ == "__main__":
    worker(*map(Path, sys.argv[1:]))
