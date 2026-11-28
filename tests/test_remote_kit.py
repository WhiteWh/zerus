"""The Windows remote machine kit (packaging/windows/remote-kit) ships as one
release zip: complete, English, and with nothing of any particular computer,
person or project in it."""
import importlib.util
import pathlib
import re
import tempfile
import unittest
import zipfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
KIT = ROOT / "packaging" / "windows" / "remote-kit"
spec = importlib.util.spec_from_file_location("package_remote_kit", ROOT / "scripts" / "package-remote-kit.py")
package = importlib.util.module_from_spec(spec)
spec.loader.exec_module(package)

# Addresses a kit may name: private ranges written as CIDR and documentation examples.
ALLOWED_ADDRESSES = {"10.0.0.0", "172.16.0.0", "192.168.0.0", "100.64.0.0", "127.0.0.1", "10.0.0.7"}


class RemoteKitTest(unittest.TestCase):
    def texts(self):
        for path in sorted(KIT.rglob("*")):
            if path.is_file():
                yield path.relative_to(KIT).as_posix(), path.read_text(encoding="utf-8-sig")

    def test_the_zip_holds_exactly_the_kit(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = pathlib.Path(tmp) / "kit.zip"
            package.pack(KIT, out)
            with zipfile.ZipFile(out) as archive:
                names = archive.namelist()
        self.assertEqual(sorted(names), sorted(package.TOP + name for name in package.REQUIRED))
        self.assertTrue(all("\\" not in name for name in names))

    def test_the_same_sources_give_the_same_zip(self):
        with tempfile.TemporaryDirectory() as tmp:
            first, second = pathlib.Path(tmp) / "a.zip", pathlib.Path(tmp) / "b.zip"
            package.pack(KIT, first)
            package.pack(KIT, second)
            self.assertEqual(first.read_bytes(), second.read_bytes())

    def test_the_kit_is_english(self):
        for name, text in self.texts():
            self.assertIsNone(re.search("[\u0400-\u04ff]", text), name)

    def test_the_kit_names_no_particular_computer(self):
        for name, text in self.texts():
            for address in re.findall(r"\b\d{1,3}(?:\.\d{1,3}){3}\b", text):
                self.assertIn(address, ALLOWED_ADDRESSES, f"{name} names {address}")
            self.assertIsNone(re.search(r"\bssh-(?:ed25519|rsa) AAAA", text), f"{name} carries a key")
            self.assertIsNone(re.search(r"C:\\Users\\(?!\$|<)[A-Za-z]", text), f"{name} names a user folder")

    def test_scripts_carry_no_managing_key(self):
        # The managing PC's key reaches the package only through make-package.ps1.
        self.assertFalse((KIT / "2-managed-pc" / "payload").exists())


if __name__ == "__main__":
    unittest.main()
