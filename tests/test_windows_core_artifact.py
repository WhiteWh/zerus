"""Windows shell packaging follows the exact Cargo core test artifact, not a layout glob."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / 'scripts/ci/windows-next-shell.sh'


class WindowsCoreArtifact(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix='windows-core-artifact-')
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name).resolve()
        self.target = self.root / 'target/client-native'
        self.image = self.target / 'debug/build/zerus-client-core/abc123/out/zerus_client_core-abc123.exe'
        self.image.parent.mkdir(parents=True)
        self.image.write_bytes(b'MZcurrent exact core fixture')
        self.output = self.root / 'artifacts/zerus-next-windows-shell/windows-core-tests.exe'
        self.output.parent.mkdir(parents=True)
        self.manifest = self.target / 'windows-core-tests.jsonl'
        self.record = dict(reason='compiler-artifact',
                           manifest_path=str(self.root / 'client/core/Cargo.toml'),
                           target=dict(name='zerus_client_core', kind=['lib'],
                                       src_path=str(self.root / 'client/core/src/lib.rs')),
                           profile=dict(test=True), executable=str(self.image))

    def select(self, records):
        self.manifest.write_text(''.join(json.dumps(row) + '\n' for row in records), encoding='utf-8')
        source = SCRIPT.read_text().split('python - "$CARGO_TARGET_DIR"', 1)[1]
        body = source.split("<<'PYTHON'\n", 1)[1].split('\nPYTHON\n', 1)[0]
        return subprocess.run([sys.executable, '-', str(self.target), str(self.manifest)],
                              input=body, cwd=self.root, text=True, capture_output=True, timeout=5)

    def decoy(self):
        path = self.target / 'debug/deps/zerus_client_core-deadbeef.exe'
        path.parent.mkdir(parents=True)
        path.write_bytes(b'MZunrelated stale fixture')
        return path

    def test_build_layout_uses_the_exact_cargo_test_record(self):
        result = self.select([self.record])
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.output.read_bytes(), self.image.read_bytes())

    def test_unrelated_old_deps_image_cannot_replace_the_selected_artifact(self):
        self.decoy()
        result = self.select([self.record])
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.output.read_bytes(), self.image.read_bytes())

    def test_legacy_deps_layout_is_also_selected_by_its_exact_record(self):
        path = self.decoy()
        result = self.select([dict(self.record, executable=str(path))])
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.output.read_bytes(), path.read_bytes())

    def test_missing_and_duplicate_records_refuse_instead_of_using_a_stale_image(self):
        self.decoy()
        for records in ([], [self.record, self.record]):
            with self.subTest(records=len(records)):
                result = self.select(records)
                self.assertNotEqual(result.returncode, 0)
                self.assertFalse(self.output.exists())

    def test_foreign_manifest_source_target_kind_and_non_test_profiles_refuse(self):
        self.decoy()
        altered = [dict(self.record, manifest_path=str(self.root / 'other/Cargo.toml')),
                   dict(self.record, target=dict(self.record['target'], src_path=str(self.root / 'other/lib.rs'))),
                   dict(self.record, target=dict(self.record['target'], name='other_core')),
                   dict(self.record, target=dict(self.record['target'], kind=['bin'])),
                   dict(self.record, profile=dict(test=False))]
        for record in altered:
            with self.subTest(record=record):
                result = self.select([record])
                self.assertNotEqual(result.returncode, 0)
                self.assertFalse(self.output.exists())

    def test_oversized_and_outside_target_executables_refuse_before_copy(self):
        self.decoy()
        outside = self.root / 'outside/zerus_client_core-bad.exe'
        outside.parent.mkdir()
        outside.write_bytes(b'MZforeign fixture')
        with self.image.open('r+b') as file:
            file.truncate((256 << 20) + 1)
        for path in (self.image, outside):
            with self.subTest(path=path):
                result = self.select([dict(self.record, executable=str(path))])
                self.assertNotEqual(result.returncode, 0)
                self.assertFalse(self.output.exists())

    def test_oversized_compiler_metadata_refuses_before_copy(self):
        self.decoy()
        result = self.select([dict(reason='compiler-message', message='x' * (4 << 20)), self.record])
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('compiler metadata exceeds its bound', result.stderr)
        self.assertFalse(self.output.exists())

    def test_a_directory_cannot_be_selected_as_the_executable(self):
        self.decoy()
        self.image.unlink()
        self.image.mkdir()
        result = self.select([self.record])
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(self.output.exists())

    def test_shell_requests_fresh_exact_core_metadata_without_running_the_suite(self):
        script = SCRIPT.read_text()
        command = 'cargo test --locked --manifest-path client/core/Cargo.toml --lib --no-run --message-format=json > "$CARGO_TARGET_DIR/windows-core-tests.jsonl"'
        self.assertIn(command, script)
        self.assertLess(script.index(command), script.index('python - "$CARGO_TARGET_DIR"'))
