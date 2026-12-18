"""Offline release selection and integrity checks for the native ACP job."""
from pathlib import Path
import runpy
import unittest

API = runpy.run_path(str(Path(__file__).resolve().parents[1] / "scripts/ci/cursor-native.py"))
INSTALL = 'DOWNLOAD_URL="https://downloads.cursor.com/lab/2026.01.01-abc1234/${OS}/${ARCH}/agent-cli-package.tar.gz"'


class CursorDiscovery(unittest.TestCase):
    def test_exact_official_artifacts_for_each_runner(self):
        for system, arch, cursor, grok in [("Darwin", "arm64", "darwin/arm64", "macos-aarch64"),
                                           ("Linux", "x86_64", "linux/x64", "linux-x86_64")]:
            self.assertEqual(API["resolve"](INSTALL, "2.0.21\n", system, arch), [
                ("cursor", "2026.01.01-abc1234", f"https://downloads.cursor.com/lab/2026.01.01-abc1234/{cursor}/agent-cli-package.tar.gz"),
                ("grok", "2.0.21", f"https://x.ai/cli/unified/agent-host-2.0.21-{grok}"),
            ])

    def test_refuses_unrecognized_or_ambiguous_release(self):
        for installer, latest in [(INSTALL.replace("cursor.com", "example.com"), "2.0.21"),
                                  (INSTALL + "\n" + INSTALL, "2.0.21"), (INSTALL, "2.0.21/extra"),
                                  (INSTALL, ""), ("", "2.0.21")]:
            with self.assertRaises(ValueError):
                API["resolve"](installer, latest, "Linux", "x86_64")

    def test_checksum_is_bound_to_the_exact_package(self):
        digest = "a" * 64
        url = "https://example.com/cli"
        self.assertEqual(API["checksum"](url, digest + "  cli\n"), digest)
        for text in [digest + " other", digest, digest + " cli\n" + digest + " cli", "x" * 64 + " cli"]:
            with self.assertRaises(ValueError):
                API["checksum"](url, text)
