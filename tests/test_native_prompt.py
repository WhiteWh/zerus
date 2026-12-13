#!/usr/bin/env python3
"""A prompt no reviewed parser reads, on a private tmux socket with a scripted Claude TUI.

This is not official Claude compatibility evidence: the agent below draws committed
frames and moves the marker itself. The official notice is in
tests/test_claude_notice_native.py.
"""
import os
import signal
import unittest
import uuid
from pathlib import Path

import test_input as fixtures
import test_questions as question_fixtures

FAKE = fixtures.SIGNAL_SAFE_READ + r'''
import os, pathlib, re, signal, sys, termios, tty
root = pathlib.Path(os.environ['INPUT_FIXTURE'])
fd = sys.stdin.fileno()
original = termios.tcgetattr(fd)
tty.setraw(fd)
COMPOSER = '─' * 40 + '\n❯\u00a0\n' + '─' * 40 + '\n  ? for shortcuts\n'
selected = None

def screen():
    if (root / 'raw-screen').exists():
        return (root / 'raw-screen').read_text()
    name = (root / 'screen').read_text().strip() if (root / 'screen').exists() else 'claude-security-notes-2.1.346-80x24.txt'
    return COMPOSER if name == 'composer' else pathlib.Path(os.environ['PROMPT_FIXTURES'], name).read_text()

def rows_of(value):
    rows = value.replace('\r\n', '\n').split('\n')
    while rows and not rows[-1].strip():
        rows.pop()
    return rows

def indent(row):
    return len(row) - len(row.lstrip(' '))

def marked(row):
    return row.lstrip(' ').startswith('❯ ')

def label(row):
    return re.sub(r'^ *(❯ )?([0-9]{1,2}[.)] )?', '', row).strip()

def options(rows):
    # The rows the agent really highlights, one row number per line: a label that
    # wraps onto the row under it is printed like an option, but is none.
    if (root / 'selectable').exists():
        return [int(row) for row in (root / 'selectable').read_text().split()]
    # The option rows of a frame that has a marker: its numbered rows, or else
    # the rows that start at the marker's label column in the group around it.
    found = [i for i, row in enumerate(rows) if marked(row)]
    if not found:
        return []
    numbered = [i for i, row in enumerate(rows) if re.match(r'^ *(❯ )?[0-9]{1,2}[.)] ', row)]
    if numbered:
        return numbered
    column = indent(rows[found[0]]) + 2
    first = found[0]
    while first > 0 and rows[first - 1].strip() and indent(rows[first - 1]) >= column:
        first -= 1
    last = found[0]
    while last + 1 < len(rows) and rows[last + 1].strip() and indent(rows[last + 1]) >= column:
        last += 1
    return [i for i in range(first, last + 1) if indent(rows[i]) + (2 if marked(rows[i]) else 0) == column]

def render(*_):
    global selected
    rows = rows_of(screen())
    found = options(rows)
    if (root / 'selection').exists():
        selected = int((root / 'selection').read_text())
        (root / 'selection').unlink()
    if not found:
        selected = None
    else:
        if selected is None:
            selected = next((n for n, i in enumerate(found) if marked(rows[i])), 0)
        selected = max(0, min(selected, len(found) - 1))
        for n, i in enumerate(found):
            if n == selected and not marked(rows[i]):
                rows[i] = ' ' * (indent(rows[i]) - 2) + '❯ ' + rows[i].lstrip(' ')
            if n != selected and marked(rows[i]):
                rows[i] = ' ' * indent(rows[i]) + '  ' + rows[i].lstrip(' ')[2:]
    # Leaving input mode (`\x1b[?2004l`) is what the terminal looks like while a
    # child process holds it: the panel stays on screen and cannot take keys.
    os.write(1, (b'\x1b[?2004l' if (root / 'parked-terminal').exists() else b'\x1b[?2004h') + b'\x1b[2J\x1b[H' + '\r\n'.join(rows).encode())
    if (root / 'screen').exists() and (root / 'screen').read_text().strip() == 'composer':
        # The cursor waits in the composer's input row, as Claude's own does:
        # that is what tells Zerus the first message may be sent.
        os.write(1, b'\x1b[2A\x1b[3G')

signal.signal(signal.SIGUSR1, render)
render()
(root / 'agent-pid').write_text(str(os.getpid()))
try:
    while True:
        value = os.read(fd, 4096)
        if not value:
            break
        with (root / 'received').open('ab') as log:
            log.write(value)
        count = len(options(rows_of(screen())))
        if value in (b'\x1b[A', b'\x1bOA'):
            selected = max(0, (selected or 0) - 1)
            render()
        elif value in (b'\x1b[B', b'\x1bOB'):
            selected = min(count - 1, (selected or 0) + 1)
            render()
        elif value == b'\r':
            rows = rows_of(screen())
            found = options(rows)
            (root / 'submitted').write_text(label(rows[found[selected]]) if found and selected is not None else 'continue')
            if (root / 'exit-on-enter').exists():
                break
            if not (root / 'hold-dialog').exists():
                (root / 'raw-screen').unlink(missing_ok=True)
                (root / 'screen').write_text((root / 'next').read_text().strip() if (root / 'next').exists() else 'composer')
                selected = None
            render()
finally:
    termios.tcsetattr(fd, termios.TCSANOW, original)
'''
NOTICE = 'claude-security-notes-2.1.346-80x24.txt'
CUSTOM_KEY = 'claude-custom-key-2.1.346-80x24.txt'
# Claude Code 2.1.346 at 46 columns: the first label of the auto-mode offer wraps
# onto the row under it, which starts at the label column like an option.
WRAPPED = 'claude-auto-mode-wrapped-46-2.1.346.txt'
class PromptFixture(unittest.TestCase):
    """A private terminal drawing one committed Claude frame, from `screen`."""
    script = fixtures.InputTransport.script
    tmux = fixtures.InputTransport.tmux
    wait_for = fixtures.InputTransport.wait_for
    received = fixtures.InputTransport.received
    write_record = fixtures.InputTransport.write_record
    tearDown = fixtures.InputTransport.tearDown
    inspect = question_fixtures.Questions.inspect
    answer = question_fixtures.Questions.answer

    def setUp(self):
        fixtures_dir = str(Path(__file__).parent / 'fixtures')
        os.environ['PROMPT_FIXTURES'] = fixtures_dir
        self.addCleanup(lambda: os.environ.pop('PROMPT_FIXTURES', None))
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
        self.fixtures = Path(fixtures_dir)
        # A committed frame is drawn whole: the theme chooser of the first run
        # has 37 rows of text, more than the transport's pane of 30.
        self.tmux('resize-window', '-t', self.pane, '-x', '240', '-y', '60')

    def frame(self, name):
        return (self.fixtures / name).read_text()

    def show(self, name, marker):
        (self.root / 'raw-screen').unlink(missing_ok=True)
        (self.root / 'screen').write_text(name)
        os.kill(self.record['pid'], signal.SIGUSR1)
        self.wait_for(lambda: marker in self.tmux('capture-pane', '-p', '-t', self.pane))

    def show_text(self, text, marker):
        (self.root / 'raw-screen').write_text(text)
        os.kill(self.record['pid'], signal.SIGUSR1)
        self.wait_for(lambda: marker in self.tmux('capture-pane', '-p', '-t', self.pane))

    def card(self):
        cards = self.inspect()['pending_questions']
        self.assertEqual(len(cards), 1, cards)
        return cards[0]

    def payload(self, option, card=None, **updates):
        card = card or self.card()
        payload = dict(request_id=str(uuid.uuid4()), expected_run_id=self.run_id,
                       expected_conversation_id='', question_id=card['question_id'],
                       expected_question_hash=card['question_hash'],
                       answers=[dict(question_id='prompt', selected_option_ids=[option], text='')])
        payload.update(updates)
        return payload


class UniversalCard(PromptFixture):
    def test_the_notice_is_one_answerable_card_and_the_first_message_waits(self):
        card = self.card()
        item, = card['questions']
        self.assertEqual((card['source'], card['can_answer'], card['answer_transport'], card['tool_call_id']),
                         ('native_prompt', True, 'claude_tui', 'native_prompt'))
        self.assertEqual(card['question_id'], 'native-prompt:' + card['question_hash'])
        self.assertEqual((item['id'], item['header'], item['question'], item['options']),
                         ('prompt', 'Terminal', 'Security notes:', [dict(id='continue', label='Continue')]))
        self.assertEqual(item['body'], "1. Claude can make mistakes.\nYou're responsible for Claude's actions and should always\n"
                         'review them, especially when running code.\n\n2. Due to prompt injection risks, only use it with code you trust\n'
                         'Learn more: https://code.claude.com/docs/en/security\n\nPress Enter to continue')
        state = self.inspect()
        self.assertEqual((state['phase'], state['attention_id'], state['first_message_can_send']), ('input', card['question_id'], False))
        self.assertEqual(state['status_detail'], 'Claude is waiting for you to continue')
        # The first message waits for the prompt.
        fixtures.InputTransport.send(self, fixtures.InputTransport.payload(self), success=False)
        self.assertEqual(self.received(), b'')

    def test_a_frame_without_a_hint_is_one_answerable_card(self):
        self.show('claude-login-chooser-2.1.346-80x24.txt', 'Select login method:')
        card = self.card()
        item, = card['questions']
        self.assertEqual((card['source'], card['can_answer'], item['question']),
                         ('native_prompt', True, 'Claude Code can be used with your Claude subscription or billed based on API'))
        self.assertEqual(item['body'], 'usage through your Console account.\n\nSelect login method:')
        self.assertEqual(item['options'], [
            dict(id='1', label='Claude account with subscription · Individual, Team, or Enterprise'),
            dict(id='2', label='Anthropic Console account · API usage billing'),
            dict(id='3', label='3rd-party platform · Bedrock, Microsoft Foundry, Google Vertex AI')])
        self.assertEqual(self.inspect()['status_detail'], 'Claude is waiting for your choice')

    def test_a_divided_list_is_read_only_and_gets_no_key(self):
        self.show('claude-model-picker-2.1.327.txt', 'Select model')
        card = self.card()
        item, = card['questions']
        self.assertEqual((card['source'], card['can_answer'], card['answer_transport'], card['answer_unavailable_reason']),
                         ('native_prompt', False, '', 'Answer this in Terminal.'))
        self.assertEqual([option['id'] for option in item['options']], ['1', '2', '3', '4', '5'])
        self.assertIn('waiting for your choice', self.inspect()['status_detail'])
        refusal = self.answer(self.payload('3'), success=False)
        self.assertIn('read-only', refusal)
        self.assertEqual(self.received(), b'')

    def test_a_terminal_the_agent_does_not_own_shows_the_same_card_read_only(self):
        answerable = self.card()

        seen = []

        def card_where(can_answer):
            # `wait_for` returns nothing: the found card is kept here.
            cards = self.inspect()['pending_questions']
            seen[:] = [cards[0]] if cards and cards[0]['can_answer'] is can_answer else []
            return bool(seen)

        # The notice stays on screen while the terminal cannot take keys.
        (self.root / 'parked-terminal').touch()
        os.kill(self.record['pid'], signal.SIGUSR1)
        self.wait_for(lambda: card_where(False))
        parked = seen[0]
        self.assertEqual((parked['source'], parked['can_answer'], parked['answer_transport'], parked['answer_unavailable_reason']),
                         ('native_prompt', False, '', 'Answer this in Terminal.'))
        self.assertEqual((parked['question_id'], parked['question_hash'], parked['questions'][0]['options']),
                         (answerable['question_id'], answerable['question_hash'], []))
        # A read-only notice lists no option, so the answer is refused before any key.
        refused = self.answer(self.payload('continue', parked), success=False)
        self.assertRegex(refused, 'read-only|unknown or duplicate answer option')
        self.assertEqual(self.received(), b'')
        # The same prompt takes the answer once the agent owns its terminal again.
        (self.root / 'parked-terminal').unlink()
        os.kill(self.record['pid'], signal.SIGUSR1)
        self.wait_for(lambda: card_where(True))
        live = seen[0]
        self.assertEqual((live['question_id'], live['answer_transport']), (parked['question_id'], 'claude_tui'))
        self.assertEqual(self.answer(self.payload('continue', live))['status'], 'answered')
        self.assertEqual(self.received(), b'\r')

    def test_the_reviewed_cards_keep_precedence(self):
        self.show('claude-folder-trust-2.1.346-80x24.txt', 'Accessing workspace:')
        self.assertEqual((self.card()['source'], self.card()['can_answer']), ('claude_folder_trust', True))
        self.show('claude-theme-first-run.txt', 'Choose the text style')
        self.assertEqual((self.card()['source'], self.card()['can_answer']), ('startup_terminal_choice', False))


class UniversalAnswer(PromptFixture):
    def test_the_notice_is_answered_with_one_enter_and_the_next_prompt_follows(self):
        card = self.card()
        (self.root / 'next').write_text(CUSTOM_KEY)
        payload = self.payload('continue', card)
        receipt = self.answer(payload)
        # The receipt is that of every terminal choice: it names no transport.
        self.assertEqual((receipt['status'], receipt['question_id']), ('answered', card['question_id']))
        self.assertEqual((self.received(), (self.root / 'submitted').read_text()), (b'\r', 'continue'))
        following = self.card()
        self.assertEqual((following['source'], following['questions'][0]['question']),
                         ('native_prompt', 'Detected a custom API key in your environment'))
        self.assertNotEqual(following['question_id'], card['question_id'])
        # The first answer's receipt never reaches the second card.
        self.assertEqual(self.answer(payload), receipt)
        self.assertEqual(self.received(), b'\r')

    def test_a_frame_without_a_hint_is_answered_with_one_arrow_and_one_enter(self):
        self.show_text(self.frame(CUSTOM_KEY).replace('  enter to confirm · esc to cancel', ''), 'custom API key')
        self.assertEqual(self.inspect()['pending_questions'][0]['can_answer'], True)
        receipt = self.answer(self.payload('1'))
        self.assertEqual(receipt['status'], 'answered')
        self.assertEqual((self.received(), (self.root / 'submitted').read_text()), (b'\x1b[A\r', 'Yes'))
        self.assertEqual(self.inspect()['pending_questions'], [])
        self.assertTrue(self.inspect()['first_message_can_send'])

    def test_the_highlight_on_screen_decides_the_keys(self):
        self.show(CUSTOM_KEY, 'custom API key')
        self.assertEqual(self.answer(self.payload('2'))['status'], 'answered')
        self.assertEqual((self.received(), (self.root / 'submitted').read_text()), (b'\r', 'No (recommended)'))

    def test_the_option_under_a_split_label_is_reached_and_the_fragment_is_not(self):
        rows = self.frame(WRAPPED).rstrip('\n').split('\n')
        self.assertEqual([rows[at].strip() for at in (17, 18, 19)],
                         ['❯ Yes, set auto mode as my default', 'permission mode', 'No, keep manual mode'])
        # The agent highlights its two real options only; the frame lists the fragment between them.
        (self.root / 'selectable').write_text('17 19\n')
        self.show_text(self.frame(WRAPPED), 'Make auto mode your default permission')
        self.assertEqual([option['label'] for option in self.card()['questions'][0]['options']],
                         ['Yes, set auto mode as my default', 'permission mode', 'No, keep manual mode'])
        self.assertEqual(self.answer(self.payload('3'))['status'], 'answered')
        self.assertEqual((self.received(), (self.root / 'submitted').read_text()), (b'\x1b[B\r', 'No, keep manual mode'))

    def test_choosing_the_fragment_of_a_split_label_sends_no_enter(self):
        (self.root / 'selectable').write_text('17 19\n')
        self.show_text(self.frame(WRAPPED), 'Make auto mode your default permission')
        self.assertIn('delivery uncertain', self.answer(self.payload('2'), success=False))
        self.assertNotIn(b'\r', self.received())

    def test_a_rewrapped_frame_with_a_status_row_is_the_same_prompt(self):
        card = self.card()
        rewrapped = self.frame(NOTICE).replace('especially when running code.', 'especially when\n   running code.').rstrip('\n') + '\n\n\n Retry in 4s 12:03:02\n'
        self.show_text(rewrapped, 'Retry in 4s')
        self.assertEqual(self.card()['question_id'], card['question_id'])
        self.assertEqual(self.answer(self.payload('continue', card))['status'], 'answered')
        self.assertEqual(self.received(), b'\r')

    def test_a_changed_frame_sends_nothing(self):
        card = self.card()
        self.show_text(self.frame(NOTICE).replace('Learn more:', 'Unrelated:'), 'Unrelated:')
        self.assertNotEqual(self.card()['question_id'], card['question_id'])
        self.assertIn('no longer pending', self.answer(self.payload('continue', card), success=False))
        self.assertEqual(self.received(), b'')

    def test_a_prompt_that_closes_before_the_keys_sends_nothing(self):
        card = self.card()
        self.show('composer', '? for shortcuts')
        self.answer(self.payload('continue', card), success=False)
        self.assertEqual(self.received(), b'')

    def test_an_enter_the_agent_does_not_take_is_uncertain_and_never_replayed(self):
        (self.root / 'hold-dialog').touch()
        payload = self.payload('continue')
        self.assertIn('delivery uncertain', self.answer(payload, success=False))
        self.assertEqual(self.received(), b'\r')
        self.assertIn('delivery uncertain', self.answer(payload, success=False))
        self.assertEqual(self.received(), b'\r')
        self.assertTrue(self.card()['can_answer'])

    def test_the_agent_exiting_after_enter_is_delivered(self):
        (self.root / 'exit-on-enter').touch()
        self.assertEqual(self.answer(self.payload('continue'))['status'], 'answered')
        self.assertEqual(self.received(), b'\r')


class HintContract(PromptFixture):
    def test_the_hint_contract_harness_answers_the_notice_and_waits_on_a_read_only_frame(self):
        import test_agent_hint_native as hint
        record = dict(agent='claude', conversation_id=None, run_id=self.run_id)
        card = self.card()
        key, answered, answer = hint.startup_answer(self.inspect(), record, set())
        self.assertEqual(key, (self.run_id, card['question_id'], card['question_hash']))
        self.assertEqual((answered['source'], answer), ('native_prompt', dict(question_id='prompt', selected_option_ids=['continue'], text='')))
        self.show('claude-model-picker-2.1.327.txt', 'Select model')
        self.assertIsNone(hint.startup_answer(self.inspect(), record, set()))
        # A universal choice the harness does not know is never answered.
        self.show(CUSTOM_KEY, 'custom API key')
        with self.assertRaises(AssertionError):
            hint.startup_answer(self.inspect(), record, set())
