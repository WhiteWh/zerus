#!/usr/bin/env python3
"""`hgs switch`: a new session on another agent or account studies the old one's work."""
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import select
import shlex
import subprocess
import sys
import time
import unittest
import uuid

import test_fork
import test_pause


class SwitchFixture(test_fork.Base, test_fork.ProjectFixture):
    def start(self, *args):
        # A fake's SessionStart hook may still run as the session's child.
        name = super().start(*args)
        self.wait(lambda: not json.loads(self.hgs('inspect', name)).get('process_work', {}).get('count'))
        return name

    def run_cli(self, *args, timeout=20):
        run = self.custody.run if self.custody is not None else subprocess.run
        return run([str(test_pause.HGS), *args], env=self.env,
                   text=True, capture_output=True, timeout=timeout)

    def switch(self, name, *args, rc=0):
        result = self.run_cli('switch', name, *args, timeout=90)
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

    def install_background_agent(self, agent, source, *, separate_group):
        # Keep the worker in the source's tree without emitting a tool hook.
        release = self.root / 'release-background'
        worker = ('import os, pathlib, sys, time\n'
                  'parent, deadline = os.getppid(), time.monotonic() + 60\n'
                  'while os.getppid() == parent and time.monotonic() < deadline:\n'
                  '    if pathlib.Path(sys.argv[1]).exists(): break\n'
                  '    time.sleep(0.03)')
        fake = source.replace('    elif line.strip() == "busy":', f'''    elif line.strip() == "start-work":
        work = subprocess.Popen([sys.executable, "-c", {worker!r}, {str(release)!r}],
                                start_new_session={separate_group!r})
        (home / "background-pid").write_text(str(work.pid))
    elif line.strip() == "busy":''', 1)
        self.assertNotEqual(fake, source)
        self.script(agent, fake)
        return release

    def check_project_switch(self, name, node, agent, account, keep, continued):
        source = self.binding(name)
        archives_before = self.archives()
        tag = 'kept-result' if keep else name.rsplit('/', 1)[-1]
        args = ['--agent', agent, '-n', tag]
        if account:
            args.extend(['--account', account])
        if keep:
            args.append('--keep')
        self.switch(name, *args)
        target = f'{agent}/p/{tag}'
        self.wait(lambda: self.binding(target).get('conversation_id')
                  and self.binding(target).get('run_id') != source['run_id'])
        result = self.binding(target)
        self.assertNotEqual(result['session_id'], source['session_id'])
        self.assertEqual(result.get('fork_parent_id'), source['conversation_id'] if continued else None)
        if keep:
            self.assertEqual(self.binding(name)['session_id'], source['session_id'])
            self.assertEqual(self.project_of(name, node), 'logical')
            self.assertEqual(self.archives(), archives_before)
        else:
            [archived] = self.archives().values()
            for key in ('name', 'run_id', 'session_id', 'conversation_id'):
                self.assertEqual(archived[key], source[key])
        self.assertEqual(self.project_of(target, node), 'logical')
        primary = json.loads((self.root / 'cfg/swarm/session-id-memberships.json').read_text())
        self.assertTrue(any(op['key'].get('session') == result['session_id'] and op['value'] == 'logical'
                            for op in primary['operations'].values()))


class Switch(SwitchFixture):
    def test_archive_original_study_switch_refuses_before_changing_the_source(self):
        name = self.start('claude', 'project-source')
        source, launches = self.binding(name), self.launches()
        self.assertIn('Archive original requires', self.switch(name, '--agent', 'kimi', rc=1).stderr)
        self.assertEqual((self.binding(name), self.archives(), self.launches()), (source, {}, launches))

    def test_studying_switch_keeps_live_sources_logical_project(self):
        name, node = self.project_by_id(self.start('claude', 'project-source'))
        self.check_project_switch(name, node, 'kimi', None, True, False)

    def test_switch_uses_sources_project_when_reusing_an_archived_label(self):
        target = self.start('kimi', 'kept-result')
        previous = self.binding(target)
        name, node = self.project_by_id(self.start('claude', 'project-source'), [
            dict(id='prior', name='Prior', color='#345678', folders=[], sessions=[]),
        ])
        self.assign_project(target, node, 'prior')
        self.hgs('pause', target)
        self.hgs('archive', target)
        [path] = (self.root / 'state/archives').glob('*.json')
        archived = path.read_bytes()
        self.assertEqual(json.loads(archived)['session_id'], previous['session_id'])
        self.check_project_switch(name, node, 'kimi', None, True, False)
        self.assertNotEqual(self.binding(target)['session_id'], previous['session_id'])
        self.assertEqual(path.read_bytes(), archived)

    def test_keep_switch_starts_the_new_agent_with_the_study_prompt(self):
        name = self.start('claude', 'one')
        record = self.binding(name)
        out = self.switch(name, '--agent', 'kimi', '--keep').stdout
        self.assertIn('hgs: switched claude/p/one to kimi/p/one', out)
        self.assertEqual(self.archives(), {})
        self.assertEqual(self.binding(name), record)
        self.wait(lambda: self.binding('kimi/p/one').get('conversation_id'))
        prompt = self.prompt('kimi')
        self.assertIn('Zerus session claude/p/one', prompt)
        self.assertIn("hgs inspect 'claude/p/one' | jq", prompt)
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
        self.switch(name, '--agent', 'kimi', '-n', 'fresh-start', '--keep')
        self.wait(lambda: self.binding('kimi/p/fresh-start').get('conversation_id'))

    def test_a_busy_session_is_not_switched(self):
        self.hgs('account', 'add', 'next', '--provider', 'codex')
        name = self.start('codex', 'busy')
        self.send_event(name, 'UserPromptSubmit', prompt='working on it')
        launches = self.launches()
        self.assertIn('Ready', self.switch(name, '--agent', 'codex', '--account', 'next', rc=1).stderr)
        self.assertTrue(self.binding(name))
        self.assertEqual((self.archives(), self.launches()), ({}, launches))

    def test_completed_codex_usage_limit_allows_live_fork_and_switch(self):
        name = self.start('codex', 'limited')
        self.send_event(name, 'UserPromptSubmit', prompt='Working on it')
        record = self.binding(name)
        sid = record['conversation_id']
        message = "You've hit your usage limit"
        rows = [
            dict(type='session_meta', payload=dict(id=sid)),
            dict(type='event_msg', timestamp=datetime.now(timezone.utc).isoformat(),
                 payload=dict(type='task_complete', turn_id='failed-turn',
                              message=message, error=dict(message=message))),
        ]
        Path(record['transcript']).write_text(''.join(json.dumps(row) + '\n' for row in rows))
        self.assertEqual(json.loads(self.hgs('inspect', name))['phase'], 'error')
        self.assertIn(f'codex fork {sid}', self.hgs('fork', name, '-d', '--dry-run'))
        self.assertEqual(self.binding(name)['run_id'], record['run_id'])
        self.assertIn('hgs: switched', self.switch(name, '--agent', 'kimi', '--keep').stdout)
        self.assertEqual(self.binding(name)['conversation_id'], sid)
        self.wait(lambda: self.binding('kimi/p/limited').get('conversation_id'))

    def start_background_work(self, agent, *, separate_group):
        release = self.install_background_agent(agent, test_fork.AGENT, separate_group=separate_group)
        name = self.start(agent, 'background')
        self.t('send-keys', '-t', '=' + name + ':', 'start-work', 'Enter')
        return name, release

    def test_unrecorded_background_work_blocks_live_pause_switch_and_fork(self):
        name, release = self.start_background_work('codex', separate_group=True)
        source = self.binding(name)

        def live_count():
            return json.loads(self.hgs('processes', name))['live_count']

        try:
            self.wait(lambda: live_count() == 1)
            self.assertFalse(self.binding(name).get('shell_jobs'))
            for args in [('pause', name), ('switch', name, '--agent', 'claude', '--keep'),
                         ('fork', name, '-n', 'branch', '-d')]:
                with self.subTest(args=args):
                    result = self.run_cli(*args)
                    self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                    self.assertIn('background work', result.stderr)
            self.assertEqual(self.binding(name)['run_id'], source['run_id'])
            self.assertEqual(self.archives(), {})
            self.assertEqual([row['agent'] for row in self.launches()], ['codex'])
        finally:
            release.touch()
        self.wait(lambda: live_count() == 0)
        self.hgs('fork', name, '-n', 'branch', '-d', '--dry-run')
        self.hgs('pause', name, '--dry-run')
        self.switch(name, '--agent', 'claude', '--keep')
        # Switch returns before the target's SessionStart hook writes its
        # binding. Let the fixture observe that launch before removing it.
        self.wait(lambda: self.binding('claude/p/background').get('conversation_id'))
        self.assertEqual(self.binding(name)['run_id'], source['run_id'])

    def test_synchronous_tracking_hook_shell_does_not_block_pause(self):
        # Keep the exact shell command alive after its real hook has confirmed
        # the binding. The EXIT trap prevents Bash replacing itself by exec.
        (self.root / 'keep-hook-shell').write_text('trap : EXIT\n')
        original = 'subprocess.run(command, shell=True, input=json.dumps(payload), text=True)'
        fake = test_fork.AGENT.replace(original,
            'subprocess.run(command, shell=True, executable="/bin/bash", '
            'env=dict(os.environ, BASH_ENV=str(home / "keep-hook-shell")), '
            'input=json.dumps(payload), text=True)', 1)
        self.assertNotEqual(fake, test_fork.AGENT)
        self.script('claude', fake)
        runner = str(self.bin / 'hgs')
        self.env['HGS_EXECUTABLE'] = runner
        cli = shlex.quote(str(test_pause.HGS))
        self.script('hgs', f'''#!/bin/bash
if [[ "$*" == "__state hook" && ! -e "$HOME/tracking-shell-pid" ]]; then
    {cli} "$@" || exit $?
    printf '%s\\n' "$PPID" > "$HOME/tracking-shell-pid"
    for ((i=0; i<500; ++i)); do
        [[ -e "$HOME/release-tracking-shell" ]] && exit 0
        sleep .02
    done
    exit 1
fi
exec {cli} "$@"
''')
        marker = self.root / 'tracking-shell-pid'
        try:
            name = test_pause.Harness.start(self, 'claude', 'tracking-shell')
            self.wait(lambda: marker.exists() and marker.read_text().strip())
            binding = self.binding(name)
            self.assertEqual(binding['hgs'], runner)
            shell_pid = int(marker.read_text())
            agent_pid = binding['pid']
            parent = subprocess.check_output(['ps', '-p', str(shell_pid), '-o', 'ppid='], text=True)
            self.assertEqual(int(parent), agent_pid)
            self.assertEqual(os.getpgid(shell_pid), os.getpgid(agent_pid))
            # An independent observer uses its own CLI without the launch override.
            del self.env['HGS_EXECUTABLE']
            self.hgs('pause', name, '--dry-run')
        finally:
            (self.root / 'release-tracking-shell').touch()

    def test_native_background_task_blocks_pause_until_its_process_exits(self):
        name, release = self.start_background_work('kimi', separate_group=False)
        source = self.binding(name)
        pid_file = self.root / 'background-pid'
        self.wait(lambda: pid_file.exists() and pid_file.read_text().strip())
        conversation = source['conversation_id']
        home = Path(source.get('agent_home') or self.root / '.kimi-code')
        session = home / 'sessions/workspace' / conversation
        wire = session / 'agents/main/wire.jsonl'
        wire.parent.mkdir(parents=True, exist_ok=True)
        wire.touch()
        tasks = session / 'tasks'
        tasks.mkdir(exist_ok=True)
        (tasks / 'live-job.json').write_text(json.dumps(dict(
            id='live-job', kind='process', status='running', detached=True, session_id=conversation,
            pid=int(pid_file.read_text()), startedAt=int(time.time() * 1000))))

        def jobs():
            return json.loads(self.hgs('processes', name))

        try:
            self.assertEqual(jobs()['live_count'], 0)
            self.assertEqual(jobs()['active_count'], 1)
            self.assertFalse(self.binding(name).get('shell_jobs'))
            result = self.run_cli('pause', name)
            self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
            self.assertIn('background work', result.stderr)
        finally:
            release.touch()
        self.wait(lambda: jobs()['active_count'] == 0)
        self.hgs('pause', name)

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
        self.assertIn('hgs: switched claude/site_io/dots to kimi/site_io/dots', self.switch('claude/site_io/dots', '--agent', 'kimi', '--keep').stdout)
        self.wait(lambda: self.binding('kimi/site_io/dots').get('conversation_id'))

    def test_a_missing_agent_is_refused_before_archiving(self):
        # Only the fixture's agents, never an agent installed on this computer.
        self.env['PATH'] = f"{self.bin}:/usr/bin:/bin"
        name = self.start('claude', 'absent')
        (self.root / '.local/bin/kimi').unlink()
        self.assertIn('kimi is not installed', self.switch(name, '--agent', 'kimi', rc=1).stderr)
        self.assertTrue(self.binding(name))
        self.assertEqual(self.archives(), {})

    def test_a_failed_keep_launch_keeps_the_original(self):
        name = self.start('claude', 'lost')
        # The private terminal refuses new sessions.
        tmux = self.bin / 'tmux'
        tmux.write_text(tmux.read_text().replace('exec ', 'for a in "$@"; do [ "$a" = new-session ] && exit 1; done\nexec ', 1))
        self.switch(name, '--agent', 'kimi', '--keep', rc=1)
        self.assertTrue(self.binding(name))
        self.assertEqual(self.archives(), {})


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

# Codex's Linux Keep Switch proof needs a native foreground process whose
# actual descriptor holds the new rollout. Keep the existing hook fake for
# all other cases, and exec in place so the supervisor keeps the original PID.
TRANSFER_AGENT = TRANSFER_AGENT.replace(
    'event("SessionStart")\nfor line in sys.stdin:',
    r'''if sys.platform == "linux" and agent == "codex" and fork_parent:
    holder = home / "switch-native/codex"
    mode_file = home / "switch-target-mode"
    mode = mode_file.read_text() if mode_file.exists() else "confirmed"
    if mode == "exit":
        sys.exit(7)
    rollout = existing.with_name("rollout-" + sid + ".jsonl")
    rollout.write_text(json.dumps(dict(type="session_meta", context=context,
        payload=dict(id=sid, forked_from_id=fork_parent, source="cli", cwd=os.getcwd()))) + "\n")
    if mode == "deferred":
        (home / "switch-rollout-written").touch()
        until = time.monotonic() + 8
        while not (home / "switch-release-composer").exists():
            if time.monotonic() >= until:
                sys.exit(8)
            time.sleep(0.01)
    if mode == "confirmed":
        event("SessionStart", transcript_path=str(rollout))
    os.execv(holder, [str(holder), str(rollout), mode, str(home / ("switch-input-" + sid))])
event("SessionStart")
for line in sys.stdin:''')

_SWITCH_NATIVE = r"""
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <termios.h>
#include <unistd.h>

int main(int argc, char **argv) {
    if (argc != 4) return 2;
    if (strcmp(argv[2], "unowned") != 0 && open(argv[1], O_RDONLY) < 0) return 3;
    struct termios mode;
    if (tcgetattr(0, &mode) != 0) return 4;
    cfmakeraw(&mode);
    if (tcsetattr(0, TCSANOW, &mode) != 0) return 5;
    fputs("\033[?2004h\033[2J\033[H› ", stdout);
    fflush(stdout);
    char bytes[256];
    ssize_t size;
    while ((size = read(0, bytes, sizeof(bytes))) > 0) {
        int file = open(argv[3], O_WRONLY | O_APPEND | O_CREAT, 0600);
        if (file < 0) return 6;
        if (write(file, bytes, (size_t)size) != size) return 7;
        close(file);
    }
    return 0;
}
"""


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
        if sys.platform == 'linux':
            holder = self.root / 'switch-native'
            holder.mkdir()
            source = holder / 'fixture.c'
            source.write_text(_SWITCH_NATIVE)
            subprocess.run(['cc', str(source), '-o', str(holder / 'codex')],
                           check=True, capture_output=True, timeout=30)

    def accounts(self, agent, ids=('work', 'next')):
        for account in ids:
            self.hgs('account', 'add', account, '--provider', agent)

    @unittest.skipUnless(sys.platform == 'linux', 'uses the Linux original Codex process proof')
    def test_keep_switch_reports_exact_codex_target_startup_without_model_input(self):
        self.accounts('codex')
        source = self.start('codex', 'startup-source', '--account', 'work')
        original = self.binding(source)
        source_file = self.binding_file(original)
        rollout = Path(original['transcript'])
        before, history = source_file.read_bytes(), rollout.read_bytes()
        for mode, code in [('deferred', 0), ('exit', 1), ('unowned', 75)]:
            with self.subTest(mode=mode):
                tag = 'startup-' + mode
                target = 'codex/p/' + tag
                (self.root / 'switch-target-mode').write_text(mode)
                flags = ('--agent', 'codex', '--account', 'next', '-n', tag, '--keep',
                         '--expected-run-id', original['run_id'],
                         '--expected-conversation-id', original['conversation_id'])
                if mode == 'deferred':
                    command = [str(test_pause.HGS), 'switch', source, *flags]
                    with subprocess.Popen(command, env=self.env, stdout=subprocess.PIPE,
                                          stderr=subprocess.PIPE, text=True) as process:
                        try:
                            self.wait((self.root / 'switch-rollout-written').exists)
                            self.assertIsNone(process.poll(), 'Switch returned before the composer opened')
                            (self.root / 'switch-release-composer').touch()
                            stdout, stderr = process.communicate(timeout=10)
                            self.assertEqual(process.returncode, code, stdout + stderr)
                            result = subprocess.CompletedProcess(command, code, stdout, stderr)
                        finally:
                            (self.root / 'switch-release-composer').touch()
                            if process.poll() is None:
                                process.kill()
                                process.communicate(timeout=5)
                else:
                    result = self.switch(source, *flags, rc=code)
                current = self.binding(target)
                self.assertEqual(current['fork_parent_id'], original['conversation_id'])
                self.assertEqual(current['account_id'], 'next')
                self.assertNotEqual(current['run_id'], original['run_id'])
                self.assertNotEqual(current['session_id'], original['session_id'])
                if mode == 'deferred':
                    self.assertIn('with its conversation', result.stdout)
                    self.assertFalse(current.get('conversation_id'))
                    rollouts = list((self.root / 'cfg/accounts/next/sessions').rglob('rollout-*.jsonl'))
                    child = [json.loads(path.read_text())['payload'] for path in rollouts if path.name != rollout.name]
                    self.assertEqual(len(child), 1)
                    self.assertEqual(child[0]['forked_from_id'], original['conversation_id'])
                elif mode == 'exit':
                    self.assertNotIn('hgs: switched', result.stdout)
                    self.assertIn('exited before Codex was ready (exit code 7)', result.stderr)
                    self.assertEqual(current['completion_source'], 'supervisor')
                    self.assertEqual(current['exit_code'], 7)
                else:
                    self.assertNotIn('hgs: switched', result.stdout)
                    self.assertIn('startup unconfirmed for run ' + current['run_id'], result.stderr)
                    launches = self.launches('codex')
                    self.assertIn('already uses this name', self.switch(source, *flags, rc=1).stderr)
                    self.assertEqual(self.launches('codex'), launches)
                    self.assertEqual(self.binding(target)['run_id'], current['run_id'])
                if mode != 'deferred':
                    self.assertIn(f'original {source} was kept'.lower(), result.stderr.lower())
                self.assertEqual(source_file.read_bytes(), before)
                self.assertEqual(rollout.read_bytes(), history)
                self.assertEqual(self.archives(), {})
                self.assertFalse(list(self.root.glob('switch-input-*')))

    def check_continued_project(self, keep):
        self.accounts('codex')
        name, node = self.project_by_id(self.start('codex', 'project-source', '--account', 'work'))
        self.hgs('pause', name)
        self.converse(name, 'project context')
        self.check_project_switch(name, node, 'codex', 'next', keep, True)

    @unittest.skipUnless(sys.platform == 'linux', 'Archive original requires Linux Codex readiness')
    def test_continuing_switch_keeps_archived_sources_logical_project(self):
        self.check_continued_project(False)

    def test_continuing_switch_keeps_saved_sources_logical_project(self):
        self.check_continued_project(True)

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
        kept = agent != 'codex'
        target = f'{agent}/p/continued' if kept else name
        flags = ('--keep', '-n', 'continued') if kept else ()
        out = self.switch(name, '--agent', agent, '--account', account, *flags).stdout
        self.assertIn(f'hgs: switched {name} to {target} with its conversation', out)
        self.wait(lambda: self.binding(target).get('run_id') not in (None, before['run_id'])
                  and self.binding(target).get('conversation_id'))
        after = self.binding(target)
        self.assertEqual(after['account_id'], account)
        self.assertEqual(after['fork_parent_id'], before['conversation_id'])
        self.assertEqual(json.loads(Path(after['transcript']).read_text())['context'], ['user request', 'agent reply'])
        copies = list((self.root / profile).rglob('*' + before['conversation_id'] + '.jsonl'))
        self.assertEqual(len(copies), 1, copies)
        for path, body in sources.items():
            self.assertEqual(path.read_bytes(), body, path)
        self.assertFalse([arg for row in self.launches(agent) for arg in row['argv'] if arg.startswith('You continue')])
        self.assertEqual([a['name'] for a in self.archives().values()], [] if kept else [name])
        return target, after

    def test_claude_account_change_continues_the_conversation(self):
        self.accounts('claude')
        _, after = self.moved('claude', ('--account', 'work'))
        self.assertEqual(after['agent_home'], str(self.root / 'cfg/accounts/next'))

    @unittest.skipUnless(sys.platform == 'linux', 'Archive original requires Linux Codex readiness')
    def test_codex_account_change_continues_the_conversation(self):
        self.accounts('codex')
        self.moved('codex', ('--account', 'work'))

    def test_the_native_account_moves_both_ways(self):
        self.accounts('claude')
        name, _ = self.moved('claude')
        self.hgs('pause', name)
        self.converse(name, 'next turn')
        run = self.binding(name)['run_id']
        self.assertIn('with its conversation', self.switch(name, '--agent', 'claude', '--account', 'native-claude', '--keep', '-n', 'back').stdout)
        target = 'claude/p/back'
        self.wait(lambda: self.binding(target).get('run_id') not in (None, run) and self.binding(target).get('conversation_id'))
        back = self.binding(target)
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

    def binding_file(self, record):
        state = self.root / 'state'
        key = hashlib.sha256(record['name'].encode()).hexdigest() + '.json'
        [path] = [path for path in (state / key, state / 'bindings' / key,
                                    state / 'sessions' / (record['session_id'] + '.json'))
                  if path.exists() and json.loads(path.read_text()) == record]
        return path

    def pending_resume(self, name, *, different=False):
        record = self.binding(name)
        path = self.binding_file(record)
        expected = 'different-pending-conversation' if different else record['conversation_id']
        record.update(expected_id=expected, startup_kind='resume', conversation_state='unknown')
        path.write_text(json.dumps(record) + '\n')
        return record, path

    def test_stopped_unconfirmed_resume_can_continue_in_another_account(self):
        for agent in ('claude', 'codex'):
            self.accounts(agent, (f'{agent}-work', f'{agent}-next'))
            for keep in ((True, False) if agent == "codex" and sys.platform == "linux" else (True,)):
                with self.subTest(agent=agent, keep=keep):
                    suffix = 'keep' if keep else 'archive'
                    name = self.start(agent, f'stale-{suffix}', '--account', f'{agent}-work')
                    self.hgs('pause', name)
                    self.converse(name, 'saved before unconfirmed resume')
                    original, path = self.pending_resume(name)
                    history = Path(original['transcript'])
                    before, source = path.read_bytes(), history.read_bytes()
                    tag = f'continued-{suffix}'
                    self.switch(name, '--agent', agent, '--account', f'{agent}-next', '-n', tag,
                                *(['--keep'] if keep else []))
                    target = f'{agent}/p/{tag}'
                    self.wait(lambda: self.binding(target).get('conversation_id'))
                    successor = self.binding(target)
                    self.assertEqual(successor['fork_parent_id'], original['conversation_id'])
                    self.assertEqual(json.loads(Path(successor['transcript']).read_text())['context'],
                                     ['saved before unconfirmed resume'])
                    self.assertEqual(history.read_bytes(), source)
                    archives = [row for row in self.archives().values() if row['name'] == name]
                    if keep:
                        self.assertEqual(path.read_bytes(), before)
                        self.assertEqual(archives, [])
                        self.hgs('fork', name, '-d', '--dry-run')
                    else:
                        [archived] = archives
                        self.assertEqual(archived['run_id'], original['run_id'])
                        self.assertEqual(archived['expected_id'], original['conversation_id'])
                        self.assertFalse(self.binding(name))
                        self.hgs('fork', name, '-d', '--dry-run', '--archive', archived['archive_id'])

    def test_unconfirmed_source_refuses_before_mutating_switch_or_fork(self):
        for agent in ('claude', 'codex'):
            self.accounts(agent, (f'{agent}-work', f'{agent}-next'))
            for kind in ('different', 'live', 'missing-history'):
                with self.subTest(agent=agent, kind=kind):
                    name = self.start(agent, f'pending-{kind}', '--account', f'{agent}-work')
                    if kind != 'live':
                        self.hgs('pause', name)
                    record, path = self.pending_resume(name, different=kind == 'different')
                    if kind == 'missing-history':
                        Path(record['transcript']).unlink()
                    before, histories, launches = path.read_bytes(), self.sources(), self.launches()
                    destination = self.root / f'cfg/accounts/{agent}-next'
                    copies = set(destination.rglob('*.jsonl'))
                    self.hgs('fork', name, '-d', '--dry-run', rc=1)
                    for keep in (True, False):
                        result = self.switch(name, '--agent', agent, '--account', f'{agent}-next',
                                             '-n', 'refused', *(['--keep'] if keep else []), rc=1)
                        self.assertIn('confirmed conversation', result.stderr)
                        self.assertEqual(result.stdout, '')
                        self.assertEqual(path.read_bytes(), before)
                        self.assertEqual(self.archives(), {})
                        self.assertEqual(self.sources(), histories)
                        self.assertEqual(set(destination.rglob('*.jsonl')), copies)
                        self.assertEqual(self.launches(), launches)
                        self.assertFalse(self.binding(f'{agent}/p/refused'))

    def test_keep_refuses_resume_between_terminal_sample_and_binding_publication(self):
        self.accounts('codex')
        name = self.start('codex', 'resume-race', '--account', 'work')
        self.hgs('pause', name)
        self.converse(name, 'saved history at the first Switch sample')
        record, path = self.pending_resume(name)
        before = path.read_bytes()
        target = self.root / 'cfg/accounts/next'
        launches = self.launches()
        self.script('tmux', f'''#!/usr/bin/env python3
import os, pathlib, subprocess, sys, time
args = [{test_pause.TMUX!r}, '-S', {self.socket!r}, '-f', '/dev/null', *sys.argv[1:]]
gate = os.environ.get('SWITCH_SNAPSHOT_GATE')
if gate and sys.argv[1:2] == ['list-panes'] and not pathlib.Path(gate + '.sampled').exists():
    snapshot = subprocess.run(args, capture_output=True, timeout=5)
    pathlib.Path(gate + '.sampled').touch()
    deadline = time.monotonic() + 20
    while not pathlib.Path(gate + '.release').exists():
        if time.monotonic() >= deadline: sys.exit(98)
        time.sleep(0.01)
    sys.stdout.buffer.write(snapshot.stdout)
    sys.stderr.buffer.write(snapshot.stderr)
    sys.exit(snapshot.returncode)
os.execv(args[0], args)
''')
        gate = self.root / 'switch-snapshot'
        supervisor = self.root / 'supervisor-entered'
        release = self.root / 'supervisor-release'
        self.script('held-hgs', f'''#!/usr/bin/env python3
import os, pathlib, sys, time
if sys.argv[1:2] == ['--run']:
    pathlib.Path({str(supervisor)!r}).touch()
    deadline = time.monotonic() + 20
    while not pathlib.Path({str(release)!r}).exists():
        if time.monotonic() >= deadline: sys.exit(98)
        time.sleep(0.01)
os.execv({str(test_pause.HGS)!r}, [{str(test_pause.HGS)!r}, *sys.argv[1:]])
''')
        process = subprocess.Popen([str(test_pause.HGS), 'switch', name, '--agent', 'codex',
                                    '--account', 'next', '--keep', '-n', 'refused'],
                                   env=dict(self.env, SWITCH_SNAPSHOT_GATE=str(gate)),
                                   text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        try:
            self.wait(lambda: gate.with_suffix('.sampled').exists())
            resume = subprocess.run([str(test_pause.HGS), 'resume', name, '-d'],
                                    env=dict(self.env, HGS_EXECUTABLE=str(self.bin / 'held-hgs')),
                                    text=True, capture_output=True, timeout=10)
            self.assertEqual(resume.returncode, 0, resume.stdout + resume.stderr)
            self.wait(supervisor.exists)
            self.assertEqual(path.read_bytes(), before)
            self.assertIn(name, self.t('list-sessions', '-F', '#{session_name}'))
            gate.with_suffix('.release').touch()
            stdout, stderr = process.communicate(timeout=10)
            self.assertEqual(process.returncode, 1, stdout + stderr)
            self.assertEqual(list(target.rglob('*.jsonl')), [])
            self.assertEqual(path.read_bytes(), before)
            self.assertEqual(self.archives(), {})
            self.assertEqual(self.launches(), launches)
            self.assertEqual(self.binding(name)['run_id'], record['run_id'])
        finally:
            gate.with_suffix('.release').touch()
            release.touch()
            if process.poll() is None:
                process.kill()
                process.communicate(timeout=5)

    def test_switch_refusal_and_dry_run_do_not_publish_codex_queue_acceptance(self):
        self.accounts('codex')
        self.start('codex', 'occupied')
        name = self.start('codex', 'queued', '--account', 'work')
        record = self.binding(name)
        path = self.binding_file(record)
        request = str(uuid.uuid4())
        submitted_at = time.time() - 10
        digest = hashlib.sha256(b'queued fixture').hexdigest()
        record.update(input_pending_request=request, input_pending_at=submitted_at,
                      input_pending_digest=digest, input_seen_at=0)
        path.write_text(json.dumps(record) + '\n')
        receipts = self.root / 'state/input_receipts'
        receipts.mkdir(mode=0o700, exist_ok=True)
        receipt = receipts / f'{request}.json'
        receipt.write_text(json.dumps(dict(request_id=request, name=name, run_id=record['run_id'],
                                           conversation_id=record['conversation_id'], digest=digest,
                                           submitted_text='queued fixture', submitted_at=submitted_at,
                                           status='submitted', transport='codex_queue', codex_outbox=True,
                                           native_queued_message_id=str(uuid.uuid4()))))
        receipt.chmod(0o600)
        original, submitted = path.read_bytes(), receipt.read_bytes()
        transcript = Path(record['transcript'])
        history = transcript.read_bytes()
        destination = self.root / 'cfg/accounts/next'
        def contents():
            return {file.relative_to(destination): file.read_bytes() if file.is_file() else None
                    for file in destination.rglob('*')}
        original_destination = contents()
        captures = self.launches()
        for dry in (False, True):
            with self.subTest(dry=dry):
                path.write_bytes(original)
                args = ('free', '--dry-run') if dry else ('occupied',)
                result = self.switch(name, '--agent', 'codex', '--account', 'next', '--keep',
                                     '-n', *args, rc=0 if dry else 1)
                if dry:
                    self.assertIn('would switch', result.stdout)
                else:
                    self.assertIn('already uses this name', result.stderr)
                self.assertEqual(path.read_bytes(), original)
                self.assertEqual(receipt.read_bytes(), submitted)
                self.assertEqual(transcript.read_bytes(), history)
                self.assertEqual(contents(), original_destination)
                self.assertEqual(self.archives(), {})
                self.assertEqual(self.launches(), captures)

    @unittest.skipUnless(sys.platform == 'linux', 'holds Linux staging fsync')
    def test_keep_refuses_background_work_started_during_conversation_staging(self):
        self.accounts('claude')
        release_work = self.install_background_agent('claude', TRANSFER_AGENT, separate_group=True)
        name = self.start('claude', 'live-staging', '--account', 'work')
        record = self.binding(name)
        transcript = Path(record['transcript'])
        destination = self.root / 'cfg/accounts/next'
        slug = ''.join(char if char.isascii() and char.isalnum() else '-' for char in record['launch_dir'])
        parent = destination / 'projects' / slug
        parent.mkdir(parents=True, mode=0o700)
        before = set(destination.rglob('*'))
        history = transcript.read_bytes()
        captures = self.launches()
        library = self.root / 'stage-fsync.so'
        gate = Path(__file__).parent / 'fixtures/opencode-fsync-gate.c'
        subprocess.run(['cc', '-std=c11', '-O2', '-shared', '-fPIC', str(gate), '-ldl',
                        '-o', str(library)], capture_output=True, check=True, timeout=30)
        witness_read, witness_write = os.pipe()
        release_read, release_write = os.pipe()
        try:
            entry = ('import os,sys; env=dict(os.environ,ZERUS_FSYNC_OWNER_PID=str(os.getpid()));'
                     'os.execve(sys.argv[1],sys.argv[1:],env)')
            args = [sys.executable, '-c', entry, str(test_pause.HGS), 'switch', name,
                    '--agent', 'claude', '--account', 'next', '--keep', '-n', 'refused']
            env = dict(self.env, LD_PRELOAD=str(library),
                       ZERUS_FSYNC_PREFIX=str(parent.resolve()) + '/.zerus-conversation-',
                       ZERUS_FSYNC_WITNESS_FD=str(witness_write), ZERUS_FSYNC_RELEASE_FD=str(release_read))
            process = subprocess.Popen(args, env=env, pass_fds=(witness_write, release_read),
                                       stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
            try:
                self.assertTrue(select.select([witness_read], [], [], 10)[0], 'Switch never staged history')
                self.assertEqual(os.read(witness_read, 32), f'{process.pid}\n'.encode())
                self.assertFalse((parent / transcript.name).exists())
                self.t('send-keys', '-t', '=' + name + ':', 'start-work', 'Enter')
                pid = self.root / 'background-pid'
                self.wait(lambda: pid.exists() and pid.read_text().isdigit())
                os.write(release_write, b'r')
                stdout, stderr = process.communicate(timeout=10)
                self.assertEqual(process.returncode, 1, stdout + stderr)
                self.assertIn('background work', stderr)
                self.assertEqual(set(destination.rglob('*')), before)
                self.assertEqual(self.launches(), captures)
                self.assertFalse(self.binding('claude/p/refused'))
                self.assertEqual(self.archives(), {})
                self.assertEqual(self.binding(name), record)
                self.assertEqual(transcript.read_bytes(), history)
            finally:
                if process.poll() is None:
                    process.kill()
                    process.communicate(timeout=5)
        finally:
            release_work.touch()
            for fd in (witness_read, witness_write, release_read, release_write):
                os.close(fd)

    def test_unsupported_archive_switch_never_pauses_or_publishes_history(self):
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
        self.assertIn('Archive original requires', result.stderr)
        self.assertEqual((self.binding(name), self.archives(), self.launches()), (original, {}, launches))
        self.assertFalse(target.exists())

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
        out = self.switch(name, '--agent', 'claude', '--account', 'next', '--keep', '-n', 'study').stdout
        self.assertIn('the conversation cannot move to the other account', out)
        self.assertIn(f'hgs: switched {name} to claude/p/study', out)
        self.assertIn('Zerus session claude/p/lost', self.prompt('claude'))

    def test_kimi_accounts_use_the_study_prompt(self):
        self.accounts('kimi')
        name = self.start('kimi', 'k')
        self.assertEqual(self.switch(name, '--agent', 'kimi', '--account', 'next', '--keep', '-n', 'k-next', '--dry-run').stdout,
                         f'hgs: would switch {name} to kimi/p/k-next\n')
        self.accounts('claude', ('claude-next',))
        claude = self.start('claude', 'c')
        self.assertEqual(self.switch(claude, '--agent', 'claude', '--account', 'claude-next', '--keep', '-n', 'c-next', '--dry-run').stdout,
                         f'hgs: would switch {claude} to claude/p/c-next with its conversation\n')


import test_worktree_lifecycle


class SwitchWorktree(test_worktree_lifecycle.WorktreeLifecycle):
    """A session in a worktree Zerus created for it keeps that folder for its successor."""

    def test_switch_keeps_the_worktree_the_new_session_starts_in(self):
        name = self.start('claude')
        self.wait(lambda: not json.loads(self.hgs('inspect', name)).get('process_work', {}).get('count'))
        result = subprocess.run([str(test_pause.HGS), 'switch', name, '--agent', 'kimi', '--keep'], env=self.env,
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
