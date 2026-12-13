#!/usr/bin/env python3
"""Startup trust bridge on a private tmux socket; never trusts a real workspace."""
import json
import os
import signal
import unittest
import uuid
from pathlib import Path

import test_input as fixtures
import test_questions as question_fixtures

FAKE = fixtures.SIGNAL_SAFE_READ + r'''
import os,pathlib,signal,sys,termios,time,tty
root=pathlib.Path(os.environ['INPUT_FIXTURE']);fd=sys.stdin.fileno();original=termios.tcgetattr(fd);tty.setraw(fd)
os.write(1,b'\x1b[?2004h');selected=0;buf=b''
labels=['No, exit','Yes, I trust this folder']
def render(*args):
 global selected
 if (root/'selection').exists(): selected=int((root/'selection').read_text());(root/'selection').unlink()
 target=(root/'target').read_text() if (root/'target').exists() else 'git config'
 folder=(root/'folder').read_text() if (root/'folder').exists() else '/work/example'
 screen=pathlib.Path(os.environ['CLAUDE_TRUST_FIXTURE']).read_text().strip().replace('/work/example',folder).replace('git config',target)
 if (root/'prelude').exists():screen=(root/'prelude').read_text()+screen
 if selected==1: screen=screen.replace('❯ No, exit','  No, exit').replace('  Yes, I trust','❯ Yes, I trust')
 os.write(1,b'\x1b[2J\x1b[H'+screen.replace('\n','\r\n').encode())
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
    while (root/'gate').exists() and not (root/'release').exists():time.sleep(.01)
    if not (root/'hold-dialog').exists():
     if selected==0:sys.exit(0)
     if (root/'transition-input').exists():
      os.write(1,b'\x1b[?2004l\x1b[2J\x1b[HStarting the native input screen');time.sleep(.2)
      if not (root/'hold-input-mode').exists():os.write(1,b'\x1b[?2004h')
     os.write(1,b'\x1b[2J\x1b[HReady for your first message')
   elif buf[0]==27 and len(buf)<3:break
   else:buf=buf[1:]
finally:termios.tcsetattr(fd,termios.TCSANOW,original)
'''

class TrustFixture(unittest.TestCase):
    """A private terminal drawing one Claude folder-trust panel, from `fixture`."""
    fixture = 'claude-folder-trust.txt'
    script = fixtures.InputTransport.script
    tmux = fixtures.InputTransport.tmux
    wait_for = fixtures.InputTransport.wait_for
    received = fixtures.InputTransport.received
    write_record = fixtures.InputTransport.write_record
    tearDown = fixtures.InputTransport.tearDown
    inspect = question_fixtures.Questions.inspect
    answer = question_fixtures.Questions.answer

    def setUp(self):
        os.environ["CLAUDE_TRUST_FIXTURE"] = str(Path(__file__).parent / "fixtures" / self.fixture)
        self.addCleanup(lambda: os.environ.pop("CLAUDE_TRUST_FIXTURE", None))
        original = fixtures.FAKE_AGENT
        try:
            fixtures.FAKE_AGENT = FAKE
            fixtures.InputTransport.setUp(self)
        finally:
            fixtures.FAKE_AGENT = original
        self.conversation_id = ''
        self.record.update(agent='claude', run_identity_version=1, supervisor={},
                           conversation_id=None, launch_dir='/work/example',
                           phase='unknown', activity='unknown', last_event_at=0)
        self.write_record()
        self.card = self.inspect()['pending_questions'][0]

    def payload(self, choice=1, **updates):
        p = dict(request_id=str(uuid.uuid4()), expected_run_id=self.run_id,
                 expected_conversation_id='', question_id=self.card['question_id'],
                 expected_question_hash=self.card['question_hash'],
                 answers=[dict(question_id='trust', selected_option_ids=['trust_'+str(choice)], text='')])
        p.update(updates)
        return p

    def payload_for(self, card, n, **updates):
        # An answer to the universal card of what the pane shows: option `n` in screen order.
        p = dict(request_id=str(uuid.uuid4()), expected_run_id=self.run_id,
                 expected_conversation_id='', question_id=card['question_id'],
                 expected_question_hash=card['question_hash'],
                 answers=[dict(question_id='prompt', selected_option_ids=[str(n)], text='')])
        p.update(updates)
        return p

    def redraw(self, file, value, expected):
        (self.root/file).write_text(value)
        os.kill(self.record['pid'], signal.SIGUSR1)
        self.wait_for(lambda: expected in self.tmux('capture-pane', '-p', '-t', self.pane))

    def hold_screen_read_after_enter(self, ready):
        # The agent acts on Enter only once hgs starts its first screen read
        # after Enter, and that read waits until `ready` (a shell condition;
        # TMUX names the private server). The agent thus changes after hgs's
        # terminal check and before the capture that follows it.
        (self.root/'gate').touch()
        tmux=fixtures.TMUX+' -S "'+str(self.socket)+'" -f /dev/null'
        submitted,release=self.root/'submitted',self.root/'release'
        self.script('tmux','#!/bin/sh\nif [ "$1" = capture-pane ] && [ -e "'+str(submitted)+'" ] && [ ! -e "'+str(release)+'" ]; then\n'
                    ' : > "'+str(release)+'";i=0\n until '+ready.replace('TMUX',tmux)
                    +' || [ $i -ge 200 ]; do i=$((i+1));sleep .01;done\nfi\nexec '+tmux+' "$@"\n')
        return release

    def test_the_hint_contract_harness_answers_this_card(self):
        # The opt-in agent-hint contract answers a known startup card by its
        # exact shape (tests/test_agent_hint_native.py). Every layout keeps it.
        import test_agent_hint_native as hint
        record = dict(agent='claude', conversation_id=None, run_id=self.run_id)
        selected = hint.startup_answer(self.inspect(), record, set())
        # None: the harness waits on a read-only chooser and never answers.
        self.assertIsNotNone(selected, 'the harness would wait at this trust panel')
        key, card, answer = selected
        self.assertEqual(key, (self.run_id, self.card['question_id'], self.card['question_hash']))
        self.assertEqual(answer, dict(question_id='trust', selected_option_ids=['trust_1'], text=''))


class FolderTrust(TrustFixture):
    def test_attention_before_conversation_without_automatic_input(self):
        state = self.inspect()
        self.assertEqual(state['phase'], 'approval')
        self.assertEqual(state['attention_id'], self.card['question_id'])
        self.assertTrue(self.card['can_answer'])
        self.assertIn('17 tool permissions', self.card['questions'][0]['body'])
        self.assertIn('/work/example', self.card['questions'][0]['body'])
        # No conversation to fork yet; model settings wait for the chooser.
        self.assertEqual((state['fork_supported'], state['fork_reason']), (False, 'Wait for a confirmed conversation before forking'))
        self.assertNotIn('fork', state['allowed_actions']);self.assertEqual(state['settings_apply_when'], 'ready')
        p = fixtures.InputTransport.payload(self)
        self.assertIn('trust approval', fixtures.InputTransport.send(self, p, success=False))
        self.assertEqual(self.received(), b'')

    def test_legacy_keychain_prelude_preserves_disclosure_and_explicit_answer(self):
        prefix='hgs: Claude token is in the locked login keychain (ssh context); unlocking it\npassword to unlock /Users/test/Library/Keychains/login.keychain-db: \n\n'
        self.tmux('resize-window','-t','='+self.name+':','-x','120','-y','50')
        self.redraw('prelude',prefix,'password to unlock')
        card=self.inspect()['pending_questions'][0]
        self.assertEqual(card['question_hash'],self.card['question_hash'])
        self.assertIn('17 tool permissions',card['questions'][0]['body'])
        self.assertNotIn('password to unlock',card['questions'][0]['body'])
        self.assertEqual(self.received(),b'')
        self.assertEqual(self.answer(self.payload())['status'],'answered')
        self.assertEqual((self.root/'submitted').read_text(),'Yes, I trust this folder')

    def test_explicit_trust_navigates_then_submits_once(self):
        self.redraw('selection','0','❯ No, exit')
        self.assertEqual(self.inspect()['pending_questions'][0]['question_hash'],self.card['question_hash'])
        p=self.payload();receipt=self.answer(p)
        self.assertEqual(receipt['status'],'answered')
        self.assertEqual((self.root/'submitted').read_text(),'Yes, I trust this folder')
        before=self.received();self.assertEqual(self.answer(p),receipt);self.assertEqual(self.received(),before)
        self.assertEqual(self.inspect()['pending_questions'],[])

    def test_bitwarden_prelude_preserves_disclosure_and_explicit_answer(self):
        prefixes=[
            'Bitwarden master password:\nunlock: SOPS_AGE_KEY loaded for this session.\nrun_claude: secrets unlocked → launching claude\n\n',
            'run_claude: SOPS_AGE_KEY already set — reusing it.\nrun_claude: secrets unlocked → launching claude\n\n',
        ]
        for width,height in [(95,47),(110,35)]:
            self.tmux('resize-window','-t','='+self.name+':','-x',str(width),'-y',str(height))
            for prefix in prefixes:
                self.redraw('prelude',prefix,'launching claude')
                state=self.inspect();card=state['pending_questions'][0]
                self.assertEqual(state['phase'],'approval')
                self.assertEqual(card['question_hash'],self.card['question_hash'])
                self.assertIn('17 tool permissions',card['questions'][0]['body'])
                self.assertIn('and 9 more',card['questions'][0]['body'])
                self.assertNotIn('SOPS_AGE_KEY',card['questions'][0]['body'])
                self.assertEqual(self.received(),b'')
        payload=self.payload();receipt=self.answer(payload)
        self.assertEqual(receipt['status'],'answered')
        self.assertEqual((self.root/'submitted').read_text(),'Yes, I trust this folder')
        before=self.received();self.assertEqual(self.answer(payload),receipt)
        self.assertEqual(self.received(),before)

    def test_unrelated_output_above_the_trust_panel_is_one_answerable_universal_card(self):
        self.tmux('resize-window','-t','='+self.name+':','-x','120','-y','50')
        prefix='Bitwarden master password:\nunlock: SOPS_AGE_KEY loaded for this session.\nrun_claude: secrets unlocked → launching claude\nUnrelated command output\n'
        self.redraw('prelude',prefix,'Unrelated command output')
        state=self.inspect();card=state['pending_questions'][0]
        self.assertEqual((card['source'],card['can_answer'],state['phase']),('native_prompt',True,'input'))
        body=card['questions'][0]['body']
        self.assertIn('17 tool permissions',body)
        self.assertNotIn('Unrelated',body);self.assertNotIn('SOPS_AGE_KEY',body)
        self.assertEqual([o['id'] for o in card['questions'][0]['options']],['1','2'])
        self.assertEqual(self.received(),b'')
        receipt=self.answer(self.payload_for(card,2))
        self.assertEqual(receipt['status'],'answered')
        # The marked option on screen is No; Yes is the second: one arrow and one Enter.
        self.assertEqual((self.root/'submitted').read_text(),'Yes, I trust this folder')
        self.assertEqual(self.received(),b'\x1b[B\r')

    def test_trust_waits_for_verified_input_after_native_startup_transition(self):
        (self.root/'transition-input').touch()
        payload=self.payload();receipt=self.answer(payload)
        self.assertEqual(receipt['status'],'answered')
        before=self.received();self.assertEqual(self.answer(payload),receipt)
        self.assertEqual(self.received(),before)

    def test_unverified_input_after_trust_is_uncertain_and_never_retried(self):
        (self.root/'transition-input').touch();(self.root/'hold-input-mode').touch()
        payload=self.payload()
        self.assertIn('delivery uncertain',self.answer(payload,success=False))
        before=self.received()
        self.assertIn('delivery uncertain',self.answer(payload,success=False))
        self.assertEqual(self.received(),before)

    def test_dialog_replaced_after_the_input_check_is_uncertain(self):
        # The new screen alone, read after the agent left input mode, never acknowledges.
        (self.root/'transition-input').touch();(self.root/'hold-input-mode').touch()
        release=self.hold_screen_read_after_enter(
            'TMUX capture-pane -p -t '+self.pane+' | grep -qF "Starting the native input screen"')
        payload=self.payload()
        self.assertIn('delivery uncertain',self.answer(payload,success=False))
        self.assertTrue(release.exists())
        before=self.received()
        self.assertIn('delivery uncertain',self.answer(payload,success=False))
        self.assertEqual(self.received(),before)

    def test_explicit_decline_can_exit_the_exact_process(self):
        p=self.payload(0);receipt=self.answer(p)
        self.assertEqual(receipt['status'],'answered')
        self.assertEqual((self.root/'submitted').read_text(),'No, exit')
        before=self.received();self.assertEqual(self.answer(p),receipt);self.assertEqual(self.received(),before)

    def test_decline_exit_ending_tmux_during_the_screen_read_is_answered(self):
        release=self.hold_screen_read_after_enter('! TMUX list-sessions >/dev/null 2>&1')
        p=self.payload(0);receipt=self.answer(p)
        self.assertEqual(receipt['status'],'answered')
        self.assertTrue(release.exists())
        self.assertEqual((self.root/'submitted').read_text(),'No, exit')
        self.assertEqual(self.answer(p),receipt)

    def test_changed_target_rejects_stale_approval(self):
        self.redraw('target','different-command','different-command')
        self.assertNotEqual(self.inspect()['pending_questions'][0]['question_hash'],self.card['question_hash'])
        self.answer(self.payload(),success=False)
        self.assertEqual(self.received(),b'')

    def test_a_panel_for_another_folder_is_a_universal_card_the_stale_answer_does_not_reach(self):
        stale=self.card
        self.answer(self.payload(expected_run_id='other'),success=False)
        self.redraw('folder','/other/folder','/other/folder')
        state=self.inspect();card=state['pending_questions'][0]
        self.assertEqual((card['source'],card['question_id']),('native_prompt','native-prompt:'+card['question_hash']))
        self.assertNotEqual(card['question_id'],stale['question_id'])
        self.assertIn('/other/folder',card['questions'][0]['body'])
        self.answer(self.payload(),success=False)
        self.assertEqual(self.received(),b'')
        self.assertEqual(self.answer(self.payload_for(card,2))['status'],'answered')
        self.assertEqual(self.received(),b'\x1b[B\r')

    def test_missing_acknowledgement_is_not_retried(self):
        (self.root/'hold-dialog').touch();p=self.payload()
        self.assertIn('delivery uncertain',self.answer(p,success=False));before=self.received()
        self.assertIn('delivery uncertain',self.answer(p,success=False));self.assertEqual(self.received(),before)


class FolderTrustCompactLayout(TrustFixture):
    """Claude Code 2.1.341 in a short terminal: no blank rows, lowercase key hint."""
    fixture = 'claude-folder-trust-2.1.341-compact.txt'

    def test_card_shows_the_panel_and_waits_for_an_explicit_choice(self):
        state = self.inspect()
        card = state['pending_questions'][0]
        self.assertEqual((card['source'], card['can_answer']), ('claude_folder_trust', True))
        self.assertIn('Quick safety check', card['questions'][0]['body'])
        # The disclosure is shown as Claude printed it here, without blank rows.
        self.assertNotIn('\n\n', card['questions'][0]['body'].split('\n\n', 1)[1])
        self.assertEqual((state['phase'], state['attention_id']), ('approval', card['question_id']))
        self.assertEqual(self.received(), b'')

    def test_explicit_trust_answers_the_lowercase_hint_once(self):
        self.assertEqual(self.answer(self.payload())['status'], 'answered')
        self.assertEqual((self.root/'submitted').read_text(), 'Yes, I trust this folder')
        self.assertEqual(self.received().count(b'\r'), 1)
        self.assertEqual(self.inspect()['pending_questions'], [])


class FolderTrustLowercaseHint(TrustFixture):
    """Claude Code 2.1.341 in a roomy terminal: blank rows, lowercase key hint."""
    fixture = 'claude-folder-trust-2.1.341.txt'

if __name__ == '__main__': unittest.main()
