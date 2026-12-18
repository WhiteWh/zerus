#!/usr/bin/env python3
"""Resolve and qualify one official Qwen Code and Hermes Agent release on Linux."""
import argparse
import base64
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time
import urllib.error
import urllib.request

ROOT = Path(__file__).resolve().parents[2]
HERMES = "https://api.github.com/repos/NousResearch/hermes-agent"
VERSION = re.compile(r"[0-9]+\.[0-9]+\.[0-9]+")


spec = importlib.util.spec_from_file_location("native_discovery", Path(__file__).with_name("native_discovery.py"))
discovery = importlib.util.module_from_spec(spec)
spec.loader.exec_module(discovery)


def qwen_archive_response(url):
    # npm may publish latest and its SHA-512 before the selected tarball
    # reaches the registry. Never resolve a different version on a retry.
    end = time.monotonic() + 600
    waits = iter((15, 30, 60, 90, 120, 120, 120))
    while True:
        remaining = end - time.monotonic()
        if remaining <= 0:
            raise TimeoutError("Qwen Code archive did not become available")
        try:
            return urllib.request.urlopen(url, timeout=min(90, remaining))
        except urllib.error.HTTPError as error:
            with error:
                delay = next(waits, None)
                if (error.code != 404 or error.url != url or delay is None
                        or delay >= end - time.monotonic()):
                    raise
        print(f"Qwen Code archive {url} returned 404, retrying in {delay}s", file=sys.stderr, flush=True)
        time.sleep(delay)


def archive_response(url):
    # A codeload throttle before the first byte can be retried on the same
    # commit only when GitHub gives a reset inside the download budget.
    end = time.monotonic() + 90
    try:
        return urllib.request.urlopen(url, timeout=90)
    except urllib.error.HTTPError as error:
        with error:
            if error.code != 429 or error.url != url or not url.startswith("https://codeload.github.com/"):
                raise
            delay = discovery.github_rate_wait(error)
            if delay is None or delay >= end - time.monotonic():
                raise
    time.sleep(delay)
    remaining = end - time.monotonic()
    if remaining <= 0:
        raise TimeoutError("Hermes archive rate limit exceeded the download budget")
    return urllib.request.urlopen(url, timeout=remaining)


def download(url, path, limit=256 << 20, *, open_archive=archive_response):
    digest = hashlib.sha256()
    with open_archive(url) as response, path.open("xb") as target:
        while chunk := response.read(1 << 20):
            if target.tell() + len(chunk) > limit:
                raise ValueError(f"Oversized package from {url}")
            digest.update(chunk)
            target.write(chunk)
    return digest.hexdigest()


def metadata(url):
    with urllib.request.urlopen(url, timeout=45) as response:
        return json.loads(response.read(4 << 20))


def extract(archive, directory):
    with tarfile.open(archive, "r:gz") as package:
        members = package.getmembers()
        if len(members) > 100_000 or sum(m.size for m in members) > 1 << 30:
            raise ValueError("Oversized agent package")
        package.extractall(directory, members=members, filter="data")


def qwen(root, env):
    package = metadata("https://registry.npmjs.org/@qwen-code%2Fqwen-code/latest")
    version, dist = package["version"], package["dist"]
    if package["name"] != "@qwen-code/qwen-code" or not VERSION.fullmatch(version):
        raise ValueError("Unexpected Qwen Code release")
    url = f"https://registry.npmjs.org/@qwen-code/qwen-code/-/qwen-code-{version}.tgz"
    if url != dist["tarball"]:
        raise ValueError("Unexpected Qwen Code registry")
    archive = root / "qwen.tgz"
    digest = download(url, archive, open_archive=qwen_archive_response)
    with archive.open("rb") as stream:
        integrity = "sha512-" + base64.b64encode(hashlib.file_digest(stream, "sha512").digest()).decode()
    if integrity != dist["integrity"]:
        raise ValueError("Qwen Code package integrity mismatch")
    extract(archive, root / "qwen")
    target = root / "node_modules/@qwen-code/qwen-code"
    target.parent.mkdir(parents=True)
    (root / "qwen/package").rename(target)
    manifest = json.loads((target / "package.json").read_text())
    if manifest["version"] != version or manifest["name"] != package["name"]:
        raise ValueError("Qwen Code archive identity mismatch")
    program = target / "cli-entry.js"
    actual = subprocess.check_output([program, "--version"], env=env, text=True, cwd=root, timeout=30)
    if actual.strip() != version:
        raise ValueError("Qwen Code executable version mismatch")
    return program, dict(version=version, source=url, integrity=integrity, sha256=digest)


def resolve_hermes():
    # Keep the optional read-only GitHub credential inside discovery. Neither
    # package installation nor any native executable runs in the hosted step.
    def github(route):
        raw, _ = discovery.fetch_metadata(f"{HERMES}/{route}", 4 << 20, policy="no-redirect",
                                          stage="official Hermes Agent metadata")
        return json.loads(raw)

    release = github("releases/latest")
    tag = release["tag_name"]
    if release["draft"] is not False or release["prerelease"] is not False or not valid_tag(tag):
        raise ValueError("Unexpected Hermes Agent release")
    commit = github(f"commits/{tag}")["sha"]
    if not re.fullmatch(r"[a-f0-9]{40}", commit):
        raise ValueError("Invalid Hermes Agent commit")
    return tag, commit


def valid_tag(tag):
    return isinstance(tag, str) and len(tag) <= 64 and tag.startswith("v") and VERSION.fullmatch(tag[1:]) is not None


def selected_hermes():
    selection = os.environ.get("ZERUS_CI_HERMES_RELEASE")
    if selection is None:
        return resolve_hermes()
    tag, _, commit = selection.partition("@")
    if not valid_tag(tag) or not re.fullmatch(r"[a-f0-9]{40}", commit):
        raise ValueError("Invalid Hermes Agent discovery output")
    return tag, commit


def hermes(root, env, selection):
    tag, commit = selection
    url = f"https://codeload.github.com/NousResearch/hermes-agent/tar.gz/{commit}"
    archive = root / "hermes.tgz"
    digest = download(url, archive)
    extract(archive, root / "hermes")
    project = root / "hermes" / f"hermes-agent-{commit}"
    lock = project / "uv.lock"
    lock_sha = hashlib.sha256(lock.read_bytes()).hexdigest()
    subprocess.run(["uv", "sync", "--frozen", "--no-dev", "--python", "3.14", "--quiet"],
                   cwd=project, env=env, timeout=420, check=True)
    program = project / ".venv/bin/hermes"
    # Hermes derives its version from Git metadata unavailable in a source
    # archive. The official release tag and commit above identify this tree.
    about = subprocess.check_output([program, "--version"], cwd=project, env=env, timeout=30, text=True)
    if "Hermes Agent" not in about or str(project) not in about:
        raise ValueError("Hermes executable does not identify the selected source")
    return program, dict(version=tag[1:], commit=commit, source=url, sha256=digest, lock_sha256=lock_sha)


def main():
    if sys.argv[1:] == ["--resolve-hermes"]:
        tag, commit = resolve_hermes()
        print(f"release={tag}@{commit}")
        return
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--hgs", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    if not sys.platform.startswith("linux") or not args.hgs.is_file():
        raise ValueError("This contract needs Linux and a built hgs")
    for command in ("node", "tmux", "uv"):
        if not shutil.which(command):
            raise ValueError(f"Missing native test prerequisite {command}")
    selection = selected_hermes()
    args.output.parent.mkdir(exist_ok=True, parents=True)
    with tempfile.TemporaryDirectory(prefix="zerus-preview-") as directory:
        root = Path(directory)
        home = root / "home"
        home.mkdir()
        env = dict(PATH=os.environ["PATH"], HOME=str(home), LANG="C.UTF-8",
                   XDG_CACHE_HOME=str(root / "cache"), UV_CACHE_DIR=str(root / "uv"),
                   UV_PYTHON_INSTALL_DIR=str(root / "python"), PYTHONDONTWRITEBYTECODE="1")
        qwen_bin, qwen_receipt = qwen(root, env)
        hermes_bin, hermes_receipt = hermes(root, env, selection)
        receipt = dict(qwen=qwen_receipt, hermes=hermes_receipt, passed=False)
        args.output.write_text(json.dumps(receipt, indent=2) + "\n")
        env.update(HGS_TEST_BIN=str(args.hgs.resolve()), ZERUS_TEST_QWEN_BIN=str(qwen_bin),
                   ZERUS_TEST_HERMES_BIN=str(hermes_bin))
        subprocess.run([sys.executable, "-m", "unittest", "-v", "test_qwen_hermes_native"],
                       cwd=ROOT / "tests", env=env, check=True, timeout=210)
        receipt["passed"] = True
        args.output.write_text(json.dumps(receipt, indent=2) + "\n")


if __name__ == "__main__":
    main()
