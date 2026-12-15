"""Verify the latest Google Antigravity CLI in isolated, unsigned-in HGS sessions."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import tarfile
import tempfile
import time
from urllib.request import urlopen
import uuid

MANIFEST = ("https://antigravity-cli-auto-updater-974169037036.us-central1.run.app"
            "/manifests/linux_amd64.json")


def install(folder):
    with urlopen(MANIFEST, timeout=30) as response:
        release = json.loads(response.read(16384))
    version, url, digest = (release[k] for k in ("version", "url", "sha512"))
    if not (re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version)
            and re.fullmatch(r"https://storage\.googleapis\.com/antigravity-public/"
                             rf"antigravity-cli/{re.escape(version)}-[0-9]+/linux-x64/"
                             r"cli_linux_x64\.tar\.gz", url)
            and re.fullmatch("[0-9a-f]{128}", digest)):
        raise ValueError("Unexpected Antigravity release metadata")
    archive = folder / "release.tar.gz"
    actual = hashlib.sha512()
    with urlopen(url, timeout=90) as response, archive.open("xb") as output:
        while chunk := response.read(1024 * 1024):
            if output.tell() + len(chunk) > 256 * 1024 * 1024:
                raise ValueError("Oversized Antigravity archive")
            actual.update(chunk)
            output.write(chunk)
    if actual.hexdigest() != digest:
        raise ValueError("Antigravity SHA-512 mismatch")
    with tarfile.open(archive, "r|gz") as package:
        member = package.next()
        if (not member or member.name != "antigravity" or not member.isfile()
                or not 0 < member.size <= 512 * 1024 * 1024):
            raise ValueError("Unexpected Antigravity binary")
        binary = folder / "agy"
        with binary.open("xb") as output:
            shutil.copyfileobj(package.extractfile(member), output)
        binary.chmod(0o700)
    return dict(version=version, sha512=digest, url=url)


def exercise(root, hgs, version):
    home, work, state = root / "home", root / "project", root / "state"
    for folder in (home, work, state):
        folder.mkdir()
    (state / "local-sessions").touch()
    tmux = Path(shutil.which("tmux")).resolve()
    socket = root / "tmux.sock"
    wrapper = root / "tmux"
    wrapper.write_text("#!/bin/sh\nexec " + shlex.join([str(tmux), "-S", str(socket)]) + ' "$@"\n')
    wrapper.chmod(0o700)
    env = dict(PATH=f"{root}:/usr/bin:/bin", HOME=str(home), TERM="xterm-256color",
               LANG="C.UTF-8", TMUX_TMPDIR=str(root), HGS_SELF="fixture", HGS_PEERS="",
               HGS_STATE_DIR=str(state), HGS_CONFIG_DIR=str(root / "config"))

    def run(*cmd, check=True):
        return subprocess.run(cmd, env=env, cwd=work, text=True, capture_output=True,
                              timeout=20, check=check)

    if version not in run("agy", "--version").stdout:
        raise RuntimeError("Antigravity version mismatch")
    launch = [hgs, "agy", work, "--new", "-n", "theme", "-d", "--launch-id"]
    try:
        refused = run(*launch, str(uuid.uuid4()), check=False)
        if not refused.returncode or "preview" not in (refused.stderr + refused.stdout).lower():
            raise RuntimeError("Expected preview refusal")
        # Only seed a synthetic state. Never change the person's preview switch.
        (state / "agy").mkdir(exist_ok=True)
        (state / "agy" / "preview").write_text("on\n")
        started = run(*launch, str(uuid.uuid4()), check=False)
        if started.returncode:
            raise RuntimeError("Could not start Antigravity: " + started.stderr[:300])
        name = "agy/project/theme"
        observed = None
        for width, height in ((96, 32), (140, 50)):
            run(tmux, "-S", socket, "resize-window", "-t", f"={name}:", "-x", str(width), "-y", str(height))
            deadline = time.monotonic() + 25
            while time.monotonic() < deadline:
                view = json.loads(run(hgs, "inspect", name).stdout)
                cards = view.get("pending_questions", [])
                if len(cards) == 1 and cards[0].get("source") == "agy_onboarding":
                    card = cards[0]
                    item, = card["questions"]
                    if (card.get("can_answer") is not False or card.get("answer_transport") != ""
                            or item.get("options") != [] or item.get("allow_other") is not False
                            or not view.get("run_id") or card["run_id"] != view["run_id"]):
                        raise RuntimeError("Unexpected Antigravity onboarding action or identity")
                    screen = run(tmux, "-S", socket, "capture-pane", "-p", "-t", f"={name}:").stdout
                    if "Choose your color scheme:" in screen:
                        step, title = "theme", "Antigravity setup"
                    elif all(token in screen for token in ("Select login method:", "1. Continue with Google",
                                                           "2. Use enterprise SSO")):
                        step, title = "sign_in", "Antigravity sign-in"
                    else:
                        # The resize can repaint between inspect and capture.
                        # Require both to agree within the same original deadline.
                        time.sleep(0.25)
                        continue
                    identity = (step, view["run_id"], card["question_id"])
                    if item["header"] != title or not identity[2] or (observed and observed != identity):
                        raise RuntimeError("Antigravity onboarding card differs from the native screen or prior size")
                    observed = identity
                    break
                time.sleep(0.25)
            else:
                raise RuntimeError(f"No Antigravity {version} onboarding card at {width}x{height}")
        return observed[0]
    finally:
        if socket.exists():
            run(tmux, "-S", socket, "kill-server", check=False)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--hgs", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="agy-", dir="/tmp") as tmp:
        root = Path(tmp)
        release = install(root)
        release["first_run"] = exercise(root, args.hgs.resolve(strict=True), release["version"])
        args.output.parent.mkdir(exist_ok=True, parents=True)
        args.output.write_text(json.dumps(release, indent=2) + "\n")
        print(f"Antigravity {release['version']} preview gate and first-run {release['first_run']} passed")


if __name__ == "__main__":
    main()
