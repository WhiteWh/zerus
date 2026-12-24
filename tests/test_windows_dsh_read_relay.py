"""The DeepSeek bridge's read relay (WhiteWh fork, src/dsh/bridge.mjs)."""
import shutil
import subprocess
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = r"""
import assert from 'node:assert/strict';
import net from 'node:net';
import { spawn } from 'node:child_process';
import { callTokens, readRelay } from %s;
const started = [], tokens = callTokens();
const fake = `let t='';process.stdin.on('data',d=>t+=d).on('end',()=>{
  console.log(JSON.stringify([JSON.parse(t),process.env.HGS_SESSION,process.env.DSH_SESSION_ID]));
  console.error('note');process.exitCode=3})`;
const relay = readRelay({ command: 'hgs', tokens, environment: id => ({ HGS_SESSION: 'dsh/p/' + id }),
  start: (command, args, options) => { started.push([command, args]);
    return spawn(process.execPath, ['-e', fake], options); } });
await new Promise(done => relay.listen(0, '127.0.0.1', done));
const ask = text => new Promise((resolve, reject) => {
  let reply = '';
  const socket = net.connect(relay.address().port, '127.0.0.1', () => socket.write(text + '\n'));
  socket.on('data', d => reply += d).on('error', reject).on('close', () => resolve(reply && JSON.parse(reply)));
});
const token = tokens.open('conversation');
const argv = ['inspect', 'a "b" & c'];
const reply = await ask(JSON.stringify({ token, argv }));
assert.equal(reply.exit, 3);
assert.equal(reply.stderr, 'note\n');
assert.deepEqual(JSON.parse(reply.stdout), [argv, 'dsh/p/conversation', 'conversation']);
assert.deepEqual(started, [['hgs', ['__dsh-read']]]);
assert.match((await ask(JSON.stringify({ token: 'f'.repeat(64), argv }))).error, /no live tool call/);
assert.match((await ask(JSON.stringify({ argv }))).error, /no live tool call/);
assert.match((await ask(JSON.stringify({ token, argv: 'ls' }))).error, /invalid read/);
assert.equal(await ask('GET / HTTP/1.1'), '');
tokens.close(token);
assert.match((await ask(JSON.stringify({ token, argv }))).error, /no live tool call/);
assert.equal(started.length, 1);
relay.close();
"""


@unittest.skipUnless(shutil.which("node"), "Node.js is needed")
class ReadRelay(unittest.TestCase):
    def test_only_a_live_call_token_runs_the_fixed_read_command(self):
        bridge = (ROOT / "src/dsh/bridge.mjs").as_uri()
        done = subprocess.run(["node", "--input-type=module", "-e", SCRIPT % repr(bridge)],
                              capture_output=True, text=True, timeout=40)
        self.assertEqual(done.returncode, 0, done.stderr)


if __name__ == "__main__":
    unittest.main()
