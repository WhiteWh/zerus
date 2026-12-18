// Where a model request carries the hgs hint, for tests/test_dsh_hint_native.py.
// Pure: it imports no harness, so a plain node can check it.

export const text = message => (Array.isArray(message?.content) ? message.content : [])
  .filter(block => block?.type === 'text' && typeof block.text === 'string')
  .map(block => block.text).join('');

/**
 * Occurrences of `hint` in each system message of `messages`, in order, and in
 * every other message, and in the effective system prompt: the last nonempty
 * system message on an in-history route, else a leading system message.
 * Hosts with named sections append updates on both routes. A change to
 * another section leaves the previous hint in force.
 */
export function census(messages, hint, inHistory) {
  const count = value => (hint ? value.split(hint).length - 1 : 0);
  const system = [];
  let other = 0;
  const updates = [];
  for (const message of Array.isArray(messages) ? messages : []) {
    if (message?.role !== 'system') {
      other += count(JSON.stringify(message ?? null));
      continue;
    }
    system.push({ hints: count(text(message)), empty: text(message) === '' });
    for (const section of message.source?.sections ?? []) {
      if (section.name !== 'hgs:agent-hint' || section.state !== 'active') continue;
      const value = message.content[section.contentIndex]?.text;
      const notices = (section.noticeIndex ?? []).map(i => message.content[i]?.text);
      if (value === hint) updates.push(1);
      else if (value === '' && notices.includes('The earlier instructions from hgs:agent-hint no longer apply.')) updates.push(0);
      else throw new Error('Unrecognized hint section or missing withdrawal notice');
    }
  }
  const leading = messages?.[0]?.role === 'system';
  const effective = inHistory ? system.findLast(node => !node.empty) : leading ? system[0] : undefined;
  return { system: system.map(node => node.hints), other, leading,
           effective: updates.at(-1) ?? effective?.hints ?? 0, ...(updates.length ? { updates } : {}) };
}
