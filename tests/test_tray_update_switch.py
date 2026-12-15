"""The updater's switch rules (packaging/desktop/update-installed.py): GUI kinds, drafts
roots, the rollback slot, the numbered Dev guard and the Qt settings check.
Fake HOME, fake bundles (com.example.zerus-switch-test) and a fake `defaults`;
nothing reaches an installed GUI, its LaunchAgent or a real settings domain."""
import errno
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import plistlib
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

from desktop_revoke_fixture import REVOCATION_CLI

ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location('update_installed', ROOT / 'packaging/desktop/update-installed.py')
updater = importlib.util.module_from_spec(spec)
spec.loader.exec_module(updater)
# The real ones, for the cases that fail them from inside.
BUILD_INFO = updater.build_info
GUI_PIDS = updater.gui_pids
QUIT_GUI = updater.quit_gui

TEST_ID = 'com.example.zerus-switch-test'
DEFAULTS = '''#!{python}
import pathlib, sys
domain = pathlib.Path({root!r}) / 'domain.plist'
assert sys.argv[1:] == ['export', 'com.hgdev.hgs-tray', '-'], sys.argv
if not domain.exists():
    sys.stderr.write('Domain com.hgdev.hgs-tray does not exist\\n')
    sys.exit(1)
sys.stdout.buffer.write(domain.read_bytes())
'''


class Fixture(unittest.TestCase):
    def setUp(self):
        self.root = Path(tempfile.mkdtemp(prefix='zts-')).resolve()
        self.addCleanup(shutil.rmtree, self.root, True)
        self.home = self.root / 'home'
        self.home.mkdir()
        rollback = self.home / '.local/share/hgs/desktop-previous'
        self.defaults = self.root / 'defaults'
        self.defaults.write_text(DEFAULTS.format(python=sys.executable, root=str(self.root)))
        self.defaults.chmod(0o755)
        self.lsregister = self.root / 'lsregister'
        self.lsregister.write_text(f'#!/bin/sh\necho "$@" >> {self.root}/lsregister.log\n')
        self.lsregister.chmod(0o755)
        for name, value in {'HOME': self.home, 'ROLLBACK': rollback,
                            'SETTINGS_SNAPSHOT': rollback / 'com.hgdev.hgs-tray.plist',
                            'SNAPSHOTS': self.home / '.local/state/hgs/desktop-update',
                            'LSREGISTER': self.lsregister, 'DEFAULTS': str(self.defaults)}.items():
            patcher = mock.patch.object(updater, name, value)
            patcher.start()
            self.addCleanup(patcher.stop)
        environment = mock.patch.dict(os.environ, {'XDG_CONFIG_HOME': str(self.home / '.config'),
                                                   'XDG_DATA_HOME': str(self.home / '.local/share'),
                                                   'TRAY_FIXTURE': str(self.root),
                                                   'HGS_DESKTOP_REVOKE_TIMEOUT': '1'})
        environment.start()
        self.addCleanup(environment.stop)
        revocation_cli = self.root / 'revocation-hgs'
        revocation_cli.write_text(REVOCATION_CLI.format(python=sys.executable))
        revocation_cli.chmod(0o755)
        patcher = mock.patch.object(updater, 'CLI', str(revocation_cli))
        patcher.start()
        self.addCleanup(patcher.stop)

    def bundle(self, name, kind, identifier=TEST_ID):
        app = self.root / 'bundles' / name / 'hgs-tray.app'
        if app.exists():
            return app
        info = {'CFBundleIdentifier': identifier, 'CFBundleExecutable': 'hgs-tray'}
        if kind == 'tauri':
            info['ZerusGUI'] = 'tauri'
        (app / 'Contents/MacOS').mkdir(parents=True)
        (app / 'Contents/Info.plist').write_bytes(plistlib.dumps(info))
        (app / 'Contents/MacOS/hgs-tray').write_text(name)
        return app

    def draft(self, root, name, text, blob=None):
        folder = root / name
        folder.mkdir(parents=True)
        attachments = []
        if blob is not None:
            digest = hashlib.sha256(blob).hexdigest()
            (folder / f'{digest}.bin').write_bytes(blob)
            attachments.append({'name': 'a.txt', 'mime': 'text/plain', 'reference': '[1]', 'sha256': digest, 'bytes': len(blob)})
        (folder / 'draft.json').write_text(json.dumps({'version': 1, 'key': name, 'text': text, 'attachments': attachments}))


class Switch(Fixture):
    def test_the_gui_kind_comes_from_the_info_plist(self):
        self.assertEqual(updater.gui_kind(updater.bundle_info(self.bundle('qt', 'qt'))), 'qt')
        self.assertEqual(updater.gui_kind(updater.bundle_info(self.bundle('client', 'tauri'))), 'tauri')
        self.assertEqual(updater.bundle_info(self.root / 'missing.app'), {})
        script = [sys.executable, str(ROOT / 'packaging/desktop/update-installed.py'), '--installed-gui']
        for path, kind in ((self.bundle('cli', 'tauri'), 'tauri'), (self.root / 'none.app', 'none')):
            result = subprocess.run(script + [str(path)], capture_output=True, text=True, timeout=30,
                                    env=dict(os.environ, HOME=str(self.home)))
            self.assertEqual((result.returncode, result.stdout.strip()), (0, kind), result.stderr)

    def test_the_client_drafts_root_follows_the_bundle_identifier(self):
        with mock.patch.object(updater, 'MAC', True):
            self.assertEqual(updater.client_drafts_root('com.hgdev.hgs-tray'),
                             self.home / 'Library/Application Support/com.hgdev.hgs-tray/drafts')
        with mock.patch.object(updater, 'MAC', False):
            self.assertEqual(updater.client_drafts_root('dev.zerus.next'),
                             self.home / '.local/share/dev.zerus.next/drafts')
        with mock.patch.object(updater, 'MAC', False), \
                mock.patch.object(updater, 'INSTALL_PREFIX', self.root / 'prefix'):
            self.assertEqual(updater.client_drafts_root('dev.zerus.next'),
                             self.root / 'prefix/share/dev.zerus.next/drafts')

    def test_each_client_root_joins_qt_once(self):
        qt = {'CFBundleIdentifier': 'com.hgdev.hgs-tray'}
        client = {'CFBundleIdentifier': 'com.hgdev.hgs-tray', 'ZerusGUI': 'tauri'}
        self.assertEqual([label for label, _ in updater.draft_roots(qt, qt)], ['qt'])
        self.assertEqual([label for label, _ in updater.draft_roots(qt, client, client)],
                         ['qt', 'client-com.hgdev.hgs-tray'])

    def test_snapshots_and_checks_cover_every_root(self):
        client = {'CFBundleIdentifier': TEST_ID, 'ZerusGUI': 'tauri'}
        roots = updater.draft_roots({}, client)
        qt_root, client_root = roots[0][1], roots[1][1]
        self.draft(qt_root, 'qt-draft', 'from Qt')
        self.draft(client_root, 'client-draft', 'from the client', blob=b'attachment')
        self.draft(client_root, 'empty', '')
        saved = self.root / 'saved'
        self.assertEqual(updater.snapshot(saved, roots), 3)
        self.assertEqual(saved.stat().st_mode & 0o777, 0o700)
        self.assertEqual((saved / f'client-{TEST_ID}/client-draft/draft.json').stat().st_mode & 0o777, 0o600)
        self.assertEqual(updater.changed_drafts(saved, roots), (updater.KeptDrafts(total=2, unsent=2), []))
        blob = next((client_root / 'client-draft').glob('*.bin'))
        blob.write_bytes(b'changed')
        shutil.rmtree(qt_root / 'qt-draft')
        preserved, problems = updater.changed_drafts(saved, roots)
        self.assertEqual(problems, ['qt-draft: missing', f'client-{TEST_ID} client-draft: attachment changed'])
        link = self.root / 'linked'
        (client_root / 'link').symlink_to(link)
        with self.assertRaisesRegex(updater.UpdateError, 'symbolic links'):
            updater.snapshot(self.root / 'again', roots)

    def test_the_report_tells_unsent_input_from_form_state_and_held_identities(self):
        # zerus-8iwj: an answered or submitted question form is saved form
        # state, not unsent input. A held delivery identity (`deferred_input`,
        # zerus-5wmh.66.4.4) is compared and counted on its own.
        client = {'CFBundleIdentifier': TEST_ID, 'ZerusGUI': 'tauri'}
        roots = updater.draft_roots({}, client)
        qt_root, client_root = roots[0][1], roots[1][1]
        held = {'version': 1, 'kind': 'send', 'request_id': '00000000-0000-4000-8000-000000000001'}

        def manifest(name, **fields):
            folder = client_root / name
            folder.mkdir(parents=True)
            body = {'version': 1, 'key': name, 'text': '', 'attachments': [], **fields}
            (folder / 'draft.json').write_text(json.dumps(body))

        def rewrite(name, change):
            path = client_root / name / 'draft.json'
            body = json.loads(path.read_text())
            change(body)
            path.write_text(json.dumps(body))

        self.draft(qt_root, 'typed', 'unsent text')
        self.draft(client_root, 'with-file', '', blob=b'attachment')
        manifest('answered', form_state={'answers': {'q': 'yes'}, 'answered': True})
        manifest('submitted', form_state={'answers': {'q': 'no'}, 'submitted': True})
        manifest('empty-form', form_state={})
        manifest('held-only', deferred_input=held)
        manifest('held-text', text='maybe sent', deferred_input=held)
        # Text with a form's fields is unsent input, counted once.
        manifest('text-and-form', text='typed', form_state={'title': 'a form'})
        # A present but null identity is compared, yet holds no identity.
        manifest('null-identity', deferred_input=None)
        saved = self.root / 'saved'
        updater.snapshot(saved, roots)
        self.assertEqual(updater.changed_drafts(saved, roots),
                         (updater.KeptDrafts(total=8, unsent=4, forms=2, held=2), []))
        # A changed answered form, a changed held identity and a lost
        # identity-only draft each block, as any changed draft does.
        rewrite('answered', lambda body: body['form_state'].update(answered=False))
        rewrite('held-text', lambda body: body['deferred_input'].update(
            request_id='00000000-0000-4000-8000-000000000002'))
        shutil.rmtree(client_root / 'held-only')
        kept, problems = updater.changed_drafts(saved, roots)
        self.assertEqual(problems, [f'client-{TEST_ID} answered: changed',
                                    f'client-{TEST_ID} held-only: missing',
                                    f'client-{TEST_ID} held-text: changed'])
        self.assertEqual(kept, updater.KeptDrafts(total=5, unsent=3, forms=1, held=0))

    def test_a_half_deleted_bundle_has_no_kind(self):
        half = self.bundle('half', 'qt')
        (half / 'Contents/Info.plist').unlink()
        self.assertIsNone(updater.bundle_kind(half))
        result = subprocess.run([sys.executable, str(ROOT / 'packaging/desktop/update-installed.py'), '--installed-gui', str(half)],
                                capture_output=True, text=True, timeout=30, env=dict(os.environ, HOME=str(self.home)))
        self.assertEqual((result.returncode, result.stdout.strip()), (0, 'none'), result.stderr)
        self.assertIsNone(updater.bundle_kind(self.root / 'missing.app'))
        self.assertEqual(updater.bundle_kind(self.bundle('client', 'tauri')), 'tauri')

    def test_a_numbered_dev_install_is_never_replaced_by_an_unnumbered_build(self):
        numbered = {'version': '0.47.0', 'devBuildNumber': 1413}
        refusal = updater.numbered_refusal(numbered, {'version': '0.47.0', 'devBuildNumber': 0})
        self.assertIn('Dev build 1413', refusal)
        self.assertIn(updater.DEV_GUARD, refusal)
        self.assertIsNone(updater.numbered_refusal(numbered, {'devBuildNumber': 1414}))
        self.assertIsNone(updater.numbered_refusal(numbered, {'devBuildNumber': 0, 'previewLabel': 'task-board'}))
        self.assertIsNone(updater.numbered_refusal(None, {'devBuildNumber': 0}))
        self.assertIsNone(updater.numbered_refusal({'devBuildNumber': 0}, {'devBuildNumber': 0}))

    def test_the_refusal_says_what_the_reference_says(self):
        # The coordinator's ruling: the same wording in docs/reference.md and the refusal.
        words = lambda text: ' '.join(text.replace('`', '').split())
        self.assertIn(words(updater.DEV_GUARD), words((ROOT / 'docs/reference.md').read_text()))

    def test_an_on_disk_install_asks_the_updater_first(self):
        installed, built = self.bundle('installed', 'qt'), self.bundle('built', 'qt')
        infos = {installed: {'version': '0.47.0', 'devBuildNumber': 1413}, built: {'version': '0.47.0', 'devBuildNumber': 0}}
        with mock.patch.object(updater, 'build_info', lambda path: infos[Path(path).resolve()]), \
                mock.patch.object(updater, 'installed_build_info', lambda path: infos[Path(path).resolve()]):
            with self.assertRaisesRegex(updater.UpdateError, 'Dev build 1413.*Nothing was replaced'):
                updater.check_replace(built, installed)
            infos[built] = {'version': '0.47.0', 'devBuildNumber': 0, 'previewLabel': 'task-board'}
            self.assertEqual(updater.check_replace(built, installed), 0)
            client = self.bundle('client', 'tauri')
            infos[client] = {'version': '0.47.0', 'devBuildNumber': 1414}
            with mock.patch.object(updater, 'MAC', True):
                with self.assertRaisesRegex(updater.UpdateError, 'needs the live update'):
                    updater.check_replace(client, installed)
                # The installer's guard before a live update: the switch itself is the updater's.
                self.assertEqual(updater.check_replace(client, installed, live=True), 0)
            self.assertEqual(updater.check_replace(built, self.root / 'missing.app'), 0, 'nothing installed yet')

    def test_macos_still_refuses_an_unknown_installed_kind(self):
        installed = self.bundle('half', 'qt')
        (installed / 'Contents/Info.plist').unlink()
        client = self.bundle('client', 'tauri')
        with mock.patch.object(updater, 'MAC', True), \
                mock.patch.object(updater, 'installed_build_info', return_value={}), \
                mock.patch.object(updater, 'build_info', return_value={'version': '0.47.0'}):
            with self.assertRaisesRegex(updater.UpdateError, 'needs the live update'):
                updater.check_replace(client, installed)

    def test_settings_changes_separate_qt_keys_from_cocoa_keys(self):
        before = {'attention.observed': b'{}', 'workspace.reduceMotion': False, 'NSStatusItem Preferred Position Item-0': 900.0}
        after = {'attention.observed': b'{"x":1}', 'NSStatusItem Preferred Position Item-0': 880.0,
                 'NSStatusItem Visible Item-0': True, 'surprise.key': 1, 'WebContinuousSpellCheckingEnabled': True}
        self.assertEqual(updater.settings_changes(before, after),
                         (['attention.observed', 'workspace.reduceMotion'], ['surprise.key'],
                          ['NSStatusItem Preferred Position Item-0', 'NSStatusItem Visible Item-0',
                           'WebContinuousSpellCheckingEnabled']))
        self.assertEqual(updater.settings_changes(before, dict(before)), ([], [], []))

    def test_the_switch_keeps_and_checks_qt_settings_through_defaults(self):
        domain = self.root / 'domain.plist'
        with self.assertRaisesRegex(updater.UpdateError, 'cannot read the com.hgdev.hgs-tray settings'):
            updater.save_settings_snapshot()
        domain.write_bytes(plistlib.dumps({'attention.observed': b'{}', 'NSWindow Frame main': 'x'}))
        updater.save_settings_snapshot()
        self.assertEqual(updater.SETTINGS_SNAPSHOT.stat().st_mode & 0o777, 0o600)
        self.assertEqual(updater.settings_report(), ([], []))
        domain.write_bytes(plistlib.dumps({'attention.observed': b'{}', 'NSWindow Frame main': 'y',
                                           'NSStatusItem Visible Item-0': True}))
        self.assertEqual(updater.settings_report(),
                         ([], ['Cocoa settings written since the switch: NSStatusItem Visible Item-0, NSWindow Frame main']))
        domain.write_bytes(plistlib.dumps({'attention.observed': b'{"changed":1}'}))
        problems, _ = updater.settings_report(before_qt=True)
        self.assertIn('Qt settings changed or missing: attention.observed', problems[0])
        self.assertIn(f'defaults import com.hgdev.hgs-tray {updater.SETTINGS_SNAPSHOT}', problems[1])


class GuiProcesses(unittest.TestCase):
    """The desktop service's `--desktop-notification-host` child runs the
    installed executable, but it is never a GUI copy (zerus-ov867)."""

    def test_macos_leaves_out_the_notification_host_by_its_exact_argument(self):
        installed = Path('/Users/example/Applications/hgs-tray.app')
        target = f'{installed}/Contents/MacOS/hgs-tray'
        listing = '\n'.join([f'12206 {installed}/Contents/MacOS/hgs', f'12214 {target}', f'73018 {target}',
                             f'73019 {target}', f'73020 {target}', f'500 /Users/example/Other.app/Contents/MacOS/hgs-tray'])
        arguments = {'12214': target, '73018': f'{target} --desktop-notification-host',
                     # Not the exact argument: the binary would start a GUI.
                     '73019': f'{target} --desktop-notification-hosts'}
        def ps(args, **kwargs):
            if args == ['ps', '-x', '-o', 'pid=,comm=']:
                return listing
            self.assertEqual(args[:4], ['ps', '-o', 'args=', '-p'])
            if args[4] not in arguments:
                # It exited after the listing.
                raise subprocess.CalledProcessError(1, args)
            return arguments[args[4]]
        with mock.patch.multiple(updater, MAC=True, run=ps):
            self.assertEqual(updater.gui_pids(installed), [12214, 73019])

    @unittest.skipUnless(sys.platform.startswith('linux'), 'reads /proc')
    def test_linux_leaves_out_a_notification_host_process(self):
        root = Path(tempfile.mkdtemp(prefix='zts-pids-')).resolve()
        self.addCleanup(shutil.rmtree, root, True)
        gui = root / 'hgs-tray'
        gui.write_text(f'#!{sys.executable}\nimport time\ntime.sleep(60)\n')
        gui.chmod(0o755)
        started = {}
        for name, args in {'gui': [], 'host': ['--desktop-notification-host']}.items():
            process = subprocess.Popen([gui, *args], stdin=subprocess.DEVNULL)
            self.addCleanup(process.wait)
            self.addCleanup(process.kill)
            started[name] = process.pid
        with mock.patch.object(updater, 'MAC', False):
            self.assertEqual(updater.gui_pids(gui), [started['gui']])


class QuitGui(Fixture):
    """How the running GUI is asked to quit on macOS (zerus-ov867): the quit
    event names the bundle ID, which the service's notification host shares."""

    def setUp(self):
        super().setUp()
        self.installed = self.root / 'Applications/hgs-tray.app'
        self.asked = []
        def run(args, **kwargs):
            self.asked.append(('event', args[0]))
            return ''
        stubs = {'MAC': True, 'run': run, 'gui_pids': lambda installed: [],
                 'alive': lambda pid: not self.asked}
        for name, value in stubs.items():
            patcher = mock.patch.object(updater, name, value)
            patcher.start()
            self.addCleanup(patcher.stop)

    def quit(self, image):
        with mock.patch.object(updater, 'running_image_matches', image), \
                mock.patch.object(updater.os, 'kill', lambda pid, number: self.asked.append((pid, number))):
            updater.quit_gui(12214, self.installed)
        return self.asked

    def test_the_installed_client_gets_sigterm_at_its_own_pid(self):
        shutil.copytree(self.bundle('client-1', 'tauri'), self.installed)
        self.assertEqual(self.quit(lambda pid, installed: pid == 12214), [(12214, updater.signal.SIGTERM)])

    def test_any_other_image_keeps_the_quit_event(self):
        def lsof_failed(pid, installed):
            raise subprocess.CalledProcessError(1, ['lsof'])
        for kind, image in (('tauri', lambda pid, installed: False), ('tauri', lsof_failed),
                            ('qt', lambda pid, installed: True)):
            with self.subTest(kind=kind, image=image):
                shutil.rmtree(self.installed, ignore_errors=True)
                shutil.copytree(self.bundle(kind, kind), self.installed)
                self.asked.clear()
                self.assertEqual(self.quit(image), [('event', 'osascript')])


class SlotAndRestore(Fixture):
    def setUp(self):
        super().setUp()
        self.installed = self.root / 'Applications/hgs-tray.app'
        self.slot = updater.ROLLBACK / 'hgs-tray.app'
        for name, value in {'MAC': True, 'run': lambda *a, **k: ''}.items():
            patcher = mock.patch.object(updater, name, value)
            patcher.start()
            self.addCleanup(patcher.stop)

    def stage_of(self, bundle):
        stage = self.root / 'Applications/.stage' / self.installed.name
        shutil.copytree(bundle, stage)
        return stage

    def text(self, bundle):
        return (bundle / 'Contents/MacOS/hgs-tray').read_text()

    def test_the_swap_sets_the_installed_gui_aside_and_never_touches_the_slot(self):
        shutil.copytree(self.bundle('client-1', 'tauri'), self.installed)
        shutil.copytree(self.bundle('qt', 'qt'), self.slot)
        aside = self.root / 'Applications/.update/previous/hgs-tray.app'
        updater.swap_in(self.stage_of(self.bundle('client-2', 'tauri')), self.installed, aside)
        self.assertEqual((self.text(self.installed), self.text(aside), self.text(self.slot)), ('client-2', 'client-1', 'qt'))
        self.assertEqual((self.root / 'lsregister.log').read_text().splitlines(), [f'-f {self.installed}', f'-u {aside}'])
        updater.put_back(self.installed, aside, self.root / 'Applications/.update/new/hgs-tray.app')
        self.assertEqual(self.text(self.installed), 'client-1', 'a failing new client brings back the client it replaced')

    def test_a_failed_swap_moves_the_replaced_gui_back(self):
        shutil.copytree(self.bundle('client-1', 'tauri'), self.installed)
        aside = self.root / 'Applications/.update/previous/hgs-tray.app'

        def codesign(*args, **kwargs):
            raise subprocess.CalledProcessError(1, ['codesign'])
        with mock.patch.object(updater, 'run', codesign), self.assertRaises(subprocess.CalledProcessError):
            updater.swap_in(self.stage_of(self.bundle('client-2', 'tauri')), self.installed, aside)
        self.assertEqual(self.text(self.installed), 'client-1')
        self.assertFalse(aside.exists())

    def test_the_slot_takes_the_replaced_gui_only_once_it_is_in_and_unregisters_it(self):
        shutil.copytree(self.bundle('qt-old', 'qt'), self.slot)
        previous = self.root / 'Applications/.update/previous/hgs-tray.app'
        shutil.copytree(self.bundle('qt', 'qt'), previous)
        updater.take_slot(previous, {})
        self.assertEqual(self.text(self.slot), 'qt')
        self.assertEqual([p.name for p in updater.ROLLBACK.iterdir()], ['hgs-tray.app'], 'no leftovers')
        self.assertIn(f'-u {self.slot}', (self.root / 'lsregister.log').read_text().splitlines())
        self.assertEqual(updater.ROLLBACK.stat().st_mode & 0o777, 0o700)

    def test_across_file_systems_the_original_goes_only_once_the_slot_holds_its_copy(self):
        shutil.copytree(self.bundle('qt-old', 'qt'), self.slot)
        previous = self.root / 'Applications/.update/previous/hgs-tray.app'
        shutil.copytree(self.bundle('qt', 'qt'), previous)
        rename = os.rename

        def across(source, target, *args, **kwargs):
            if Path(source) == previous:
                raise OSError(errno.EXDEV, 'Invalid cross-device link')
            return rename(source, target, *args, **kwargs)
        with mock.patch.object(updater.os, 'rename', across):
            updater.take_slot(previous, {})
        self.assertEqual(self.text(self.slot), 'qt')
        self.assertFalse(previous.exists())
        self.assertEqual([p.name for p in updater.ROLLBACK.iterdir()], ['hgs-tray.app'])

    def test_an_interrupted_slot_change_keeps_both_copies_and_says_where(self):
        # N3: at every rename, the slot keeps the old copy or holds the new one,
        # and the new one is never left where a later change would remove it.
        rename = os.rename
        for point in range(1, 4):
            with self.subTest(point=point):
                shutil.rmtree(updater.ROLLBACK, ignore_errors=True)
                shutil.rmtree(updater.ROLLBACK.parent / 'desktop-qt-legacy', ignore_errors=True)
                shutil.copytree(self.bundle('qt-old', 'qt'), self.slot)
                previous = self.root / 'Applications/.update/previous/hgs-tray.app'
                shutil.rmtree(previous.parent, ignore_errors=True)
                shutil.copytree(self.bundle('qt', 'qt'), previous)
                calls, lines = [], []

                def interrupted(source, target, *args, **kwargs):
                    calls.append(target)
                    if len(calls) == point:
                        raise KeyboardInterrupt
                    return rename(source, target, *args, **kwargs)
                with mock.patch.object(updater.os, 'rename', interrupted), \
                        mock.patch.object(updater, 'say', lines.append), self.assertRaises(KeyboardInterrupt):
                    updater.take_slot(previous, {})
                self.assertEqual(self.text(self.slot), 'qt-old')
                [kept] = [path for path in (previous, *updater.ROLLBACK.glob('.incoming-*/hgs-tray.app')) if path.exists()]
                self.assertEqual(self.text(kept), 'qt')
                if kept == previous:
                    self.assertNotIn(str(previous), lines[-1], 'keep_aside will rename this path')
                    self.assertIn('remains with this update for recovery', lines[-1])
                else:
                    self.assertIn(str(kept), lines[-1])


class Flow(Fixture):
    """update() with MAC=True on any host: processes, launchd and codesign are
    stubbed, so the slot, the restore and the settings checks run as on a Mac."""

    def setUp(self):
        super().setUp()
        self.installed = self.root / 'Applications/hgs-tray.app'
        self.slot = updater.ROLLBACK / 'hgs-tray.app'
        # A GUI runs as `pid` while `running`: quitting stops it, a start runs pid 200.
        self.running = True
        self.pid = 100
        # wait_started answers, in order; 200 once they run out.
        self.starts = []
        self.events = []
        # What Qt or the client writes into the settings domain when it starts.
        self.on_start = None
        self.lines = []
        stubs = {
            'say': self.lines.append,
            'MAC': True,
            'run': lambda *a, **k: '',
            'build_info': self.build_info,
            'gui_pids': lambda installed: [self.pid] if self.running else [],
            'quit_gui': self.quit_gui,
            'socket_path': lambda pid: None,
            'native': dict,
            'start': self.start,
            'wait_started': lambda installed, path, old: self.starts.pop(0) if self.starts else 200,
            'stop_started': lambda installed: setattr(self, 'running', False),
            'running_image_matches': lambda pid, installed: True,
            'provenance': lambda *a: None,
        }
        for name, value in stubs.items():
            patcher = mock.patch.object(updater, name, value)
            patcher.start()
            self.addCleanup(patcher.stop)

    def start(self, installed):
        self.events.append(('start', self.variant(installed)))
        self.running, self.pid = True, 200
        if self.on_start:
            self.on_start()

    def quit_gui(self, pid, installed):
        self.events.append('quit')
        self.running = False

    def build_info(self, path):
        try:
            variant = self.variant(path)
        except OSError as error:
            raise updater.UpdateError(f'{path} does not report its build identity: {error}') from None
        return {'version': '0.47.0', 'versionName': variant, 'devBuildNumber': 1413}

    def variant(self, path):
        return (Path(path) / 'Contents/MacOS/hgs-tray').read_text()

    def install(self, name, kind, path):
        shutil.copytree(self.bundle(name, kind), path)

    def domain(self, values):
        (self.root / 'domain.plist').write_bytes(plistlib.dumps(values))


class UpdateFlow(Flow):
    def test_stopped_pair_refresh_is_complete_before_opt_in_update_returns(self):
        self.install('client-1', 'tauri', self.installed)
        self.running = False
        def refresh(installed):
            self.events.append(('desktop-ready', self.variant(installed)))
            self.assertFalse(self.running)
        with mock.patch.object(updater, 'REFRESH_MAC_DESKTOP', self.root / 'runner-hgs'), \
                mock.patch.object(updater, 'refresh_mac_desktop', side_effect=refresh):
            self.assertEqual(updater.update(self.bundle('client-2', 'tauri'), self.installed), 0)
        self.assertEqual(self.events, [('desktop-ready', 'client-2')])
        self.assertFalse(self.running, 'the source installer owns the later first GUI load')

    def test_the_service_notification_host_never_counts_as_a_second_gui(self):
        # zerus-ov867: GUI 100 and the desktop service's host, both from the installed image.
        self.install('client-1', 'tauri', self.installed)
        target = str(updater.executable(self.installed))
        def ps(args, **kwargs):
            if args == ['ps', '-x', '-o', 'pid=,comm=']:
                listed = [f'{self.pid} {target}'] if self.running else []
                return '\n'.join(listed + [f'12206 {self.installed}/Contents/MacOS/hgs', f'73018 {target}'])
            if args[:4] == ['ps', '-o', 'args=', '-p']:
                return target + ' --desktop-notification-host' * (args[4] == '73018')
            return ''
        with mock.patch.multiple(updater, gui_pids=GUI_PIDS, run=ps):
            self.assertEqual(updater.update(self.bundle('client-2', 'tauri'), self.installed), 0)
        self.assertEqual(self.events, ['quit', ('start', 'client-2')])
        self.assertTrue(self.running, 'the new GUI keeps running')
        self.assertEqual((self.variant(self.installed), self.variant(self.slot)), ('client-2', 'client-1'))

    def test_a_failed_quit_event_reports_its_reason_and_replaces_nothing(self):
        self.install('client-1', 'tauri', self.installed)
        reason = 'execution error: a synthetic osascript failure (-1)'
        command = ['osascript', '-e', f'ignoring application responses\ntell application id "{updater.LABEL}" to quit\nend ignoring']
        failure = subprocess.CalledProcessError(1, command, output='', stderr=reason + '\n')
        def run(args, **kwargs):
            if args[0] == 'osascript':
                self.assertEqual(args, command)
                raise failure
            return ''
        errors = io.StringIO()
        argv = ['update-installed.py', str(self.bundle('client-2', 'tauri')), str(self.installed)]
        with mock.patch.multiple(updater, run=run, quit_gui=QUIT_GUI, running_image_matches=lambda pid, installed: False), \
                mock.patch.object(sys, 'argv', argv), mock.patch.object(sys, 'stderr', errors):
            self.assertEqual(updater.main(), 1)
        self.assertEqual(errors.getvalue(),
                         f'hgs-tray update failed: {str(failure).removesuffix(".")}: {reason}\n')
        self.assertEqual(self.variant(self.installed), 'client-1')
        self.assertFalse(self.slot.exists())
        self.assertEqual(self.events, [])
        self.assertTrue(self.running)

    def test_stopped_pair_refresh_failure_cannot_report_success_or_start_gui(self):
        self.running = False
        with mock.patch.object(updater, 'REFRESH_MAC_DESKTOP', self.root / 'runner-hgs'), \
                mock.patch.object(updater, 'refresh_mac_desktop', side_effect=updater.UpdateError('private desktop unavailable')):
            with self.assertRaisesRegex(updater.UpdateError, 'private desktop unavailable'):
                updater.update(self.bundle('client-1', 'tauri'), self.installed)
        self.assertEqual(self.events, [])
        self.assertFalse(self.running)

    def test_a_client_that_does_not_start_brings_back_the_client_it_replaced(self):
        self.install('client-1', 'tauri', self.installed)
        self.install('qt', 'qt', self.slot)
        self.starts = [None]
        with self.assertRaisesRegex(updater.UpdateError, 'did not start; the previous GUI was restored'):
            updater.update(self.bundle('client-2', 'tauri'), self.installed)
        self.assertEqual(self.variant(self.installed), 'client-1', 'the replaced client, not the Qt copy')
        self.assertEqual(self.variant(self.slot), 'qt', 'Qt stays the rollback copy')

    def test_a_rollback_that_does_not_start_keeps_the_qt_copy(self):
        self.install('client', 'tauri', self.installed)
        self.install('qt', 'qt', self.slot)
        self.starts = [None]
        with self.assertRaisesRegex(updater.UpdateError, 'did not start; the previous GUI was restored'):
            updater.roll_back_installed(self.installed)
        self.assertEqual((self.variant(self.installed), self.variant(self.slot)), ('client', 'qt'))

    def test_a_rollback_takes_the_slot_only_once_qt_runs(self):
        self.install('client', 'tauri', self.installed)
        self.install('qt', 'qt', self.slot)
        self.assertEqual(updater.roll_back_installed(self.installed), 0)
        self.assertEqual((self.variant(self.installed), self.variant(self.slot)), ('qt', 'client'))
        self.assertEqual(updater.ROLLBACK.stat().st_mode & 0o777, 0o700)
        self.assertIn(f'-u {self.slot}', (self.root / 'lsregister.log').read_text().splitlines())

    def test_an_interrupted_rollback_keeps_the_qt_copy_and_the_client(self):
        self.install('client', 'tauri', self.installed)
        self.install('qt', 'qt', self.slot)
        self.running = False
        rename = os.rename

        def interrupted(source, target, *args, **kwargs):
            if Path(target) == self.installed and Path(source).parent.name.startswith('.hgs-tray-update-'):
                raise KeyboardInterrupt
            return rename(source, target, *args, **kwargs)

        with mock.patch.object(updater.os, 'rename', interrupted), self.assertRaises(KeyboardInterrupt):
            updater.roll_back_installed(self.installed)
        self.assertEqual((self.variant(self.installed), self.variant(self.slot)), ('client', 'qt'))
        self.assertEqual(list(self.installed.parent.glob('.hgs-tray-update-*')), [])

    def test_an_install_over_nothing_leaves_the_slot_alone(self):
        self.install('qt', 'qt', self.slot)
        self.running = False
        self.assertEqual(updater.update(self.bundle('client', 'tauri'), self.installed), 0)
        self.assertEqual((self.variant(self.installed), self.variant(self.slot)), ('client', 'qt'))

    def test_leaving_the_client_for_qt_checks_settings_before_qt_starts(self):
        updater.ROLLBACK.mkdir(parents=True)
        updater.SETTINGS_SNAPSHOT.write_bytes(plistlib.dumps({'attention.observed': b'{}'}))
        for how, self.running in (('rollback', True), ('install', True), ('rollback', False), ('install', False)):
            with self.subTest(how=how, running=self.running):
                shutil.rmtree(self.installed, ignore_errors=True)
                shutil.rmtree(self.slot, ignore_errors=True)
                shutil.rmtree(updater.ROLLBACK.parent / 'desktop-qt-legacy', ignore_errors=True)
                self.install('client', 'tauri', self.installed)
                self.install('qt', 'qt', self.slot)
                # The client changed a Qt key; Qt rewrites it as soon as it starts.
                self.domain({'attention.observed': b'{"client":1}'})
                self.on_start = lambda: self.domain({'attention.observed': b'{}'})
                outcome = 'the new GUI runs, but ' if self.running else 'the new GUI is installed, but '
                with self.assertRaisesRegex(updater.UpdateError, outcome + 'Qt settings changed or missing: attention.observed') as raised:
                    if how == 'rollback':
                        updater.roll_back_installed(self.installed)
                    else:
                        updater.update(self.bundle('qt-new', 'qt'), self.installed)
                self.assertIn('defaults import com.hgdev.hgs-tray', str(raised.exception))
                self.assertEqual(self.variant(self.installed), 'qt' if how == 'rollback' else 'qt-new')

    def test_a_switch_to_the_client_checks_settings_once_it_runs(self):
        self.install('qt', 'qt', self.installed)
        self.domain({'attention.observed': b'{}'})
        # The client writes a Qt key after it starts: the switch-time copy shows it.
        self.on_start = lambda: self.domain({'attention.observed': b'{"client":1}'})
        with self.assertRaisesRegex(updater.UpdateError, 'Qt settings changed or missing: attention.observed') as raised:
            updater.update(self.bundle('client', 'tauri'), self.installed)
        self.assertNotIn('defaults import', str(raised.exception), 'no restore line while the client runs')
        self.assertTrue(updater.SETTINGS_SNAPSHOT.exists())

    def test_qt_may_write_its_settings_once_it_runs_again(self):
        updater.ROLLBACK.mkdir(parents=True)
        updater.SETTINGS_SNAPSHOT.write_bytes(plistlib.dumps({'attention.observed': b'{}'}))
        self.install('client', 'tauri', self.installed)
        self.install('qt', 'qt', self.slot)
        self.domain({'attention.observed': b'{}'})
        self.on_start = lambda: self.domain({'attention.observed': b'{"qt":1}'})
        self.assertEqual(updater.roll_back_installed(self.installed), 0)

    def test_a_stopped_rollback_takes_the_slot_once_qt_reports_itself(self):
        # Nothing starts Qt: its signature and its own --build-info verify it.
        self.install('client', 'tauri', self.installed)
        self.install('qt', 'qt', self.slot)
        self.running = False
        asked = []
        build_info = updater.build_info

        def reported(path):
            asked.append(Path(path))
            return build_info(path)
        with mock.patch.object(updater, 'build_info', reported):
            self.assertEqual(updater.roll_back_installed(self.installed), 0)
        self.assertEqual(asked[-1], self.installed)
        self.assertEqual((self.variant(self.installed), self.variant(self.slot)), ('qt', 'client'))
        self.assertEqual(self.events, [])
        self.assertEqual(list(self.installed.parent.glob('.hgs-tray-*')), [])

    def test_a_stopped_install_that_reports_another_build_is_undone(self):
        self.install('client-1', 'tauri', self.installed)
        self.install('qt', 'qt', self.slot)
        self.running = False
        build_info = updater.build_info

        def reported(path):
            info = build_info(path)
            return dict(info, versionName='other') if Path(path) == self.installed and info['versionName'] == 'client-2' else info
        with mock.patch.object(updater, 'build_info', reported), \
                self.assertRaisesRegex(updater.UpdateError, 'reports another build identity; the previous GUI was restored'):
            updater.update(self.bundle('client-2', 'tauri'), self.installed)
        self.assertEqual((self.variant(self.installed), self.variant(self.slot)), ('client-1', 'qt'))
        self.assertIn(f'{self.installed} keeps the previous GUI', self.lines[-1])

    def test_copies_kept_by_earlier_updates_are_listed_and_never_removed(self):
        self.install('client-1', 'tauri', self.installed)
        self.install('qt', 'qt', self.slot)
        kept = self.installed.parent / '.hgs-tray-kept-earlier/previous/hgs-tray.app'
        incoming = updater.ROLLBACK / '.incoming-earlier/hgs-tray.app'
        self.install('client-0', 'tauri', kept)
        self.install('client-00', 'tauri', incoming)
        (updater.ROLLBACK / '.replaced-empty').mkdir()
        self.assertEqual(updater.update(self.bundle('client-2', 'tauri'), self.installed), 0)
        [listed] = [line for line in self.lines if line.startswith('earlier updates kept these copies')]
        self.assertIn(str(kept.parents[1]), listed)
        self.assertIn(str(incoming.parent), listed)
        self.assertNotIn('.replaced-empty', listed, 'an empty folder holds nothing to recover')
        self.assertEqual((self.variant(kept), self.variant(incoming)), ('client-0', 'client-00'))

    def test_a_partial_qt_never_takes_the_slot(self):
        # An interrupted rm -rf / cp -R left Qt's Info.plist without its executable.
        for self.running in (True, False):
            with self.subTest(running=self.running):
                shutil.rmtree(self.installed.parent, ignore_errors=True)
                shutil.rmtree(updater.ROLLBACK, ignore_errors=True)
                shutil.rmtree(updater.ROLLBACK.parent / 'desktop-qt-legacy', ignore_errors=True)
                self.install('qt-partial', 'qt', self.installed)
                (self.installed / 'Contents/MacOS/hgs-tray').unlink()
                self.install('qt-old', 'qt', self.slot)
                self.domain({'attention.observed': b'{}'})
                self.assertEqual(updater.update(self.bundle('client', 'tauri'), self.installed), 0)
                self.assertEqual((self.variant(self.installed), self.variant(self.slot)), ('client', 'qt-old'))
                self.assertIn('the replaced bundle could not be verified as complete', self.lines[-2])
                self.assertTrue(list(self.installed.parent.glob('.hgs-tray-kept-*/previous/hgs-tray.app')))

    def test_two_next_updates_keep_the_last_next_rollback_and_the_first_qt_image(self):
        self.install('qt', 'qt', self.installed)
        self.domain({'attention.observed': b'{}'})
        self.assertEqual(updater.update(self.bundle('client-1', 'tauri'), self.installed), 0)
        self.assertEqual(updater.update(self.bundle('client-2', 'tauri'), self.installed), 0)
        [legacy] = (updater.ROLLBACK.parent / 'desktop-qt-legacy').glob('qt-*/hgs-tray.app')
        retained = (legacy / 'Contents/MacOS/hgs-tray').read_bytes()
        self.assertEqual((self.variant(self.slot), self.variant(legacy)), ('client-1', 'qt'))
        self.assertEqual(updater.update(self.bundle('client-3', 'tauri'), self.installed), 0)
        self.assertEqual(self.variant(self.slot), 'client-2')
        self.assertEqual(updater.roll_back_installed(self.installed), 0)
        self.assertEqual((self.variant(self.installed), self.variant(self.slot)), ('client-2', 'client-3'))
        self.assertEqual((legacy / 'Contents/MacOS/hgs-tray').read_bytes(), retained)
        self.assertTrue(updater.SETTINGS_SNAPSHOT.is_file())

    def test_each_older_qt_gets_a_unique_archive_without_losing_post_update_checks(self):
        self.install('qt', 'qt', self.installed)
        self.install('qt-old', 'qt', self.slot)
        self.domain({'attention.observed': b'{}'})
        with mock.patch.object(updater, 'provenance') as provenance, \
                mock.patch.object(updater, 'changed_drafts', wraps=updater.changed_drafts) as drafts:
            self.assertEqual(updater.update(self.bundle('client-1', 'tauri'), self.installed), 0)
            self.assertEqual(updater.update(self.bundle('client-2', 'tauri'), self.installed), 0)
            self.assertEqual(provenance.call_count, 2)
            self.assertEqual(drafts.call_count, 2)
        images = list((updater.ROLLBACK.parent / 'desktop-qt-legacy').glob('qt-*/hgs-tray.app'))
        self.assertEqual({self.variant(p) for p in images}, {'qt', 'qt-old'})
        self.assertEqual(len(images), 2)
        self.assertEqual(self.variant(self.slot), 'client-1')

    def test_legacy_move_errors_are_nonfatal_named_retention_and_main_has_no_traceback(self):
        for code, after in ((errno.EXDEV, False), (errno.EACCES, False), (errno.EIO, True)):
            with self.subTest(code=code, after=after):
                for path in (self.installed.parent, updater.ROLLBACK, updater.ROLLBACK.parent / 'desktop-qt-legacy'):
                    shutil.rmtree(path, ignore_errors=True)
                self.install('client-1', 'tauri', self.installed)
                self.install('qt', 'qt', self.slot)
                rename = updater.os.rename
                def fail_legacy(source, target):
                    if Path(target).parent.parent.name == 'desktop-qt-legacy':
                        if after:
                            rename(source, target)
                        raise OSError(code, 'fixture legacy move')
                    return rename(source, target)
                errors = io.StringIO()
                argv = ['update-installed.py', str(self.bundle('client-2', 'tauri')), str(self.installed)]
                with mock.patch.object(updater.os, 'rename', fail_legacy), \
                        mock.patch.object(updater, 'provenance') as provenance, \
                        mock.patch.object(updater, 'changed_drafts', wraps=updater.changed_drafts) as drafts, \
                        mock.patch.object(sys, 'argv', argv), mock.patch('sys.stderr', errors):
                    self.assertEqual(updater.main(), 0)
                provenance.assert_called_once()
                drafts.assert_called_once()
                self.assertEqual((self.variant(self.installed), self.variant(self.slot)), ('client-2', 'client-1'))
                candidates = list(updater.ROLLBACK.glob('.replaced-*/hgs-tray.app')) + \
                    list((updater.ROLLBACK.parent / 'desktop-qt-legacy').glob('qt-*/hgs-tray.app'))
                [kept] = candidates
                self.assertEqual(self.variant(kept), 'qt')
                self.assertIn(str(kept), '\n'.join(self.lines))
                self.assertNotIn('Traceback', errors.getvalue())
                self.assertTrue(any('the verified Next update continues' in line for line in self.lines))

    def test_a_partial_qt_in_the_slot_keeps_the_replaced_client(self):
        # main's replace() put any installed bundle into the slot, so a partial Qt can sit there.
        for self.running in (True, False):
            with self.subTest(running=self.running):
                shutil.rmtree(self.installed.parent, ignore_errors=True)
                shutil.rmtree(updater.ROLLBACK, ignore_errors=True)
                shutil.rmtree(updater.ROLLBACK.parent / 'desktop-qt-legacy', ignore_errors=True)
                self.install('client-1', 'tauri', self.installed)
                self.install('qt-partial', 'qt', self.slot)
                (self.slot / 'Contents/MacOS/hgs-tray').unlink()
                self.assertEqual(updater.update(self.bundle('client-2', 'tauri'), self.installed), 0)
                self.assertEqual(self.variant(self.installed), 'client-2')
                self.assertEqual(self.variant(self.slot), 'client-1')
                [kept] = (updater.ROLLBACK.parent / 'desktop-qt-legacy').glob('qt-*/hgs-tray.app')
                self.assertEqual(updater.bundle_info(kept)['CFBundleIdentifier'], TEST_ID)
                self.assertFalse((kept / 'Contents/MacOS/hgs-tray').exists())
                self.assertNotIn('the Qt GUI stays the rollback copy', ' '.join(self.lines))

    def test_every_codesign_is_bounded_and_a_timeout_means_unverified(self):
        calls = []

        def run(args, **kwargs):
            calls.append((str(args[0]), kwargs.get('timeout')))
            return ''
        self.install('qt', 'qt', self.installed)
        self.domain({'attention.observed': b'{}'})
        with mock.patch.object(updater, 'run', run):
            self.assertEqual(updater.update(self.bundle('client', 'tauri'), self.installed), 0)
        signatures = [timeout for name, timeout in calls if name == 'codesign']
        self.assertEqual(len(signatures), 4, 'the build, the stage, the installed copy and the replaced one')
        self.assertEqual(set(signatures), {updater.CODESIGN_SECONDS})

        def hangs(args, **kwargs):
            raise subprocess.TimeoutExpired(args, kwargs.get('timeout'))
        with mock.patch.object(updater, 'run', hangs):
            self.assertFalse(updater.complete_bundle(self.bundle('qt', 'qt')))

    def test_an_interrupted_cross_filesystem_copy_names_only_the_final_recovery_path(self):
        self.install('qt', 'qt', self.installed)
        self.install('qt-old', 'qt', self.slot)
        self.domain({'attention.observed': b'{}'})
        rename, copytree = os.rename, shutil.copytree

        def across(source, target, *args, **kwargs):
            if Path(source).parent.name == 'previous':
                raise OSError(errno.EXDEV, 'Invalid cross-device link')
            return rename(source, target, *args, **kwargs)

        def partial(source, target, *args, **kwargs):
            copied = copytree(source, target, *args, **kwargs)
            if Path(target).parent.name.startswith('.incoming-'):
                (Path(target) / 'Contents/MacOS/hgs-tray').unlink()
                raise KeyboardInterrupt
            return copied

        with mock.patch.object(updater.os, 'rename', across), mock.patch.object(updater.shutil, 'copytree', partial), \
                self.assertRaises(KeyboardInterrupt):
            updater.update(self.bundle('client', 'tauri'), self.installed)
        [kept] = self.installed.parent.glob('.hgs-tray-kept-*/previous/hgs-tray.app')
        [incoming] = updater.ROLLBACK.glob('.incoming-*/hgs-tray.app')
        self.assertEqual((self.variant(self.installed), self.variant(self.slot), self.variant(kept)),
                         ('client', 'qt-old', 'qt'))
        self.assertFalse((incoming / 'Contents/MacOS/hgs-tray').exists())
        [interrupted] = [line for line in self.lines if 'did not change;' in line]
        self.assertNotIn('the replaced GUI is kept in', interrupted)
        self.assertNotIn('/previous/', interrupted, 'the old update folder has been renamed')
        self.assertIn('may be partial', interrupted)
        self.assertIn(str(kept), self.lines[-1], 'the final recovery line names the complete copy')

    def test_a_signature_check_failure_does_not_describe_a_complete_bundle_as_incomplete(self):
        for running in (True, False):
            for target in ('previous', 'slot'):
                for fault in (subprocess.TimeoutExpired, subprocess.CalledProcessError):
                    with self.subTest(running=running, target=target, fault=fault.__name__):
                        shutil.rmtree(self.installed.parent, ignore_errors=True)
                        shutil.rmtree(updater.ROLLBACK, ignore_errors=True)
                        shutil.rmtree(updater.ROLLBACK.parent / 'desktop-qt-legacy', ignore_errors=True)
                        self.lines.clear()
                        self.running = running
                        self.install('client-1', 'tauri', self.installed)
                        self.install('qt', 'qt', self.slot)

                        def codesign(args, **kwargs):
                            path = Path(args[-1])
                            if (target == 'slot' and path == self.slot) or (target == 'previous' and path.parent.name == 'previous'):
                                if fault is subprocess.TimeoutExpired:
                                    raise fault(args, kwargs.get('timeout'))
                                raise fault(1, args)
                            return ''

                        with mock.patch.object(updater, 'run', codesign):
                            self.assertEqual(updater.update(self.bundle('client-2', 'tauri'), self.installed), 0)
                        if target == 'slot':
                            self.assertEqual(self.variant(self.slot), 'client-1')
                            [kept_qt] = (updater.ROLLBACK.parent / 'desktop-qt-legacy').glob('qt-*/hgs-tray.app')
                            self.assertEqual(self.variant(kept_qt), 'qt')
                            continue
                        [kept] = self.installed.parent.glob('.hgs-tray-kept-*/previous/hgs-tray.app')
                        self.assertEqual((self.variant(kept), self.variant(self.slot)), ('client-1', 'qt'))
                        output = '\n'.join(self.lines)
                        self.assertIn('could not be verified as complete', output)
                        self.assertNotIn('is incomplete', output)

    def test_main_reports_codesign_failures_on_the_build_stage_and_stopped_swap(self):
        for point in (1, 2, 3):
            for fault in (subprocess.TimeoutExpired, subprocess.CalledProcessError):
                with self.subTest(point=point, fault=fault.__name__):
                    shutil.rmtree(self.installed.parent, ignore_errors=True)
                    shutil.rmtree(updater.ROLLBACK, ignore_errors=True)
                    shutil.rmtree(updater.ROLLBACK.parent / 'desktop-qt-legacy', ignore_errors=True)
                    self.lines.clear()
                    self.running = False
                    self.install('client-1', 'tauri', self.installed)
                    self.install('qt', 'qt', self.slot)
                    calls = []

                    def codesign(args, **kwargs):
                        calls.append(args)
                        if len(calls) == point:
                            if fault is subprocess.TimeoutExpired:
                                raise fault(args, kwargs.get('timeout'))
                            raise fault(1, args)
                        return ''

                    errors = io.StringIO()
                    argv = ['update-installed.py', str(self.bundle('client-2', 'tauri')), str(self.installed)]
                    with mock.patch.object(updater, 'run', codesign), mock.patch.object(sys, 'argv', argv), \
                            mock.patch.object(sys, 'stderr', errors):
                        self.assertEqual(updater.main(), 1)
                    self.assertEqual((self.variant(self.installed), self.variant(self.slot)), ('client-1', 'qt'))
                    self.assertIn('hgs-tray update failed:', errors.getvalue())
                    self.assertNotIn('Traceback', errors.getvalue())
                    self.assertIn(f'{self.installed} keeps the previous GUI', self.lines[-1])
                    self.assertEqual(list(self.installed.parent.glob('.hgs-tray-*')), [])

    def test_an_interrupted_removal_across_file_systems_says_the_copy_may_be_partial(self):
        self.install('qt', 'qt', self.installed)
        self.domain({'attention.observed': b'{}'})
        rename, remove = os.rename, updater.remove

        def across(source, target, *args, **kwargs):
            if Path(source).parent.name == 'previous':
                raise OSError(errno.EXDEV, 'Invalid cross-device link')
            return rename(source, target, *args, **kwargs)

        def interrupted(path):
            if Path(path).parent.name == 'previous':
                (Path(path) / 'Contents/MacOS/hgs-tray').unlink()
                raise KeyboardInterrupt
            return remove(path)
        with mock.patch.object(updater.os, 'rename', across), mock.patch.object(updater, 'remove', interrupted), \
                self.assertRaises(KeyboardInterrupt):
            updater.update(self.bundle('client', 'tauri'), self.installed)
        self.assertEqual(self.variant(self.slot), 'qt', 'the slot holds the complete copy')
        self.assertIn('may be partial; the new GUI was verified, so delete it rather than putting it back', self.lines[-1])

    def test_a_bundle_whose_signature_fails_never_takes_the_slot(self):
        self.install('qt-tampered', 'qt', self.installed)
        self.install('qt-old', 'qt', self.slot)
        self.domain({'attention.observed': b'{}'})

        def codesign(args, **kwargs):
            if 'previous' in Path(args[-1]).parts:
                raise subprocess.CalledProcessError(1, args)
            return ''
        with mock.patch.object(updater, 'run', codesign):
            self.assertEqual(updater.update(self.bundle('client', 'tauri'), self.installed), 0)
        self.assertEqual((self.variant(self.installed), self.variant(self.slot)), ('client', 'qt-old'))

    def test_a_gui_started_during_a_stopped_update_keeps_its_bundle(self):
        self.install('client-1', 'tauri', self.installed)
        self.install('qt', 'qt', self.slot)
        self.running = False
        # Opened before the swap: nothing is replaced.
        pids = iter([[], [100]])
        with mock.patch.object(updater, 'gui_pids', lambda installed: next(pids, [])), \
                self.assertRaisesRegex(updater.UpdateError, 'Zerus started during the update; nothing was replaced'):
            updater.update(self.bundle('client-2', 'tauri'), self.installed)
        self.assertEqual((self.variant(self.installed), self.variant(self.slot)), ('client-1', 'qt'))
        self.assertEqual(list(self.installed.parent.glob('.hgs-tray-*')), [])
        # Opened after the swap, from the replaced copy: it is kept.
        swap_in = updater.swap_in

        def swap(stage, installed, aside):
            swap_in(stage, installed, aside)
            self.running = True
        with mock.patch.object(updater, 'swap_in', swap), \
                self.assertRaisesRegex(updater.UpdateError, 'Zerus started during the update; the replaced GUI was kept'):
            updater.update(self.bundle('client-2', 'tauri'), self.installed)
        [kept] = self.installed.parent.glob('.hgs-tray-kept-*/previous/hgs-tray.app')
        self.assertEqual((self.variant(self.installed), self.variant(kept), self.variant(self.slot)),
                         ('client-2', 'client-1', 'qt'))
        self.assertIn(f'the replaced GUI is kept in {kept}', self.lines[-1])

    def test_another_process_or_another_image_keeps_the_replaced_gui(self):
        for case in ('another pid', 'another image'):
            with self.subTest(case=case):
                shutil.rmtree(self.installed.parent, ignore_errors=True)
                shutil.rmtree(updater.ROLLBACK, ignore_errors=True)
                shutil.rmtree(updater.ROLLBACK.parent / 'desktop-qt-legacy', ignore_errors=True)
                self.install('client-1', 'tauri', self.installed)
                self.install('qt', 'qt', self.slot)
                self.running, self.pid = True, 100
                # A second copy shows up next to the new one (pid 200).
                stubs = ({'gui_pids': lambda installed: ([self.pid] + [300] * (self.pid == 200)) if self.running else []}
                         if case == 'another pid'
                         else {'running_image_matches': lambda pid, installed: False})
                with mock.patch.multiple(updater, **stubs), \
                        self.assertRaisesRegex(updater.UpdateError, 'the replaced GUI was kept'):
                    updater.update(self.bundle('client-2', 'tauri'), self.installed)
                [kept] = self.installed.parent.glob('.hgs-tray-kept-*/previous/hgs-tray.app')
                self.assertEqual((self.variant(self.installed), self.variant(kept), self.variant(self.slot)),
                                 ('client-2', 'client-1', 'qt'))

    def test_an_interrupted_removal_says_the_copy_may_be_partial(self):
        self.install('client-1', 'tauri', self.installed)
        self.install('qt', 'qt', self.slot)

        def interrupted(path):
            (path / 'Contents/MacOS/hgs-tray').unlink()
            raise KeyboardInterrupt
        original_rename = updater.os.rename
        def cross_device(source, destination):
            if Path(source).parent.name == 'previous' and Path(destination).parent.name.startswith('.incoming-'):
                raise OSError(errno.EXDEV, 'fixture cross-device move')
            return original_rename(source, destination)
        with mock.patch.object(updater.os, 'rename', cross_device), \
                mock.patch.object(updater, 'remove', interrupted), self.assertRaises(KeyboardInterrupt):
            updater.update(self.bundle('client-2', 'tauri'), self.installed)
        self.assertIn('may be partial; the new GUI was verified, so delete it rather than putting it back', self.lines[-1])
        self.assertNotIn('to put it back, quit Zerus and move it', self.lines[-1])

    def test_an_update_interrupted_twice_keeps_its_copies(self):
        # The new GUI cannot move in and the old one cannot move back: the
        # update's folder is all that is left, so it stays.
        self.install('client-1', 'tauri', self.installed)
        self.install('qt', 'qt', self.slot)
        self.running = False
        rename = os.rename

        def interrupted(source, target, *args, **kwargs):
            if Path(target) == self.installed:
                raise KeyboardInterrupt
            return rename(source, target, *args, **kwargs)

        with mock.patch.object(updater.os, 'rename', interrupted), self.assertRaises(KeyboardInterrupt):
            updater.update(self.bundle('client-2', 'tauri'), self.installed)
        self.assertFalse(self.installed.exists())
        [folder] = self.installed.parent.glob('.hgs-tray-kept-*')
        self.assertEqual((self.variant(folder / 'hgs-tray.app'), self.variant(folder / 'previous/hgs-tray.app')),
                         ('client-2', 'client-1'))
        self.assertEqual(self.variant(self.slot), 'qt')
        self.assertIn(f'nothing complete is installed at {self.installed}', self.lines[-1])
        self.assertIn(f'the replaced GUI is kept in {folder / "previous/hgs-tray.app"}', self.lines[-1])

    def test_a_second_rollback_interrupted_while_the_client_starts_keeps_qt(self):
        # N1: Qt was set aside for the client; Ctrl-C in the wait must not lose it.
        self.install('qt', 'qt', self.installed)
        self.install('client', 'tauri', self.slot)
        self.domain({'attention.observed': b'{}'})

        def interrupted(*args):
            raise KeyboardInterrupt
        with mock.patch.object(updater, 'wait_started', interrupted), self.assertRaises(KeyboardInterrupt):
            updater.roll_back_installed(self.installed)
        [kept] = self.installed.parent.glob('.hgs-tray-kept-*/previous/hgs-tray.app')
        self.assertEqual((self.variant(self.installed), self.variant(self.slot), self.variant(kept)),
                         ('client', 'client', 'qt'))
        self.assertIn(f'the replaced GUI is kept in {kept}', self.lines[-1])

    def test_a_bootstrap_failure_restores_qt_and_keeps_the_slot(self):
        # N1: launchctl bootstrap fails for the client; Qt comes back, the slot keeps the client.
        self.install('qt', 'qt', self.installed)
        self.install('client', 'tauri', self.slot)
        self.domain({'attention.observed': b'{}'})
        calls = []

        def start(installed):
            calls.append(self.variant(installed))
            if len(calls) == 1:
                raise subprocess.CalledProcessError(5, ['launchctl', 'bootstrap'])
        with mock.patch.object(updater, 'start', start), \
                self.assertRaisesRegex(updater.UpdateError, 'did not start .*bootstrap.*; the previous GUI was restored and started'):
            updater.roll_back_installed(self.installed)
        self.assertEqual(calls, ['client', 'qt'])
        self.assertEqual((self.variant(self.installed), self.variant(self.slot)), ('qt', 'client'))
        self.assertEqual(list(self.installed.parent.glob('.hgs-tray-*')), [])

    def test_a_failed_qt_install_over_the_client_keeps_the_last_qt(self):
        # N2: an ordinary client-to-Qt install (HGS_MAC_GUI=qt) leaves the slot alone until Qt runs.
        self.install('client', 'tauri', self.installed)
        self.install('qt-last', 'qt', self.slot)
        self.domain({'attention.observed': b'{}'})
        self.starts = [None]
        with self.assertRaisesRegex(updater.UpdateError, 'the previous GUI was restored'):
            updater.update(self.bundle('qt-new', 'qt'), self.installed)
        self.assertEqual((self.variant(self.installed), self.variant(self.slot)), ('client', 'qt-last'))
        self.assertEqual(updater.update(self.bundle('qt-new', 'qt'), self.installed), 0)
        self.assertEqual((self.variant(self.installed), self.variant(self.slot)), ('qt-new', 'client'))

    def test_an_incomplete_install_never_takes_the_slot(self):
        # N2: a half-deleted bundle (an interrupted rm -rf / cp -R) is not a GUI.
        self.install('client-1', 'tauri', self.installed)
        (self.installed / 'Contents/Info.plist').unlink()
        self.install('qt', 'qt', self.slot)
        self.assertEqual(updater.update(self.bundle('client-2', 'tauri'), self.installed), 0)
        self.assertEqual((self.variant(self.installed), self.variant(self.slot)), ('client-2', 'qt'))
        self.assertIn('the replaced bundle could not be verified as complete', self.lines[-2])
        # Kept, never deleted: the check may have failed for another reason.
        [kept] = self.installed.parent.glob('.hgs-tray-kept-*/previous/hgs-tray.app')
        self.assertEqual(self.lines[-1], f'the replaced GUI is kept in {kept}')

    def test_an_unreadable_settings_copy_is_a_reported_problem(self):
        # N4: the check reports it and Zerus starts again; nothing raises after the quit.
        self.install('client', 'tauri', self.installed)
        self.install('qt', 'qt', self.slot)
        updater.rollback_dir()
        updater.SETTINGS_SNAPSHOT.write_bytes(b'not a plist')
        self.domain({'attention.observed': b'{}'})
        with self.assertRaisesRegex(updater.UpdateError, 'the new GUI runs, but cannot read the copy of the Qt settings'):
            updater.roll_back_installed(self.installed)
        self.assertEqual(self.events, ['quit', ('start', 'qt')])
        self.assertEqual((self.variant(self.installed), self.variant(self.slot)), ('qt', 'client'))

    def test_rolling_back_to_the_client_again_does_not_report_qt_writes(self):
        # After a rollback Qt ran and wrote its keys; going back to the client is a new switch.
        updater.ROLLBACK.mkdir(parents=True)
        updater.SETTINGS_SNAPSHOT.write_bytes(plistlib.dumps({'attention.observed': b'{}'}))
        self.install('qt', 'qt', self.installed)
        self.install('client', 'tauri', self.slot)
        self.domain({'attention.observed': b'{"qt":1}'})
        self.assertEqual(updater.roll_back_installed(self.installed), 0)
        self.assertEqual((self.variant(self.installed), self.variant(self.slot)), ('client', 'qt'))

    def test_symbolic_links_are_never_rolled_back(self):
        self.install('client', 'tauri', self.installed)
        updater.ROLLBACK.mkdir(parents=True)
        self.slot.symlink_to(self.bundle('elsewhere', 'qt'))
        with self.assertRaisesRegex(updater.UpdateError, 'symbolic link'):
            updater.roll_back_installed(self.installed)
        self.assertEqual(self.variant(self.installed), 'client')
        self.slot.unlink()
        self.install('qt', 'qt', self.slot)
        shutil.rmtree(self.installed)
        self.installed.symlink_to(self.bundle('linked', 'tauri'))
        with self.assertRaisesRegex(updater.UpdateError, 'symbolic link'):
            updater.roll_back_installed(self.installed)
        self.assertTrue(self.installed.is_symlink())
        self.assertEqual(self.variant(self.slot), 'qt')

    def test_symbolic_links_are_never_followed_by_an_update(self):
        # I4 and N5: the installed path (also a dangling link), the rollback folder and its slot.
        elsewhere = self.root / 'elsewhere'
        elsewhere.mkdir()
        elsewhere.chmod(0o755)  # Establish the starting mode even under umask 077.
        cases = {
            'installed': lambda: self.installed.symlink_to(self.root / 'gone.app'),
            'rollback folder': lambda: updater.ROLLBACK.symlink_to(elsewhere),
            'slot': lambda: self.slot.symlink_to(self.bundle('linked', 'qt')),
        }
        for name, link in cases.items():
            with self.subTest(link=name):
                for path in (self.installed, self.slot, updater.ROLLBACK):
                    if path.is_symlink():
                        path.unlink()
                shutil.rmtree(self.installed, ignore_errors=True)
                shutil.rmtree(updater.ROLLBACK, ignore_errors=True)
                shutil.rmtree(updater.ROLLBACK.parent / 'desktop-qt-legacy', ignore_errors=True)
                self.installed.parent.mkdir(parents=True, exist_ok=True)
                updater.ROLLBACK.parent.mkdir(parents=True, exist_ok=True)
                if name != 'installed':
                    self.install('qt', 'qt', self.installed)
                if name == 'slot':
                    updater.ROLLBACK.mkdir()
                link()
                self.running = False
                with self.assertRaisesRegex(updater.UpdateError, 'is a symbolic link; nothing was replaced'):
                    updater.update(self.bundle('client', 'tauri'), self.installed)
                self.assertEqual(sorted(p.name for p in elsewhere.iterdir()), [])
                self.assertEqual(elsewhere.stat().st_mode & 0o777, 0o755)
                self.assertEqual(list(self.installed.parent.glob('.hgs-tray-*')), [])


class Invariants(Flow):
    """The ruling on the updater (webui, 2026-10-28), over every direction,
    start result and fault point:
    I1 no GUI bundle is deleted before its replacement was verified (running;
       when no GUI ran, by its signature and its own --build-info), and then
       only one that policy supersedes or that has a copy elsewhere;
    I2 the slot changes only after that verification;
    I3 every failure or interrupt restores the set-aside GUI or keeps it where
       a printed line names it;
    I4 links are refused (test_symbolic_links_are_never_followed_by_an_update).
    Fault points are counted, not listed: each rename, codesign and lsregister
    call, removal and copy, in turn, raises Ctrl-C or an OSError."""

    # installed, slot, build (None: --rollback), what policy supersedes once the new GUI runs
    DIRECTIONS = {
        'client to client': (('client-1', 'tauri'), ('qt', 'qt'), ('client-2', 'tauri'), set()),
        'Qt to client': (('qt', 'qt'), ('qt-old', 'qt'), ('client', 'tauri'), set()),
        'client to Qt': (('client', 'tauri'), ('qt-last', 'qt'), ('qt-new', 'qt'), set()),
        '--rollback': (('client', 'tauri'), ('qt', 'qt'), None, set()),
        'second --rollback': (('qt', 'qt'), ('client', 'tauri'), None, set()),
        'install over nothing': (None, ('qt', 'qt'), ('client', 'tauri'), set()),
        # An interrupted rm -rf / cp -R left Qt's Info.plist without its executable:
        # it must never take the slot from the complete older Qt.
        'partial Qt to client': (('qt-partial', 'qt'), ('qt-old', 'qt'), ('client', 'tauri'), set()),
        # main's replace() put any installed bundle into the slot: a partial Qt there
        # must not cost the replaced client, and nothing may set it aside for good.
        'partial Qt in the slot': (('client-1', 'tauri'), ('qt-partial', 'qt'), ('client-2', 'tauri'), set()),
    }
    PARTIAL = {'partial Qt to client'}
    PARTIAL_SLOT = {'partial Qt in the slot'}
    STARTS = ('ok', 'start() raises', 'wait times out', 'Ctrl-C in wait_started')
    # No GUI runs, so none starts: the installed copy's --build-info verifies it.
    STOPPED = ('not running', 'build-info fails', 'build-info times out', 'Ctrl-C in build-info')

    def setUp(self):
        super().setUp()
        settings = {'attention.observed': b'{}'}
        for name, value in {'wait_started': self.wait, 'build_info': self.build_info,
                            'export_settings': lambda: (plistlib.dumps(settings), dict(settings))}.items():
            patcher = mock.patch.object(updater, name, value)
            patcher.start()
            self.addCleanup(patcher.stop)

    def start(self, installed):
        self.started += 1
        if self.mode == 'start() raises' and self.started == 1:
            raise subprocess.CalledProcessError(5, ['launchctl', 'bootstrap'])

    def wait(self, installed, path, old):
        self.waited += 1
        if self.waited == 1 and self.mode == 'wait times out':
            return None
        if self.waited == 1 and self.mode == 'Ctrl-C in wait_started':
            raise KeyboardInterrupt
        self.verified |= self.found().get(self.installed, (None,))[0] == self.requested
        return 200

    def build_info(self, path):
        path = Path(path)
        if not (path / 'Contents/MacOS/hgs-tray').is_file():
            raise updater.UpdateError(f'{path} does not report its build identity')
        if path == self.installed and self.variant(path) == self.requested:
            # The stopped path's verification of the copy it installed.
            if self.mode == 'Ctrl-C in build-info':
                raise KeyboardInterrupt
            if self.mode in ('build-info fails', 'build-info times out'):
                command = [str(path), '--build-info']
                error = (subprocess.TimeoutExpired(command, 30) if self.mode == 'build-info times out'
                         else subprocess.CalledProcessError(1, command))
                with mock.patch.object(updater, 'run', side_effect=error):
                    return BUILD_INFO(path)
            self.verified = True
        return {'version': '0.47.0', 'versionName': self.variant(path), 'devBuildNumber': 1413}

    def found(self):
        """Every bundle outside the build sources: (variant, kind), or None when incomplete."""
        bundles = {}
        for path in self.root.rglob('hgs-tray.app'):
            if path.relative_to(self.root).parts[0] == 'bundles':
                continue
            info, executable = updater.bundle_info(path), path / 'Contents/MacOS/hgs-tray'
            complete = info.get('CFBundleIdentifier') and executable.is_file()
            bundles[path] = (executable.read_text(), updater.gui_kind(info)) if complete else None
        return bundles

    def faulty(self, fault, point):
        """Patches that count every interruptible step and fail the `point`-th."""
        count = [0]

        def wrap(function):
            def step(*args, **kwargs):
                count[0] += 1
                if count[0] == point:
                    raise fault() if fault is KeyboardInterrupt else fault(errno.EIO, 'injected')
                return function(*args, **kwargs)
            return step
        targets = [(updater.os, 'rename'), (updater.shutil, 'copytree'), (updater.shutil, 'rmtree'),
                   (updater, 'run'), (updater, 'register'), (updater, 'unregister'), (updater, 'remove')]
        return count, [mock.patch.object(target, name, wrap(getattr(target, name))) for target, name in targets]

    def case(self, direction, mode, fault, point):
        installed, slot, built, superseded = self.DIRECTIONS[direction]
        for path in (self.installed.parent, updater.ROLLBACK, updater.ROLLBACK.parent / 'desktop-qt-legacy'):
            shutil.rmtree(path, ignore_errors=True)
        if installed:
            self.install(*installed, self.installed)
        if direction in self.PARTIAL:
            (self.installed / 'Contents/MacOS/hgs-tray').unlink()
            (self.installed / 'Contents/partial').write_text('the original partial bundle')
        if slot:
            self.install(*slot, self.slot)
        if direction in self.PARTIAL_SLOT:
            (self.slot / 'Contents/MacOS/hgs-tray').unlink()
            (self.slot / 'Contents/partial').write_text('the original partial bundle')
        self.lines.clear()
        self.mode, self.started, self.waited, self.verified = mode, 0, 0, False
        self.running = mode not in self.STOPPED and installed is not None
        self.requested = (built or slot)[0]
        count, patches = self.faulty(fault, point)
        error = None
        for patcher in patches:
            patcher.start()
        try:
            if built is None:
                updater.roll_back_installed(self.installed)
            else:
                updater.update(self.bundle(*built), self.installed)
        except (Exception, KeyboardInterrupt) as raised:
            error = raised
        finally:
            for patcher in patches:
                patcher.stop()

        bundles = self.found()
        complete = {path: found for path, found in bundles.items() if found}
        output = '\n'.join(self.lines) + f'\n{error}'
        named = lambda path: path in (self.installed, self.slot) or any(
            str(folder) in output for folder in (path, path.parent, path.parent.parent))
        context = f'{output}\n{sorted(map(str, bundles))}'
        if not (self.installed / 'Contents/partial').exists():
            self.assertNotIn(self.installed, set(bundles) - set(complete), 'never an incomplete installed GUI')
        # I1, I3: every original GUI survives, where the owner can find it, unless
        # policy superseded it after the new GUI was verified running.
        originals = ({installed and direction not in self.PARTIAL and installed[0],
                      direction not in self.PARTIAL_SLOT and slot[0]} - {None, False})
        for variant in originals - (superseded if self.verified else set()):
            places = [path for path, found in complete.items() if found[0] == variant and named(path)]
            self.assertTrue(places, f'{variant} lost or unnamed: {context}')
        if direction not in self.PARTIAL_SLOT:
            self.assertTrue(any(kind == 'qt' for _, kind in complete.values()), f'no complete Qt: {context}')
        self.assertTrue(any(kind == 'tauri' for _, kind in complete.values()) or (built and built[1] == 'tauri'),
                        f'no client: {context}')
        # I2: the slot changes only after a verified start; a partial one is never set aside.
        if direction in self.PARTIAL_SLOT:
            partials = [path for path in bundles if (path / 'Contents/partial').is_file()]
            self.assertTrue(any((path / 'Contents/partial').read_text() == 'the original partial bundle'
                                and named(path) for path in partials), context)
            if not self.verified:
                self.assertTrue((self.slot / 'Contents/partial').exists(), context)
        elif not self.verified:
            self.assertEqual(complete.get(self.slot, (None,))[0], slot[0], context)
        # A line names the installed path whenever it does not hold the requested GUI.
        if complete.get(self.installed, (None,))[0] != self.requested:
            self.assertIn(str(self.installed), output, context)
        if error is None:
            self.assertEqual(complete[self.installed][0], self.requested)
        return count[0]

    def test_every_direction_start_result_and_fault_point_keeps_the_invariants(self):
        cases = 0
        for direction in self.DIRECTIONS:
            for mode in self.STARTS + self.STOPPED:
                for fault in (KeyboardInterrupt, OSError):
                    point = 0
                    while True:
                        with self.subTest(direction=direction, start=mode, fault=fault.__name__, point=point):
                            steps = self.case(direction, mode, fault, point)
                        cases += 1
                        point += 1
                        if point > steps:
                            break
        self.assertGreater(cases, 1700)


if __name__ == '__main__':
    unittest.main()
