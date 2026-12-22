"""A real hgs parent, launch, terminal adapter and audit on one private socket.

Both sides of the simulated SSH link use isolated state and a scripted Codex.
No user's account, network or native trust store is used.
"""
from contextlib import closing
import hashlib
import json
import os
import sqlite3
import subprocess
import sys
import tomllib
import unittest
import uuid
from pathlib import Path

import test_pause
import test_codex_trust
import test_claude_trust
import test_codex_input_native


# Codex can draw its empty composer just before painting Folder access.
EARLY_COMPOSER = r'''
if (root/'early-composer').exists():
    import time
    columns, rows = os.get_terminal_size(1)
    border = '─' * columns
    os.write(1, (f'\x1b[2J\x1b[H>_ OpenAI Codex (v0.178.0)\r\n  ~/project\x1b[{rows-3};1H{border}'
                 f'\r\n\x1b[1m›\x1b[0m \x1b[2mAsk Codex to do anything\x1b[0m'
                 f'\r\n{border}\r\n  ? for shortcuts\x1b[{rows-2};3H').encode())
    time.sleep(1.1)
'''

# Hold the private fixture's binding at started_record while the child is
# already drawing. Publish the exact original child record afterwards.
LATE_CLAUDE_PID = r'''
import hashlib,json,threading
state = root / 'state'
binding = state / 'sessions' / (os.environ['HGS_SESSION_ID'] + '.json')
if not binding.exists():
    binding = state / (hashlib.sha256(os.environ['HGS_SESSION'].encode()).hexdigest() + '.json')
deadline = time.monotonic() + 2
while True:
    child = binding.read_bytes()
    record = json.loads(child)
    if record['pid'] == os.getpid():
        break
    assert time.monotonic() < deadline
    time.sleep(.005)
def publish(data):
    temp = binding.with_suffix('.next')
    temp.write_bytes(data)
    temp.replace(binding)
supervisor = record['supervisor']
record.update(pid=supervisor['pid'], process_start=supervisor['start'])
publish(json.dumps(record).encode())
def release():
    if (root / 'received').exists() or (state / 'approval-audit').exists():
        (root / 'early').touch()
    publish(child)
    (root / 'published').touch()
threading.Timer(.6, release).start()
'''


@unittest.skipUnless(sys.platform in ('linux', 'darwin') and test_pause.TMUX, 'needs private tmux')
class ChildStartup(test_pause.Harness):
    def setUp(self):
        super().setUp()
        self.state = self.root / 'state'
        self.state.mkdir()
        (self.state / 'local-sessions').touch()
        self.env['INPUT_FIXTURE'] = str(self.root)
        (self.root / 'folder').write_text(str(self.project.resolve()))
        self.script('codex', '''#!/usr/bin/env python3
import sys
if sys.argv[1:2] == ['app-server']:
    sys.exit(1)
if sys.argv[1:] == ['--help']:
    print('--no-daemon')
    sys.exit(0)
if sys.argv[1:] == ['--version']:
    print('codex-cli 0.170.0')
    sys.exit(0)
''' + test_codex_trust.FAKE.replace("subject to your permission',", "subject to your',")
            .replace("def render(*args):", EARLY_COMPOSER + "def render(*args):")
            .replace("'settings. Folder settings can run code automatically, even without a model request.',",
                     "'permission settings. Folder settings can run code automatically,', 'even without a model request.',"))
        (self.bin / 'hgs').symlink_to(test_pause.HGS)
        self.parent()

    def parent(self):
        self.lead = 'claude/example/lead'
        start = subprocess.check_output(['ps', '-p', str(os.getpid()), '-o', 'lstart='],
                                        env=dict(self.env, LC_ALL='C', TZ='UTC'), text=True).strip()
        record = dict(version=1, name=self.lead, agent='claude', run_id='run-lead',
                      conversation_id='conversation-lead', session_id=str(uuid.uuid4()),
                      subagents={}, pid=os.getpid(), process_start=start)
        self.lead_path = self.state / (hashlib.sha256(self.lead.encode()).hexdigest() + '.json')
        self.lead_path.write_text(json.dumps(record))
        self.hgs('reference', self.lead, '--json')
        self.env.update(HGS_SESSION=self.lead, HGS_RUN_ID='run-lead')
        self.args = ['codex', 'p', '--new', '-n', 'kid', '-d', '--launch-id', str(uuid.uuid4()), '--', 'Example task']

    def tearDown(self):
        # The lead is this test process. Only the private terminal is ours to drain.
        self.lead_path.unlink(missing_ok=True)
        super().tearDown()

    def enable(self, state, mode="folders"):
        meta = self.project.stat()
        folder = dict(path=str(self.project.resolve()), device=str(meta.st_dev), inode=str(meta.st_ino))
        policy = state / 'child-startup-trust-v1.json'
        policy.write_text(json.dumps(dict(revision=str(uuid.uuid4()), mode=mode, folders=[folder])))
        policy.chmod(0o600)

    def approved(self, state):
        self.assertTrue((self.root / 'submitted').exists(), self.t('capture-pane', '-p'))
        self.assertEqual((self.root / 'submitted').read_text(), 'Trust and continue')
        with closing(sqlite3.connect(state / 'approval-audit/journal.sqlite3')) as db:
            rows = db.execute('SELECT status,question FROM attempts').fetchall()
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0][0], 'approved')
        saved = json.loads(rows[0][1])
        self.assertEqual(saved['categories'], ['child_folder_trust'])
        self.assertEqual(saved['scope'], str(self.project.resolve()))

    def claude_worktree(self, version, *, wrong_root=False, selected=False, stale=False, long=False, late_pid=False):
        main = self.root / ('main-' + 'm' * 64 + ' with spaces' if long else 'main')
        for command in [
            ['git', 'init', '-q', str(main)],
            ['git', '-C', str(main), '-c', 'user.name=Fixture', '-c', 'user.email=test@example.invalid',
             'commit', '-qm', 'Fixture', '--allow-empty'],
            ['git', '-C', str(main), 'worktree', 'add', '-q', '--detach', str(self.project)],
        ]:
            subprocess.run(command, env=self.env, check=True, timeout=10)
        if stale:
            entry = next((main / '.git/worktrees').iterdir())
            (entry / 'gitdir').write_text(str(main / '.git') + '\n')
        if selected:
            self.enable(self.state)
        self.hgs('account', 'add', 'work', '--provider', 'claude', '--label', 'Work')
        root = str((self.root if wrong_root else main).resolve())
        screen = Path(__file__).parent / 'fixtures' / f'claude-repository-trust-2.1.{version}.txt'
        fixture = self.root / 'screen'
        # Claude frames long paths, including those under macOS's default
        # temporary directory. Reproduce its 80-column layout in the pane.
        folder = str(self.project.resolve())
        opened = 'Opened from ' + folder

        def framed(path):
            return '\n'.join(' │ ' + path[i:i + 76] for i in range(0, len(path), 76))

        text = screen.read_text()
        if len(root) > 78 or (version == 353 and len(opened) > 78):
            text = text.replace(' /work/main', framed(root))
            text = text.replace(' Opened from /work/example', framed(opened))
            if version == 346:
                # The older compact layout omits blank lines above the choices.
                body, choices = text.split(' ❯ No, exit')
                text = body.replace('\n\n', '\n') + ' ❯ No, exit' + choices
        fixture.write_text(text.replace('/work/main', root))
        self.env['CLAUDE_TRUST_FIXTURE'] = str(fixture)
        label = 'Yes, I trust this ' + ('repository' if version == 353 else 'folder and its repository')
        agent = test_claude_trust.FAKE.replace('Yes, I trust this folder', label)
        if late_pid:
            agent = agent.replace('def render(*args):', LATE_CLAUDE_PID + 'def render(*args):')
            # Start observing only after the fixture has staged the initial
            # record. Seeing a child PID revert to its supervisor must refuse.
            wrapper = self.bin / 'tmux'
            private = self.bin / 'private-tmux'
            wrapper.rename(private)
            self.script('tmux', '''#!/bin/sh
set -e
"$(dirname "$0")/private-tmux" "$@"
if [ "$2" = new-session ]; then
    for i in $(seq 1 200); do
        test ! -f "$INPUT_FIXTURE/agent-pid" || exit 0
        sleep .01
    done
    exit 1
fi
''')
        # Native Claude ignores the first arrow while the panel is still settling.
        agent = agent.replace(
            "buf+=value", "if time.monotonic() - drawn < 0.15:continue\n  buf+=value"
        ).replace("signal.signal(signal.SIGUSR1,render);render();", "signal.signal(signal.SIGUSR1,render);render();drawn=time.monotonic();")
        self.script('claude', '#!/usr/bin/env python3\n' + agent)
        self.hgs('claude', folder, '--account', 'work', *self.args[2:])
        if late_pid:
            self.assertTrue((self.root / 'published').exists())
            self.assertFalse((self.root / 'early').exists())
        if wrong_root or selected or stale:
            child = f'claude/{self.project.name}/kid'
            view = json.loads(self.hgs('inspect', child, '--skip-processes'))
            self.assertEqual([q['source'] for q in view['pending_questions']], ['claude_folder_trust'])
            self.assertTrue(view['pending_questions'][0]['can_answer'])
            self.assertFalse((self.root / 'received').exists())
            self.assertFalse((self.state / 'approval-audit/journal.sqlite3').exists())
            return
        self.assertEqual((self.root / 'submitted').read_text(), label)
        self.assertEqual((self.root / 'received').read_bytes().count(b'\r'), 1)
        with closing(sqlite3.connect(self.state / 'approval-audit/journal.sqlite3')) as db:
            rows = db.execute('SELECT status,question FROM attempts').fetchall()
        self.assertEqual([status for status, _ in rows], ['approved'])
        saved = json.loads(rows[0][1])
        self.assertEqual(saved['categories'], ['child_folder_trust'])
        self.assertEqual(saved['scope'], root)

    def test_claude_worktree_binds_repository_after_security_guide(self):
        self.claude_worktree(346)

    def test_claude_worktree_binds_opened_from_repository(self):
        self.claude_worktree(353)

    def test_claude_worktree_binds_framed_repository(self):
        self.claude_worktree(353, long=True)

    def test_claude_trust_waits_for_the_agent_binding_before_observing(self):
        self.claude_worktree(353, late_pid=True)

    def test_claude_worktree_binds_framed_repository_after_security_guide(self):
        self.claude_worktree(346, long=True)

    def test_claude_worktree_refuses_an_unrelated_root(self):
        self.claude_worktree(346, wrong_root=True)

    def test_claude_worktree_requires_the_reciprocal_git_link(self):
        self.claude_worktree(353, stale=True)

    def test_claude_selected_folder_cannot_grant_repository(self):
        self.claude_worktree(353, selected=True)

    def test_exact_parent_and_folder(self):
        self.enable(self.state)
        self.hgs(*self.args)
        self.approved(self.state)

    def test_composer_before_folder_prompt(self):
        self.enable(self.state)
        (self.root / 'early-composer').touch()
        self.hgs(*self.args)
        self.approved(self.state)

    def test_changed_disclosure_stays_manual(self):
        (self.root / 'target').write_text('changed')
        self.assert_no_confirmation()

    def git_prompt(self, disclosed):
        subprocess.run(['git', 'init', '-q', str(self.root)], env=self.env, check=True)
        (self.root / 'note').write_text(
            'Note: You’re in a subdirectory of a Git project. Trusting will apply\n'
            'to the repository root:\n' + str(disclosed))

    def test_default_refuses_an_unrelated_disclosed_root(self):
        self.git_prompt(self.root.parent)
        self.assert_no_confirmation()

    def test_selected_folder_does_not_cover_a_wider_git_root(self):
        self.enable(self.state)
        self.git_prompt(self.root)
        self.assert_no_confirmation()

    def test_missing_parent_stays_manual(self):
        del self.env['HGS_SESSION'], self.env['HGS_RUN_ID']
        self.assert_no_confirmation()

    def test_failed_reservation_prevents_terminal_input(self):
        self.enable(self.state)
        (self.state / 'approval-audit').touch()
        self.hgs(*self.args)
        self.wait(lambda: (self.root / 'agent-pid').exists())
        self.assertFalse((self.root / 'received').exists())

    def test_default_covers_a_new_folder(self):
        self.hgs(*self.args)
        self.approved(self.state)

    def test_saved_startup_without_folders(self):
        self.enable(self.state, 'startup')
        policy = self.state / 'child-startup-trust-v1.json'
        policy.write_text(json.dumps(dict(json.loads(policy.read_text()), folders=[])))
        self.assert_no_confirmation()

    def test_invalid_policy_never_inherits_all(self):
        policy = self.state / 'child-startup-trust-v1.json'
        policy.write_text('{}')
        policy.chmod(0o600)
        self.assert_no_confirmation()

    def test_saved_manual_with_selected_folder(self):
        self.enable(self.state, 'manual')
        self.assert_no_confirmation()

    def assert_no_confirmation(self):
        self.hgs(*self.args)
        self.wait(lambda: (self.root / 'agent-pid').exists())
        self.assertFalse((self.root / 'received').exists())
        self.assertFalse((self.root / 'submitted').exists())
        self.assertFalse((self.state / 'approval-audit').exists())

    def start_peer(self):
        peer = self.root / 'peer'
        peer.mkdir()
        (peer / 'local-sessions').touch()
        del self.env['HGS_PEERS']
        (self.root / 'cfg/config').write_text('HGS_PEERS=peer\n')
        (self.root / 'remote').mkdir()
        (self.root / 'remote/config').write_text('HGS_PEERS=test\n')
        (self.root / 'remote/projects.local').write_text('p=' + str(self.project) + '\n')
        self.script('ssh', '''#!/bin/sh
set -eu
for arg in "$@"; do remote=$arg; done
unset HGS_SESSION HGS_RUN_ID
case "$remote" in
  *child-launch-proof-v1*)
    if test -f "$HOME/offline"; then exit 255; fi
    export HGS_STATE_DIR="$HOME/state" HGS_CONFIG_DIR="$HOME/cfg" HGS_SELF=test
    sh -c "$remote"
    if sh -c "$remote" > /dev/null; then exit 1; fi
    touch "$HOME/replay-denied"
    ;;
  *)
    export HGS_STATE_DIR="$HOME/peer" HGS_CONFIG_DIR="$HOME/remote" HGS_SELF=peer
    if test -f "$HOME/changed"; then remote=$(printf '%s' "$remote" | sed 's/Example task/Different task/g'); fi
    exec sh -c "$remote"
    ;;
esac
''')
        self.env['HGS_SSH'] = str(self.bin / 'ssh')
        self.hgs('@peer', *self.args)
        return peer

    def test_peer_proves_the_launch_once(self):
        peer = self.start_peer()
        self.approved(peer)
        self.assertTrue((self.root / 'replay-denied').exists())
        self.assertFalse(list((self.state / 'child-launch-proofs').iterdir()))


    def test_tampering_with_peer_command_stays_manual(self):
        (self.root / 'changed').touch()
        peer = self.start_peer()
        self.wait(lambda: (self.root / 'agent-pid').exists())
        self.assertFalse((self.root / 'received').exists())
        self.assertFalse((peer / 'approval-audit').exists())

    def test_unreachable_issuer_does_not_prevent_launch(self):
        (self.root / 'offline').touch()
        peer = self.start_peer()
        self.wait(lambda: (self.root / 'agent-pid').exists())
        self.assertFalse((self.root / 'received').exists())
        self.assertFalse((peer / 'approval-audit').exists())


class NativeChildStartup(test_codex_input_native.StartupFixture):
    """Keyless real Codex with the native folder chooser and installed hooks."""

    def start_child(self, mode=None, git=False):
        self.state = self.root / 'state'
        self.state.mkdir(exist_ok=True)
        (self.state / 'local-sessions').touch()
        ChildStartup.parent(self)
        try:
            self.server.collaboration = False
            config = self.native_home / 'config.toml'
            config.write_text(config.read_text().split('[projects.', 1)[0])
            (self.project / '.codex').mkdir(exist_ok=True)
            (self.project / '.codex/config.toml').write_text('# Synthetic project\n')
            scope = self.project
            if git:
                subprocess.run(['git', 'init', '-q', str(scope)], check=True, env=self.env)
                self.project = scope / 'nested'
                self.project.mkdir()
                (self.root / 'cfg/projects.local').write_text('p=' + str(self.project) + '\n')
            if mode:
                ChildStartup.enable(self, self.state, mode)
            self.name = 'codex/p/kid'
            self.hgs(*self.args[:-2])
        finally:
            self.lead_path.unlink(missing_ok=True)
        self.until('Expected a folder grant', lambda: tomllib.loads(config.read_text()).get('projects', {}).get(str(scope), {}).get('trust_level') == 'trusted')
        with closing(sqlite3.connect(self.state / 'approval-audit/journal.sqlite3')) as db:
            rows = db.execute('SELECT status,question FROM attempts ORDER BY id').fetchall()
        self.assertEqual([(status, json.loads(q)['categories']) for status, q in rows],
                         [('approved', ['child_hook_trust']), ('approved', ['child_folder_trust'])])
        self.assertEqual(json.loads(rows[1][1])['scope'], str(scope))
        self.assertFalse(self.server.requests)
        return json.loads(rows[0][1])['question']['hooks']

    def test_child_startup_on_the_default_account(self):
        self.start_child()
        self.until('Expected native child startup', lambda: self.inspect().get('first_message_can_send'))

    def project_hook(self):
        hooks = dict(hooks=dict(SessionStart=[dict(hooks=[dict(type='command', command='true')])]))
        (self.project / '.codex').mkdir()
        (self.project / '.codex/hooks.json').write_text(json.dumps(hooks))

    def test_default_trusts_the_disclosed_git_root(self):
        self.start_child(git=True)
        self.until('Expected native child startup', lambda: self.inspect().get('first_message_can_send'))

    def test_default_trusts_the_listed_project_hook(self):
        self.project_hook()
        granted = self.start_child()
        self.assertTrue(any(hook['key'].startswith(str(self.project / '.codex/hooks.json') + ':') for hook in granted), granted)
        self.until('Expected native child startup', lambda: self.inspect().get('first_message_can_send'))

    def test_project_hooks_still_need_native_review(self):
        self.project_hook()
        granted = self.start_child('startup')
        self.assertTrue(granted)
        for hook in granted:
            self.assertTrue(hook['key'].startswith(str(self.native_home / 'hooks.json') + ':'))
        self.until('Project hook must stay pending', lambda: any(
            q['source'] == 'codex_hooks_trust' for q in self.inspect().get('pending_questions', [])))
