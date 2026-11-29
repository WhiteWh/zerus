"""SDK archive controls only; no adb process, emulator or owner SDK is used."""
import ast
import copy
import hashlib
import importlib.util
import json
from pathlib import Path
import stat
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch
import zipfile

ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location("android_tools_driver", ROOT / "scripts/ci/android-project-ui.py")
UI = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(UI)


class PinnedPlatformToolsTests(unittest.TestCase):
    def archive(self, root, *, properties="Pkg.UserSrc=false\nPkg.Revision=37.0.3\n", extra=None):
        archive = root / "platform-tools.zip"
        with zipfile.ZipFile(archive, "w") as output:
            for name, data, mode in [
                ("platform-tools/source.properties", properties, stat.S_IFREG | 0o644),
                ("platform-tools/adb", "synthetic adb; never execute", stat.S_IFREG | 0o755),
                *([extra] if extra else []),
            ]:
                entry = zipfile.ZipInfo(name); entry.external_attr = mode << 16; output.writestr(entry, data)
        raw = archive.read_bytes()
        return archive, {"revision": "37.0.3", "archive": {"bytes": len(raw), "checksum_type": "sha1",
            "checksum": hashlib.sha1(raw).hexdigest(), "sha256": hashlib.sha256(raw).hexdigest()}}

    def test_exact_verified_archive_is_staged_without_reusing_the_host_sdk(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory); archive, selected = self.archive(root)
            installed = UI.install_platform_tools(archive, root / "private-sdk", selected)
            self.assertEqual(installed, root / "private-sdk/platform-tools")
            self.assertEqual(UI.platform_tools_properties((installed / "source.properties").read_bytes()), "37.0.3")
            self.assertEqual((installed / "adb").stat().st_mode & 0o777, 0o700)
            self.assertFalse((installed / "package.xml").exists())

    def test_size_and_both_hashes_refuse_before_destination_creation(self):
        for field in ("bytes", "checksum", "sha256"):
            with self.subTest(field=field), tempfile.TemporaryDirectory() as directory:
                root = Path(directory); archive, selected = self.archive(root)
                selected["archive"][field] = 1 if field == "bytes" else "0" * (40 if field == "checksum" else 64)
                with self.assertRaises(AssertionError): UI.install_platform_tools(archive, root / "private-sdk", selected)
                self.assertFalse((root / "private-sdk").exists())

    def test_properties_refuse_old_future_duplicate_or_changed_fields(self):
        for properties in ("", "Pkg.UserSrc=false\nPkg.Revision=37.0.1\n", "Pkg.UserSrc=false\nPkg.Revision=37.0.4\n",
                "Pkg.UserSrc=false\nPkg.Revision=37.0.3\nPkg.Revision=37.0.3\n", "Pkg.UserSrc=true\nPkg.Revision=37.0.3\n"):
            with self.subTest(properties=properties), tempfile.TemporaryDirectory() as directory:
                root = Path(directory); archive, selected = self.archive(root, properties=properties)
                with self.assertRaises(AssertionError): UI.install_platform_tools(archive, root / "private-sdk", selected)
                self.assertFalse((root / "private-sdk").exists())

    def test_paths_links_duplicates_and_expansion_refuse_before_extraction(self):
        for name, mode in (("../escaped", stat.S_IFREG | 0o644), ("/escaped", stat.S_IFREG | 0o644),
                ("other/file", stat.S_IFREG | 0o644), ("platform-tools/../escaped", stat.S_IFREG | 0o644),
                ("platform-tools/link", stat.S_IFLNK | 0o777), ("platform-tools/source.properties", stat.S_IFREG | 0o644)):
            with self.subTest(name=name), tempfile.TemporaryDirectory() as directory:
                root = Path(directory); archive, selected = self.archive(root, extra=(name, "untrusted", mode))
                with self.assertRaises(AssertionError): UI.install_platform_tools(archive, root / "private-sdk", selected)
                self.assertFalse((root / "escaped").exists())
                self.assertFalse((root / "private-sdk").exists())
        for entries in ([SimpleNamespace(file_size=128 * 1024 ** 2 + 1)], [SimpleNamespace(file_size=0)] * 129):
            with self.subTest(count=len(entries)), tempfile.TemporaryDirectory() as directory:
                root = Path(directory); archive, selected = self.archive(root)
                with patch.object(UI.zipfile.ZipFile, "infolist", return_value=entries), self.assertRaises(AssertionError):
                    UI.install_platform_tools(archive, root / "private-sdk", selected)
                self.assertFalse((root / "private-sdk").exists())

    def test_existing_destination_and_archive_link_are_never_adopted(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory); archive, selected = self.archive(root)
            destination = root / "private-sdk"; destination.mkdir(); marker = destination / "keep"; marker.write_text("retained")
            with self.assertRaises(AssertionError): UI.install_platform_tools(archive, destination, selected)
            self.assertEqual(marker.read_text(), "retained")
            linked = root / "linked.zip"; linked.symlink_to(archive)
            with self.assertRaises(AssertionError): UI.install_platform_tools(linked, root / "fresh", selected)
            self.assertFalse((root / "fresh").exists())

    def test_manifest_requires_one_reviewed_platform_tools_build(self):
        pins = json.loads((ROOT / "scripts/ci/android-project-ui-pins.json").read_text())
        selected = UI.platform_tools_pin(pins)
        self.assertEqual(selected["revision"], "37.0.3")
        self.assertEqual(selected["archive"]["bytes"], 9571024)
        self.assertEqual(selected["archive"]["sha256"], "214548146cadb2ca3508143d8a1d4be4c59de5bb837253e3ede89ed74cf450d1")
        for field, value in (("revision", "37.0.1"), ("revision", "37.0.4"), ("channel", "channel-1")):
            changed = copy.deepcopy(pins); changed["platform_tools"][field] = value
            with self.subTest(field=field, value=value), self.assertRaises(AssertionError): UI.platform_tools_pin(changed)
        for field, value in (("bytes", 32 * 1024 ** 2 + 1), ("checksum", "unknown"), ("sha256", "unknown"),
                ("url", "https://dl.google.com/android/repository/platform-tools-latest-linux.zip")):
            changed = copy.deepcopy(pins); changed["platform_tools"]["archive"][field] = value
            with self.subTest(field=field), self.assertRaises(AssertionError): UI.platform_tools_pin(changed)

    def test_driver_uses_the_staged_adb_before_any_device_or_ui_action(self):
        source = (ROOT / "scripts/ci/android-project-ui.py").read_text(); tree = ast.parse(source)
        self.assertIn('adb, emulator = platform_tools_root / "adb", emulator_root / "emulator"', source)
        self.assertNotIn('adb, emulator = sdk / "platform-tools/adb"', source)
        main = next(node for node in tree.body if isinstance(node, ast.FunctionDef) and node.name == "main")
        calls = [node for node in ast.walk(main) if isinstance(node, ast.Call) and isinstance(node.func, ast.Name)]
        install = next(node for node in calls if node.func.id == "install_platform_tools")
        stages = {node.args[0].value: node.lineno for node in calls if node.func.id == "run" and node.args and isinstance(node.args[0], ast.Constant)}
        self.assertLess(stages["platform-tools-download"], install.lineno)
        self.assertLess(install.lineno, stages["apk-build"])
        for name in ("android-project-ui.yml", "android-approval-ui.yml"):
            self.assertIn("python3 -I -B tests/test_android_platform_tools_pin.py", (ROOT / ".github/workflows" / name).read_text())


if __name__ == "__main__":
    unittest.main()
