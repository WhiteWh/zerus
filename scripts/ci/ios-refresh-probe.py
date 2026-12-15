#!/usr/bin/env python3
"""Run the iOS conversation refresh probe on one disposable simulator.

Builds the maintained app unsigned in Debug for the simulator, opens the read-only preview conversation with
`-zerus-refresh-probe` (see mobile/ios/Zerus/Conversation/ConversationRefreshProbe.swift) and fails unless
replayed unchanged refreshes leave the conversation verified, re-run no content pass and keep the reading
position. Evidence (result, screenshots, video, logs) goes to $RUNNER_TEMP/ios-refresh-probe-evidence.
"""
import json
import os
import signal
import subprocess
import sys
import time
import uuid
from pathlib import Path

BUNDLE = "app.zerus.mobile"
RESULT = "zerus-refresh-probe.json"


def main() -> int:
    repo = Path(__file__).resolve().parents[2]
    evidence = Path(os.environ.get("RUNNER_TEMP", "/tmp")) / "ios-refresh-probe-evidence"
    evidence.mkdir(parents=True, exist_ok=True)
    runtime = os.environ["EXPECTED_RUNTIME"]
    device = os.environ["EXPECTED_DEVICE_TYPE"]

    def run(name: str, command: list, timeout: float = 180, check: bool = True) -> str:
        started = time.monotonic()
        done = subprocess.run([str(part) for part in command], capture_output=True, text=True, timeout=timeout)
        (evidence / f"{name}.stdout").write_text(done.stdout)
        (evidence / f"{name}.stderr").write_text(done.stderr)
        print(f"{name}: exit {done.returncode} in {time.monotonic() - started:.1f}s", flush=True)
        if check and done.returncode != 0:
            raise SystemExit(f"{name} failed with exit {done.returncode}")
        return done.stdout

    derived = evidence / "derived"
    run("build", ["xcodebuild", "-project", repo / "mobile/ios/Zerus.xcodeproj", "-scheme", "Zerus", "-configuration", "Debug",
                  "-sdk", "iphonesimulator", "-destination", "generic/platform=iOS Simulator", "-derivedDataPath", derived,
                  "CODE_SIGNING_ALLOWED=NO", "CODE_SIGNING_REQUIRED=NO", "CODE_SIGN_IDENTITY=", "build"], 1500)
    app = derived / "Build/Products/Debug-iphonesimulator/Zerus.app"
    assert app.is_dir(), "the simulator build produced no Zerus.app"

    name = "zerus-refresh-probe-" + uuid.uuid4().hex[:12]
    identifier = run("create", ["xcrun", "simctl", "create", name, device, runtime]).strip()
    assert str(uuid.UUID(identifier)).upper() == identifier
    result = None
    try:
        run("boot", ["xcrun", "simctl", "boot", identifier])
        run("bootstatus", ["xcrun", "simctl", "bootstatus", identifier, "-b"], 300)
        install = ["xcrun", "simctl", "install", identifier, app]
        try:
            run("install", install, 120)
        except SystemExit:
            # A newly booted simulator can lose its install promise during first-boot setup.
            if "domain=IXErrorDomain, code=3" not in (evidence / "install.stderr").read_text():
                raise
            time.sleep(3)
            run("install-retry", install, 120)
        video = subprocess.Popen(["xcrun", "simctl", "io", identifier, "recordVideo", "--codec=h264", "--force",
                                  str(evidence / "probe.mp4")], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        launcher = None
        try:
            # `simctl launch` can stay attached well past the app's start on a cold runner; the probe's own result
            # file is the readiness signal, so the launcher only writes to files and is reaped afterwards.
            with open(evidence / "launch.stdout", "w") as out, open(evidence / "launch.stderr", "w") as err:
                launcher = subprocess.Popen(["xcrun", "simctl", "launch", "--terminate-running-process", identifier, BUNDLE,
                                             "-zerus-demo", "-zerus-open", "0", "-zerus-refresh-probe"], stdout=out, stderr=err)
            container = Path(run("container", ["xcrun", "simctl", "get_app_container", identifier, BUNDLE, "data"]).strip())
            target = container / "Documents" / RESULT
            deadline = time.monotonic() + 300
            shot = 0
            while time.monotonic() < deadline and not target.exists():
                time.sleep(2)
                shot += 1
                if shot % 3 == 0:
                    run(f"screenshot-{shot:02d}", ["xcrun", "simctl", "io", identifier, "screenshot",
                                                   evidence / f"screen-{shot:02d}.png"], 60, False)
            run("screenshot-final", ["xcrun", "simctl", "io", identifier, "screenshot", evidence / "screen-final.png"], 60, False)
            if target.exists():
                result = json.loads(target.read_text())
        finally:
            if launcher is not None:
                try:
                    print(f"launch: exit {launcher.wait(5)}", flush=True)
                except subprocess.TimeoutExpired:
                    launcher.kill()
                    launcher.wait()
                    print("launch: still attached, stopped", flush=True)
            video.send_signal(signal.SIGINT)
            try:
                video.wait(30)
            except subprocess.TimeoutExpired:
                video.kill()
                video.wait()
    finally:
        try:
            run("shutdown", ["xcrun", "simctl", "shutdown", identifier], 60, False)
        finally:
            run("delete", ["xcrun", "simctl", "delete", identifier], 60)

    (evidence / "result.json").write_text(json.dumps(result, indent=2, sort_keys=True) + "\n")
    print(json.dumps(result, indent=2, sort_keys=True))
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary and result is not None:
        with open(summary, "a") as stream:
            stream.write("### iOS conversation refresh probe\n\n| Measure | Value |\n| --- | --- |\n")
            for key in ("stable", "reading_away_from_end", "replays", "verified_drops", "content_passes", "drift_points",
                        "stale_actions", "changed_blocked", "question_installed", "cached_blocked"):
                stream.write(f"| {key} | {result.get(key)} |\n")
    if result is None:
        print("::error::The probe wrote no result within 300 seconds.")
        return 1
    if not result.get("valid"):
        print("::error::The probe could not place a reader away from the end of the preview conversation.")
        return 1
    if (result.get("stale_actions") != 0
            or not all(result.get(field) is True for field in ("changed_blocked", "question_installed", "cached_blocked"))):
        print("::error::The conversation retained stale controls or failed to publish the revised question.")
        return 1
    if not result.get("stable"):
        print("::error::Unchanged refreshes disturbed the open conversation "
              f"(verified drops {result.get('verified_drops')}, content passes {result.get('content_passes')}, "
              f"drift {result.get('drift_points')} points).")
        return 1
    return 0


if __name__ == "__main__":
    assert len(sys.argv) == 1
    sys.exit(main())
