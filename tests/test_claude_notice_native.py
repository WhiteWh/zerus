#!/usr/bin/env python3
"""The first-run security notice through the actual hgs supervisor and official Claude.

The profile is unauthenticated and has no onboarding, trust or consent bypass. Its one
credential is the CI fixture key, listed as approved in the private profile, so the
theme chooser is followed by the security notice and then by folder trust.
"""
import json
import subprocess
import time
import unittest
import uuid

import test_claude_theme_native as theme
import test_pause

# The theme fixture with its own nine tests left out (a name the loader cannot
# call is not a test), so that this module runs its two scenarios only.
Base = type('NativeNoticeFixture', (theme.NativeClaudeTheme,), {
    name: None for name in theme.NativeClaudeTheme.__dict__ if name.startswith('test_')})


@unittest.skipUnless(theme.CLAUDE and test_pause.TMUX, 'Set HGS_CLAUDE_TEST_BIN for official Claude first-run notice coverage')
class NativeClaudeNotice(Base):
    def setUp(self):
        super().setUp()
        # The fixture key of the Claude suites, approved in this private profile only.
        self.env.update(ANTHROPIC_API_KEY='fixture-key', ANTHROPIC_BASE_URL='http://127.0.0.1:1')
        self.profile_extra = {'customApiKeyResponses': {'approved': ['fixture-key'], 'rejected': []}}

    def notice(self, record):
        cards = json.loads(self.hgs('inspect', self.name))['pending_questions']
        self.assertEqual(len(cards), 1, cards)
        card = cards[0]
        self.assertEqual((card['source'], card['can_answer'], card['run_id']), ('native_prompt', True, record['run_id']))
        item, = card['questions']
        self.assertEqual((item['question'], item['options']), ('Security notes:', [dict(id='continue', label='Continue')]))
        return card

    def answer(self, card):
        payload = dict(request_id=str(uuid.uuid4()), expected_run_id=card['run_id'], expected_conversation_id='',
                       question_id=card['question_id'], expected_question_hash=card['question_hash'],
                       answers=[dict(question_id='prompt', selected_option_ids=['continue'], text='')])
        return subprocess.run([test_pause.HGS, 'answer', self.name, '--json'], env=self.env, input=json.dumps(payload),
                              text=True, capture_output=True, timeout=30)

    def test_the_notice_is_answered_with_one_enter_and_trust_follows(self):
        record, _ = self.launch('dark', 80, 40)
        self.wait_native(lambda: 'Security notes:' in self.screen(), 'the security notice')
        card = self.notice(record)
        self.assertEqual(self.keys(), [['send-keys', '-t', record['pane'], 'Enter']])
        result = self.answer(card)
        self.assertEqual(result.returncode, 0, result.stderr)
        # The receipt is that of every terminal choice: it names no transport.
        self.assertEqual((json.loads(result.stdout)['status'], json.loads(result.stdout)['question_id']), ('answered', card['question_id']))
        self.assertEqual(self.keys(), [['send-keys', '-t', record['pane'], 'Enter']] * 2)
        self.wait_native(lambda: any(line.strip() in ('Accessing workspace:', 'Trust this folder?')
                                     for line in self.screen().splitlines()), 'the folder trust panel')
        following = json.loads(self.hgs('inspect', self.name))['pending_questions']
        self.assertEqual([c['source'] for c in following], ['claude_folder_trust'])
        self.assertEqual(self.keys(), [['send-keys', '-t', record['pane'], 'Enter']] * 2)

    def test_nothing_is_sent_until_the_person_answers(self):
        record, _ = self.launch('dark', 80, 40)
        self.wait_native(lambda: 'Security notes:' in self.screen(), 'the security notice')
        self.notice(record)
        time.sleep(4)
        self.assertIn('Security notes:', self.screen())
        self.assertEqual(self.keys(), [['send-keys', '-t', record['pane'], 'Enter']])


if __name__=='__main__':unittest.main()
