// HGS adapter for the reviewed official @deepseek-ai/dsh hosts listed in
// state/dsh.rs. The ping version identifies the resident adapter.
// Loaded through its supported Cordis --patch extension mechanism. No fork of
// the engine, credential copying, HTTP authentication bypass or PTY injection.
// One method wrapper adds explicit environment entries, the subprocess
// service's documented caller entries, to processes a tool call starts.
import net from 'node:net';
import fs from 'node:fs/promises';
import path from 'node:path';
import os from 'node:os';
import { spawn } from 'node:child_process';
import { checkCommand } from './command-guard.mjs';
import { review } from './approval-review.mjs';
import { closeSync, constants, fstatSync, openSync, readSync } from 'node:fs';
import { join } from 'node:path';
import { createHash, randomBytes, randomUUID } from 'node:crypto';
import { AsyncLocalStorage } from 'node:async_hooks';
import { isDeepStrictEqual } from 'node:util';

export const name = 'hgs-native-dsh';
const MAX_MESSAGE_ATTACHMENTS = 32;

// zerus-ppd26. One host serves every DeepSeek session of its agent home, so
// its own environment names no session: hgs starts it without the markers of
// whichever session launched it. Every tool call's processes instead carry
// HGS_AGENT=dsh and exactly the calling session's own markers, or none of
// them; an explicit undefined entry is the subprocess service's tombstone
// that removes an inherited value. Never a partial or inherited set.
const SESSION_MARKERS = Object.freeze(['HGS_SESSION', 'HGS_RUN_ID', 'HGS_SESSION_ID', 'HGS_ACCOUNT_ID']);
const IDENTITY_BYTES = 4096;
const RESUME_REQUEST = /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/;
const RESUME_RECEIPTS = 4096;
const NATIVE_SESSION = /^session-[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
const FILE_BYTES = 10 * 1024 * 1024;
const FILE_TOTAL_BYTES = 20 * 1024 * 1024;

// Only an ordinary forever-waiting request of this exact owned root may
// grant parent routing. Timed waits and typed approval/plan intents stay manual.
export function blockingQuestion(request, agent) {
  // A blocking ask with a host deadline carries timeout separately from
  // the foreground wait. Only questions without either timer may route.
  if (request.timeout !== undefined || request.timeoutMs !== undefined) return false;
  const wait = request.wait;
  const forever = wait === undefined || (wait !== null && typeof wait === 'object' && !Array.isArray(wait)
    && typeof wait.callId === 'string' && wait.callId.length > 0
    && (wait.timed === undefined || wait.timed === false));
  return Boolean(agent && request.agent === agent && forever
    && Array.isArray(request.questions) && request.questions.length > 0
    && request.questions.every(item => item !== null && typeof item === 'object' && !Array.isArray(item)
      && typeof item.id === 'string' && item.id.length > 0
      && typeof item.question === 'string' && item.question.length > 0 && item.intent === undefined));
}

export function callEnvironment(identity) {
  const env = { HGS_AGENT: 'dsh' };
  for (const key of SESSION_MARKERS) env[key] = undefined;
  if (identity) Object.assign(env, { HGS_SESSION: identity.session, HGS_RUN_ID: identity.run,
    HGS_SESSION_ID: identity.session_id, HGS_ACCOUNT_ID: identity.account });
  return Object.freeze(env);
}

const plainMarker = value => typeof value === 'string' && value.length > 0 && value.length <= 2048
  && [...value].every(c => { const n = c.codePointAt(0); return n > 0x1f && (n < 0x7f || n > 0x9f); });

// The file hgs writes for one native conversation (state/dsh/shell_identity.rs).
export function parseIdentity(text, sessionId) {
  let value;
  try { value = JSON.parse(text); } catch { return undefined; }
  if (value?.version !== 1 || value.conversation !== sessionId) return undefined;
  const { session, run, session_id, account } = value;
  return [session, run, session_id, account].every(plainMarker) ? { session, run, session_id, account } : undefined;
}

// A child agent's processes carry its top-level session's markers, as an
// in-process subagent of another agent shares that agent's environment.
export function identitySession(agent) {
  const header = agent?.session?.header;
  const id = header?.origin === 'subagent' ? header.parentSession : (agent?.session?.id ?? header?.id);
  return typeof id === 'string' && NATIVE_SESSION.test(id) ? id : undefined;
}

export function readIdentity(dir, sessionId) {
  if (typeof dir !== 'string' || !dir || !sessionId) return undefined;
  let fd;
  try {
    fd = openSync(join(dir, sessionId + '.json'), constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK);
    const meta = fstatSync(fd);
    if (!meta.isFile() || meta.size > IDENTITY_BYTES) return undefined;
    const buffer = Buffer.alloc(IDENTITY_BYTES + 1);
    const read = readSync(fd, buffer, 0, buffer.length, 0);
    return read > IDENTITY_BYTES ? undefined : parseIdentity(buffer.subarray(0, read).toString('utf8'), sessionId);
  } catch { return undefined; } finally { if (fd !== undefined) closeSync(fd); }
}

// zerus-ppd26 Part B. Process ancestry cannot tell hosted agents apart, so
// each tool call's processes also carry a fresh random token of 256 bits. The
// host keeps token -> the calling top-level conversation while the call runs
// and, for its background or promoted jobs, until each job settles; hgs asks
// the host for it over the private socket to prove which conversation's call
// started a command. The table is bounded; an evicted token is unknown.
export const CALL_TOKEN = 'HGS_DSH_CALL_TOKEN';
const CALL_TOKENS = 4096;
// A conversation's calls and jobs make room only from its own oldest tokens:
// another conversation's live token is never evicted (zerus-ppd26.5, .13).
const CONVERSATION_TOKENS = 512;
// WhiteWh fork. A sandboxed call on Windows runs at Low integrity and can open
// no pipe of this host or of the session host, so `hgs ls` there needed one
// approval card each. This relay runs hgs's own fixed list of reads for it
// (`hgs __dsh-read` decides, state/dsh/windows_proof.rs), outside the sandbox
// and without a shell. It listens on loopback only and serves only the live
// token of a tool call; the reads run as that call's own session.
export const READ_PORT = 'HGS_DSH_READ_PORT';
const READ_REQUEST = 64 * 1024, READ_OUTPUT = 8 * 1024 * 1024, READ_SECONDS = 50, READS = 8;
export function readRelay({ command, tokens, environment, start = spawn }) {
  let running = 0;
  const server = net.createServer(socket => {
    let text = '', handled = false;
    const reply = value => { if (!socket.destroyed) socket.end(tokens.redact(JSON.stringify(value)) + '\n'); };
    socket.setEncoding('utf8');
    socket.setTimeout((READ_SECONDS + 5) * 1000, () => socket.destroy());
    socket.on('error', () => {});
    socket.on('data', chunk => {
      if (handled) return;
      text += chunk;
      if (text.length > READ_REQUEST) { socket.destroy(); return; }
      if (!chunk.includes('\n')) return;
      handled = true;
      let request;
      try { request = JSON.parse(text); } catch { socket.destroy(); return; }
      const session = tokens.conversation(request?.token);
      if (session === undefined) return reply({ error: 'no live tool call holds this token' });
      if (!Array.isArray(request.argv) || !request.argv.every(word => typeof word === 'string'))
        return reply({ error: 'invalid read' });
      if (running >= READS) return reply({ error: 'too many reads at once; retry' });
      running++;
      const child = start(command, ['__dsh-read'], { windowsHide: true, stdio: ['pipe', 'pipe', 'pipe'],
        env: { ...process.env, ...environment(session), DSH_SESSION_ID: session, [CALL_TOKEN]: request.token } });
      const out = [], err = [];
      let size = 0, failure, done = false;
      const finish = value => {
        if (done) return;
        done = true; running--; clearTimeout(timer); reply(value);
      };
      const stop = reason => { failure ??= reason; child.kill(); };
      const timer = setTimeout(() => stop('the read did not finish in time'), READ_SECONDS * 1000);
      const collect = parts => data => {
        size += data.length;
        if (size > READ_OUTPUT) stop('the answer is too long; ask for less'); else parts.push(data);
      };
      child.stdout.on('data', collect(out));
      child.stderr.on('data', collect(err));
      child.stdin.on('error', () => {});
      child.on('error', error => finish({ error: String(error?.message ?? error) }));
      child.on('close', code => finish(failure ? { error: failure } : { exit: code ?? 1,
        stdout: Buffer.concat(out).toString('utf8'), stderr: Buffer.concat(err).toString('utf8') }));
      socket.on('close', () => { if (!done) stop('the caller left'); });
      child.stdin.end(JSON.stringify(request.argv));
    });
  });
  return server;
}
// The danger check's switch, read for every card: only the exact file
// `hgs approval-review on` writes turns it on. hgs verifies it again.
export async function reviewEnabled(file) {
  if (typeof file !== 'string' || !file) return false;
  try { return isDeepStrictEqual(JSON.parse(await fs.readFile(file, 'utf8')), { version: 1, enabled: true }); }
  catch { return false; }
}
// One journal step of the danger check: `hgs __dsh-review` with JSON on stdin.
// Undefined is a refusal, and a refused `begin` leaves the card to the person.
export function journalReview(command, request, { start = spawn, ms = 15_000 } = {}) {
  return new Promise(resolve => {
    let child;
    try { child = start(command, ['__dsh-review'], { windowsHide: true, stdio: ['pipe', 'pipe', 'ignore'] }); }
    catch { resolve(undefined); return; }
    let out = '';
    const timer = setTimeout(() => { child.kill(); resolve(undefined); }, ms);
    child.stdin.on('error', () => {});
    child.stdout.setEncoding('utf8');
    child.stdout.on('data', data => { if (out.length < 65536) out += data; });
    child.on('error', () => { clearTimeout(timer); resolve(undefined); });
    child.on('close', code => {
      clearTimeout(timer);
      if (code !== 0) { resolve(undefined); return; }
      try { resolve(JSON.parse(out)); } catch { resolve(undefined); }
    });
    child.stdin.end(JSON.stringify(request));
  });
}
// Judges one card before it is shown. True only after a clear "allow" whose
// journal entry is durable; else the note the card shows, if any.
export async function dangerCheck({ request, call, settings, identity, llm, judge = review, journal = journalReview, id = randomUUID() }) {
  // Only an exact shell command of a top-level session's own call is judged.
  if (!call?.exact || !call.command || !identity || !settings?.command) return { allow: false };
  if (!await reviewEnabled(settings.policy)) return { allow: false };
  const session = request.agent.session;
  const verdict = await judge({ llm, session, call, tool: request.toolName, reason: request.reason ?? '', signal: request.signal });
  if (!verdict.allow) return { allow: false, note: verdict.failed ? `Danger check: not done, ${verdict.reason}.`
    : `Danger check: ${verdict.reason || 'this command needs your decision'}` };
  const entry = await journal(settings.command, { op: 'begin', session: identity.session, conversation: session.id, run: identity.run, id,
    tool: request.toolName, command: call.command, reason: String(request.reason ?? '').slice(0, 2048) });
  if (!entry?.id) return { allow: false, note: 'Danger check: safe, but it could not be recorded, so you are asked.' };
  const finish = status => journal(settings.command, { op: 'finish', id: entry.id, request_id: entry.request_id, status });
  if (request.signal?.aborted) { void finish('cancelled'); return { allow: false }; }
  void finish('approved');
  return { allow: true };
}
// What the host's socket serves in place of a live token (zerus-ppd26.5).
export const HIDDEN_TOKEN = '[hidden call token]';
export function callTokens(limit = CALL_TOKENS, share = CONVERSATION_TOKENS) {
  const live = new Map(), jobs = new Map(), held = new Map();
  const drop = token => {
    const entry = live.get(token);
    if (!entry) return;
    live.delete(token);
    for (const id of entry.jobs) jobs.delete(id);
    const mine = held.get(entry.conversation);
    mine?.delete(token);
    if (mine?.size === 0) held.delete(entry.conversation);
  };
  const release = token => { const entry = live.get(token); if (entry && !entry.open && entry.jobs.size === 0) drop(token); };
  return {
    // A full table holding only other conversations' live tokens issues none:
    // that call stays unproven rather than taking another conversation's.
    open(conversation) {
      const mine = held.get(conversation) ?? new Set();
      while (mine.size > 0 && (mine.size >= share || live.size >= limit)) drop(mine.values().next().value);
      if (live.size >= limit) return undefined;
      const token = randomBytes(32).toString('hex');
      live.set(token, { conversation, open: true, jobs: new Set() });
      held.set(conversation, mine.add(token));
      return token;
    },
    close(token) { const entry = live.get(token); if (entry) { entry.open = false; release(token); } },
    job(token, id) { const entry = live.get(token); if (entry) { entry.jobs.add(id); jobs.set(id, token); } },
    settled(id) {
      const token = jobs.get(id);
      jobs.delete(id);
      if (token === undefined) return;
      live.get(token)?.jobs.delete(id);
      release(token);
    },
    conversation(token) {
      return typeof token === 'string' && /^[0-9a-f]{64}$/.test(token) ? live.get(token)?.conversation : undefined;
    },
    // A live token printed whole never leaves the host in what its socket
    // serves. Every 64-character window of each hex run is tested, so a token
    // after another hex digit or a JSON-escaped control character is
    // hidden too, and every copy of it (zerus-ppd26.13).
    redact(text) {
      if (live.size === 0) return text;
      // A cheap prefix test before the 64-character lookup; a live token's
      // first 8 hex characters are not a hex run of their own (zerus-ppd26.14).
      const prefixes = new Set();
      for (const token of live.keys()) prefixes.add(token.slice(0, 8));
      // {64}[0-9a-f]* never asks the regex engine for an unbounded run: a
      // 4-8 MiB hex run threw RangeError with {64,} (zerus-ppd26.14).
      return text.replace(/[0-9a-f]{64}[0-9a-f]*/g, run => {
        let out = '', at = 0, from = 0;
        while (at + 64 <= run.length) {
          if (prefixes.has(run.slice(at, at + 8)) && live.has(run.slice(at, at + 64))) {
            out += run.slice(from, at) + HIDDEN_TOKEN;
            at += 64;
            from = at;
          } else {
            at += 1;
          }
        }
        return out + run.slice(from);
      });
    },
    get size() { return live.size; },
  };
}

// Cordis traces each service and method read with a new proxy. Install on
// the underlying service while letting Cordis still bind the caller's `this`.
const CORDIS_ORIGINAL = Symbol.for('cordis.original');
const SPAWN_ORIGINAL = Symbol.for('hgs.dsh.spawn.original');
const spawnInstallations = new WeakMap();

function originalSpawn(method) {
  const seen = new Set();
  while (typeof method[SPAWN_ORIGINAL] === 'function') {
    if (seen.has(method)) throw new Error('Cyclic HGS subprocess wrapper chain');
    seen.add(method);
    method = method[SPAWN_ORIGINAL];
  }
  return method;
}

// Adds only the current tool call's entries to the native invocation.
export function wrapSpawns(service, current) {
  const target = service?.[CORDIS_ORIGINAL] ?? service;
  const previous = spawnInstallations.get(target);
  if (previous && previous.current === current && previous.installation.current()) return previous.installation;
  previous?.installation.restore();
  const methods = [];
  for (const method of ['spawn', 'spawnTerminal']) {
    const observed = target?.[method];
    if (typeof observed !== 'function') {
      methods.push({ method, expected: observed });
      continue;
    }
    const original = originalSpawn(observed);
    let descriptor = Object.getOwnPropertyDescriptor(target, method);
    // Restore the native method. Deleting the wrapper reveals an inherited
    // native implementation again.
    if (observed !== original) {
      descriptor = Object.getPrototypeOf(target)?.[method] === original
        ? undefined : { ...descriptor, value: original };
    }
    const wrapper = function (spec, ...rest) {
      const env = current();
      return original.call(this, env && spec && typeof spec === 'object' ? { ...spec, env: { ...spec.env, ...env } } : spec, ...rest);
    };
    Object.defineProperty(wrapper, SPAWN_ORIGINAL, { value: original });
    target[method] = wrapper;
    methods.push({ method, expected: wrapper, restore() {
      if (target[method] !== wrapper) return;
      if (descriptor) Object.defineProperty(target, method, descriptor);
      else delete target[method];
    } });
  }
  const installation = {
    target,
    installed: methods.some(binding => binding.method === 'spawn' && binding.restore),
    current: () => methods.every(({ method, expected }) => target?.[method] === expected),
    restore() { for (const binding of methods) binding.restore?.(); },
  };
  if (target) spawnInstallations.set(target, { current, installation });
  return installation;
}
export const inject = ['sessionController', 'agents', 'goals', 'llm', 'agentDefaultModel', 'sessionQuery', 'userQuestions', 'workspaceRegistry', 'subagents', 'permissionPresets', 'approval', 'commands', 'sessions'];

// Task 209: the `/compact` slash command is a human-command adapter plugin; a
// headless host composition may not register it while the native compaction
// seam (`@deepseek-ai/dsh-compaction`) is there. Support is either one, never a
// member's momentary phase: being busy means "not now", not "never".
const COMPACT_DEFINITION = '@deepseek-ai/dsh-command-compact';
export function compactCommand(command) {
  return command?.definitionId === COMPACT_DEFINITION ? command : undefined;
}
export function compactAvailable(command, compaction) {
  return Boolean(compactCommand(command) || typeof compaction?.compactNow === 'function');
}

// Whether a create/resume call may finish an explicit permission preset on an
// already-live agent. Ordinary ensures and retries never switch a live
// session; only a pending initial-setup recovery may, and only while idle.
// An implicit account default leaves a live native choice untouched. Exported
// for the synthetic compatibility test.
export function presetGate({ preset, live, recovery, running, explicit, current }) {
  if (preset === undefined) return { apply: false, applied: false, refuse: false };
  if (!live) return { apply: true, applied: true, refuse: false };
  if (current === preset) return { apply: false, applied: true, refuse: false };
  if (recovery === true) {
    if (running === true) return { apply: false, applied: false, refuse: true };
    return { apply: true, applied: true, refuse: false };
  }
  if (explicit === true) return { apply: false, applied: false, refuse: false };
  return { apply: false, applied: true, refuse: false };
}

// A session folder is a full path on this platform: on Windows with a drive
// or a UNC share, since a rooted `\x` there still depends on the current drive.
function absoluteFolder(folder) {
  return path.isAbsolute(folder) && (process.platform !== 'win32' || /^(?:[A-Za-z]:[\\/]|\\\\)/.test(folder));
}

export const AGENT_HINT_SECTION = 'hgs:agent-hint';
export function registerAgentHint(ctx, hint = '', owned) {
  if (!(owned instanceof Map) || typeof hint !== 'string') return false;
  try {
    const prompts = ctx.get('systemPrompt');
    if (typeof prompts?.section !== 'function') return false;
    // On resume, omitting a previously committed section leaves it active.
    // An empty value withdraws it and adds nothing to a fresh conversation.
    ctx.effect(() => prompts.section({
      name: AGENT_HINT_SECTION, order: 10300, interpolate: false,
      text: context => owned.has(context.agent?.session?.id) ? hint : '',
    }));
    return true;
  } catch (error) {
    console.warn('hgs: optional agent hint registration failed: ' + String(error?.message ?? error));
    return false;
  }
}

// 0.2.2 moved selection from the controller's WeakMap to the Agent's native
// model object. Both reads are side-effect-free; never use selectionFor or
// public selectModel (which also saves the profile default) as a fallback.
export function modelSelectionAdapter(control) {
  const incompatible = () => new Error('HGS: incompatible official dsh session controller');
  if (typeof control?.composeAgent !== 'function' || typeof control?.presetForObservation !== 'function'
      || typeof control?.serializeImageAdmission !== 'function') throw incompatible();
  const legacy = control.selections instanceof WeakMap && typeof control.selectForNextRequest === 'function';
  // A partial old interface is not the reviewed new interface.
  if (!legacy && (control.selections !== undefined || control.selectForNextRequest !== undefined)) throw incompatible();
  const modelOf = agent => {
    const model = agent?.model;
    if (typeof model?.current !== 'function' || typeof model?.select !== 'function') throw incompatible();
    return model;
  };
  return {
    legacy,
    async compose(preset) {
      const composition = await control.composeAgent(preset);
      if (legacy) return composition;
      if (typeof composition?.setup !== 'function') throw incompatible();
      // The native factory runs setup before publishing/starting the Agent.
      return { ...composition, setup(agentCtx, agent) {
        modelOf(agent);
        return composition.setup(agentCtx, agent);
      } };
    },
    has(agent) { return legacy ? control.selections.has(agent) : Boolean(modelOf(agent)); },
    current(agent, projections) {
      if (!legacy) {
        const current = modelOf(agent).current();
        return current === undefined ? null : { ...current };
      }
      const installed = control.selections.get(agent);
      if (installed) return { ...installed.current };
      const stored = projections?.modelSelection?.next;
      if (stored) return stored;
      const { provider, model, reasoningEffort } = agent.options ?? {};
      return provider && model ? { provider, model, ...(reasoningEffort === undefined ? {} : { reasoningEffort }) } : null;
    },
    // Called only inside the SAME native serializeImageAdmission chain used
    // by image prompts. No private queue, global default write or option edit.
    select(agent, selection) {
      if (legacy) control.selectForNextRequest(agent, selection);
      else modelOf(agent).select(selection);
    },
  };
}

function prefixHash(events, count) {
  if (!Array.isArray(events) || !Number.isSafeInteger(count) || count < 1 || count > events.length) return null;
  const hash = createHash('sha256');
  for (let i = 0; i < count; i++) {
    if (events[i]?.seq !== i) return null;
    hash.update(JSON.stringify(events[i])); hash.update('\n');
  }
  return hash.digest('hex');
}

// 0.2.2 intentionally omits parentSession on ordinary forks. Pin an exact
// completed source cut BEFORE the call, then verify its immutable inherited
// bytes and native seed boundary. Missing parent metadata alone proves nothing.
export function completedForkCut(source) {
  const atSeq = source.events.findLastIndex(event => event.type === 'turn/end');
  const sha256 = prefixHash(source.events, atSeq + 1);
  if (sha256 === null) throw new Error('Wait for a completed reply before forking');
  return { atSeq, sha256 };
}

export function matchesForkCut(created, cut) {
  const count = cut.atSeq + 1, marker = created.events[count];
  return created.header.isSeeded === true && created.header.parentSession === undefined
    && created.inheritedEventCount === count && marker?.seq === count
    && marker.type === 'session/end-seed' && marker.data?.inherited === true
    && prefixHash(created.events, count) === cut.sha256;
}

// A 0.2.2 task belongs to the Host; only its actual destination binds it to
// this session. Being a creator/editor in involvedSessionIds is insufficient.
export function scheduleSession(entry) {
  if (Object.hasOwn(entry, 'target'))
    return entry.target?.kind === 'session' ? entry.target.sessionId : undefined;
  return entry.sessionId;
}

function scheduleRecord(entry) {
  const record = { ...entry };
  for (const key of ['sessionId', 'status', 'lastDelivery']) delete record[key];
  return record;
}

// Preserve the session-scoped wire contract over the reviewed Host-wide v2
// service. Its version compare happens INSIDE the native edit queue, so a
// retarget after our read refuses instead of mutating another session's task.
export async function manageSchedule(schedule, p) {
  const exact = { sessionId: p.sessionId, id: p.id };
  const history = { id: p.id, limit: p.limit, ...(p.before === undefined ? {} : { before: p.before }) };
  if (typeof schedule.update === 'function' && typeof schedule.delete === 'function') {
    if (p.action === 'history') return schedule.history({ ...exact, ...history });
    if (p.action === 'delete') return schedule.delete(exact);
    return schedule.update({ ...exact, expected: p.expected,
      ...Object.fromEntries(['title', 'prompt', 'change'].filter(key => p[key] !== undefined).map(key => [key, p[key]])) });
  }
  if (schedule.update !== undefined || schedule.delete !== undefined
      || typeof schedule.view !== 'function' || typeof schedule.edit !== 'function')
    throw new Error('HGS: incompatible official dsh schedule service');
  const current = await schedule.view({ id: p.id });
  if (scheduleSession(current) !== p.sessionId)
    return { id: p.id, code: 'schedule_not_found', ...(p.action === 'delete' ? { deleted: false } : p.action === 'update' ? { updated: false } : {}) };
  if (p.action === 'history') {
    const result = await schedule.history(history);
    const after = await schedule.view({ id: p.id });
    if (scheduleSession(after) !== p.sessionId || after.updatedAt !== current.updatedAt)
      return { id: p.id, code: 'schedule_not_found' };
    // A Host task can have been retargeted earlier too. Its opaque native
    // cursor is preserved, but another destination's deliveries stay private.
    return Array.isArray(result.records) ? { ...result, records: result.records.filter(row => row.targetSessionId === p.sessionId) } : result;
  }
  if (p.action === 'update' && !isDeepStrictEqual(p.expected, scheduleRecord(current)))
    return { id: p.id, updated: false, code: 'schedule_conflict' };
  const request = { id: p.id, action: p.action, expectedUpdatedAt: current.updatedAt ?? null };
  if (p.action === 'update') {
    request.patch = Object.fromEntries(['title', 'prompt'].filter(key => p[key] !== undefined).map(key => [key, p[key]]));
    if (p.change !== undefined) {
      if (!['after', 'at', 'every', 'daily', 'weekly', 'cron', 'rrule'].includes(p.change?.kind))
        throw new Error('Unsupported native schedule timing');
      request.patch.timing = p.change;
    }
  }
  const result = await schedule.edit(request);
  if (p.action === 'delete') return result;
  return result.code ? { ...result, updated: false } : { id: p.id, updated: true, record: scheduleRecord(result) };
}

// Older harnesses keep root membership in the Agent registry. On hosts
// with activation-owned trees, rootOf validates the exact live instance.
export function requireTopLevelAgent(agents, subagents, agent) {
  if (!agent) return agent;
  const child = () => new Error('Use the parent to manage a subagent');
  if (agent.session.header.origin === 'subagent') throw child();
  if (typeof agents.roots === 'function') {
    if (!agents.roots().includes(agent)) throw child();
  } else if (typeof subagents?.rootOf === 'function') {
    let root;
    try { root = subagents.rootOf(agent); }
    catch (error) {
      if (error?.code === 'UNAUTHORIZED') throw child();
      throw error;
    }
    if (root !== agent) throw child();
  } else {
    throw new Error('Native DeepSeek root verification is unavailable');
  }
  return agent;
}

// The 0.3 host moved the read-only catalog to its own controller. Preserve
// the receiver and surface any failure from the selected host unchanged.
export function readModelCatalog(ctx) {
  const api = ctx.sessionController;
  if (typeof api?.modelCatalog === 'function') return api.modelCatalog();
  const controller = ctx.get('modelController');
  if (typeof controller?.catalog !== 'function') throw new Error('Native DeepSeek model catalog is unavailable');
  return controller.catalog();
}

export function apply(ctx, config) {
  const api = ctx.sessionController;
  const control = api.agents;
  const models = modelSelectionAdapter(control);
  const owned = new Map(), opening = new Map(), questions = new Map();
  const scopedResumes = new Map();
  registerAgentHint(ctx, config?.agentHint, owned);
  const generation = randomUUID();
  function fileUploadService() {
    const uploads = ctx.get('fileUploads');
    return typeof uploads?.upload === 'function' && typeof uploads.resolve === 'function'
      ? uploads : undefined;
  }
  function fileCapabilities() {
    // The host stores upload receipts only for ordinary sessions. The native
    // subagent continuation API uses inline images and cannot resolve them.
    return { root: Boolean(fileUploadService()), child: false };
  }
  async function prepareFiles(p) {
    if (p.generation !== generation) throw new Error('DeepSeek host changed before file preparation');
    const agent = topLevel(ctx.agents.get(p.sessionId));
    if (!agent) throw new Error('Resume this session before attaching files');
    const uploads = fileUploadService();
    if (!uploads) throw new Error('This DeepSeek host does not support file attachments');
    if (!Array.isArray(p.files) || p.files.length === 0 || p.files.length > MAX_MESSAGE_ATTACHMENTS)
      throw new Error(`Expected 1 to ${MAX_MESSAGE_ATTACHMENTS} DeepSeek file attachments`);
    let total = 0;
    for (const file of p.files) {
      const data = file?.data;
      if (typeof data !== 'string' || data.length === 0 || data.length % 4 !== 0
        || data.length > Math.ceil(FILE_BYTES / 3) * 4 || /[^A-Za-z0-9+/=]/.test(data)
        || (file.name != null && (typeof file.name !== 'string' || Buffer.byteLength(file.name) > 1024)))
        throw new Error('Invalid DeepSeek file attachment');
      const padding = data.endsWith('==') ? 2 : data.endsWith('=') ? 1 : 0;
      if (data.indexOf('=') !== (padding ? data.length - padding : -1))
        throw new Error('Invalid DeepSeek file attachment');
      const size = data.length * 3 / 4 - padding;
      total += size;
      if (size > FILE_BYTES || total > FILE_TOTAL_BYTES) throw new Error('DeepSeek file attachments exceed the size limit');
    }
    const receipts = [];
    const signal = AbortSignal.timeout(30_000);
    for (const { data, name } of p.files) {
      if (ctx.agents.get(p.sessionId) !== agent) throw new Error('DeepSeek session changed before file preparation');
      const { receiptId } = await uploads.upload(agent, { data, ...(name ? { name } : {}) }, signal);
      receipts.push(receiptId);
    }
    if (ctx.agents.get(p.sessionId) !== agent) throw new Error('DeepSeek session changed before file preparation');
    return { generation, sessionId: p.sessionId, receipts };
  }
  // An end is the host's own lifecycle event, never a failed list/inspect
  // or a turn that finished while its Agent remains alive. Keep bounded
  // evidence only; a pruned or pre-bridge session has an unknown end.
  const endedAgents = new Map();
  ctx.on('agent/disposed', ({ agent }) => {
    const sessionId = agent.session.id;
    endedAgents.delete(sessionId);
    endedAgents.set(sessionId, { at: Date.now(), source: 'agent/disposed' });
    while (endedAgents.size > 4096) endedAgents.delete(endedAgents.keys().next().value);
  });
  const shellContext = new AsyncLocalStorage(), shellCalls = new Map(), jobCalls = new Map();
  // Windows composes the official pwsh tools instead of bash; both run shell jobs.
  const shellTools = new Set(['bash', 'pwsh']);
  const callContext = new AsyncLocalStorage(), tokens = callTokens();
  const identities = typeof config.shellIdentities === 'string' && config.shellIdentities ? config.shellIdentities : null;
  let readPort;
  if (process.platform === 'win32' && typeof config.readCommand === 'string' && config.readCommand) {
    const relay = readRelay({ command: config.readCommand, tokens,
      environment: session => callEnvironment(readIdentity(identities, session)) });
    // Without the relay a sandboxed read asks for approval, as before.
    relay.on('error', () => { readPort = undefined; });
    relay.listen(0, '127.0.0.1', () => { readPort = String(relay.address().port); });
    ctx.effect(() => () => relay.close());
  }
  let spawns;
  const currentEnvironment = () => callContext.getStore();
  // A changed service or a stale wrapper can be repaired before the next
  // tool call, without disposing any resident agent.
  function callEnvironmentInstalled() {
    const next = wrapSpawns(ctx.get('subprocess'), currentEnvironment);
    if (spawns?.target !== next.target) spawns?.restore();
    spawns = next;
    return next.installed;
  }
  callEnvironmentInstalled();
  ctx.effect(() => () => spawns?.restore());
  const jobRegistry = ctx.get('jobs');
  if (jobRegistry) ctx.on('dispose',jobRegistry.events.subscribe({owners:'scope'},event => {
    // A job a tool call registers keeps that call's token until it settles.
    const token = callContext.getStore()?.[CALL_TOKEN];
    if (event.type === 'registered' && token) tokens.job(token, event.job.id);
    if (event.type === 'settled' || event.type === 'removed') tokens.settled(event.job.id);
    const call = shellContext.getStore();
    if (event.type === 'registered' && shellTools.has(event.job.kind) && call?.owner === event.job.owner) {
      call.jobId=event.job.id;jobCalls.set(event.job.id,call);
    }
    if (event.type === 'removed') jobCalls.delete(event.job.id);
  }));
  // Every tool call, whatever the tool or agent: its processes carry
  // HGS_AGENT=dsh and the calling top-level session's markers or none.
  ctx.on('tools/execute', async (exec, next) => {
    callEnvironmentInstalled();
    const session = identitySession(exec.agent);
    const token = session === undefined ? undefined : tokens.open(session);
    const env = Object.freeze({ ...callEnvironment(readIdentity(identities, session)), [CALL_TOKEN]: token,
      ...(token && readPort ? { [READ_PORT]: readPort } : {}) });
    try { return await callContext.run(env, () => observeShell(exec, next)); }
    finally { if (token) tokens.close(token); }
  });
  function observeShell(exec, next) {
    if (!shellTools.has(exec.name)) return next();
    const refused = checkCommand(exec.arguments?.command, os.homedir());
    if (refused) {
      const { message } = refused;
      return Promise.resolve({content: [{type: 'text', text: 'Error: ' + message}], isError: true,
        error: {message, info: {name: 'CommandGuardError', code: 'HGS_COMMAND_GUARD'}}});
    }
    if (!exec.agent?.session?.id) return next();
    const full=String(exec.arguments?.command ?? '');
    const call={callId:exec.callId,owner:exec.agent.session.id,command:full.slice(0,16000),exact:full.length<=16000,
      cwd:exec.arguments?.workdir?.slice(0,4096),startedAt:Date.now(),status:'running'};
    const key=JSON.stringify([call.owner,call.callId]);shellCalls.set(key,call);
    while(shellCalls.size>512)shellCalls.delete(shellCalls.keys().next().value);
    return shellContext.run(call,async()=>{
      try {
        const result=await next();
        call.status=result.isError?'failed':result.value?.kind==='background'||result.value?.kind==='promoted'?'running':'completed';
        if(call.status!=='running')call.finishedAt=Date.now();
        call.exitCode=result.value?.exitCode;
        return result;
      } catch(error){call.status='failed';call.finishedAt=Date.now();throw error;}
    });
  }
  const recovery = new Map(), recoveryReceipts = new Map();
  const compactions = new Map(), compactReceipts = new Set();
  const forkReceipts = new Map(), forking = new Map();
  // Optional official Schedule bundle. Absent means unknown, never "no tasks".
  const scheduleService = () => ctx.get('schedule');
  const recurringKinds = new Set(['every', 'daily', 'weekly', 'cron', 'rrule']);
  async function scheduleSummaries() {
    const schedule = scheduleService();
    if (typeof schedule?.catalog !== 'function') return null;
    try {
      const summaries = new Map();
      for (const entry of await schedule.catalog()) {
        const sessionId = scheduleSession(entry);
        if (entry.status !== 'active' || typeof sessionId !== 'string' || !sessionId) continue;
        const summary = summaries.get(sessionId) ?? { count: 0, recurring: 0, nextAt: null };
        const at = Date.parse(entry.scheduledAt) / 1000;
        summary.count += 1;
        if (recurringKinds.has(entry.kind)) summary.recurring += 1;
        if (Number.isFinite(at) && (summary.nextAt === null || at < summary.nextAt)) summary.nextAt = at;
        summaries.set(sessionId, summary);
      }
      return summaries;
    } catch { return null; }
  }
  const compactionPublic = sessionId => compactions.get(sessionId)?.public ?? null;
  const recoveryPublic = sessionId => recovery.get(sessionId)?.public ?? null;
  async function recoveryEnabled() {
    if (!config.recoveryPolicy) return false;
    try {
      const policy = JSON.parse(await fs.readFile(config.recoveryPolicy, 'utf8'));
      const heartbeat = JSON.parse(await fs.readFile(config.recoveryPolicy.replace(/policy\.json$/, 'heartbeat.json'), 'utf8'));
      return policy.enabled === true && heartbeat.enabled === true && Date.now() / 1000 - heartbeat.at < 30;
    } catch { return false; }
  }
  // Native retry policy goes first. HGS only owns the final failed model step.
  ctx.on('agent/request-error', async (request, next) => {
    const native = await next();
    const sessionId = request.agent?.session?.id;
    if (native || !owned.has(sessionId) || closing || !await recoveryEnabled()) return native;
    return new Promise(resolve => {
      const id = randomUUID();
      const finish = result => {
        if (recovery.get(sessionId)?.public.id === id) recovery.delete(sessionId);
        clearInterval(timer); request.signal?.removeEventListener('abort', abort); resolve(result);
      };
      const abort = () => finish(undefined);
      const timer = setInterval(async () => { if (!await recoveryEnabled()) finish(undefined); }, 3000);
      timer.unref();
      const failure = request.failure;
      const retryAfter = Number(failure?.providerRetryAfterMs ?? 0);
      recovery.set(sessionId, { finish, public: { id, at: Date.now() / 1000,
        turn: request.turn, step: request.step,
        detail: `${failure?.status ?? ''} ${failure?.code ?? ''} ${failure?.message ?? 'Provider request failed'}`.trim(),
        retryNotBefore: Number.isFinite(retryAfter) && retryAfter > 0 ? (Date.now() + retryAfter) / 1000 : 0 } });
      request.signal?.addEventListener('abort', abort, { once: true });
      if (request.signal?.aborted) abort();
    });
  }, { prepend: true });
  let closing = false;
  // Read only the native account's public projection, never its credentials.
  const accountStatus = async () => (await ctx.get('deepseekAccount')?.getState())?.status ?? 'unavailable';
  // deepseek-official uses API keys; a signed-out account must not block it.
  const needsSignIn = (selection, status) => selection?.provider === 'deepseek-account' && status === 'signed-out';
  async function publishWorkspace(sessionId) {
    const observation = await ctx.sessionQuery.observeSession(sessionId);
    try {
      if (observation.header.origin === 'subagent') throw new Error('Use the parent workspace for a subagent');
      const workspace = await ctx.workspaceRegistry.create(observation.header.cwd);
      await workspace.attachSession(sessionId);
      return { workspaceId: workspace.id, path: workspace.path, sessionIds: [...workspace.sessionIds] };
    } finally { observation[Symbol.dispose](); }
  }
  // Configured presets only: Auto is current-session-only and can never be a
  // launch/account default. The resident host keeps one fixed preset table.
  const presetOptions = () => {
    try { return ctx.permissionPresets.catalog().defaultOptions ?? []; } catch { return []; }
  };
  function checkPreset(name) {
    if (name === undefined || name === null) return;
    if (typeof name !== 'string' || !name || Buffer.byteLength(name, 'utf8') > 128
        || name.trim() !== name || /[\u0000-\u001f\u007f]/.test(name))
      throw new Error('Invalid native permission preset');
    if (!presetOptions().some(option => option.value === name))
      throw new Error('The selected permission preset is not offered by the running DeepSeek host');
  }
  function applyPreset(agent, name) {
    if (name === undefined || name === null) return;
    checkPreset(name);
    ctx.permissionPresets.apply(agent.session, name,
      policy => ctx.approval.setPolicy(agent, policy));
  }
  function applyPermissions(agent, mode) {
    if (mode === 'bypass') ctx.permissionPresets.apply(agent.session, 'danger-full-access',
      policy => ctx.approval.setPolicy(agent, policy));
  }
  function checkPermissions(mode) {
    if (mode !== undefined && !['provider', 'bypass'].includes(mode)) throw new Error('Unknown account permission mode');
    if (mode === 'bypass' && !presetOptions().some(option => option.value === 'danger-full-access'))
      throw new Error('The running DeepSeek host does not offer the danger-full-access preset');
  }
  // The native default route, effort included, as the official session
  // controller's agentOptions(). A selection the session already recorded
  // still wins on resume; this is only the route of a session without one.
  function defaultAgentOptions() {
    const { provider, model, reasoningEffort } = ctx.agentDefaultModel.currentSelection();
    return { provider, model, ...(reasoningEffort === undefined ? {} : { reasoningEffort }) };
  }
  async function resume(sessionId, permissionMode, permissionPreset) {
    checkPermissions(permissionMode);
    checkPreset(permissionPreset);
    const live = ctx.agents.get(sessionId);
    if (live) return live;
    if (opening.has(sessionId)) return opening.get(sessionId);
    const work = (async () => {
      const observation = await ctx.sessionQuery.observeSession(sessionId);
      try {
        if (observation.header.origin === 'subagent') throw new Error('Use the parent to manage a subagent');
        const composition = await models.compose(control.presetForObservation(observation));
        const handle = await ctx.agents.resume({ resumeSessionId: sessionId, agentOptions: defaultAgentOptions(), setup: composition.setup });
        applyPermissions(handle.agent, permissionMode);
        applyPreset(handle.agent, permissionPreset);
        owned.set(sessionId, handle);
        await publishWorkspace(sessionId);
        return handle.agent;
      } finally { observation[Symbol.dispose](); }
    })().finally(() => opening.delete(sessionId));
    opening.set(sessionId, work);
    return work;
  }
  // The 0.2.1 controller installs a selection while composing a top-level Agent or
  // changing its model. selectionFor would also install one on a read of any
  // other Agent, such as a child: prompt listeners that take over its request
  // route (the profile default before its first request), and an effect Cordis
  // rejects on an unloading scope. Reads never install one; an Agent without
  // one reports its stored selection, or before its first request its own route.
  const selectionOf = (agent, projections) => models.current(agent, projections);
  // A child lives in its parent's Agent scope and belongs to subagent routing:
  // upstream neither prompts nor reconfigures one directly, offers it no
  // commands and interrupts it only through its parent's address. HGS messages
  // it through send-child. Send, settings, compact and interrupt refuse any
  // other than a top-level Agent before they change it.
  const topLevel = agent => requireTopLevelAgent(ctx.agents, ctx.subagents, agent);
  const publicQuestions = sessionId => [...questions.values()].filter(q => q.sessionId === sessionId)
    .map(({ id, items, approval, tool, command, blocking }) => ({ id, questions: items, approval: Boolean(approval),
      blocking: blocking === true, ...(tool ? { tool } : {}), ...(command === undefined ? {} : { command }) }));
  // A live request is the only authority for answering. Disconnecting HGS does
  // not answer, dismiss, or approve it. Native cancellation releases the wait.
  ctx.on('user-questions/request', (request, next) => {
    const sessionId = request.agent?.session?.id;
    if (!owned.has(sessionId) || closing) return next();
    return new Promise((resolve, reject) => {
      const id = request.wait?.callId ?? randomUUID();
      const abort = () => { questions.delete(id); reject(request.signal.reason ?? new Error('Question cancelled')); };
      if (request.signal?.aborted) { abort(); return; }
      const settle = answer => { questions.delete(id); request.signal?.removeEventListener('abort', abort); resolve(answer); };
      questions.set(id, { id, sessionId, items: request.questions, settle,
        blocking: blockingQuestion(request, owned.get(sessionId)?.agent) });
      request.signal?.addEventListener('abort', abort, { once: true });
      // Timed questions must claim the native wait, not invent a separate timer.
      if (request.wait?.timed) {
        (async () => { for await (const _ of ctx.userQuestions.attachWait(request.agent, id, request.signal)) {} })()
          .catch(() => {});
      }
    });
  }, { prepend: true });
  ctx.on('approval/request', async (request, next) => {
    const sessionId = request.agent?.session?.id;
    if (!owned.has(sessionId) || closing) return next();
    // A team's safe actions match the exact shell command of this call only:
    // one Zerus cannot tie to the call, or cut short, is never shown here.
    const call = request.callId ? shellCalls.get(JSON.stringify([sessionId, request.callId])) : undefined;
    const checked = await dangerCheck({ request, call, settings: config.review, llm: ctx.llm,
      identity: readIdentity(identities, sessionId) }).catch(() => ({ allow: false }));
    if (checked.allow) return 'allowed-once';
    if (closing) return next();
    return new Promise(resolve => {
      const id = randomUUID();
      const abort = () => { questions.delete(id); resolve('cancelled'); };
      if (request.signal?.aborted) { abort(); return; }
      const settle = answer => {
        questions.delete(id); request.signal?.removeEventListener('abort', abort);
        resolve(answer.answers[0].selected[0] === 'Allow once' ? 'allowed-once' : 'rejected');
      };
      const command = call?.exact ? call.command : undefined;
      questions.set(id, { id, sessionId, approval: true, settle, tool: request.toolName, command, items: [{ id: 'decision',
        header: 'Approval required', question: `Allow ${request.toolName}?`, detail: [checked.note, request.reason ?? request.displayReason?.en].filter(Boolean).join('\n\n'),
        options: [{ label: 'Allow once' }, { label: 'Reject' }] }] });
      request.signal?.addEventListener('abort', abort, { once: true });
    });
  }, { prepend: true });

  async function childPage(address) {
    const abort = new AbortController();
    const stream = api.follow({ address, maxMessages: 150 }, abort.signal);
    try {
      const first = await stream.next();
      if (first.value?.type !== 'snapshot') throw new Error('Native child history is unavailable');
      return { baseline: first.value.projections, page: { records: first.value.records, hasMore: first.value.hasMore } };
    } finally { abort.abort(); await stream.return(); }
  }
  // Native authorization reports a child without its own descriptor as corrupt.
  // The engine now records it when it creates a child. A one-shot child stored
  // by 0.2.0-rc.2 recorded it in its first step, after its parent cataloged it
  // and after that step's durability checkpoint; one cancelled before that step
  // stays without it. Such a child has no public history.
  async function childHistory(address) {
    try { return await childPage(address); } catch (error) {
      if (error?.code !== 'subagent/catalog-diagnostic') throw error;
      const state = await childEstablishment(address).catch(() => 'unknown');
      if (state === 'unstarted') return { baseline: { asOfSeq: -1, values: {} }, page: { records: [], hasMore: false }, unstarted: true };
      if (state !== 'recorded') throw error;
    }
    // A descriptor recorded since the first read passes native validation;
    // a corrupt one fails it again.
    return childPage(address);
  }
  async function childEstablishment({ parentSessionId, childSessionId }) {
    const observation = await ctx.sessionQuery.observeSession(childSessionId, { projectionMode: 'none' });
    try {
      const { header, inheritedEventCount } = observation;
      if (header.origin !== 'subagent' || header.parentSession !== parentSessionId) return 'unrelated';
      const own = observation.events.slice(inheritedEventCount);
      if (own.some(event => event.type === 'subagent/descriptor')) return 'recorded';
      // Without a step, a live child has yet to record its descriptor and a
      // stored one never will; a child that ran steps without one is corrupt.
      return own.some(event => event.type === 'step/start') ? 'missing' : 'unstarted';
    } finally { observation[Symbol.dispose](); }
  }
  // WhiteWh fork: one Session's list summary, built as the native list builds
  // it, without reading every stored Session of the host's home (the native
  // list takes no filter and scans the whole store, seconds on a long history).
  async function summaryOf(sessionId) {
    const projections = await api.projections({ sessionId }, new AbortController().signal);
    if (!projections) return null;
    const session = ctx.sessions.get(sessionId);
    const stored = session ? undefined : await ctx.get('sessionPersistence')?.stat(sessionId, { signal: new AbortController().signal });
    const header = session?.header ?? stored?.header;
    if (!header || (!session && header.cwd === undefined)) return null;
    const metadata = projections.values?.sessionListMetadata;
    const agent = ctx.agents.get(sessionId);
    return { sessionId, updatedAt: Math.max(header.createdAt, metadata?.lastPromptAt ?? 0),
      agentAvailable: Boolean(session) && agent?.session === session,
      ...(session ? { formatStatus: 'current' } : stored?.formatStatus === undefined ? {} : { formatStatus: stored.formatStatus }),
      running: Boolean(session) && agent?.status === 'running',
      blank: metadata?.blank ?? (session ? session.seq === 0 : false),
      ...(header.parentSession === undefined ? {} : { parentSessionId: header.parentSession }),
      ...(header.origin === undefined ? {} : { origin: header.origin }),
      ...(header.cwd === undefined ? {} : { cwd: header.cwd }),
      projections };
  }
  // The list row as HGS reads it: the native summary and this host's state.
  function listRow(row, status, scheduled) {
    const agent = ctx.agents.get(row.sessionId);
    const selection = agent ? selectionOf(agent, row.projections?.values) : null;
    return { ...row, selection, accountStatus: status, authRequired: needsSignIn(selection, status),
      goal: agent ? ctx.goals.get(agent) ?? null : row.projections?.values.goal ?? null,
      pendingQuestions: publicQuestions(row.sessionId), nativeRecovery: recoveryPublic(row.sessionId),
      ...(scheduled ? { schedules: scheduled.get(row.sessionId) ?? { count: 0, recurring: 0, nextAt: null } } : {}) };
  }
  function outboxReady(agent, sessionId, nativeQueue = false) {
    if (!agent || agent.session.id !== sessionId) return false;
    try { if (topLevel(agent) !== agent) return false; } catch { return false; }
    const accepts = nativeQueue ? ['idle', 'running'].includes(agent.status) && Array.isArray(agent.inbox.nextTurn)
      : agent.status === 'idle' && agent.inbox.nextStep.length === 0 && agent.inbox.nextTurn.length === 0;
    return accepts
      && publicQuestions(sessionId).length === 0
      && (!nativeQueue || !recovery.has(sessionId))
      && compactionPublic(sessionId)?.status !== 'compacting';
  }
  function outboxState(sessionId) {
    if (typeof sessionId !== 'string' || !NATIVE_SESSION.test(sessionId)) throw new Error('Invalid DeepSeek outbox conversation');
    const agent = ctx.agents.get(sessionId);
    return { sessionId, generation, ready: outboxReady(agent, sessionId),
      queueReady: outboxReady(agent, sessionId, true), fileAttachments: fileCapabilities() };
  }
  const outboxAdmission = new AsyncLocalStorage();
  const followupGuards = new WeakMap();
  function outboxWait(p) {
    return { status: 'waiting_for_idle', proof: 'native_dsh_idle_guard',
      requestId: p.requestId, sessionId: p.sessionId, generation };
  }
  // The official controller awaits image and attachment admission before
  // calling followup. Keep that controller, its file receipts and deduplication.
  // Check this RPC at the synchronous insertion seam. Other clients keep the
  // original method, including calls while this one awaits native preparation.
  async function outboxPrompt(agent, p, nativeQueue) {
    let entry = followupGuards.get(agent);
    if (!entry) {
      const old = Object.getOwnPropertyDescriptor(agent, 'followup');
      const original = agent.followup;
      if (typeof original !== 'function' || (old && !('value' in old)))
        throw new Error('DeepSeek native outbox admission is unavailable');
      const guarded = function (message, ...args) {
        const scope = outboxAdmission.getStore();
        if (scope?.agent === this && scope.active) {
          scope.active = false;
          if (rpcIdOf(message) !== scope.requestId) throw new Error('DeepSeek outbox request identity changed');
          if (ctx.agents.get(scope.sessionId) !== this || !outboxReady(this, scope.sessionId, scope.nativeQueue)) {
            scope.waiting = true;
            throw new Error('DeepSeek became busy before the outbox offer');
          }
          if (!scope.nativeQueue || this.status === 'idle') {
            const compact = compactionPublic(scope.sessionId);
            if (compact) compact.status = 'cancelled';
            recovery.get(scope.sessionId)?.finish(undefined);
          }
          // A working Agent reads the message at its next step, not after the
          // whole turn. Earlier input of the person left in next-turn goes
          // first, with its own message IDs, so the order stays.
          if (scope.nativeQueue && typeof this.steer === 'function'
            && (this.status === 'running' || this.inbox.nextTurn.length)) {
            for (const earlier of this.inbox.nextTurn.filter(item => rpcIdOf(item))) {
              this.inbox.remove(earlier.id);
              this.inbox.append('next-step', earlier);
            }
            return this.steer(message);
          }
        }
        return Reflect.apply(original, this, [message, ...args]);
      };
      Object.defineProperty(agent, 'followup', old
        ? { ...old, value: guarded } : { configurable: true, writable: true, value: guarded });
      entry = { old, guarded, users: 0 };
      followupGuards.set(agent, entry);
    }
    if (agent.followup !== entry.guarded) throw new Error('DeepSeek native outbox admission changed');
    entry.users++;
    const scope = { agent, sessionId: p.sessionId, requestId: p.requestId, nativeQueue, active: true, waiting: false };
    try {
      return await outboxAdmission.run(scope, () => api.prompt(p, new AbortController().signal));
    } catch (error) {
      if (scope.waiting) return outboxWait(p);
      throw error;
    } finally {
      scope.active = false;
      if (--entry.users === 0) {
        if (agent.followup === entry.guarded) {
          if (entry.old) Object.defineProperty(agent, 'followup', entry.old);
          else delete agent.followup;
        }
        followupGuards.delete(agent);
      }
    }
  }
  async function inspect(request) {
    const { sessionId, agentId } = request;
    let baseline = await api.projections({ sessionId }, new AbortController().signal);
    if (!baseline) throw new Error('Native session no longer exists');
    const child = agentId ? baseline.values.subagentCatalog?.find(child => child.id === agentId) : null;
    const jobOwners = agentId ? [agentId] : [sessionId, ...(baseline.values.subagentCatalog ?? []).map(child => child.id)];
    let address = { kind: 'session', sessionId };
    let page, unstarted = false;
    if (agentId) {
        // Native page authorization verifies the direct parent/child relation.
        address = { kind: 'subagent', parentSessionId: sessionId, childSessionId: agentId, mode: 'unknown' };
        ({ baseline, page, unstarted = false } = await childHistory(address));
    }
    page ??= await api.page({ address, throughSeq: baseline.asOfSeq, maxMessages: 150 }, new AbortController().signal);
    const lifecycleIdle = agentId ? false : (await summaryOf(sessionId))?.running === false;
    const parentLive = ctx.agents.get(sessionId);
    const live = agentId ? ctx.agents.get(agentId) : parentLive;
    const selection = live ? selectionOf(live, baseline.values) : null;
    // Read the goal before awaiting: a disposing Agent may leave the live
    // registry meanwhile, and the goal registry rejects it once it has.
    const goal = live ? ctx.goals.get(live) ?? null : baseline.values.goal ?? null;
    const status = await accountStatus();
    const jobs = ctx.get('jobs');
    return { generation, baseline, page, fileAttachments: fileCapabilities(),
      outboxReady: !agentId && !needsSignIn(selection, status) && outboxReady(parentLive, sessionId),
      outboxQueueReady: !agentId && !needsSignIn(selection, status) && outboxReady(parentLive, sessionId, true),
      lifecycleActions: agentId ? [] : ["rename", ...(!parentLive ? ["resume", "forget"] : owned.get(sessionId)?.agent === parentLive ? [...(lifecycleIdle ? ["pause"] : []), "forget"] : [])],
      jobs: jobs && request.includeProcesses !== false ? jobOwners.flatMap(owner => jobs.list(owner).filter(job => shellTools.has(job.kind) && job.owner === owner)
        .map(job => ({ ...job, callId:jobCalls.get(job.id)?.callId, controllable: owned.has(sessionId) && Boolean(ctx.agents.get(owner)) }))) : undefined,
      shellCalls:request.includeProcesses !== false ? [...shellCalls.values()].filter(call=>jobOwners.includes(call.owner)) : undefined,
      childMode: child?.mode, childSendSupported: !unstarted && child?.mode === 'continuable' && Boolean(parentLive), goal,
      pendingQuestions: publicQuestions(sessionId), selection, accountStatus: status, authRequired: needsSignIn(selection, status),
      live: Boolean(live), owned: owned.has(sessionId), nativeRecovery: recoveryPublic(sessionId), interruptSupported: typeof api.cancel === 'function',
      compactSupported: Boolean(live && compactAvailable(ctx.commands.find(live,'compact'), ctx.get('compaction'))), compactRequest: agentId ? null : compactionPublic(sessionId),
      // Native fork copies the latest completed-turn prefix. An older page
      // can hold it; the native operation remains the authoritative check.
      forkSupported: !agentId && typeof api.fork === 'function',
      forkReady: !agentId && (page.hasMore === true || page.records.some(row => row.event?.type === 'turn/end')) };
  }
  // The official fork remote creates a new session identity from the exact
  // latest completed-turn prefix and leaves its live Agent with the native
  // Session Controller. Receipts make an uncertain reply retryable.
  async function fork(p) {
    if (p.generation !== generation) throw new Error('DeepSeek host changed; refresh before forking');
    if (typeof p.requestId !== 'string' || !/^[0-9a-f-]{36}$/.test(p.requestId)) throw new Error('Invalid fork request ID');
    const previous = forkReceipts.get(p.requestId) ?? await forking.get(p.requestId);
    if (previous) {
      if (previous.sourceSessionId !== p.sessionId) throw new Error('Fork request ID was already used for another session');
      return previous;
    }
    if (typeof api.fork !== 'function') throw new Error('Native fork is unavailable');
    const work = (async () => {
      const source = await ctx.sessionQuery.observeSession(p.sessionId, { projectionMode: 'none' });
      let cwd, cut;
      try {
        if (source.header.origin === 'subagent') throw new Error('Fork the parent session; a child belongs to its parent');
        if (typeof p.cwd !== 'string' || source.header.cwd !== p.cwd) throw new Error('Native session belongs to another folder');
        cwd = source.header.cwd;
        if (!models.legacy) cut = completedForkCut(source);
      } finally { source[Symbol.dispose](); }
      const { sessionId } = await api.fork({ sessionId: p.sessionId, ...(cut ? { atSeq: cut.atSeq } : {}) });
      const created = await ctx.sessionQuery.observeSession(sessionId, { projectionMode: 'none' });
      try {
        if (sessionId === p.sessionId || created.header.id !== sessionId
            || (cut ? !matchesForkCut(created, cut) : created.header.parentSession !== p.sessionId) || created.header.cwd !== cwd
            || created.header.origin === 'subagent')
          throw new Error(`Native fork ${sessionId} does not match its source; inspect Native UI`);
      } finally { created[Symbol.dispose](); }
      const receipt = { requestId: p.requestId, sourceSessionId: p.sessionId, sessionId, cwd, generation,
        live: Boolean(ctx.agents.get(sessionId)), owned: owned.has(sessionId) };
      if (typeof p.title === 'string' && p.title) {
        try { await api.rename({ sessionId, title: p.title }); }
        catch (error) { receipt.titleError = String(error?.message ?? error); }
      }
      forkReceipts.set(p.requestId, receipt);
      if (forkReceipts.size > 1000) forkReceipts.delete(forkReceipts.keys().next().value);
      return receipt;
    })().finally(() => forking.delete(p.requestId));
    forking.set(p.requestId, work);
    return work;
  }
  // Text parts and identities only: reasoning and stream records stay private.
  const publicSources = new Set(['user', 'user-question-reply']);
  function publicMessage(event) {
    const assistant = event.type === 'assistant/message';
    const message = assistant ? event.data?.message : event.data;
    const content = typeof message?.content === 'string' ? message.content
      : (Array.isArray(message?.content) ? message.content : []).filter(part => part?.type === 'text' && typeof part.text === 'string')
        .map(part => ({ type: 'text', text: part.text }));
    const body = { id: message?.id, role: message?.role, content };
    return { type: event.type, seq: event.seq, time: event.time,
      data: assistant ? { message: body } : { ...body, source: { kind: event.data?.source?.kind } } };
  }
  // Exact bound sessions only, through the store's literal case-insensitive
  // event scan. It works without the optional full-text index and never
  // resumes an Agent. Each hit is re-read so callers see the complete event,
  // including its source, and only public message parts.
  async function searchHistory(p) {
    const query = typeof p.query === 'string' ? p.query.trim() : '';
    if (!query || query.length > 500 || query.includes('\0')) throw new Error('Invalid search query');
    if (!Array.isArray(p.sessionIds) || p.sessionIds.length > 500 || p.sessionIds.some(id => typeof id !== 'string'))
      throw new Error('Invalid search sessions');
    const perSession = Math.min(Math.max(Number.isSafeInteger(p.perSession) ? p.perSession : 20, 1), 50);
    // Interactive search waits for every host; later sessions report skipped.
    const deadline = Date.now() + 5000;
    const sessions = [];
    for (const sessionId of new Set(p.sessionIds)) {
      if (Date.now() > deadline) { sessions.push({ sessionId, status: 'skipped' }); continue; }
      try {
        const matches = await ctx.sessionQuery.filterEvents(sessionId, [
          { kind: 'type', values: ['user/message', 'assistant/message'] }, { kind: 'text', text: query }]);
        // Newest first. Injected context is a user message too, so reads are
        // bounded separately from the person's and the agent's own messages.
        const events = [];
        let read = 0;
        for (const match of [...matches].reverse()) {
          if (events.length === perSession || read === perSession * 2 || Date.now() > deadline) break;
          read += 1;
          const { target } = await ctx.sessionQuery.readEvent({ sessionId, seq: match.seq, before: 0, after: 0 });
          if (target?.seq === match.seq && (target.type === 'assistant/message' || publicSources.has(target.data?.source?.kind)))
            events.push(publicMessage(target));
        }
        sessions.push({ sessionId, status: 'ok', events, truncated: read < matches.length });
      } catch (error) {
        sessions.push({ sessionId, status: error?.code === 'SESSION_QUERY_SESSION_NOT_FOUND' ? 'missing' : 'unavailable' });
      }
    }
    return { generation, sessions };
  }
  // Official Schedule tasks bound to one exact session. Reads, deletion and
  // edits never activate it; update is the native compare-and-set.
  async function schedules(p) {
    const schedule = scheduleService();
    if (typeof p.sessionId !== 'string' || !p.sessionId) throw new Error('Choose a native session');
    if (!schedule) return { available: false, generation };
    if (p.action === 'list') {
      const items = (await schedule.catalog()).filter(entry => scheduleSession(entry) === p.sessionId);
      return { available: true, generation, items };
    }
    if (p.generation !== generation) throw new Error('DeepSeek host changed; refresh schedules');
    if (typeof p.id !== 'string' || !p.id) throw new Error('Choose a scheduled task');
    if (!['history', 'delete', 'update'].includes(p.action)) throw new Error('Unsupported schedule action');
    if (p.action === 'update' && (!p.expected || typeof p.expected !== 'object')) throw new Error('Expected task record is required');
    return { available: true, generation, result: await manageSchedule(schedule, p) };
  }
  // zerus-hfw2s: input witness (docs/reference.md). A send with a requestId
  // is bound to the FIRST message the harness inserted for it on that session
  // ({session, messageId, spliceSeq}); a later insert with the same rpcId but
  // another message id never rebinds it. input-witness flushes that session
  // and returns bounded facts from its in-memory log forward from spliceSeq;
  // HGS classifies them. The bridge records its own disposals so a canceled
  // removal they cause can be told from any other.
  const WITNESS_LIMIT = 256, WITNESS_SCAN = 4096, WITNESS_WAIT = 25000;
  const witnesses = new Map(), expecting = new Map(), disposals = new WeakMap();
  const witnessDigest = content => {
    const hash = createHash('sha256');
    for (const block of Array.isArray(content) ? content : [])
      hash.update(`${block?.type ?? ''}\0${block?.type === 'text' ? block.text ?? '' : ''}\0`);
    return hash.digest('hex');
  };
  const witnessAttachments = content => Array.isArray(content) ? content.filter(block =>
    block?.type === 'image' || block?.type === 'file').map(block => block.attachment?.attachmentId ?? null) : null;
  const rememberWitness = (requestId, record) => {
    witnesses.delete(requestId); witnesses.set(requestId, record);
    while (witnesses.size > WITNESS_LIMIT) witnesses.delete(witnesses.keys().next().value);
  };
  const rpcIdOf = message => (message?.source?.kind === 'user' && typeof message.source.rpcId === 'string' ? message.source.rpcId : null);
  ctx.on('agent/inbox/inserted', ({ agent, message }) => {
    const rpcId = rpcIdOf(message), session = agent?.session;
    if (!rpcId || !session || expecting.get(rpcId) !== session.id || witnesses.get(rpcId)?.messageId) return;
    rememberWitness(rpcId, { sessionId: session.id, session, messageId: message.id, spliceSeq: session.seq - 1 });
  });
  // A duplicate request inserts nothing: bind the message an earlier send of
  // the same request inserted, if the bounded tail of the log still holds it.
  function bindEarlierInsert(requestId, sessionId) {
    const session = ctx.agents.get(sessionId)?.session;
    if (!session || witnesses.get(requestId)?.messageId) return;
    const from = Math.max(0, session.seq - WITNESS_SCAN);
    const events = session.snapshotEvents(from, session.seq);
    for (const event of events) {
      const message = event.type === 'agent/inbox/spliced' ? event.data.inserted.find(m => rpcIdOf(m) === requestId) : undefined;
      if (message) return rememberWitness(requestId, { sessionId, session, messageId: message.id, spliceSeq: event.seq });
    }
  }
  async function witnessedSend(p, send) {
    const requestId = typeof p.requestId === 'string' && p.requestId ? p.requestId : null;
    if (!requestId) return send();
    expecting.set(requestId, p.sessionId);
    try {
      const sent = await send();
      bindEarlierInsert(requestId, p.sessionId);
      return sent;
    } catch (error) {
      // Refused only when the harness inserted nothing for this request.
      if (!witnesses.get(requestId)?.messageId) rememberWitness(requestId, { sessionId: p.sessionId, refused: String(error?.message ?? error) });
      throw error;
    } finally { expecting.delete(requestId); }
  }
  async function disposeOwned(sessionId, handle) {
    const session = handle?.agent?.session ?? ctx.agents.get(sessionId)?.session;
    const from = session?.seq;
    try { await handle.dispose(); } finally {
      if (session && from !== undefined) {
        const windows = disposals.get(session) ?? [];
        windows.push([from, session.seq]);
        while (windows.length > 16) windows.shift();
        disposals.set(session, windows);
        await freezeWitnesses(session);
      }
    }
  }
  // A disposed session's log no longer changes: keep each of its records with
  // its final facts and drop the session, so records never retain the logs of
  // disposed sessions. A record whose facts exceed one page keeps the session.
  async function freezeWitnesses(session) {
    const records = [...witnesses.values()].filter(record => record.session === session);
    if (!records.length) return;
    let durable = false;
    try { durable = Boolean(await ctx.get('sessions')?.flush(session)); } catch {}
    for (const record of records) {
      const facts = witnessFacts(record, session.seq);
      if (!facts.complete) continue;
      record.frozen = { ...facts, durable, frozen: true };
      delete record.session;
    }
  }
  // One page of facts from `from` (at least spliceSeq), at most WITNESS_SCAN
  // events; `complete` says it reached the log's end at `through`. HGS pages
  // forward from the returned `through`.
  function witnessFacts(record, through, from = record.spliceSeq) {
    const { session, messageId, spliceSeq } = record;
    const start = Math.min(Math.max(Number.isSafeInteger(from) ? from : spliceSeq, spliceSeq), through);
    const end = Math.min(through, start + WITNESS_SCAN);
    const events = [];
    for (const event of session.snapshotEvents(start, end)) {
      const d = event.data;
      if (event.type === 'agent/inbox/spliced') events.push({ seq: event.seq, type: event.type, target: d.target, start: d.start,
        removedCount: d.removedCount ?? 0, outcome: d.outcome ?? null, inserted: d.inserted.map(m => ({ id: m.id, rpcId: rpcIdOf(m) })) });
      else if (event.type === 'user/message') events.push({ seq: event.seq, type: event.type, id: d.id, rpcId: rpcIdOf(d),
        digest: witnessDigest(d.content), attachmentIds: witnessAttachments(d.content) });
      else if (event.type === 'turn/end') events.push({ seq: event.seq, type: event.type, turn: d.turn, reason: d.reason?.kind ?? null });
    }
    const live = ctx.agents.get(record.sessionId);
    const pending = Boolean(live && [...live.inbox.nextStep, ...live.inbox.nextTurn].some(m => m.id === messageId));
    return { messageId, spliceSeq, from: start, through: end, complete: end === through, live: Boolean(live), pending,
      idle: !live || live.status === 'idle', events,
      disposals: (disposals.get(session) ?? []).filter(([first, last]) => last > spliceSeq && first < end) };
  }
  function queuedInput(record, requestId) {
    const agent = ctx.agents.get(record.sessionId);
    if (agent?.session !== record.session) return null;
    const [event] = record.session.snapshotEvents(record.spliceSeq, record.spliceSeq + 1);
    if (event?.type !== 'agent/inbox/spliced' || event.seq !== record.spliceSeq
      || !['next-turn', 'next-step'].includes(event.data.target) || (event.data.removedCount ?? 0) !== 0 || event.data.inserted.length !== 1) return null;
    const [message] = event.data.inserted;
    if (message.id !== record.messageId || rpcIdOf(message) !== requestId || !Array.isArray(message.content)) return null;
    const inbox = [...agent.inbox.nextTurn.slice(-WITNESS_LIMIT), ...agent.inbox.nextStep.slice(-WITNESS_LIMIT)];
    const pending = inbox.find(item => item.id === message.id && rpcIdOf(item) === requestId);
    const digest = witnessDigest(message.content), attachmentIds = witnessAttachments(message.content);
    if (!pending || witnessDigest(pending.content) !== digest
      || JSON.stringify(witnessAttachments(pending.content)) !== JSON.stringify(attachmentIds)) return null;
    return { seq: event.seq, id: message.id, rpcId: requestId, digest, attachmentIds };
  }
  // {sessionId, requestId, generation, waitMs, fromSeq?, queue?}: see witnessFacts.
  async function inputWitness(p) {
    if (p.generation !== generation) return { generation, state: 'host_gone' };
    const record = witnesses.get(p.requestId);
    if (!record || record.sessionId !== p.sessionId) return { generation, state: 'unseen' };
    if (record.refused !== undefined) return { generation, state: 'refused', reason: record.refused };
    if (record.frozen) {
      const from = Math.max(Number.isSafeInteger(p.fromSeq) ? p.fromSeq : record.frozen.from, record.frozen.from);
      return { generation, state: 'tracked', ...record.frozen, from, events: record.frozen.events.filter(event => event.seq >= from) };
    }
    // Wait, bounded, until the message is delivered or can no longer be.
    const deadline = Date.now() + Math.min(Math.max(Number(p.waitMs) || 0, 0), WITNESS_WAIT);
    let queued = null;
    for (;;) {
      if (p.queue === true && (queued = queuedInput(record, p.requestId))) break;
      const facts = witnessFacts(record, record.session.seq);
      const delivered = facts.events.some(e => e.type === 'user/message' && e.id === record.messageId);
      if (delivered || (!facts.pending && facts.idle) || Date.now() >= deadline) break;
      await new Promise(resolve => setTimeout(resolve, 50));
    }
    // Only what was appended before the flush is reported, and only a
    // successful flush makes it durable.
    const through = record.session.seq;
    let durable = false;
    try { durable = Boolean(await ctx.get('sessions')?.flush(record.session)); } catch {}
    if (durable && queued) return { generation, state: 'tracked', durable,
      messageId: record.messageId, spliceSeq: record.spliceSeq, queued };
    return { generation, state: 'tracked', durable, ...witnessFacts(record, through, p.fromSeq) };
  }
  // zerus-yj7ef: every list row carries `listJobs`, a bounded summary of the
  // session's running bash jobs, its own and its listed subagents', read from
  // the same job registry as inspect. Contract (docs/reference.md):
  //   {complete: true, count: N, jobs: [N jobs]} when N <= LIST_JOB_LIMIT;
  //   {complete: false, count: null, jobs: []} without a registry or over it.
  // ping advertises listJobs: true. A host without both is unknown, never idle.
  // Kept apart from the rest of the list builder.
  const LIST_JOB_LIMIT = 32;
  const runningJob = job => shellTools.has(job.kind) && ['starting', 'running', 'stopping'].includes(job.status);
  function listJobs(items) {
    const registry = ctx.get('jobs');
    const owners = new Map(items.map(row => [row.sessionId, [row.sessionId]]));
    for (const row of items) {
      if (row.origin === 'subagent' && row.parentSessionId !== row.sessionId) owners.get(row.parentSessionId)?.push(row.sessionId);
    }
    const summaries = new Map();
    for (const [sessionId, ids] of owners) {
      const jobs = typeof registry?.list === 'function'
        ? ids.flatMap(owner => registry.list(owner).filter(job => job.owner === owner && runningJob(job))) : null;
      summaries.set(sessionId, !jobs || jobs.length > LIST_JOB_LIMIT ? { complete: false, count: null, jobs: [] }
        : { complete: true, count: jobs.length, jobs: jobs.map(job => ({ id: job.id, kind: job.kind, owner: job.owner,
          status: job.status, startedAt: job.startedAt, label: String(job.label ?? '').slice(0, 240), callId: jobCalls.get(job.id)?.callId ?? null })) });
    }
    return summaries;
  }
  async function execute(request) {
    if (closing) throw new Error('Native host is stopping');
    const p = request.params ?? {};
    switch (request.method) {
      // Task 234: loadedSessions lets a listing reuse a stopped session's row
      // (building one replays its stored history) until this host loads it.
      case 'ping': {
        const environment = callEnvironmentInstalled();
        return { protocol: 1, version: '0.2.1-rc.2', generation, accountPermissions: true, sessionActions: true, sessionRows: true,
          fileAttachments: fileCapabilities(),
          inputWitness: true, outboxSend: true, outboxQueueSend: true, listJobs: true, teamLifecycle: true,
          shellIdentity: environment, callTokens: environment,
          loadedSessions: typeof ctx.sessions?.keys === 'function' ? [...ctx.sessions.keys()].slice(0, 5000) : undefined,
          nativeOperations: ['fork', 'history-search', 'schedules', 'permission-preset', 'permissions'], schedule: Boolean(scheduleService()) };
      }
      case 'list': {
        const list = await api.list({}, new AbortController().signal);
        const status = await accountStatus();
        const scheduled = await scheduleSummaries();
        const jobSummaries = listJobs(list.items);
        return { ...list, generation, items: list.items.map(row => ({ ...listRow(row, status, scheduled), listJobs: jobSummaries.get(row.sessionId) })) };
      }
      // WhiteWh fork: the list rows of these Sessions and their subagents only.
      case 'rows': {
        if (!Array.isArray(p.sessionIds) || p.sessionIds.length > 5000 || p.sessionIds.some(id => typeof id !== 'string'))
          throw new Error('Invalid session rows request');
        const status = await accountStatus();
        const scheduled = await scheduleSummaries();
        const rows = [], seen = new Set();
        const add = async sessionId => {
          if (seen.has(sessionId)) return null;
          seen.add(sessionId);
          const row = await summaryOf(sessionId);
          if (row) rows.push(row);
          return row;
        };
        for (const sessionId of p.sessionIds) {
          const row = await add(sessionId);
          for (const child of row?.projections?.values?.subagentCatalog ?? []) if (typeof child?.id === 'string') await add(child.id);
        }
        const jobSummaries = listJobs(rows);
        return { generation, items: rows.map(row => ({ ...listRow(row, status, scheduled), listJobs: jobSummaries.get(row.sessionId) })) };
      }
      case 'inspect': return inspect(p);
      case 'input-witness': return inputWitness(p);
      case 'outbox-state': return outboxState(p.sessionId);
      case 'outbox-proof': return { ...await inputWitness(p), sessionId: p.sessionId, requestId: p.requestId };
      case 'session-lifecycle': {
        if (typeof p.sessionId !== 'string' || !p.sessionId || p.sessionId.length > 2048) throw new Error('Invalid session identity');
        const live = ctx.agents.get(p.sessionId);
        const end = endedAgents.get(p.sessionId);
        return { generation, sessionId: p.sessionId, state: live ? 'live' : end ? 'ended' : 'unknown',
          ...(live || !end ? {} : { end }) };
      }
      case 'fork': return fork(p);
      case 'search-history': return searchHistory(p);
      case 'schedules': return schedules(p);
      case 'job-output':
      case 'job-stop': {
        if (p.generation !== generation) throw new Error('DeepSeek host changed; refresh Processes');
        const fresh = await inspect({sessionId:p.sessionId});
        const job = fresh.jobs?.find(job => job.id === p.jobId && job.owner === p.owner);
        if (!job) throw new Error('This process no longer belongs to the selected session');
        const jobs = ctx.get('jobs');
        if (request.method === 'job-stop') {
          if (!job.controllable) throw new Error('Native process control is unavailable');
          return {status:jobs.kill(job.id,job.owner,'Stopped from Zerus Processes'),generation};
        }
        const from = Math.max(0,job.output.total-32768);
        const read = jobs.readAt(job.id,from,job.owner);
        const bytes = Buffer.from(read.chunks.map(chunk => chunk.text).join(''),'utf8');
        return {output:bytes.subarray(Math.max(0,bytes.length-32768)).toString('utf8'),
          truncated:from>0 || read.lossy || bytes.length>32768, status:job.status, generation};
      }
      case 'compact': {
        if (p.generation !== generation) throw new Error('DeepSeek host changed');
        const agent = topLevel(ctx.agents.get(p.sessionId));
        const command = agent ? ctx.commands.find(agent,'compact') : undefined;
        const compaction = ctx.get('compaction');
        if (!agent || !compactAvailable(command, compaction)) throw new Error('Native compaction is unavailable');
        if (compactReceipts.has(p.requestId) || compactionPublic(p.sessionId)?.status === 'compacting') throw new Error('Compaction was already requested');
        const abort = new AbortController();
        // The slash command's own receipt when it is registered; else the seam it
        // runs, so a headless composition compacts all the same.
        const operation = compactCommand(command)
          ? ctx.commands.execute(agent, '/compact', [], abort.signal)
          : compaction.compactNow(agent, abort.signal);
        const state = { public: { request_id: p.requestId, status: 'compacting', at: Date.now() / 1000 }, abort };
        compactions.set(p.sessionId, state); compactReceipts.add(p.requestId);
        operation.then(async result => {
          if (state.public.status !== 'compacting') return;
          state.revision = (await api.projections({sessionId:p.sessionId}, new AbortController().signal)).asOfSeq;
          if (result?.result) {
            state.public.status = result.result.kind !== 'success' ? 'failed' : result.result.sourceEventSeq !== undefined ? 'completed' : 'unchanged';
            state.public.error = result.result.kind === 'error' ? result.result.text : undefined;
          } else {
            // The seam: null means there was no compactable history yet.
            state.public.status = result === null ? 'unchanged' : 'completed';
          }
          state.public.completed_at = Date.now() / 1000;
        }).catch(error => { state.public.status = 'failed'; state.public.error = String(error?.message ?? error); });
        return { status: 'submitted' };
      }
      case 'interrupt': {
        if (p.generation !== generation) throw new Error('DeepSeek host changed');
        topLevel(ctx.agents.get(p.sessionId));
        const fresh = await inspect({ sessionId: p.sessionId });
        const started = fresh.page.records.findLast(row => row.event?.type === 'turn/start')?.event.time / 1000;
        // The registry may change while the inspection awaits.
        const live = topLevel(ctx.agents.get(p.sessionId));
        if (!live || !(started > 0) || started !== p.turnStarted) throw new Error('DeepSeek turn changed; nothing was stopped');
        ctx.goals.disarm(live);
        const compaction = compactions.get(p.sessionId);
        if (compaction?.public.status === 'compacting') {
          compaction.public.status = 'cancelled'; compaction.abort.abort();
        }
        recovery.get(p.sessionId)?.finish(undefined);
        return api.cancel({ sessionId: p.sessionId });
      }
      case 'cancel-recovery': {
        const pending = recovery.get(p.sessionId);
        if (pending?.public.id === p.id) pending.finish(undefined);
        return { cancelled: true };
      }
      case 'recover': {
        if (p.generation !== generation) throw new Error('DeepSeek host changed');
        const previous = recoveryReceipts.get(p.requestId);
        if (previous) {
          if (previous.sessionId !== p.sessionId || previous.id !== p.id) throw new Error('Recovery request ID reused');
          return previous;
        }
        const pending = recovery.get(p.sessionId);
        if (!pending || pending.public.id !== p.id || !await recoveryEnabled()) throw new Error('Failed request is no longer pending');
        if (Date.now() / 1000 < pending.public.retryNotBefore) throw new Error('Provider retry deadline has not passed');
        const receipt = { requestId: p.requestId, sessionId: p.sessionId, id: p.id, generation, status: 'confirmed' };
        recoveryReceipts.set(p.requestId, receipt);
        if (recoveryReceipts.size > 1000) recoveryReceipts.delete(recoveryReceipts.keys().next().value);
        pending.finish({ kind: 'retry' });
        return receipt;
      }
      case 'workspace': return publishWorkspace(p.sessionId);
      case 'catalog': return readModelCatalog(ctx);
      case 'permissions': {
        // Read-only sanitized snapshot of the configured preset table; Auto is
        // intentionally excluded because it cannot be an account/launch default.
        return { generation, options: presetOptions().map(option => ({
          value: option.value, label: option.name ?? option.value,
          ...(option.description ? { description: option.description } : {}) })) };
      }
      case 'create': {
        checkPermissions(p.permissionMode);
        checkPreset(p.permissionPreset);
        // WhiteWh fork: a full folder on this platform (on Windows, a drive or UNC share).
        if (typeof p.cwd !== 'string' || !absoluteFolder(p.cwd) || !(await fs.stat(p.cwd)).isDirectory()) throw new Error('Choose an existing absolute folder');
        const sessionId = p.sessionId;
        if (typeof sessionId !== 'string' || !/^session-[0-9a-f-]{36}$/.test(sessionId)) throw new Error('Invalid native session ID');
        if (ctx.agents.get(sessionId)) {
          const observation=await ctx.sessionQuery.observeSession(sessionId);
          try {if (observation.header.cwd !== p.cwd) throw new Error('Native session belongs to another folder');}
          finally {observation[Symbol.dispose]();}
          await publishWorkspace(sessionId);
          // An ordinary ensure or retry never switches a live agent's preset:
          // that is deferred live-session work. Only an explicit pending
          // initial-setup recovery may finish the exact requested preset, and
          // only while the native turn is idle.
          let presetApplied;
          if (p.permissionPreset !== undefined) {
            const live = ctx.agents.get(sessionId);
            let current = null;
            try { current = ctx.permissionPresets.current(live.session); } catch {}
            const recovery = p.permissionRecovery === true;
            const row = recovery ? await summaryOf(sessionId) : null;
            if (recovery && !row) throw new Error('Wait for the native turn before finishing permission setup');
            const gate = presetGate({
              preset: p.permissionPreset, live: true, recovery,
              running: row?.running === true, explicit: p.permissionExplicit === true, current,
            });
            if (gate.refuse) throw new Error('Wait for the native turn before finishing permission setup');
            if (gate.apply) applyPreset(live, p.permissionPreset);
            presetApplied = gate.applied;
          }
          return {sessionId,generation,...(presetApplied === undefined ? {} : {presetApplied})};
        }
        try {
          const observation = await ctx.sessionQuery.observeSession(sessionId);
          try {
            if (observation.header.cwd !== p.cwd) throw new Error('Native session belongs to another folder');
          } finally { observation[Symbol.dispose](); }
          await resume(sessionId, p.permissionMode, p.permissionPreset);
          return { sessionId, generation, ...(p.permissionPreset === undefined ? {} : {presetApplied:true}) };
        } catch (error) {
          if (error?.code !== 'SESSION_QUERY_SESSION_NOT_FOUND') throw error;
        }
        const composition = await models.compose('standard');
        const handle = await ctx.agents.create({ sessionId, agentOptions: defaultAgentOptions(),
          meta: { cwd: p.cwd, agentPreset: composition.agentPreset }, setup: composition.setup });
        applyPermissions(handle.agent, p.permissionMode);
        applyPreset(handle.agent, p.permissionPreset);
        owned.set(sessionId, handle);
        await publishWorkspace(sessionId);
        if (p.title) await api.rename({ sessionId, title: p.title });
        return { sessionId, generation, ...(p.permissionPreset === undefined ? {} : {presetApplied:true}) };
      }
      case 'session-resume-status': {
        let status = 'unknown';
        if (p.generation === generation && plainMarker(p.sessionId)
          && typeof p.requestId === 'string' && RESUME_REQUEST.test(p.requestId)) {
          const prior = scopedResumes.get(p.requestId);
          if (prior) {
            if (prior.sessionId === p.sessionId) status = prior.status;
          } else {
            // The status read and the native admission run on this same
            // event loop. Fence the original before reporting non-delivery.
            status = 'failed';
            if (scopedResumes.size < RESUME_RECEIPTS) {
              scopedResumes.set(p.requestId, { sessionId: p.sessionId, action: 'resume', generation,
                status, error: 'The original DeepSeek resume was fenced before it started' });
            }
          }
        }
        return { generation, requestId: p.requestId, sessionId: p.sessionId, status };
      }
      case 'session-action': {
        let changed = false;
        const requestId = p.action === 'resume' && p.generation === generation
          && typeof p.requestId === 'string' && RESUME_REQUEST.test(p.requestId)
          ? p.requestId : null;
        const result = (status, error) => ({ sessionId:p.sessionId, action:p.action, generation, status, ...(error ? {error} : {}) });
        if (requestId) {
          const prior = scopedResumes.get(requestId);
          if (prior) return prior.sessionId === p.sessionId ? prior : result('failed', 'Native resume request identity changed');
          // A fence must last for this generation, including after an
          // arbitrarily delayed original. At capacity every unknown ID is
          // refused; the person can restart the host when it is idle.
          if (scopedResumes.size >= RESUME_RECEIPTS)
            return result('failed', 'DeepSeek restore receipt capacity is full. Restart the host when it is idle');
          scopedResumes.set(requestId, result('pending'));
        }
        const answer = (status, error) => {
          const value = result(status, error);
          if (requestId && scopedResumes.has(requestId)) scopedResumes.set(requestId, value);
          return value;
        };
        try {
          const listed = p.action === 'pause' ? await summaryOf(p.sessionId) : null;
          if (p.generation !== generation) throw new Error('DeepSeek host changed; refresh before this action');
          if (!['pause','resume','rename','forget'].includes(p.action) || typeof p.sessionId !== 'string') throw new Error('Unsupported scoped lifecycle action');
          const live = ctx.agents.get(p.sessionId);
          const handle = owned.get(p.sessionId);
          if (p.action === 'pause' && listed?.running === true) throw new Error('Wait for the native turn before pausing');
          if (live && p.action !== 'rename' && handle?.agent !== live) throw new Error('This agent is owned by the native UI; manage it there');
          if (p.action === 'resume') {
            if (live || opening.has(p.sessionId)) throw new Error('This session is already running or opening');
            checkPermissions(p.permissionMode);
            checkPreset(p.permissionPreset);
            changed = true;
            await resume(p.sessionId,p.permissionMode,p.permissionPreset);
          } else if (p.action === 'rename') {
            if (typeof p.title !== 'string' || !p.title || p.title.length > 512) throw new Error('Invalid scoped title');
            changed = true; await api.rename({sessionId:p.sessionId,title:p.title});
          } else if (live) {
            changed = true; ctx.goals.disarm(live);
            await disposeOwned(p.sessionId, handle);
            if (owned.get(p.sessionId) === handle) owned.delete(p.sessionId);
          }
          return answer('completed');
        } catch (error) { return answer(changed ? 'uncertain' : 'failed',String(error?.message ?? error)); }
      }
      case 'resume': await resume(p.sessionId, p.permissionMode, p.permissionPreset); return { generation };
      case 'pause': {
        // Closing the owned handle drains exactly this agent and its children;
        // other sessions and the shared native host remain alive.
        const live = ctx.agents.get(p.sessionId);
        if (!live) return { stopped: true };
        const handle = owned.get(p.sessionId);
        if (!handle) throw new Error('This agent is owned by the native UI; stop it there');
        ctx.goals.disarm(live);
        await disposeOwned(p.sessionId, handle); owned.delete(p.sessionId);
        return { stopped: true };
      }
      case 'rename': return api.rename(p);
      case 'prepare-files': return prepareFiles(p);
      case 'send-child': {
        if (p.content?.some(part => part?.type === 'file'))
          throw new Error('DeepSeek child conversations support image attachments only');
        const parent = topLevel(ctx.agents.get(p.parentSessionId));
        if (!parent) throw new Error('Resume the parent session before messaging this agent');
        const signal = new AbortController().signal;
        // Newer hosts authorize their own RPC at the gateway and accept only
        // the child ID in prompt(). The private bridge must verify its parent.
        const baseline = await api.projections({ sessionId: p.parentSessionId }, signal);
        const child = baseline?.values.subagentCatalog?.find(entry => entry.id === p.childSessionId);
        if (ctx.agents.get(p.parentSessionId) !== parent || child?.mode !== 'continuable')
          throw new Error('This child is not continuable with the addressed parent');
        return ctx.subagents.prompt(p, signal);
      }
      case 'outbox-queue-send':
      case 'outbox-send':
      case 'send': return witnessedSend(p, async () => {
        const nativeQueue = request.method === 'outbox-queue-send';
        const outbox = nativeQueue || request.method === 'outbox-send';
        if (outbox && (p.generation !== generation || !RESUME_REQUEST.test(p.requestId)
          || !NATIVE_SESSION.test(p.sessionId) || p.mode !== 'queue'))
          throw new Error('DeepSeek outbox target changed');
        let agent = topLevel(ctx.agents.get(p.sessionId));
        const files = p.content?.filter(part => part?.type === 'file') ?? [];
        if (files.length) {
          if (p.generation !== generation) throw new Error('DeepSeek host changed after file preparation');
          const uploads = fileUploadService();
          if (!agent || !uploads || files.some(part => typeof part.receiptId !== 'string'
            || uploads.resolve(agent, part.receiptId)?.type !== 'file'))
            throw new Error('DeepSeek file receipts are not available for this conversation');
        }
        const compact = compactionPublic(p.sessionId);
        if (p.expectedCompactionId && (compact?.request_id !== p.expectedCompactionId || compact.status !== 'completed'))
          throw new Error('Compaction is not confirmed; message was not sent');
        if (p.expectedCompactionId && compactions.get(p.sessionId).revision !== (await api.projections({sessionId:p.sessionId}, new AbortController().signal)).asOfSeq)
          throw new Error('Conversation changed after compaction; message was not sent');
        // Ordinary sends retain their established continuation behavior.
        if (!outbox) {
          if (compact) compact.status = 'cancelled';
          recovery.get(p.sessionId)?.finish(undefined);
        }
        if (!files.length) agent = ctx.agents.get(p.sessionId);
        if (!agent) throw new Error('Resume this session before sending a message');
        // Read as list and inspect do. A top-level Agent upstream composed has an
        // installed selection; another one, such as a webhook root, gets none here.
        const selection = selectionOf(agent, models.has(agent) ? undefined
          : (await api.projections({ sessionId: p.sessionId }, new AbortController().signal))?.values);
        if (needsSignIn(selection, await accountStatus()))
          throw new Error('Sign in to DeepSeek in the native UI before sending a message');
        if (files.length && ctx.agents.get(p.sessionId) !== agent)
          throw new Error('DeepSeek session changed after file preparation');
        if (outbox) {
          if (ctx.agents.get(p.sessionId) !== agent || !outboxReady(agent, p.sessionId, nativeQueue)) return outboxWait(p);
          return outboxPrompt(agent, p, nativeQueue);
        }
        return api.prompt(p, new AbortController().signal);
      });
      case 'settings': {
        // A launch applying account defaults binds the exact host generation
        // that created the session. A paused session resumes under the
        // account permission mode HGS passes, as a scoped resume does.
        if (p.generation !== undefined && p.generation !== generation) throw new Error('DeepSeek host changed; refresh before changing settings');
        checkPermissions(p.permissionMode);
        const agent = topLevel(await resume(p.sessionId, p.permissionMode));
        const catalog = await readModelCatalog(ctx);
        const model = catalog.groups.find(g => g.id === p.provider)?.models.find(m => m.id === p.model);
        if (!model) throw new Error('This model is unavailable for the native account');
        if (p.reasoningEffort !== undefined && !model.reasoning?.efforts?.some(e => e.id === p.reasoningEffort)) throw new Error('Unsupported reasoning effort');
        return control.serializeImageAdmission(agent, async () => {
          const resolved = await ctx.llm.resolveCallConfig({ provider: p.provider, model: p.model,
            ...(p.reasoningEffort === undefined ? {} : { reasoningEffort: p.reasoningEffort }) });
          const selection = { provider: resolved.provider, model: resolved.model,
            ...(resolved.reasoningEffort === undefined ? {} : { reasoningEffort: resolved.reasoningEffort }) };
          models.select(agent, selection);
          return { selected: selection, scope: 'session' };
        });
      }
      case 'answer': {
        // Optional correlation for durable CLI receipts. Older CLIs omit it;
        // older resident bridges ignore it and keep their original response.
        const requestId = p.requestId;
        if (requestId !== undefined && (typeof requestId !== 'string'
            || !/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(requestId)))
          throw new Error('Invalid answer request ID');
        const q = questions.get(p.id);
        if (p.generation !== generation || !q || q.sessionId !== p.sessionId) throw new Error('This question is no longer pending');
        if (!Array.isArray(p.answers) || p.answers.length !== q.items.length) throw new Error('Answer every question');
        const seen = new Set();
        for (const answer of p.answers) {
          const item = q.items.find(i => i.id === answer.id);
          if (!item || seen.has(answer.id) || !Array.isArray(answer.selected)
              || answer.selected.some(label => !item.options?.some(o => o.label === label))
              || (!item.multiSelect && answer.selected.length > 1)
              || (answer.selected.length === 0 && !answer.custom?.trim())
              || (q.approval && answer.selected.length !== 1)
              || (answer.custom !== undefined && typeof answer.custom !== 'string')) throw new Error('Invalid question answer');
          seen.add(answer.id);
        }
        q.settle({ answers: p.answers });
        return { accepted: true, ...(requestId === undefined ? {} : { requestId }) };
      }
      // Which conversation's live tool call holds this token; nothing else.
      case 'call-token': {
        const conversation = tokens.conversation(p.token);
        return conversation === undefined ? { known: false } : { known: true, conversation };
      }
      default: throw new Error('Unsupported HGS native request');
    }
  }

  // A private Unix socket (a named pipe on Windows) is a local plugin transport,
  // never an HTTP endpoint. The native web application's own authentication
  // remains untouched.
  const pipe = process.platform === 'win32';
  const server = net.createServer(socket => {
    let bytes = 0, chunks = [], handled = false;
    socket.setTimeout(45000, () => socket.destroy());
    socket.on('error', () => {});
    socket.on('data', chunk => {
      if (handled) return;
      bytes += chunk.length;
      if (bytes > 30 * 1024 * 1024) { socket.destroy(); return; }
      chunks.push(chunk);
      if (!chunk.includes(10)) return;
      handled = true;
      (async () => {
        try {
          const request = JSON.parse(Buffer.concat(chunks).toString('utf8'));
          socket.end(tokens.redact(JSON.stringify({ ok: true, value: await execute(request) })) + '\n');
        } catch (error) {
          socket.end(tokens.redact(JSON.stringify({ ok: false, error: String(error?.message ?? error), code: error?.code })) + '\n');
        }
      })();
    });
  });
  ctx.effect(async () => {
    await new Promise((resolve, reject) => {
      server.once('error', reject); server.listen(config.socket, resolve);
    });
    // A pipe has no file mode; its default security admits only readers from
    // other accounts, who cannot send a request.
    if (!pipe) await fs.chmod(config.socket, 0o600);
    return async () => {
      closing = true; server.close();
      for (const handle of owned.values()) await handle.dispose();
      owned.clear(); if (!pipe) await fs.unlink(config.socket).catch(() => {});
    };
  }, 'hgs.native-dsh');
}
