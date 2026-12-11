#!/usr/bin/env python3
"""WhiteWh fork: a temporary folder this user owns and nobody else can change.

The private-store repair adopted from upstream (platform::repair_private, merged
2026-12-11) makes a test's temporary root private only below a parent this user
owns and no other principal may change. A hosted Windows runner's TEMP is not
such a folder, so every test that asks for a private root failed there. This
creates FOLDER (when missing), gives it to this user, drops inherited entries
and grants only this user, SYSTEM and Administrators, then prints its path for
TMP and TEMP:

    tmp=$(python scripts/ci/private_tmp.py "$RUNNER_TEMP/private-tmp")
    export TMP="$tmp" TEMP="$tmp"

Windows only; elsewhere it prints the folder unchanged after creating it.
"""
import os
import subprocess
import sys


def main() -> int:
    if len(sys.argv) != 2:
        print("usage: private_tmp.py FOLDER", file=sys.stderr)
        return 2
    folder = os.path.abspath(sys.argv[1])
    os.makedirs(folder, exist_ok=True)
    if os.name == "nt":
        user = subprocess.run(["whoami"], capture_output=True, text=True, check=True).stdout.strip()
        for args in (
            ["/setowner", user],
            ["/inheritance:r", "/grant:r", f"{user}:(OI)(CI)F", "*S-1-5-18:(OI)(CI)F", "*S-1-5-32-544:(OI)(CI)F"],
        ):
            result = subprocess.run(["icacls", folder, *args], capture_output=True, text=True)
            if result.returncode:
                print(result.stdout + result.stderr, file=sys.stderr)
                return result.returncode
    print(folder)
    return 0


if __name__ == "__main__":
    sys.exit(main())
