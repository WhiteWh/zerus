#!/usr/bin/env python3
"""hgs status and hgs version against isolated state, services and peers."""
import fcntl
import hashlib
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
import unittest
import uuid

from helper_custody import HelperCustody

REPO = Path(__file__).resolve().parents[1]
HGS = Path(os.environ.get("HGS_TEST_BIN", REPO / "target/debug/hgs")).resolve()

# Peers: "new" runs this hgs, "old" predates status, "down" is unreachable.
FAKE_SSH = r'''#!/usr/bin/env python3
import os, pathlib, sys
root = pathlib.Path(os.environ['STATUS_FIXTURE'])
host, command = sys.argv[-2], sys.argv[-1]
if host == 'down':
    print('ssh: connect to host down port 22: Connection refused', file=sys.stderr)
    sys.exit(255)
home = root / ('remote-' + host)
env = dict(os.environ, HOME=str(home), HGS_SELF=host, HGS_PEERS='',
           HGS_CONFIG_DIR=str(home / 'config'), HGS_STATE_DIR=str(home / 'state'))
# Keep the fixture lifetime descriptor through the simulated SSH hop.
os.execve('/bin/sh', ['/bin/sh', '-c', command], env)
'''
OLD_HGS = r'''#!/usr/bin/env python3
import json, os, pathlib, sys
pathlib.Path(os.environ['STATUS_FIXTURE'], 'old-calls').open('a').write(' '.join(sys.argv[1:]) + '\n')
if sys.argv[1:] == ['--help']:
    print('usage: hgs [@host] <cmd> [project]\n       hgs [@host] ls                 sessions here and on peers')
elif sys.argv[1:] == ['--version']:
    print('hgs 1.0.0')
elif sys.argv[1:] == ['ls', '--local', '--json']:
    print(json.dumps({'host': 'old', 'ok': True, 'hgs_version': '1.0.0', 'sessions': [
        {'name': 'codex/app/fix', 'activity': 'busy', 'phase': 'tool'},
        {'name': 'claude/app/ask', 'activity': 'idle', 'phase': 'input'},
        {'name': 'claude/app/old', 'state': 'archived'}]}))
else:
    sys.exit(2)
'''


class Status(unittest.TestCase):
    HELPER_TIMEOUT = 30

    def setUp(self):
        self.custody = HelperCustody()
        self.addCleanup(self.custody.close)
        # A finalizer would delete the root even when exit is unconfirmed.
        self.root = Path(tempfile.mkdtemp(prefix='hgs-status-')).resolve()
        self.addCleanup(self.cleanup_listing_fixture)
        self.home = self.root / 'home'
        self.state = self.root / 'state'
        self.config = self.root / 'config'
        for path in (self.home, self.state, self.config):
            path.mkdir()
        # hgs puts ~/.local/bin ahead of Homebrew, which has a real tmux on macOS.
        self.bin = self.home / '.local/bin'
        self.bin.mkdir(parents=True)
        self.env = dict(os.environ, HOME=str(self.home), STATUS_FIXTURE=str(self.root),
                        HGS_CONFIG_DIR=str(self.config), HGS_STATE_DIR=str(self.state),
                        HGS_SELF='local', HGS_PEERS='new old down', HGS_TAB='0',
                        PATH=str(self.bin) + ':' + os.environ['PATH'])
        for variable in ('TMUX', 'TMUX_PANE', 'HGS_RUN_ID', 'HGS_SESSION', 'XDG_STATE_HOME'):
            self.env.pop(variable, None)
        # tmux has no server here; any other command would be an agent launch.
        self.script('tmux', '#!/bin/sh\necho "$*" >> "$STATUS_FIXTURE/tmux-calls"\nexit 1\n')
        self.script('pgrep', '#!/bin/sh\necho "$*" > "$STATUS_FIXTURE/pgrep-args"\n'
                             'exit "$(cat "$STATUS_FIXTURE/desktop" 2>/dev/null || echo 1)"\n')
        self.script('ssh', FAKE_SSH)
        new = self.root / 'remote-new/.local/bin'
        new.mkdir(parents=True)
        (new / 'hgs').symlink_to(HGS)
        (new / 'tmux').symlink_to(self.bin / 'tmux')
        old = self.root / 'remote-old/.local/bin'
        old.mkdir(parents=True)
        (old / 'hgs').write_text(OLD_HGS)
        (old / 'hgs').chmod(0o755)

    def script(self, name, text):
        path = self.bin / name
        path.write_text(text)
        path.chmod(0o755)

    def run_hgs(self, *args, timeout):
        return self.custody.run([str(HGS), *args], env=self.env, capture_output=True,
                                text=True, stdin=subprocess.DEVNULL, timeout=timeout)

    def hgs(self, *args, code=0):
        result = self.run_hgs(*args, timeout=30)
        self.assertEqual(result.returncode, code, result.stderr)
        return result.stdout if code == 0 else result.stdout + result.stderr

    def cleanup_listing_fixture(self):
        # Fleet status can start independent publishers on both computers.
        for root in (self.root, self.root / 'remote-new'):
            if not (root / 'state/listing-metadata').is_dir():
                continue
            env = dict(self.env, HGS_STATE_DIR=str(root / 'state'),
                       HGS_CONFIG_DIR=str(root / 'config'), HGS_PEERS='')
            disabled = self.custody.run(
                [str(HGS), 'listing-index', 'disable', '--json'], env=env,
                capture_output=True, text=True, check=True, timeout=15)
            self.assertEqual(json.loads(disabled.stdout)['state'], 'disabled')
        # Refusal of the last foreground read can still leave a new helper.
        try:
            self.custody.wait_until(time.monotonic() + self.HELPER_TIMEOUT)
        except (OSError, RuntimeError) as error:
            self.fail(f'{error}; retained {self.root}')
        shutil.rmtree(self.root)

    def hold(self, path):
        path.parent.mkdir(parents=True, exist_ok=True)
        lock = path.open('a')
        fcntl.flock(lock, fcntl.LOCK_EX)
        self.addCleanup(lock.close)
        return lock

    def test_version_command_matches_the_flag_and_routes_to_peers(self):
        version = self.hgs('--version')
        self.assertRegex(version, r'^hgs \d+\.\d+\.\d+\n$')
        self.assertEqual(self.hgs('version'), version)
        self.assertEqual(self.hgs('@new', 'version'), version)
        self.assertEqual(self.hgs('@old', '--version'), 'hgs 1.0.0\n')
        self.assertIn('down unreachable', self.hgs('@down', 'version', code=3))

    def test_local_status_reports_sessions_and_services(self):
        (self.root / 'desktop').write_text('0')
        recovery = self.hold(self.state / 'recovery/worker.lock')
        connector_state = self.root / 'connector'
        (self.config / 'mobile').mkdir()
        (self.config / 'mobile/connector.json').write_text(json.dumps({'state_dir': str(connector_state)}))
        connector = self.hold(connector_state / 'connector.lock')
        status = json.loads(self.hgs('status', '--local', '--json'))
        self.assertEqual((status['host'], status['ok']), ('local', True))
        self.assertEqual(status['executable'], str(HGS))
        self.assertEqual(status['sessions']['live'], 0)
        self.assertEqual(status['services'], {'desktop': 'running', 'swarm_worker': 'stopped',
                                              'recovery_worker': 'running', 'mobile_connector': 'running',
                                              'team_worker': None})
        self.assertEqual((self.root / 'pgrep-args').read_text().split(),
                         ['-x', '-u', str(os.getuid()), 'hgs-tray'])
        (self.root / 'desktop').write_text('1')
        recovery.close()
        connector.close()
        services = json.loads(self.hgs('status', '--local', '--json'))['services']
        self.assertEqual((services['desktop'], services['recovery_worker'], services['mobile_connector']),
                         ('stopped', 'stopped', 'stopped'))
        (self.config / 'mobile/connector.json').unlink()
        self.assertEqual(json.loads(self.hgs('status', '--local', '--json'))['services']['mobile_connector'],
                         'not_configured')

    def test_team_worker_status_distinguishes_unused_stopped_and_running(self):
        def status():
            return json.loads(self.hgs('status','--local','--json'))['services']['team_worker']
        self.assertIsNone(status())
        teams=self.state/'teams';self.assertFalse(teams.exists())
        teams.mkdir(parents=True)
        # The status probe checks existence and ownership of the separate worker
        # lock, not the contents of a database or a worker process launch.
        database=teams/'teams.sqlite3';database.write_bytes(b'unchanged synthetic marker')
        before=database.read_bytes()
        self.assertEqual(status(),'stopped')
        worker=self.hold(teams/'worker.lock')
        self.assertEqual(status(),'running')
        worker.close()
        self.assertEqual(status(),'stopped')
        self.assertEqual(database.read_bytes(),before)

    def test_fleet_status_names_each_peer_and_never_launches_an_agent(self):
        text = self.hgs('status')
        self.assertIn('local (this computer): hgs ', text)
        self.assertIn('  Desktop app: not running\n', text)
        self.assertIn('\nnew: hgs ', text)
        self.assertIn('\nold: hgs 1.0.0\n  Sessions: 2 live (1 working, 1 need attention); 1 archived\n'
                      '  Services: not reported; update hgs on old to see them\n', text)
        self.assertIn('\ndown: offline: ssh: connect to host down port 22: Connection refused\n', text)
        fleet = json.loads(self.hgs('status', '--json'))
        self.assertEqual([m['host'] for m in fleet], ['local', 'new', 'old', 'down'])
        self.assertEqual(fleet[1]['services']['desktop'], 'stopped')
        self.assertIsNone(fleet[2]['services'])
        # The older peer only answered help and its listing.
        calls = (self.root / 'old-calls').read_text().splitlines()
        self.assertEqual(set(calls), {'--help', 'ls --local --json'})
        tmux = (self.root / 'tmux-calls').read_text()
        self.assertNotIn('new-session', tmux)

    @unittest.skipUnless(sys.platform.startswith('linux') and shutil.which('tmux'), 'qualified Linux listing activation')
    def test_counts_match_full_listing_as_sessions_and_coverage_change(self):
        def wait_ready():
            enabled=self.hgs('listing-index','enable','--json')
            self.assertEqual(json.loads(enabled)['state'],'building')
            deadline=time.monotonic()+10
            while time.monotonic()<deadline:
                status=json.loads(self.hgs('listing-index','status','--json'))
                if status.get('state')=='ready':return
                time.sleep(.05)
            self.fail('synthetic listing index did not become ready')
        def saved(index,phase='interrupted',activity='idle'):
            name=f'codex/example/session-{index:04}'
            identifier=str(uuid.uuid4())
            record=dict(version=1,name=name,agent='codex',session_id=identifier,run_id=f'run-{index}',
                        conversation_id=str(uuid.uuid4()),journal_name='session:'+identifier,
                        created=index,updated=index,phase=phase,activity=activity,
                        cwd='/srv/example',base=['codex'],prompt='Synthetic public request')
            path=self.state/(hashlib.sha256(name.encode()).hexdigest()+'.json')
            path.write_text(json.dumps(record))
            return record,path
        def expected(rows):
            result={key:0 for key in ('working','attention','ready','other','stopped','archived')}
            for row in rows:
                if row.get('state')=='archived':result['archived']+=1
                elif row.get('state') in ('stopped','paused'):result['stopped']+=1
                elif row.get('phase') in ('approval','input','error'):result['attention']+=1
                elif row.get('activity')=='busy':result['working']+=1
                elif row.get('activity')=='idle':result['ready']+=1
                else:result['other']+=1
            result['live']=sum(result[key] for key in ('working','attention','ready','other'))
            return result
        def listed():
            deadline=time.monotonic()+8
            while time.monotonic()<deadline:
                result=self.run_hgs('ls','--json','--local',timeout=12)
                if result.returncode==0:return json.loads(result.stdout)
                time.sleep(.05)
            self.fail(result.stderr)
        def parity():
            listing=listed()
            expected_counts=expected(listing['sessions'])
            archived=listing.get('archive_page',{}).get('total')
            if archived is not None:
                expected_counts['archived']=archived
                expected_counts['archived_total_capped']=listing['archive_page'].get('total_capped') is True
            actual=json.loads(self.hgs('status','--local','--json'))['sessions']
            self.assertEqual(actual,expected_counts)
        native=self.root/'native-sessions.json'
        native.write_text('[]')
        self.script('tmux',r'''#!/usr/bin/env python3
import json, os, pathlib, sys
rows=json.loads(pathlib.Path(os.environ['STATUS_FIXTURE'],'native-sessions.json').read_text())
if 'list-clients' in sys.argv:sys.exit(0)
if 'list-sessions' in sys.argv:
 for row in rows:print('\t'.join([row['name'],'0','1','$'+str(row['index']),row['run']+'\t']))
elif 'list-panes' in sys.argv:
 for row in rows:print('\t'.join([row['name'],'$'+str(row['index']),'%'+str(row['index']),'0',row['run']]))
else:sys.exit(1)
''')
        live=[]
        started=subprocess.check_output(['ps','-p',str(os.getpid()),'-o','lstart='],env=dict(self.env,LC_ALL='C',TZ='UTC'),text=True).strip()
        for index,phase,activity in [(1,'idle','idle'),(2,'working','busy'),(3,'input','busy')]:
            record,path=saved(100+index,phase,activity)
            record.update(pane='%'+str(index),pid=os.getpid(),process_start=started)
            path.write_text(json.dumps(record))
            live.append(dict(index=index,name=record['name'],run=record['run_id']))
        native.write_text(json.dumps(live))
        parity()
        for index in (1,2,3):
            name=f'codex/example/session-{100+index:04}'
            (self.state/(hashlib.sha256(name.encode()).hexdigest()+'.json')).unlink()
        native.write_text('[]')
        wait_ready()
        parity()
        saved(0)
        saved(1,phase='working',activity='busy')
        deadline=time.monotonic()+8
        while time.monotonic()<deadline:
            listing=listed()
            if len(listing['sessions'])==2:break
            time.sleep(.05)
        parity()
        record,path=saved(2,phase='input',activity='busy')
        deadline=time.monotonic()+8
        while time.monotonic()<deadline:
            listing=listed()
            if len(listing['sessions'])==3:break
            time.sleep(.05)
        parity()
        record['phase']='interrupted';record['activity']='idle';path.write_text(json.dumps(record))
        deadline=time.monotonic()+8
        while time.monotonic()<deadline:
            listing=listed()
            if listing['sessions'][2].get('phase')=='interrupted':break
            time.sleep(.05)
        parity()
        (self.state/'read-marks.json').write_text(json.dumps({'version':1,'sessions':{'session:'+record['session_id']:{'conversation':{'reply_id':'one','at':1.0}}}}))
        parity()
        path.unlink()
        deadline=time.monotonic()+8
        while time.monotonic()<deadline:
            listing=listed()
            if len(listing['sessions'])==2:break
            time.sleep(.05)
        parity()
        disabled=self.hgs('listing-index','disable','--json')
        self.assertEqual(json.loads(disabled)['state'],'disabled')
        deadline=time.monotonic()+5
        while time.monotonic()<deadline:
            try:
                with (self.state/'listing-coverage-v1/certified-worker.lock').open('rb') as worker:
                    fcntl.flock(worker,fcntl.LOCK_EX|fcntl.LOCK_NB)
                break
            except FileNotFoundError:break
            except BlockingIOError:time.sleep(.02)
        else:self.fail('private metadata worker did not stop')
        (self.state/'listing-metadata/disabled').unlink()
        with sqlite3.connect(self.state/'listing-metadata/certified/index.sqlite3') as db:
            db.execute('UPDATE meta SET ready=0')
        blocked=self.hold(self.state/'listing-coverage-v1/launch.lock')
        refused=self.hgs('status','--local','--json',code=1)
        self.assertIn('stale or unavailable',refused)
        blocked.close()
        shutil.move(self.state/'listing-metadata/certified',self.state/'listing-metadata/certified-retained')
        (self.state/'listing-metadata/certified').write_text('unavailable synthetic index')
        refused=self.hgs('status','--local','--json',code=1)
        self.assertIn('not a directory',refused.lower())

    @unittest.skipUnless(sys.platform == 'darwin', 'Darwin certified listing')
    def test_status_above_the_legacy_inventory_cap_uses_certified_counts(self):
        for index in range(257):
            name=f'codex/example/saved-{index:04}'
            record=dict(version=1,name=name,agent='codex',session_id=str(uuid.uuid4()),run_id=f'run-{index}',
                        conversation_id=str(uuid.uuid4()),created=index,updated=index,phase='interrupted',activity='idle',
                        cwd='/srv/example',base=['codex'],prompt='Synthetic public request')
            (self.state/(hashlib.sha256(name.encode()).hexdigest()+'.json')).write_text(json.dumps(record))
        status=json.loads(self.hgs('status','--local','--json'))
        listing=json.loads(self.hgs('ls','--json','--local'))
        self.assertEqual(status['sessions']['stopped'],257)
        self.assertEqual(status['sessions']['live'],0)
        self.assertEqual(status['sessions']['stopped'],len(listing['sessions']))
        self.assertEqual(json.loads(self.hgs('listing-index', 'status', '--json'))['state'], 'ready')

    def test_one_machine_and_invalid_requests(self):
        status = json.loads(self.hgs('@new', 'status', '--json'))
        self.assertEqual((status['host'], status['ok']), ('new', True))
        self.assertIn('services', status)
        self.assertIn('down: offline', self.hgs('@down', 'status', code=3))
        self.assertIn('usage: hgs [@host] status', self.hgs('status', '--all', code=1))
        self.assertIn('only reads', self.hgs('--dry-run', 'status', code=1))
        self.assertIn('hgs [@host] status [--json] [--local]', self.hgs('--help'))


if __name__ == '__main__':
    unittest.main()
