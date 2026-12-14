"""Run the maintained Windows portable helper with disposable real ConPTY sessions.

Pass two different hgs.exe builds, preferably from unpacked portable packages.
Build examples/fake_agent.rs with cargo build --locked --example fake_agent.
No installed GUI, credentials, live session or model participates.
"""
import argparse
from contextlib import ExitStack
import hashlib
import json
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tempfile
import time
import uuid

SCRIPTS = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPTS))
isolated_environment = runpy.run_path(str(SCRIPTS / "check-windows-portable.py"))["isolated_environment"]
HELPER = SCRIPTS.parent / "client/core/src/fork_update"
AGENT = "claude/project/probe"

# Only the desktop window and its startup receipt are simulated. Hold that
# receipt until the new CLI is staged and any requested terminal exit is real.
# The same small binary runs the shell's background job outside both packages.
STUB = r"""
$ErrorActionPreference = 'Stop'
Add-Type -OutputAssembly (Join-Path $PSScriptRoot 'fixture.exe') -OutputType WindowsApplication -TypeDefinition @'
using System;
using System.IO;
using System.Diagnostics;
using System.Threading;
public class Fixture {
    static EventWaitHandle Signal(string name) {
        return EventWaitHandle.OpenExisting(Environment.GetEnvironmentVariable("FIXTURE_PREFIX") + name);
    }
    public static int Main(string[] args) {
        if (args.Length == 1 && args[0] == "job") {
            Signal("working").Set();
            if (!Signal("finish").WaitOne(120000)) return 1;
            Signal("finished").Set();
            return 0;
        }
        if (args.Length == 1 && args[0] == "finish") {
            Signal("finish").Set();
            return 0;
        }
        if (Environment.GetEnvironmentVariable("FIXTURE_REOPEN") == "1") {
            File.WriteAllText(Path.Combine(Environment.GetEnvironmentVariable("LOCALAPPDATA"), "desktop.pid"),
                Process.GetCurrentProcess().Id.ToString());
        }
        string nonce = Environment.GetEnvironmentVariable("ZERUS_WINDOWS_UPDATE_PROOF");
        if (String.IsNullOrEmpty(nonce)) {
            if (Environment.GetEnvironmentVariable("FIXTURE_REOPEN") != "1") return 2;
            Signal("reopened").Set();
            Signal("quit").WaitOne(60000);
            Signal("closed").Set();
            return 0;
        }
        Signal("started").Set();
        if (!Signal("qualify").WaitOne(60000)) return 3;
        string dir = Path.Combine(Environment.GetEnvironmentVariable("LOCALAPPDATA"), @"hgdev\hgs-tray");
        Directory.CreateDirectory(dir);
        File.WriteAllText(Path.Combine(dir, "hgs-tray.log"), "1 zerus-client: startup pid=" +
            Process.GetCurrentProcess().Id + " outcome=qualified reason=owned_live_catalog detail=" + nonce + "\n");
        Signal("quit").WaitOne(60000);
        Signal("closed").Set();
        return 0;
    }
}
'@
"""


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def wait_for(what, probe):
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        result = probe()
        if result:
            return result
        time.sleep(0.1)
    raise RuntimeError(f"Timed out waiting for {what}")


def digest(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def package(source, folder, stub):
    folder.mkdir(parents=True)
    shutil.copyfile(source, folder / "hgs.exe")
    shutil.copyfile(stub, folder / "hgs-tray.exe")
    for name in ("conpty.dll", "OpenConsole.exe"):
        if (source.parent / name).is_file():
            shutil.copyfile(source.parent / name, folder / name)


def build_fixture(root, powershell, options, versioned):
    helper = root / "install.ps1"
    layout = "versioned" if versioned else "install"
    helper.write_text("".join((HELPER / part).read_text(encoding="utf-8")
                              for part in (f"{layout}-head.ps1", "banner.ps1", f"{layout}-body.ps1")), encoding="utf-8")
    build = root / "build.ps1"
    build.write_text(STUB, encoding="ascii")
    with subprocess.Popen([*powershell, build], **options, stdin=subprocess.DEVNULL) as builder:
        require(builder.wait(timeout=30) == 0, "Failed to build the desktop fixture")
    return helper, builder.pid


def verify(previous, candidate, agent, root, lose_terminal, versioned):
    import _winapi

    env = isolated_environment(root)
    project = root / "project"
    project.mkdir()
    (root / "claude").mkdir()
    shutil.copyfile(agent, root / "claude.exe")
    ready = root / "ready.json"
    control = root / "control"
    env.update(HGS_SELF="fixture", HGS_PEERS="", HGS_TAB="0", CLAUDE_CONFIG_DIR=str(root / "claude"),
               FAKE_AGENT_READY=str(ready), FAKE_AGENT_CONTROL=str(control), FAKE_AGENT_ECHO="1",
               FAKE_AGENT_CLAUDE_FRAME="1", FAKE_AGENT_PROBE_TEXT="2.1.296 (Claude Code)",
               FAKE_AGENT_TRANSCRIPT_DIR=str(root / "transcripts"), FIXTURE_PREFIX="zerus-" + uuid.uuid4().hex)
    system = Path(env["SYSTEMROOT"]) / "System32"
    powershell = [system / "WindowsPowerShell/v1.0/powershell.exe", "-NoProfile", "-NonInteractive", "-File"]
    options = dict(env=env, cwd=root, creationflags=subprocess.CREATE_NO_WINDOW)
    stable = Path(env["HOME"]) / ".local/bin/hgs.exe"
    install = root / ("current" if versioned else "app")
    rollback = root / ("app-101" if versioned else "app.previous")
    stage = root / (".update" if versioned else "app.update")
    log_path = root / ("update.log" if versioned else "zerus-fork-update.log")
    new = stage / "zerus-windows-x86_64"
    helper, gone_pid = build_fixture(root, powershell, options, versioned)
    package(previous, rollback if versioned else install, root / "fixture.exe")
    if versioned:
        _winapi.CreateJunction(str(rollback), str(install))
    package(candidate, new, root / "fixture.exe")
    cli = install / "hgs.exe"
    original_hash = digest(cli)
    candidate_hash = digest(new / "hgs.exe")
    require(original_hash != candidate_hash, "Use two different CLI builds")

    def call(exe, *args, request=None):
        result = subprocess.run([exe, *args], **options, capture_output=True, timeout=30,
                                input=json.dumps(request).encode() if request else b"")
        require(result.returncode == 0, f"{args[0]} failed: {(result.stderr or result.stdout)[:500]!r}")
        return json.loads(result.stdout)

    def host(op, **fields):
        return call(stable, "__host", "call", json.dumps(dict(op=op, **fields)))["ok"]

    def create(name, argv, cwd=root, **extra):
        values = dict(env, **extra)
        created = host("create_session", launch_id=str(uuid.uuid4()), name=name, cwd=str(cwd),
                       env=[f"{k}={v}" for k, v in values.items()], argv=list(map(str, argv)),
                       size={"cols": 100, "rows": 30})
        require(not created["existing"], "Unexpected existing terminal")
        return created["pane"]

    def keys(pane, command):
        host("send_keys", target={"pane": pane}, keys=[{"literal": command}, {"named": "Enter"}])

    def terminals():
        rows = host("list")
        launches = {s["id"]: s["launch_id"] for s in rows["sessions"]}
        return {p["pane"]: (p["session_id"], launches[p["session_id"]], p["pid"], p["run_marker"])
                for p in rows["panes"] if not p["dead"]}

    def submit(exe, run, conversation):
        prompt = "upgrade-" + uuid.uuid4().hex
        receipt = call(exe, "send", AGENT, "--json", request=dict(request_id=str(uuid.uuid4()), text=prompt,
                       expected_run_id=run, expected_conversation_id=conversation))
        require(receipt["status"] == "submitted" and receipt["run_id"] == run and receipt["transport"] == "terminal",
                "Guarded terminal send was not submitted to the original run")

        def received():
            state = call(exe, "inspect", AGENT)
            require((state["run_id"], state["conversation_id"]) == (run, conversation), "Conversation changed")
            return prompt in state.get("prompt", "") and state["activity"] == "idle"

        wait_for("the test agent's prompt and Stop hooks", received)

    installed = call(cli, "session-host", "install", "--json")
    image = Path(installed["image"]["path"]).resolve() / "hgs.exe"
    require(image.resolve().is_relative_to(root) and stable.resolve().is_relative_to(root)
            and digest(image) == original_hash and digest(stable) == original_hash, "Unexpected fixture installation")

    with ExitStack() as cleanup:
        signals = {}
        for name in ("working", "finish", "finished", "started", "qualify", "quit", "closed"):
            signals[name] = _winapi.CreateEventW(0, True, False, env["FIXTURE_PREFIX"] + name)
            cleanup.callback(_winapi.CloseHandle, signals[name])

        def wait(name):
            require(_winapi.WaitForSingleObject(signals[name], 30000) == 0, f"Missing fixture signal: {name}")

        # A persistent launch rightly refuses a short-lived runner's Windows job.
        # Own the staged host as a child of this test instead. Never request --start.
        owner = subprocess.Popen([image, "__host", "serve"], **options, stdin=subprocess.DEVNULL)
        cleanup.callback(owner.wait, timeout=20)
        cleanup.callback(control.write_text, "exit 0\n", encoding="ascii")
        cleanup.callback(_winapi.SetEvent, signals["finish"])

        def hello():
            status = call(stable, "__host", "status")
            if not status["running"]:
                return None
            ident = status["host"]
            require(ident["pid"] == owner.pid and owner.poll() is None and Path(ident["image"]).samefile(image)
                    and ident["image_hash"] == original_hash, "Unexpected session host")
            return ident["pid"], ident["created"], ident["image_hash"]

        before = wait_for("the original staged host", hello)
        shell = [system / "cmd.exe", "/d", "/q", "/k"]
        pane = create("cmd/job", shell)
        cleanup.callback(keys, pane, "exit")
        keys(pane, 'start "" /b fixture.exe job')
        wait("working")
        other = create("cmd/disappears", shell) if lose_terminal else None
        if other:
            cleanup.callback(lambda: keys(other, "exit") if other in terminals() else None)
        tracked = create(AGENT, [stable, "--run", "0", root / "claude.exe"], cwd=project, HGS_AGENT="claude",
                         HGS_SESSION=AGENT, HGS_TERMINAL_NAME=AGENT, HGS_TRACKING="1",
                         HGS_CLIENT="local", HGS_EXECUTABLE=str(stable))
        wait_for("the native fake agent", ready.exists)
        started = json.loads(ready.read_bytes())
        conversation = started["session_id"]
        agent_process = _winapi.OpenProcess(_winapi.SYNCHRONIZE, False, started["pid"])
        cleanup.callback(_winapi.CloseHandle, agent_process)
        original = terminals()
        run = original[tracked][3]
        require(run and conversation and len(original) == 2 + int(lose_terminal), "Missing fixture identity")
        submit(cli, run, conversation)

        # The builder has already exited, as the prior GUI would have done.
        args = [*powershell, helper, "-ParentPid", str(gone_pid), "-New", new, "-Stage", stage, "-Build", "102", "-Quiet"]
        if versioned:
            args.extend(["-Root", root, "-Link", install, "-Target", root / "app-102"])
        else:
            args.extend(["-Install", install, "-Previous", rollback])
        with subprocess.Popen(args, **options, stdin=subprocess.DEVNULL) as updater:
            try:
                wait("started")
                require(digest(cli) == candidate_hash and digest(rollback / "hgs.exe") == original_hash,
                        "The portable helper did not switch packages correctly")
                refresh = call(cli, "session-host", "install", "--json")
                require(refresh["cli"]["changed"] and digest(stable) == candidate_hash, "Stable CLI not refreshed")
                if other:
                    keys(other, "exit")
                    wait_for("one terminal to disappear", lambda: other not in terminals())
                    del original[other]
                _winapi.SetEvent(signals["qualify"])
                code = updater.wait(timeout=60)
                log = log_path.read_text()
                success = "Updated: current is" if versioned else "Updated to the build"
                require(log.count(f"Session host {owner.pid}, birth {before[1]},") == 3
                        and code == int(lose_terminal) and (success in log) == (not lose_terminal)
                        and ("Could not confirm terminal continuity after startup" in log) == bool(other)
                        and stage.exists() == bool(other), f"Unexpected result {code}: {log[-1200:]}")
                require(hello() == before and terminals() == original, "The original host or a survivor changed")
                submit(cli, run, conversation)
                require(_winapi.WaitForSingleObject(agent_process, 0) == _winapi.WAIT_TIMEOUT,
                        "The original tracked process exited")
                keys(pane, "fixture.exe finish")
                wait("finished")
                require(_winapi.WaitForSingleObject(signals["closed"], 0) != 0, "Desktop fixture exited early")
            finally:
                _winapi.SetEvent(signals["qualify"])
                _winapi.SetEvent(signals["quit"])
        wait("closed")
    require(owner.returncode == 0, "Fixture host did not exit normally")
    outcome = "refused a missing terminal" if other else "accepted the upgrade"
    layout = "versioned" if versioned else "plain"
    print(f"PASS ({layout}): {outcome}. Host {before[0]}, original run, conversation, guarded send and job verified.",
          flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("previous", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("--fake-agent", type=Path, default=os.environ.get(
        "HGS_TEST_FAKE_AGENT", SCRIPTS.parent / "target/debug/examples/fake_agent.exe"))
    args = parser.parse_args()
    if os.name != "nt" or not args.fake_agent.is_file():
        parser.error("Requires Windows and a native test agent (cargo build --locked --example fake_agent)")
    previous = args.previous.resolve(strict=True)
    candidate = args.candidate.resolve(strict=True)
    for versioned in (False, True):
        for loss in (False, True):
            root = Path(tempfile.mkdtemp(prefix="zerus-terminal-upgrade-")).resolve()
            print("Isolated profile:", root, flush=True)
            verify(previous, candidate, args.fake_agent, root, loss, versioned)
            shutil.rmtree(root)


if __name__ == "__main__":
    main()
