#!/usr/bin/env python3
"""Verify the latest Cursor CLI and Grok Build packages without signing in."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import select
import signal
import subprocess
import tarfile
import tempfile
import time

CURSOR = "https://downloads.cursor.com/lab"
GROK = "https://x.ai/cli/unified"
MAX_PACKAGE = 512 * 1024 * 1024
MAX_FRAME = 1024 * 1024


def fetch(url, limit, destination=None):
    # No shell installer, inherited curl configuration, cross-host redirects or
    # credentials. Download retries always target the already resolved version.
    args = ["curl", "-q", "--fail", "--silent", "--show-error", "--proto", "=https",
            "--connect-timeout", "10", "--max-time", "180", "--retry", "2",
            "--max-filesize", str(limit), "--write-out", "%{http_code}", url]
    with tempfile.NamedTemporaryFile() if destination is None else destination.open("w+b") as output:
        command = [*args, "--output", str(output.name)]
        status = subprocess.check_output(command, timeout=580)
        if status != b"200" or not 0 < os.fstat(output.fileno()).st_size <= limit:
            raise RuntimeError(f"Unexpected download response for {url}")
        if destination is None:
            output.seek(0)
            return output.read().decode("utf-8")


def resolve(installer, latest, system, cpu):
    versions = re.findall(r'^DOWNLOAD_URL="https://downloads\.cursor\.com/lab/'
                          r'(\d{4}\.\d{2}\.\d{2}-[a-f0-9]+)/\$\{OS\}/\$\{ARCH\}/agent-cli-package\.tar\.gz"$',
                          installer, re.MULTILINE)
    if len(versions) != 1 or not re.fullmatch(r"2\.\d+\.\d+", latest.strip()):
        raise ValueError("Missing or ambiguous official Cursor/Grok release")
    os_id = {"Darwin": "darwin", "Linux": "linux"}[system]
    arch = {"x86_64": "x64", "arm64": "arm64", "aarch64": "arm64"}[cpu]
    grok_os = "linux" if system == "Linux" else "macos"
    grok_cpu = "aarch64" if arch == "arm64" else "x86_64"
    return [
        ("cursor", versions[0], f"{CURSOR}/{versions[0]}/{os_id}/{arch}/agent-cli-package.tar.gz"),
        ("grok", latest.strip(), f"{GROK}/agent-host-{latest.strip()}-{grok_os}-{grok_cpu}"),
    ]


def checksum(url, text):
    fields = text.split()
    if len(fields) != 2 or not re.fullmatch("[0-9a-f]{64}", fields[0]) or fields[1] != url.split("/")[-1]:
        raise ValueError("Invalid official package checksum")
    return fields[0]


def install(root, agent, url, expected):
    path = root / ("cursor.tar.gz" if agent == "cursor" else "grok")
    fetch(url, MAX_PACKAGE, path)
    digest = hashlib.sha256()
    with path.open("rb") as package:
        for chunk in iter(lambda: package.read(1024 * 1024), b""):
            digest.update(chunk)
    if digest.hexdigest() != expected:
        raise ValueError(f"{agent} SHA-256 mismatch")
    if agent == "grok":
        path.chmod(0o700)
        return path
    with tarfile.open(path, "r:gz") as archive:
        total = 0
        for n, member in enumerate(archive):
            total += member.size
            if (n >= 10000 or total > 4 * MAX_PACKAGE or not (member.isdir() or member.isfile())
                    or Path(member.name).parts[:1] != ("dist-package",) or ".." in Path(member.name).parts):
                raise ValueError("Unexpected Cursor package member")
            archive.extract(member, root, filter="data")
    return root / "dist-package/cursor-agent"


def call(proc, method, params):
    request = dict(jsonrpc="2.0", id=method, method=method, params=params)
    proc.stdin.write(json.dumps(request).encode() + b"\n")
    proc.stdin.flush()
    deadline = time.monotonic() + 25
    data = b""
    while len(data) <= MAX_FRAME and time.monotonic() < deadline:
        if not select.select([proc.stdout], [], [], max(0, deadline - time.monotonic()))[0]:
            break
        chunk = os.read(proc.stdout.fileno(), 65536)
        if not chunk:
            break
        data += chunk
        if b"\n" in data:
            frame = json.loads(data.split(b"\n", 1)[0])
            if frame.get("jsonrpc") == "2.0" and frame.get("id") == method and "method" not in frame:
                return frame
            break
    raise RuntimeError(f"No valid ACP response to {method}")


def verify(hgs, program, agent, version, home):
    # hgs prepends the user's local bin directory. Pin its probe to the
    # verified artifact even when the runner also has a system installation.
    private_bin = home / ".local/bin"
    private_bin.mkdir(parents=True)
    (private_bin / program.name).symlink_to(program.resolve(strict=True))
    env = dict(PATH=f"{private_bin}:/usr/bin:/bin", HOME=str(home), TMPDIR=str(home),
               LANG="C.UTF-8", AGENT_CLI_CREDENTIAL_STORE="file", NO_OPEN_BROWSER="1",
               HGS_CONFIG_DIR=str(home / "config"), HGS_STATE_DIR=str(home / "state"))
    def query(*args):
        return subprocess.check_output(args, env=env, cwd=home, stdin=subprocess.DEVNULL,
                                       stderr=subprocess.DEVNULL, timeout=45, text=True)
    identity = query(program, "--version").strip()
    if not (identity == version if agent == "cursor" else identity.startswith(f"grok {version} ")):
        raise ValueError(f"Unexpected {agent} version")
    # Exercises Zerus's own capability detection and account binding.
    profile = json.loads(query(hgs, "account", "inspect", f"native-{agent}"))
    if profile.get("auth_status") != "signed_out":
        raise RuntimeError(f"Expected a signed-out {agent} account in an empty home")
    flags = ["acp"] if agent == "cursor" else ["agent", "--no-leader", "stdio"]
    with subprocess.Popen([program, *flags], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          stderr=subprocess.DEVNULL, cwd=home, env=env, start_new_session=True) as proc:
        try:
            init = call(proc, "initialize", dict(protocolVersion=1, clientCapabilities={}))["result"]
            if init.get("protocolVersion") != 1 or init["agentCapabilities"].get("loadSession") is not True:
                raise RuntimeError(f"Missing ACP v1 load support for {agent}")
            result = call(proc, "session/new", dict(cwd=str(home), mcpServers=[]))
            if result.get("error", {}).get("code") != -32000:
                raise RuntimeError(f"Expected {agent} authentication required")
        finally:
            if proc.poll() is None:
                os.killpg(proc.pid, signal.SIGKILL)
            proc.wait(timeout=10)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--hgs", type=Path, required=True)
    args = parser.parse_args()
    packages = resolve(fetch("https://cursor.com/install", 128 * 1024), fetch(GROK + "/latest", 128),
                       platform.system(), platform.machine())
    pins = [(name, version, url, checksum(url, fetch(url + ".sha256", 512))) for name, version, url in packages]
    for agent, version, url, digest in pins:
        with tempfile.TemporaryDirectory(prefix="zerus-acp-") as directory:
            root = Path(directory)
            program = install(root, agent, url, digest)
            verify(args.hgs.resolve(strict=True), program, agent, version, root / "home")
            print(f"{agent} {version} sha256={digest} ACP v1, loadSession, signed-out boundary passed", flush=True)


if __name__ == "__main__":
    main()
