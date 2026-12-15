#!/usr/bin/env python3
"""Portable source checks without rewriting legacy formatting."""
import ast
from pathlib import Path
import plistlib
import re
import shutil
import subprocess
import sys
import tomllib

ROOT = Path(__file__).resolve().parents[2]

def main():
    paths = subprocess.check_output(["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"], cwd=ROOT).decode().split("\0")
    subprocess.run([sys.executable, "-m", "unittest", "discover", "-q", "-s", "tests", "-p", "test_source_*.py"], cwd=ROOT, check=True)
    subprocess.run([sys.executable, str(ROOT / "scripts/check-source-privacy.py")], check=True)
    subprocess.run(["git", "diff", "--check"], cwd=ROOT, check=True)
    version = (ROOT / "VERSION").read_text().strip()
    if not re.fullmatch(r"\d+\.\d+\.\d+", version):
        raise SystemExit("VERSION must contain one stable semantic version.")
    android = (ROOT / "mobile/android/app/build.gradle.kts").read_text()
    mobile_version = re.search(r'val stableVersionName = "([0-9]+\.[0-9]+\.[0-9]+)"', android)
    if not mobile_version:
        raise SystemExit("Cannot verify the stable Android version.")
    for stable, path in ((version, ROOT / "DEV_VERSION"), (mobile_version[1], ROOT / "mobile/android/DEV_VERSION")):
        dev = path.read_text().strip()
        if not re.fullmatch(r'(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)', dev) or tuple(map(int, dev.split('.'))) <= tuple(map(int, stable.split('.'))):
            raise SystemExit(f"{path.relative_to(ROOT)} must name a release newer than stable.")
    ios_version = (ROOT / "mobile/ios/DEV_VERSION").read_text().strip()
    ios_config = (ROOT / "mobile/ios/Config/Base.xcconfig").read_text()
    if not re.fullmatch(r'(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)', ios_version) or \
            not re.search(rf'(?m)^MARKETING_VERSION = {re.escape(ios_version)}$', ios_config):
        raise SystemExit("mobile/ios/DEV_VERSION must be X.Y.Z and equal MARKETING_VERSION in Config/Base.xcconfig.")
    ios_stable = ROOT / "mobile/ios/VERSION"
    if ios_stable.exists():
        stable = ios_stable.read_text().strip()
        if not re.fullmatch(r'(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)', stable) or \
                tuple(map(int, ios_version.split('.'))) <= tuple(map(int, stable.split('.'))):
            raise SystemExit("mobile/ios/DEV_VERSION must name a release newer than mobile/ios/VERSION.")
    # The App Store privacy label is published as linked user content for app
    # functionality, never tracking; the shipped privacy manifest must agree.
    manifest = plistlib.loads((ROOT / "mobile/ios/Zerus/PrivacyInfo.xcprivacy").read_bytes())
    collected = {(item.get("NSPrivacyCollectedDataType"), item.get("NSPrivacyCollectedDataTypeLinked"),
                  item.get("NSPrivacyCollectedDataTypeTracking"), tuple(item.get("NSPrivacyCollectedDataTypePurposes", ())))
                 for item in manifest.get("NSPrivacyCollectedDataTypes", [])}
    expected = {(f"NSPrivacyCollectedDataType{kind}", True, False, ("NSPrivacyCollectedDataTypePurposeAppFunctionality",))
                for kind in ("PhotosorVideos", "AudioData", "OtherUserContent")}
    if manifest.get("NSPrivacyTracking") is not False or collected != expected:
        raise SystemExit("mobile/ios PrivacyInfo.xcprivacy must match the published App Store privacy label.")
    cargo = tomllib.loads((ROOT / "Cargo.toml").read_text())
    if cargo["package"]["license"] != "MIT":
        raise SystemExit("Review the package license and notices.")
    # GitHub enforces these scoped cache permissions. actionlint 1.7.12 does
    # not recognize the new key yet; validate its fixed enum before ignoring
    # only that known syntax warning in actionlint.
    for workflow in (ROOT / ".github/workflows").glob("*.yml"):
        for line in workflow.read_text(encoding="utf-8").splitlines():
            # actionlint 1.7.12 also predates the Actions concurrency queue enum.
            if re.match(r"^\s*queue:", line) and line != "      queue: max":
                raise SystemExit(f"{workflow.name}: only literal job-level queue: max is supported.")
            match = re.match(r"^( *)cache-mode:\s*([^#]*)(?:#.*)?$", line)
            if match and (len(match[1]) not in {0, 4} or
                          match[2].strip() not in {"read", "write", "write-only", "none"}):
                raise SystemExit(f"{workflow.name}: cache-mode requires a fixed workflow/job enum.")
    for name in sorted(set(filter(None, paths))):
        path = ROOT / name
        if not path.is_file():
            continue
        if path.suffix == ".py" or name in {"packaging/linux/zerus-setup", "packaging/macos/zerus-setup"}:
            ast.parse(path.read_text(encoding="utf-8"), filename=name)
        elif path.read_bytes().split(b"\n", 1)[0].startswith((b"#!/bin/sh", b"#!/usr/bin/env bash")) or path.name in {"PKGBUILD", "PKGBUILD.in"}:
            # CreateProcess searches System32 before PATH; use the selected Git Bash on Windows.
            subprocess.run([shutil.which("bash") or "bash", "-n", path.as_posix()], check=True)
    print("Source syntax, privacy and release version checks passed.")


if __name__ == "__main__":
    main()
