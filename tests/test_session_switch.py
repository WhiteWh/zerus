#!/usr/bin/env python3
"""`hgs switch`: a new session on another agent or account studies the old one's work."""
import json
import os
from pathlib import Path
import subprocess
import time
import unittest

import test_fork
import test_pause


class SwitchFixture(test_fork.Base):
    def start(self, *args):
        # A fake's SessionStart hook may still run as the session's child.
        name = super().start(*args)
        self.wait(lambda: not json.loads(self.hgs('inspect', name)).get('process_work', {}).get('count'))
        return name

    def switch(self, name, *args, rc=0):
        result = subprocess.run([str(test_pause.HGS), 'switch', name, *args], env=self.env,
                                text=True, capture_output=True, timeout=90)
        self.assertEqual(result.returncode, rc, result.stdout + result.stderr)
        return result

    def launches(self, agent=None):
        path = self.root / 'argv.jsonl'
        rows = [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []
        return [row for row in rows if agent is None or row['agent'] == agent]

    def prompt(self, agent):
        found = lambda: next((arg for row in self.launches(agent) for arg in row['argv']
                              if arg.startswith('You continue the work')), None)
        self.wait(found)
        return found()

    def archives(self):
        return {path.stem: json.loads(path.read_text()) for path in (self.root / 'state/archives').glob('*.json')}


class Switch(SwitchFixture):
    def test_switch_starts_the_new_agent_with_the_study_prompt_and_archives_the_old(self):
        name = self.start('claude', 'one')
        record = self.binding(name)
        out = self.switch(name, '--agent', 'kimi').stdout
        self.assertIn('hgs: switched claude/p/one to kimi/p/one', out)
        [(archive, archived)] = self.archives().items()
        self.assertEqual((archived['name'], archived['conversation_id']), (name, record['conversation_id']))
        self.assertFalse(self.binding(name))
        self.wait(lambda: self.binding('kimi/p/one').get('conversation_id'))
        prompt = self.prompt('kimi')
        self.assertIn('Zerus session claude/p/one', prompt)
        self.assertIn(f"hgs inspect 'claude/p/one' --archive {archive} | jq", prompt)
        self.assertIn(record['transcript'], prompt)
        self.assertIn('git status', prompt)

    def test_keep_leaves_the_old_session_running(self):
        name = self.start('claude', 'kept')
        pid = self.binding(name)['pid']
        self.switch(name, '--agent', 'codex', '--keep')
        self.assertEqual(self.binding(name)['pid'], pid)
        self.assertEqual(self.archives(), {})
        self.wait(lambda: self.binding('codex/p/kept').get('conversation_id'))
        self.assertIn("hgs inspect 'claude/p/kept' | jq", self.prompt('codex'))

    def test_a_custom_name(self):
        name = self.start('claude', 'old')
        self.switch(name, '--agent', 'kimi', '-n', 'fresh-start')
        self.wait(lambda: self.binding('kimi/p/fresh-start').get('conversation_id'))

    def test_a_busy_session_is_not_switched(self):
        name = self.start('claude', 'busy')
        self.send_event(name, 'UserPromptSubmit', prompt='working on it')
        launches = self.launches()
        self.assertIn('busy', self.switch(name, '--agent', 'kimi', rc=1).stderr)
        self.assertTrue(self.binding(name))
        self.assertEqual((self.archives(), self.launches()), ({}, launches))

    def test_a_restarted_source_is_refused_before_pause_or_archive(self):
        self.restarted_source_refuses(keep=False)

    def test_a_restarted_kept_source_is_refused_before_launching(self):
        self.restarted_source_refuses(keep=True)

    def restarted_source_refuses(self, keep):
        stopped = self.root / 'switch-stop-events'
        # Content-free signal evidence from this fixture's own fake only.
        fake = test_pause.AGENT.replace('def stop(*args):', 'def stop(*args):\n    with (home / "switch-stop-events").open("a") as events: events.write(os.environ["HGS_RUN_ID"] + "\\n")', 1)
        self.script('claude', fake)
        name = self.start('claude', 'restart-race')
        before = self.binding(name)
        gate = self.root / 'switch-preflight'
        # Only the switch child stops at its first live-pane read, after its
        # original identity check. Other fixture commands use the same private
        # socket normally and can restart the source during that exact window.
        self.script('tmux', '#!/usr/bin/env python3\n' +
                    'import os, pathlib, sys, time\n' +
                    'gate = os.environ.get("SWITCH_FIXTURE_GATE")\n' +
                    'if gate and sys.argv[1:2] == ["list-panes"] and not pathlib.Path(gate + ".entered").exists():\n' +
                    '    pathlib.Path(gate + ".entered").touch()\n' +
                    '    deadline = time.monotonic() + 60\n' +
                    '    while not pathlib.Path(gate + ".release").exists():\n' +
                    '        if time.monotonic() >= deadline: sys.exit(98)\n' +
                    '        time.sleep(0.005)\n' +
                    f'os.execv({test_pause.TMUX!r}, [{test_pause.TMUX!r}, "-S", {self.socket!r}, "-f", "/dev/null", *sys.argv[1:]])\n')
        process = subprocess.Popen([str(test_pause.HGS), 'switch', name, '--agent', 'kimi',
                                    '--expected-run-id', before['run_id'], *(['--keep'] if keep else [])],
                                   env=dict(self.env, SWITCH_FIXTURE_GATE=str(gate)),
                                   text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        try:
            self.wait(lambda: gate.with_suffix('.entered').exists())
            self.hgs('pause', name)
            self.hgs('resume', name, '-d')
            self.wait(lambda: self.binding(name).get('run_id') not in (None, before['run_id'])
                      and self.binding(name).get('conversation_id'))
            self.wait(lambda: not json.loads(self.hgs('inspect', name)).get('process_work', {}).get('count'))
            replacement = self.binding(name)
            launches = self.launches()
            signals = stopped.read_bytes()
            gate.with_suffix('.release').touch()
            stdout, stderr = process.communicate(timeout=30)
            self.assertNotEqual(process.returncode, 0, stdout + stderr)
            self.assertIn('changed', stderr.lower())
            self.assertEqual(self.binding(name), replacement)
            self.assertEqual(stopped.read_bytes(), signals)
            self.assertEqual(self.archives(), {})
            self.assertEqual(self.launches(), launches)
        finally:
            gate.with_suffix('.release').touch()
            if process.poll() is None:
                process.terminate()
                try:
                    process.communicate(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.communicate()

    def test_a_taken_name_is_refused_before_anything_changes(self):
        self.start('kimi', 'taken')
        name = self.start('claude', 'taken')
        launches = self.launches()
        self.assertIn('already uses this name', self.switch(name, '--agent', 'kimi', rc=1).stderr)
        self.assertTrue(self.binding(name))
        self.assertEqual((self.archives(), self.launches()), ({}, launches))
        self.hgs('account', 'add', 'next', '--provider', 'claude')
        self.assertIn('choose another name', self.switch(name, '--agent', 'claude', '--account', 'next', '--keep', rc=1).stderr)

    def test_requests_name_an_agent(self):
        name = self.start('claude', 'usage')
        self.assertIn('usage: hgs switch', self.switch(name, rc=1).stderr)
        self.assertIn('Claude, Codex or Kimi', self.switch(name, '--agent', 'dsh', rc=1).stderr)
        self.assertIn('changed', self.switch(name, '--agent', 'kimi', '--expected-run-id', 'other', rc=1).stderr)
        self.assertIn('changed', self.switch(name, '--agent', 'kimi', '--expected-conversation-id', 'other', rc=1).stderr)
        self.assertIn('Unknown account', self.switch(name, '--agent', 'kimi', '--account', 'missing', rc=1).stderr)
        self.assertTrue(self.binding(name))
        self.assertEqual(self.archives(), {})


    def test_a_dotted_folder_name(self):
        folder = self.root / 'site.io'
        folder.mkdir()
        self.hgs('claude', str(folder), '-n', 'dots', '-d')
        self.wait(lambda: self.binding('claude/site_io/dots').get('conversation_id'))
        self.wait(lambda: not json.loads(self.hgs('inspect', 'claude/site_io/dots')).get('process_work', {}).get('count'))
        self.assertIn('hgs: switched claude/site_io/dots to kimi/site_io/dots', self.switch('claude/site_io/dots', '--agent', 'kimi').stdout)
        self.wait(lambda: self.binding('kimi/site_io/dots').get('conversation_id'))

    def test_a_missing_agent_is_refused_before_archiving(self):
        # Only the fixture's agents, never an agent installed on this computer.
        self.env['PATH'] = f"{self.bin}:/usr/bin:/bin"
        name = self.start('claude', 'absent')
        (self.root / '.local/bin/kimi').unlink()
        self.assertIn('kimi is not installed', self.switch(name, '--agent', 'kimi', rc=1).stderr)
        self.assertTrue(self.binding(name))
        self.assertEqual(self.archives(), {})

    def test_a_failed_launch_names_the_archive(self):
        name = self.start('claude', 'lost')
        # The terminal refuses new sessions; pause and archive still work.
        tmux = self.bin / 'tmux'
        tmux.write_text(tmux.read_text().replace('exec ', 'for a in "$@"; do [ "$a" = new-session ] && exit 1; done\nexec ', 1))
        refused = self.switch(name, '--agent', 'kimi', rc=1).stderr
        [archive] = self.archives()
        self.assertIn(f"restore it with hgs resume '{name}' --archive {archive}", refused)


# The fork fakes of test_fork, reading the conversation they continue from the
# account profile the fork runs in, where a switch copies it (exit 3 if absent).
_FROM_PROFILE = '''existing = home / "history" / ((fork_parent or sid) + ".jsonl")
if fork_parent:
    pattern = ("projects/*/" if agent == "claude" else "sessions/**/*") + fork_parent + ".jsonl"
    variable = "CLAUDE_CONFIG_DIR" if agent == "claude" else "CODEX_HOME"
    profile = pathlib.Path(os.environ.get(variable) or pathlib.Path.home() / ("." + agent))
    copies = sorted(profile.glob(pattern))
    if not copies:
        sys.exit(3)
    existing = copies[0]'''
TRANSFER_AGENT = test_fork.AGENT.replace(
    'existing = home / "history" / ((fork_parent or sid) + ".jsonl")', _FROM_PROFILE)
assert TRANSFER_AGENT != test_fork.AGENT


class Transfer(SwitchFixture):
    """Another account of the same agent continues the very conversation."""

    def setUp(self):
        original = test_pause.AGENT
        test_pause.AGENT = TRANSFER_AGENT
        try:
            super().setUp()
        finally:
            test_pause.AGENT = original
        self.env['HOME'] = str(self.root)

    def accounts(self, agent, ids=('work', 'next')):
        for account in ids:
            self.hgs('account', 'add', account, '--provider', agent)

    def converse(self, name, *turns):
        # A fake rewrites its transcript when it stops: add to the stopped one.
        path = Path(self.binding(name)['transcript'])
        body = json.loads(path.read_text())
        body['context'] = body.get('context', []) + list(turns)
        path.write_text(json.dumps(body) + '\n')

    def sources(self):
        return {path: path.read_bytes() for path in self.root.rglob('*.jsonl') if 'history' in path.parts}

    def moved(self, agent, start=(), account='next', profile='cfg/accounts/next'):
        name = self.start(agent, 'one', *start)
        self.hgs('pause', name)
        self.converse(name, 'user request', 'agent reply')
        before, sources = self.binding(name), self.sources()
        out = self.switch(name, '--agent', agent, '--account', account).stdout
        self.assertIn(f'hgs: switched {name} to {name} with its conversation', out)
        self.wait(lambda: self.binding(name).get('run_id') not in (None, before['run_id'])
                  and self.binding(name).get('conversation_id'))
        after = self.binding(name)
        self.assertEqual(after['account_id'], account)
        self.assertEqual(after['fork_parent_id'], before['conversation_id'])
        self.assertEqual(json.loads(Path(after['transcript']).read_text())['context'], ['user request', 'agent reply'])
        copies = list((self.root / profile).rglob('*' + before['conversation_id'] + '.jsonl'))
        self.assertEqual(len(copies), 1, copies)
        for path, body in sources.items():
            self.assertEqual(path.read_bytes(), body, path)
        self.assertFalse([arg for row in self.launches(agent) for arg in row['argv'] if arg.startswith('You continue')])
        self.assertEqual([a['name'] for a in self.archives().values()], [name])
        return name, after

    def test_claude_account_change_continues_the_conversation(self):
        self.accounts('claude')
        _, after = self.moved('claude', ('--account', 'work'))
        self.assertEqual(after['agent_home'], str(self.root / 'cfg/accounts/next'))

    def test_codex_account_change_continues_the_conversation(self):
        self.accounts('codex')
        self.moved('codex', ('--account', 'work'))

    def test_the_native_account_moves_both_ways(self):
        self.accounts('claude')
        name, _ = self.moved('claude')
        self.hgs('pause', name)
        self.converse(name, 'next turn')
        run = self.binding(name)['run_id']
        self.assertIn('with its conversation', self.switch(name, '--agent', 'claude', '--account', 'native-claude').stdout)
        self.wait(lambda: self.binding(name).get('run_id') not in (None, run) and self.binding(name).get('conversation_id'))
        back = self.binding(name)
        self.assertEqual((back['account_id'], back.get('agent_home')), ('native-claude', None))
        self.assertEqual(json.loads(Path(back['transcript']).read_text())['context'], ['user request', 'agent reply', 'next turn'])
        self.assertEqual(len(list((self.root / '.claude/projects').rglob('*.jsonl'))), 1)

    def test_kept_session_stays_and_the_copy_takes_a_new_name(self):
        self.accounts('claude')
        name = self.start('claude', 'kept', '--account', 'work')
        self.hgs('pause', name)
        self.converse(name, 'kept turn')
        self.switch(name, '--agent', 'claude', '--account', 'next', '-n', 'moved', '--keep')
        self.wait(lambda: self.binding('claude/p/moved').get('conversation_id'))
        self.assertEqual(json.loads(Path(self.binding('claude/p/moved')['transcript']).read_text())['context'], ['kept turn'])
        self.assertTrue(self.binding(name))
        self.assertEqual(self.archives(), {})

    def test_a_copy_refusal_after_pause_names_the_original_archive_without_launching(self):
        # This fixture's agent creates a legitimate destination only when the
        # original is stopped, after Switch's read-only copy admission.
        hook = '''    late = home / "late-switch-destination"
    if late.exists():
        pathlib.Path(late.read_text()).write_bytes(b"concurrent account history")
'''
        fake = TRANSFER_AGENT.replace('def stop(*args):\n', 'def stop(*args):\n' + hook, 1)
        self.assertNotEqual(fake, TRANSFER_AGENT)
        self.script('claude', fake)
        self.accounts('claude')
        name = self.start('claude', 'copy-refused', '--account', 'work')
        original = self.binding(name)
        slug = ''.join(char if char.isascii() and char.isalnum() else '-' for char in original['launch_dir'])
        parent = self.root / 'cfg/accounts/next/projects' / slug
        parent.mkdir(parents=True, mode=0o700)
        target = parent / (original['conversation_id'] + '.jsonl')
        self.assertFalse(target.exists())
        (self.root / 'late-switch-destination').write_text(str(target))
        launches = self.launches()
        result = self.switch(name, '--agent', 'claude', '--account', 'next', rc=1)
        self.assertIn(f'hgs: paused {name}', result.stdout)
        self.assertIn('a conversation destination appeared after preflight', result.stderr)
        [(archive, archived)] = self.archives().items()
        self.assertEqual((archived['name'], archived['run_id'], archived['conversation_id']),
                         (name, original['run_id'], original['conversation_id']))
        self.assertIn(f"restore it with hgs resume '{name}' --archive {archive}", result.stderr)
        self.assertFalse(self.binding(name))
        self.assertEqual(self.launches(), launches, 'copy refusal must never launch a successor')
        self.assertEqual(target.read_bytes(), b'concurrent account history')

    def test_the_session_own_account_is_refused(self):
        self.accounts('claude')
        name = self.start('claude', 'own', '--account', 'work')
        launches = self.launches()
        self.assertIn('already uses this account', self.switch(name, '--agent', 'claude', '--account', 'work', rc=1).stderr)
        self.assertIn('already uses this account', self.switch(self.start('claude', 'native'), '--agent', 'claude', rc=1).stderr)
        self.assertTrue(self.binding(name))
        self.assertEqual(self.archives(), {})
        self.assertEqual(len(self.launches()), len(launches) + 1)

    def test_a_name_a_fork_cannot_take_is_refused_before_archiving(self):
        self.accounts('claude')
        name = self.start('claude', 'dots', '--account', 'work')
        self.assertIn('cannot contain', self.switch(name, '--agent', 'claude', '--account', 'next', '-n', 'v1.2', rc=1).stderr)
        self.assertTrue(self.binding(name))
        self.assertEqual(self.archives(), {})

    @unittest.skipUnless(hasattr(os, 'mkfifo'), "Unix FIFO contract")
    def test_a_special_copy_destination_refuses_without_blocking_or_archiving(self):
        self.accounts('claude')
        name = self.start('claude', 'special-copy', '--account', 'work')
        before = self.binding(name)
        slug = ''.join(char if char.isascii() and char.isalnum() else '-' for char in before['launch_dir'])
        directory = self.root / 'cfg/accounts/next/projects' / slug
        directory.mkdir(parents=True, mode=0o700)
        target = directory / (before['conversation_id'] + '.jsonl')
        os.mkfifo(target, 0o600)
        process = subprocess.Popen([str(test_pause.HGS), 'switch', name, '--agent', 'claude', '--account', 'next'],
                                   env=self.env, text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        try:
            try:
                stdout, stderr = process.communicate(timeout=10)
            except subprocess.TimeoutExpired:
                self.fail('a special destination blocked the read-only preflight')
            self.assertNotEqual(process.returncode, 0, stdout + stderr)
            self.assertIn('regular file', stderr)
            self.assertEqual(self.binding(name)['run_id'], before['run_id'])
            self.assertEqual(self.archives(), {})
        finally:
            if process.poll() is None:
                process.terminate()
                try:
                    process.communicate(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.communicate()

    def test_an_unmovable_conversation_falls_back_to_the_study_prompt(self):
        self.accounts('claude')
        name = self.start('claude', 'lost', '--account', 'work')
        self.hgs('pause', name)
        Path(self.binding(name)['transcript']).unlink()
        out = self.switch(name, '--agent', 'claude', '--account', 'next').stdout
        self.assertIn('the conversation cannot move to the other account', out)
        self.assertIn(f'hgs: switched {name} to {name}', out)
        self.assertIn('Zerus session claude/p/lost', self.prompt('claude'))

    def test_kimi_accounts_use_the_study_prompt(self):
        self.accounts('kimi')
        name = self.start('kimi', 'k')
        self.assertEqual(self.switch(name, '--agent', 'kimi', '--account', 'next', '--dry-run').stdout,
                         f'hgs: would switch {name} to {name} and archive it\n')
        self.accounts('claude', ('claude-next',))
        claude = self.start('claude', 'c')
        self.assertEqual(self.switch(claude, '--agent', 'claude', '--account', 'claude-next', '--dry-run').stdout,
                         f'hgs: would switch {claude} to {claude} with its conversation and archive it\n')


import test_worktree_lifecycle


class SwitchWorktree(test_worktree_lifecycle.WorktreeLifecycle):
    """A session in a worktree Zerus created for it keeps that folder for its successor."""

    def test_switch_keeps_the_worktree_the_new_session_starts_in(self):
        name = self.start('claude')
        self.wait(lambda: not json.loads(self.hgs('inspect', name)).get('process_work', {}).get('count'))
        result = subprocess.run([str(test_pause.HGS), 'switch', name, '--agent', 'kimi'], env=self.env,
                                text=True, capture_output=True, timeout=90)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertNotIn('ZERUS_WORKTREE_CLEANUP', result.stderr)
        self.wait(lambda: self.binding('kimi/p/one').get('conversation_id'))
        time.sleep(3)  # archive cleanup, when it runs, finishes in the background
        self.assertTrue(self.project.is_dir())


# Only the case above runs here; the inherited worktree cases run in their own module.
for _case in [n for n in dir(test_worktree_lifecycle.WorktreeLifecycle) if n.startswith('test_')]:
    setattr(SwitchWorktree, _case, None)

if __name__ == '__main__':
    unittest.main()
