#!/usr/bin/env python3
"""Startup trust bridge on a private tmux socket; never changes native folder trust."""
import fcntl
import hashlib
import json
import os
import signal
import subprocess
import unittest
import uuid

import test_input as fixtures
from test_questions import Questions, native_choice

FAKE = fixtures.SIGNAL_SAFE_READ + r'''
import os,pathlib,signal,sys,termios,tty
root=pathlib.Path(os.environ['INPUT_FIXTURE']);fd=sys.stdin.fileno();original=termios.tcgetattr(fd);tty.setraw(fd)
os.write(1,b'\x1b[?2004h');selected=0;buf=b''
labels=['Trust and continue','Quit']
def render(*args):
 global selected
 if (root/'selection').exists(): selected=int((root/'selection').read_text());(root/'selection').unlink()
 global labels
 if (root/'labels').exists(): labels=(root/'labels').read_text(encoding='utf-8').split('\n')
 back=(root/'overview').exists()
 if back: labels=['Trust and continue','Back to Agent Command Center']
 target=(root/'target').read_text() if (root/'target').exists() else 'uvx'
 folder=(root/'folder').read_text() if (root/'folder').exists() else '/work/example'
 note=(root/'note').read_text(encoding='utf-8').split('\n') if (root/'note').exists() else []
 lines=['Folder access',folder,'']+(note+[''] if note else [])+[
  'Trust this folder? Codex can read, edit, and run files here, subject to your permission',
  'settings. Folder settings can run code automatically, even without a model request.',
  'Continue only if you trust these files. Your trust decision will be saved.' if target=='uvx' else 'Changed disclosure','']
 for i,label in enumerate(labels):lines += [('› ' if selected==i else '  ')+str(i+1)+'. '+label]
 lines += ['','enter continue · esc back' if back else 'enter continue · esc quit']
 os.write(1,b'\x1b[2J\x1b[H'+'\r\n'.join(lines).encode())
signal.signal(signal.SIGUSR1,render);render();(root/'agent-pid').write_text(str(os.getpid()))
try:
 while True:
  value=read_input(fd)
  if not value:break
  with (root/'received').open('ab') as f:f.write(value)
  buf+=value
  while buf:
   if buf.startswith((b'\x1b[A',b'\x1bOA')):selected=max(0,selected-1);buf=buf[3:];render()
   elif buf.startswith((b'\x1b[B',b'\x1bOB')):selected=min(1,selected+1);buf=buf[3:];render()
   elif buf.startswith(b'\r'):
    buf=buf[1:];(root/'submitted').write_text(labels[selected])
    if not (root/'hold-dialog').exists():
     if selected==1 and (not (root/'overview').exists() or (root/'exit-back').exists()):sys.exit(0)
     text='Agent command center' if selected==1 else 'Ready for your first message'
     os.write(1,b'\x1b[2J\x1b[H'+text.encode())
   elif buf[0]==27 and len(buf)<3:break
   else:buf=buf[1:]
finally:termios.tcsetattr(fd,termios.TCSANOW,original)
'''

class FolderTrust(unittest.TestCase):
    script = fixtures.InputTransport.script
    tmux = fixtures.InputTransport.tmux
    wait_for = fixtures.InputTransport.wait_for
    received = fixtures.InputTransport.received
    write_record = fixtures.InputTransport.write_record
    tearDown = fixtures.InputTransport.tearDown
    inspect = Questions.inspect
    answer = Questions.answer

    def setUp(self):
        original = fixtures.FAKE_AGENT
        try:
            fixtures.FAKE_AGENT = FAKE
            fixtures.InputTransport.setUp(self)
        finally:
            fixtures.FAKE_AGENT = original
        self.conversation_id = ''
        self.record.update(agent='codex', run_identity_version=1, supervisor={},
                           conversation_id=None, launch_dir='/work/example',
                           phase='unknown', activity='unknown', last_event_at=0)
        self.write_record()
        self.card = self.inspect()['pending_questions'][0]

    def payload(self, choice=0, **updates):
        p = dict(request_id=str(uuid.uuid4()), expected_run_id=self.run_id,
                 expected_conversation_id='', question_id=self.card['question_id'],
                 expected_question_hash=self.card['question_hash'],
                 answers=[dict(question_id='trust', selected_option_ids=['trust_'+str(choice)], text='')])
        p.update(updates)
        return p

    def redraw(self, file, value, expected):
        (self.root/file).write_text(value, encoding='utf-8')
        os.kill(self.record['pid'], signal.SIGUSR1)
        self.wait_for(lambda: expected in self.tmux('capture-pane', '-p', '-t', self.pane))

    def test_attention_before_conversation_without_automatic_input(self):
        state = self.inspect()
        self.assertEqual(state['phase'], 'approval')
        self.assertEqual(state['attention_id'], self.card['question_id'])
        self.assertTrue(self.card['can_answer'])
        self.assertIn('Folder settings can run code automatically', self.card['questions'][0]['body'])
        self.assertIn('/work/example', self.card['questions'][0]['body'])
        p = fixtures.InputTransport.payload(self)
        self.assertIn('trust approval', fixtures.InputTransport.send(self, p, success=False))
        self.assertEqual(self.received(), b'')

    def test_fork_and_settings_wait_for_the_choice_as_dispatch_does(self):
        # Before the first message a fork has no conversation to copy, and
        # model settings need the empty prompt behind the chooser. Inspect
        # reports both as dispatch refuses them, and nothing is typed.
        (self.root/'.codex').mkdir(exist_ok=True)
        (self.root/'.codex/models_cache.json').write_text(json.dumps({'models':[
            {'slug':'gpt-6-astra','supported_reasoning_levels':[{'effort':'high'}]}]}))
        info=self.inspect();reason="Wait for the agent's empty prompt before changing model settings"
        self.assertEqual((info['fork_supported'],info['fork_reason']),(False,'Wait for a confirmed conversation before forking'))
        self.assertNotIn('fork',info['allowed_actions'])
        self.assertEqual((info['settings_change_supported'],info['settings_change_reason'],info['settings_apply_when']),
                         (False,reason,'ready'))
        request=dict(request_id=str(uuid.uuid4()),expected_run_id=self.run_id,expected_conversation_id='',
                     model='gpt-6-astra',effort='high')
        r=subprocess.run([str(fixtures.HGS),'settings',self.name,'--json'],env=self.env,input=json.dumps(request),
                         text=True,capture_output=True,timeout=12)
        self.assertNotEqual(r.returncode,0,r.stdout);self.assertIn(reason,r.stderr)
        self.assertEqual(self.received(),b'')

    def test_explicit_trust_navigates_then_submits_once(self):
        self.redraw('selection','1',"› 2. Quit")
        self.assertEqual(self.inspect()['pending_questions'][0]['question_hash'],self.card['question_hash'])
        p=self.payload();receipt=self.answer(p)
        self.assertEqual(receipt['status'],'answered')
        self.assertEqual((self.root/'submitted').read_text(),'Trust and continue')
        before=self.received();self.assertEqual(self.answer(p),receipt);self.assertEqual(self.received(),before)
        self.assertEqual(self.inspect()['pending_questions'],[])

    def test_explicit_decline_can_exit_the_exact_process(self):
        p=self.payload(1);receipt=self.answer(p)
        self.assertEqual(receipt['status'],'answered')
        self.assertEqual((self.root/'submitted').read_text(),"Quit")
        before=self.received();self.assertEqual(self.answer(p),receipt);self.assertEqual(self.received(),before)

    def overview(self):
        self.redraw('overview', '1', 'esc back')
        self.card = self.inspect()['pending_questions'][0]
        self.assertTrue(self.card['can_answer'])
        self.assertEqual(self.card['questions'][0]['options'][1]['label'], 'Back to Agent Command Center')

    def test_explicit_back_keeps_the_process_and_is_not_replayed(self):
        self.overview()
        self.assertEqual(self.received(), b'')
        p = self.payload(1)
        receipt = self.answer(p)
        self.assertEqual(receipt['status'], 'answered')
        self.assertEqual((self.root/'submitted').read_text(), 'Back to Agent Command Center')
        os.kill(self.record['pid'], 0)
        before = self.received()
        self.assertEqual(self.answer(p), receipt)
        self.assertEqual(self.received(), before)
        self.assertEqual(self.inspect()['pending_questions'], [])

    def test_overview_trust_is_explicit_and_a_variant_change_refuses_without_input(self):
        old = self.payload()
        self.overview()
        self.answer(old, success=False)
        self.assertEqual(self.received(), b'')
        receipt = self.answer(self.payload())
        self.assertEqual(receipt['status'], 'answered')
        self.assertEqual((self.root/'submitted').read_text(), 'Trust and continue')

    def test_back_cannot_use_quits_exit_acknowledgement(self):
        self.overview()
        (self.root/'exit-back').touch()
        p = self.payload(1)
        self.assertIn('delivery uncertain', self.answer(p, success=False))
        before = self.received()
        self.assertIn('delivery uncertain', self.answer(p, success=False))
        self.assertEqual(self.received(), before)

    def test_changed_target_rejects_stale_approval(self):
        self.redraw('target','different-command','Changed disclosure')
        changed=self.inspect()['pending_questions'][0]
        self.assertNotEqual(changed['question_hash'],self.card['question_hash'])
        self.assertIn('Changed disclosure',changed['questions'][0]['body'])
        self.answer(self.payload(),success=False)
        self.assertEqual(self.received(),b'')

    def test_git_root_note_names_repository_root(self):
        self.redraw('note','Note: You\u2019re in a subdirectory of a Git project. Trusting will apply to the repository\nroot:\n/work/repository','/work/repository')
        card=self.inspect()['pending_questions'][0]
        self.assertNotEqual(card['question_hash'],self.card['question_hash'])
        self.assertEqual(card['questions'][0]['question'],'Trust this Git repository?')
        self.assertIn('repository root: /work/repository',card['questions'][0]['body'])
        self.answer(self.payload(),success=False)
        self.assertEqual(self.received(),b'')
        self.card=card;receipt=self.answer(self.payload())
        self.assertEqual(receipt['status'],'answered')
        self.assertEqual((self.root/'submitted').read_text(),'Trust and continue')

    def test_unfamiliar_text_is_verbatim_and_answerable(self):
        self.redraw('note','Note: A newer Codex explains\nsomething else.','something else.')
        card=self.inspect()['pending_questions'][0]
        native=card['questions'][0]
        self.assertEqual(native['question'],'Allow Codex folder access?')
        self.assertIn('Note: A newer Codex explains something else.',native['body'])
        self.assertEqual([o['description'] for o in native['options']],['',''])
        self.card=card;receipt=self.answer(self.payload(1))
        self.assertEqual(receipt['status'],'answered')
        self.assertEqual((self.root/'submitted').read_text(),'Quit')

    def test_changed_folder_and_run_reject_without_input(self):
        self.answer(self.payload(expected_run_id='other'),success=False)
        self.redraw('folder','/other/folder','/other/folder')
        self.assertIn('/other/folder',native_choice(self,'Folder access')['questions'][0]['body'])
        self.answer(self.payload(),success=False)
        self.assertEqual(self.received(),b'')

    def test_reworded_choice_is_answerable_only_with_its_current_card(self):
        self.redraw('labels','Trust and start\nQuit','Trust and start')
        card=native_choice(self,'Folder access')
        self.assertEqual([o['label'] for o in card['questions'][0]['options']],['Trust and start','Quit'])
        self.assertIn('Folder settings can run code automatically',card['questions'][0]['body'])
        p=fixtures.InputTransport.payload(self)
        fixtures.InputTransport.send(self,p,success=False)
        self.assertEqual(self.received(),b'')
        # While Zerus drives a native picker itself, that picker is no startup wait.
        path=self.state/'native-input'/(hashlib.sha256(self.name.encode()).hexdigest()+'.lock')
        path.parent.mkdir(mode=0o700,exist_ok=True)
        with path.open('a') as held:
            fcntl.flock(held,fcntl.LOCK_EX)
            state=self.inspect()
            self.assertEqual(state['pending_questions'],[])
            self.assertNotIn('waiting for a choice',state.get('status_detail',''))
        self.assertEqual(native_choice(self,'Folder access'),card)
        self.answer(self.payload(),success=False)
        self.assertEqual(self.received(), b'')
        self.card = card
        payload = self.payload(answers=[dict(question_id='prompt', selected_option_ids=['2'], text='')])
        receipt = self.answer(payload)
        self.assertEqual(receipt['status'], 'answered')
        self.assertEqual((self.root/'submitted').read_text(), 'Quit')
        self.assertEqual(self.answer(payload), receipt)
        self.assertEqual(self.received().count(b'\r'), 1)

    def test_missing_acknowledgement_is_not_retried(self):
        (self.root/'hold-dialog').touch();p=self.payload()
        self.assertIn('delivery uncertain',self.answer(p,success=False));before=self.received()
        self.assertIn('delivery uncertain',self.answer(p,success=False));self.assertEqual(self.received(),before)

if __name__ == '__main__': unittest.main()
