"use strict";
// Build brokers web face. Talks only to its own local server (/api/...),
// which reaches each broker over the client's pinned connection.

const TOKEN = document.querySelector('meta[name="broker-token"]').content;
// Set when Zerus embeds the page: every request carries the launch secret.
const LAUNCH = (document.querySelector('meta[name="broker-launch"]') || {}).content || "";
const EMBEDDED = !!LAUNCH;
const MAIN_KINDS = ["build", "binaries", "cooked"];
const KIND_TITLE = { build: "Builds", binaries: "Binaries", cooked: "Cooked content", other: "Other" };
const KIND_TEXT = {
  build: "Builds made on this computer, ready to run or install.",
  binaries: "Compiled binaries of a project or its engine, so you do not have to compile.",
  cooked: "Cooked content for making a build.",
  other: "Other published folders.",
};
const state = {
  data: null,
  broker: localStorage.getItem("broker") || "",
  branch: JSON.parse(localStorage.getItem("branches") || "{}"),
  open: JSON.parse(localStorage.getItem("open") || "{}"),
  howOutput: "",
  tab: localStorage.getItem("tab") || "files",
  checked: {},
};

const $ = (sel, root = document) => root.querySelector(sel);
const esc = (v) => String(v ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));

function bytes(n) {
  const u = ["B", "KB", "MB", "GB", "TB"];
  let i = 0, f = Number(n) || 0;
  while (f >= 1000 && i < u.length - 1) { f /= 1000; i++; }
  return i === 0 ? `${f} B` : `${f.toFixed(f >= 100 ? 0 : 1)} ${u[i]}`;
}
function genTime(id) {
  try { return new Date(Number(BigInt("0x" + id.slice(0, 16)) / 1000000n)); } catch { return null; }
}
function when(id) {
  const d = genTime(id);
  if (!d) return "";
  return d.toLocaleString([], { year: "numeric", month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" });
}
function ago(id) {
  const d = genTime(id);
  if (!d) return "";
  const s = (Date.now() - d.getTime()) / 1000;
  if (s < 90) return "just now";
  if (s < 3600) return `${Math.round(s / 60)} min ago`;
  if (s < 86400 * 2) return `${Math.round(s / 3600)} h ago`;
  return `${Math.round(s / 86400)} days ago`;
}
const short = (c) => (c || "").slice(0, 10);
const branchOf = (g) => (g.source && g.source.branch) || "unknown";

async function api(path, body) {
  const headers = LAUNCH ? { "X-Broker-Launch": LAUNCH } : {};
  const opts = body === undefined ? { headers } : { method: "POST", headers: { ...headers, "Content-Type": "application/json", "X-Broker-Token": TOKEN }, body: JSON.stringify(body) };
  const r = await fetch(path, opts);
  const data = await r.json().catch(() => ({}));
  if (!r.ok) throw new Error(data.error || r.statusText);
  return data;
}
function toast(text, bad) {
  const t = $("#toast");
  t.textContent = text;
  t.className = "toast" + (bad ? " bad" : "");
  t.hidden = false;
  clearTimeout(toast.timer);
  toast.timer = setTimeout(() => (t.hidden = true), 4000);
}
async function copy(text, what) {
  try { await navigator.clipboard.writeText(text); toast(`${what} copied`); }
  catch { toast("Copying is blocked here; select the text and copy it", true); }
}
function save() {
  localStorage.setItem("broker", state.broker);
  localStorage.setItem("branches", JSON.stringify(state.branch));
  localStorage.setItem("open", JSON.stringify(state.open));
  localStorage.setItem("tab", state.tab || "files");
}

// ---------- data shaping ----------

function currentBroker() {
  const list = state.data ? state.data.brokers : [];
  return list.find((b) => b.name === state.broker) || list[0] || null;
}
function branchesOf(o) {
  const seen = new Map();
  for (const g of o.generations || []) {
    const b = branchOf(g);
    if (!seen.has(b)) seen.set(b, []);
    seen.get(b).push(g);
  }
  return seen;
}
function sourcesOf(o, g) {
  const names = o.sources && o.sources.length ? o.sources : ["source"];
  return names.map((n, i) => {
    const s = (g.sources && g.sources[n]) || (i === 0 ? g.source : null) || {};
    return { name: names.length > 1 ? n : "", branch: s.branch || "unknown", commit: s.commit || "", dirty: !!s.dirty };
  });
}
function outputsOf(b) {
  const out = [];
  for (const grp of b.groups || []) for (const o of grp.outputs || []) out.push(o);
  return out;
}
function counts(b) {
  const c = {};
  for (const grp of b.groups || []) c[grp.kind] = (grp.outputs || []).length;
  return c;
}

// ---------- rendering ----------

function render() {
  const d = state.data;
  if (!d) return;
  const b = currentBroker();
  if (b && b.name !== state.broker) state.broker = b.name;
  renderSide(d, b);
  $("#main").innerHTML = d.brokers.length ? renderBroker(b, d) : renderWelcome(d);
  applyWidths(document);
}
function applyWidths(root) {
  for (const el of root.querySelectorAll("[data-pct]")) el.style.width = Math.max(0, Math.min(100, Number(el.dataset.pct) || 0)) + "%";
}

function renderSide(d, sel) {
  const items = d.brokers.map((b) => {
    const running = (b.jobs || []).filter((j) => j.state === "running").length;
    const fetching = (d.pulls || []).filter((p) => p.broker === b.name && p.state === "running").length;
    const n = outputsOf(b).length;
    const sub = b.online ? `${n} output${n === 1 ? "" : "s"}${running ? `, ${running} running` : ""}` : "unavailable";
    return `<button class="broker-item${sel && sel.name === b.name ? " selected" : ""}" data-action="select" data-broker="${esc(b.name)}" title="${esc(b.endpoint + ", " + sub)}">
      <span class="dot ${b.online ? "on" : "off"}"></span><span class="name">${esc(b.name)}</span>
      ${fetching ? `<span class="count busy">${fetching}</span>` : running ? `<span class="count busy">${running}</span>` : `<span class="count">${n}</span>`}</button>`;
  }).join("");
  $("#side").innerHTML = `<div class="side-title"><span>Brokers</span><span class="tools">
      <button class="mini accent" data-action="add" title="Add a broker">Add</button>
      <button class="mini" data-action="key" title="Your key for every broker">My key</button></span></div>
    ${items || `<p class="muted side-note">None yet</p>`}`;
}

function renderWelcome(d) {
  return `<div class="empty"><div class="card">
    <h2>Connect to your first broker</h2>
    <p class="muted">A broker is a computer that publishes what it builds. You fetch from it with your own key.</p>
    <ol>
      <li>Ask the broker's operator for its connection (the output of <code>hgs-executor broker-connection</code>).</li>
      <li>Add the broker here with that connection.</li>
      <li>Press <b>Ask for access</b> on its page; the operator admits this computer from theirs.</li>
    </ol>
    <button class="btn" data-action="add">Add broker</button></div></div>`;
}

const ICON = {
  fetch: '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M12 4v11m0 0-4.5-4.5M12 15l4.5-4.5M5 19.5h14"/></svg>',
  browse: '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M3.5 7.5a2 2 0 0 1 2-2h4l2 2h7a2 2 0 0 1 2 2v7.5a2 2 0 0 1-2 2h-13a2 2 0 0 1-2-2z"/><path d="M9 13h6"/></svg>',
  copy: '<svg viewBox="0 0 24 24" aria-hidden="true"><rect x="8.5" y="8.5" width="11" height="11" rx="2"/><path d="M15.5 8.5v-2a2 2 0 0 0-2-2h-7a2 2 0 0 0-2 2v7a2 2 0 0 0 2 2h2"/></svg>',
  lock: '<svg viewBox="0 0 24 24" aria-hidden="true"><rect x="5.5" y="10.5" width="13" height="9" rx="2"/><path d="M8.5 10.5V8a3.5 3.5 0 0 1 7 0v2.5"/></svg>',
  unlock: '<svg viewBox="0 0 24 24" aria-hidden="true"><rect x="5.5" y="10.5" width="13" height="9" rx="2"/><path d="M8.5 10.5V8a3.5 3.5 0 0 1 6.8-1.2"/></svg>',
  service: '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M14.5 5.5a4 4 0 0 0-5 5l-5 5 3 3 5-5a4 4 0 0 0 5-5l-2.5 2.5-2.5-.5-.5-2.5z"/></svg>',
  shield: '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M12 3.5 5.5 6v5.5c0 4 2.8 7.3 6.5 9 3.7-1.7 6.5-5 6.5-9V6z"/><path d="M12 9v4m0 3h.01"/></svg>',
  shieldoff: '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M12 3.5 5.5 6v5.5c0 4 2.8 7.3 6.5 9 3.7-1.7 6.5-5 6.5-9V6z"/><path d="m9 12 2 2 4-4"/></svg>',
  refresh: '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M19.5 12a7.5 7.5 0 1 1-2.2-5.3M19.5 4.5v4h-4"/></svg>',
  delete: '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M4.5 7h15M10 7V4.5h4V7M6.5 7l1 12.5h9l1-12.5M10 11v5m4-5v5"/></svg>',
};
function iconBtn(action, title, attrs, kind, icon) {
  return `<button class="icon-btn${kind ? " " + kind : ""}" data-action="${action}" title="${esc(title)}" aria-label="${esc(title)}" ${attrs}>${ICON[icon || (action === "copyconfig" ? "copy" : action)]}</button>`;
}
// A collapsible card; its open state is remembered per key (open by default).
function card(key, head, body, cls, closedByDefault) {
  const remembered = state.open[key];
  const open = remembered === undefined ? !closedByDefault : remembered;
  return `<details class="card ${cls || ""}" data-open="${esc(key)}"${open ? " open" : ""}><summary>${head}</summary><div class="card-body">${body}</div></details>`;
}

function renderBroker(b, d) {
  const store = b.store || {};
  const limit = store.limit_gb ? store.limit_gb * 1e9 : 0;
  const tab = state.tab === "tests" ? "tests" : "files";
  const isTest = (j) => (j.fields || {}).kind === "test";
  const tests = (b.jobs || []).filter(isTest);
  const failing = tests.filter((j) => Number((j.fields || {}).failed || 0) > 0).length;
  const busyDevices = (b.devices || []).filter((d) => d.state === "busy").length;
  const head = `<div class="broker-head"><div>
      <h2>${esc(b.name)} <span class="pill ${b.online ? "on" : "off"}"><span class="dot ${b.online ? "on" : "off"}"></span>${b.online ? "Online" : "Unavailable"}</span></h2>
      <div class="meta"><span>${esc(b.endpoint)}</span><span>Updated ${esc(d.now)}</span>
      <button class="link" data-action="remove" data-broker="${esc(b.name)}">Remove</button></div></div>
      ${b.online && store.bytes ? `<div class="storage"><div class="label"><span>Kept on the broker</span><span>${bytes(store.bytes)}${limit ? ` of ${store.limit_gb} GB` : ""}</span></div>
        <div class="meter"><i data-pct="${limit ? Math.max(0.5, (store.bytes / limit) * 100).toFixed(1) : 0}"></i></div></div>` : ""}
    </div>
    <div class="tabs" role="tablist">
      <button role="tab" class="tab${tab === "files" ? " selected" : ""}" data-action="tab" data-tab="files">Files Broker</button>
      <button role="tab" class="tab${tab === "tests" ? " selected" : ""}" data-action="tab" data-tab="tests">Tests Broker${tests.length ? ` <span class="tab-count${failing ? " bad" : ""}">${failing ? failing + " failing" : tests.length}</span>` : ""}${busyDevices ? ` <span class="tab-count busy">${busyDevices} busy</span>` : ""}</button>
    </div>`;
  if (!b.online) {
    return head + card("offline", `<div class="card-title"><h3>The broker does not answer</h3><p>${esc(b.error || "")}</p></div>`,
      `<ol class="muted"><li>Is the computer on, and is the network you share with it up (LAN, Nebula, Firezone, Tailscale)?</li>
      <li>Is this computer admitted? <button class="btn primary small" data-action="ask" data-broker="${esc(b.name)}">Ask for access</button>
        The broker's owner sees the request on their page. <button class="link" data-action="key">Show my key</button></li>
      <li>Is the broker's service running on that computer?</li></ol>`) + renderHow(b, d);
  }
  return head + renderRequests(b) + (tab === "tests" ? renderTestsTab(b, tests) : renderFilesTab(b, d));
}

function sinceText(iso) {
  const s = (Date.now() - new Date(iso).getTime()) / 1000;
  if (!(s >= 0)) return "";
  if (s < 90) return "just now";
  if (s < 3600) return `${Math.round(s / 60)} min ago`;
  if (s < 86400 * 2) return `${Math.round(s / 3600)} h ago`;
  return `${Math.round(s / 86400)} days ago`;
}

// Access requests: shown to admin clients only (the broker sends none to
// others). The person who asked sees the start of their key on their screen.
function renderRequests(b) {
  const list = b.access_requests || [];
  if (!list.length) return "";
  const named = {};
  for (const q of list) named[q.name] = (named[q.name] || 0) + 1;
  const rows = list.map((q) => `<tr><td class="name">${esc(q.name)}${named[q.name] > 1 ? ` <span class="ask-first" title="Another request uses the same name: compare the keys">same name</span>` : ""}</td><td class="mono">${esc(q.fingerprint.slice(0, 16))}</td>
      <td>${esc(q.address)}</td><td title="${esc(new Date(q.first).toLocaleString())}">${esc(sinceText(q.last))}</td>
      <td><div class="row-actions"><button class="btn primary small" data-action="admit" data-fp="${esc(q.fingerprint)}" data-name="${esc(q.name)}">Admit</button>
      <button class="btn ghost small" data-action="dismiss" data-fp="${esc(q.fingerprint)}">Dismiss</button></div></td></tr>`).join("");
  return card("requests", `<div class="card-title"><h3>Access requests <span class="count-pill busy">${list.length}</span></h3>
      <p>Computers that asked to fetch from this broker. Admit only people you know: ask them for the start of their key.</p></div>`,
    `<div class="table-wrap"><table class="builds"><thead><tr><th>Name</th><th>Key starts</th><th>Address</th><th>Asked</th><th></th></tr></thead><tbody>${rows}</tbody></table></div>`);
}

function admitDialog(b, fingerprint, name) {
  openModal(`<form id="admit-form" data-fp="${esc(fingerprint)}"><div class="dlg-head"><h3>Admit to ${esc(b.name)}</h3>
    <p>This computer will read every build, binary and cooked content of the broker and see its jobs, tests and devices.</p></div>
    <div class="dlg-body">
      <p>Its key starts with <b class="mono">${esc(fingerprint.slice(0, 16))}</b>. The person sees the same on their screen; ask them before you admit.</p>
      <div class="field"><label for="admit-name">Name in the client list</label><input id="admit-name" value="${esc(name)}" maxlength="64" required></div>
      <div id="admit-error"></div></div>
    <div class="dlg-foot"><button type="button" class="btn ghost" data-action="close">Cancel</button><button class="btn primary" type="submit">Admit</button></div></form>`);
}

function renderFilesTab(b, d) {
  const pulls = (d.pulls || []).filter((p) => p.broker === b.name);
  const jobs = (b.jobs || []).filter((j) => (j.fields || {}).kind !== "test" && (j.fields || {}).kind !== "device");
  const running = jobs.filter((j) => j.state === "running");
  const finished = jobs.filter((j) => j.state !== "running");
  let html = "";
  if (pulls.length) html += renderPulls(b, pulls);
  html += card(b.name + ":running", `<div class="card-title"><h3>Running on the broker <span class="kind-badge ${running.length ? "kind-cooked" : "kind-other"}">${running.length}</span></h3>
    <p>Jobs the broker reports while it builds.</p></div>`, running.length ? running.map(renderJob).join("") : `<p class="none">none</p>`);
  // Every main kind has its section, empty ones say so.
  const byKind = new Map((b.groups || []).map((g) => [g.kind, g]));
  const kinds = [...MAIN_KINDS, ...[...byKind.keys()].filter((k) => !MAIN_KINDS.includes(k))];
  for (const kind of kinds) html += renderGroup(b, byKind.get(kind) || { kind, title: KIND_TITLE[kind] || kind, outputs: [] });
  if (finished.length) html += card(b.name + ":jobs", `<div class="card-title"><h3>Recent jobs</h3><p>${finished.length} finished</p></div>`,
    finished.map(renderJob).join(""), "", true);
  return html + renderHow(b, d);
}

// The rate of a running pull, from the received bytes of successive polls.
const pullRates = new Map();

function pullRate(p) {
  const seen = pullRates.get(p.id);
  const now = Date.now();
  if (!seen || p.received < seen.received) {
    pullRates.set(p.id, { received: p.received, at: now, rate: 0 });
    return 0;
  }
  if (p.received > seen.received) {
    seen.rate = (p.received - seen.received) / Math.max(1, (now - seen.at) / 1000);
    seen.received = p.received;
    seen.at = now;
  }
  return seen.rate;
}

function renderPulls(b, pulls) {
  const rows = pulls.map((p) => {
    const pct = p.total ? Math.min(100, (p.done / p.total) * 100) : p.state === "done" ? 100 : 0;
    let text = `${p.done} of ${p.total || "?"} files, ${bytes(p.received)} received`;
    if (p.state === "running") {
      const rate = pullRate(p);
      if (rate > 0) text += `, ${bytes(rate)}/s`;
    }
    if (p.state === "done" && p.result) {
      const r = p.result;
      text = `${r.files} files: ${r.same} already there, ${r.delta} updated by delta, ${r.full} fetched whole; ${bytes(r.received_bytes)} received`;
    }
    if (p.state === "failed") text = p.error;
    if (p.state === "cancelled") text = `Stopped after ${p.done} files; fetch again to continue`;
    const actions = p.state === "running"
      ? `<button class="btn ghost small" data-action="cancel" data-id="${esc(p.id)}">Stop</button>`
      : `<button class="btn ghost small" data-action="open" data-id="${esc(p.id)}">Open folder</button>`;
    return `<div class="row"><div><div class="title">${esc(p.output)}</div><div class="sub">${esc(p.branch || "")} into ${esc(p.destination)}</div></div>
      <div><div class="progress${p.state === "failed" ? " fail" : ""}"><i data-pct="${pct.toFixed(1)}"></i></div>
      <div class="progress-text"><span class="status-word status-${esc(p.state)}">${esc(p.state === "done" ? "Done" : p.state === "running" ? "Fetching" : p.state === "failed" ? "Failed" : "Stopped")}</span> ${esc(text)}</div>
      ${p.state === "running" && p.note ? `<div class="sub">${esc(p.note)}</div>` : ""}</div>
      <div>${actions}</div></div>`;
  }).join("");
  return card(b.name + ":fetches", `<div class="card-title"><h3>My fetches</h3><p>Fetches from this computer. A repeated fetch brings only what changed.</p></div>`, rows);
}

function renderJob(j) {
  const f = j.fields || {};
  const started = j.started ? new Date(j.started) : null;
  const end = f.expected_end ? new Date(f.expected_end) : null;
  const running = j.state === "running";
  const elapsed = started ? Math.max(0, Math.round((Date.now() - started) / 60000)) : null;
  let pct = f.progress !== undefined && f.progress !== "" ? Number(f.progress) : null;
  if (pct === null && running && started && end && end > started) pct = Math.min(99, (Date.now() - started) / (end - started) * 100);
  if (!running && j.state === "succeeded") pct = 100;
  const left = running && end ? Math.round((end - Date.now()) / 60000) : null;
  const updated = j.updated ? Math.max(0, Math.round((Date.now() - new Date(j.updated)) / 1000)) : null;
  const facts = [
    pct !== null ? `${Math.round(pct)}%` : "",
    running && elapsed !== null ? `${span(elapsed)} running` : "",
    left !== null ? (left >= 0 ? `about ${span(left)} left` : `${span(left)} over the usual time`) : "",
    f.stage, f.part && `part ${f.part}`, f.total && `${f.cooked || 0} of ${f.total} packages`,
    f.exit_code && `exit ${f.exit_code}`, f.by && `by ${f.by}`,
  ].filter(Boolean).join(", ");
  const bar = pct === null && running ? `<div class="progress busy-bar"><i></i></div>`
    : `<div class="progress${j.state === "failed" ? " fail" : ""}"><i data-pct="${Math.max(2, Math.min(100, pct || 0)).toFixed(1)}"></i></div>`;
  return `<div class="job"><div class="job-top"><span class="title">${esc(j.name)}</span>
      ${f.branch ? `<span class="br">${esc(f.branch)}</span>` : ""}${f.output ? `<span class="dim">${esc(f.output)}</span>` : ""}
      <span class="status-word status-${esc(j.state)}">${esc(j.state)}</span><span class="grow"></span>
      ${running && updated !== null && updated > 15 * 60 ? `<span class="stale-note" title="The job reports its own progress; it has said nothing for a while">no report for ${span(Math.round(updated / 60))}</span>`
        : `<span class="dim">${updated !== null && running ? `updated ${updated < 90 ? updated + " s" : span(Math.round(updated / 60))} ago` : esc((j.updated || "").replace("T", " ").replace("Z", ""))}</span>`}
      ${running && state.checked[j.id] ? `<span class="dim">checked ${esc(state.checked[j.id])}</span>` : ""}
      ${running ? iconBtn("refresh", "Ask the broker again now. The job reports its own progress; if it has stopped reporting, nothing new arrives.", `data-job="${esc(j.id)}"`, "small") : ""}</div>
    ${bar}<div class="progress-text">${esc(facts)}${f.message ? `<div class="job-msg">${esc(f.message)}</div>` : ""}</div></div>`;
}

function renderGroup(b, grp) {
  const outs = grp.outputs || [];
  const withTests = outs.some((o) => (o.generations || []).some((g) => testOf(b, o, g)));
  const rows = outs.map((o) => renderOutputRows(b, o, withTests)).join("");
  const body = outs.length ? `<div class="table-wrap"><table class="builds"><thead><tr><th>Output</th><th>Branch</th><th>Commit</th><th>Built</th><th>Size</th>${withTests ? "<th>Tests</th>" : ""}<th></th></tr></thead>
    <tbody>${rows}</tbody></table></div>` : `<p class="none">none</p>`;
  return card(b.name + ":kind:" + grp.kind, `<div class="card-title"><h3>${esc(grp.title || KIND_TITLE[grp.kind] || grp.kind)} <span class="kind-badge kind-${esc(grp.kind)}">${outs.length}</span></h3><p>${esc(KIND_TEXT[grp.kind] || "")}</p></div>`,
    body, "kind");
}

function testOf(b, o, g) {
  return (b.jobs || []).find((j) => (j.fields || {}).kind === "test" && j.fields.output === o.name && j.fields.generation === g.id);
}
function testBadge(j) {
  if (!j) return "";
  const f = j.fields || {};
  if (j.state === "running") return `<span class="test-badge run">Tests running</span>`;
  const failed = Number(f.failed || 0);
  return failed ? `<span class="test-badge bad">Tests: ${failed} failed of ${esc(f.total)}</span>` : `<span class="test-badge ok">Tests: ${esc(f.passed)} passed</span>`;
}

function builtAt(id) {
  const d = genTime(id);
  return d ? d.toLocaleString([], { month: "2-digit", day: "2-digit", hour: "2-digit", minute: "2-digit" }) : "";
}

function renderOutputRows(b, o, withTests) {
  const gens = o.generations || [];
  if (!gens.length) return `<tr><td class="name">${esc(o.name)}</td><td colspan="${withTests ? 6 : 5}" class="dim">not published yet</td></tr>`;
  const byBranch = branchesOf(o);
  const parts = Object.keys(gens[0].parts || {}).sort();
  let first = true, html = "";
  for (const [branch, list] of byBranch) {
    const g = list[0], prev = list[1];
    const ready = g.state === "ready";
    const srcs = sourcesOf(o, g);
    const others = srcs.slice(1).map((s) => `<div class="sub-src">${esc(s.name)} ${esc(s.branch)}${s.commit ? ` <span class="commit">${esc(short(s.commit))}</span>` : ""}</div>`).join("");
    const test = testOf(b, o, g);
    const actions = `<div class="row-actions">
      ${iconBtn("fetch", "Fetch to a folder", `data-output="${esc(o.name)}" data-gen="${esc(g.id)}"${ready ? "" : " disabled"}`, "primary")}
      ${iconBtn("browse", "Browse files", `data-output="${esc(o.name)}" data-gen="${esc(g.id)}"${ready ? "" : " disabled"}`)}
      ${iconBtn("copyconfig", "Copy pull.json", `data-output="${esc(o.name)}" data-branch="${esc(branch)}"`)}
      ${o.manage ? iconBtn("delete", "Delete", `data-output="${esc(o.name)}" data-gen="${esc(g.id)}" data-branch="${esc(branch)}"`, "danger") : ""}</div>`;
    html += `<tr class="${first ? "first" : "more"}"><td class="name">${first ? `${esc(o.name)}${parts.length ? `<div class="dim small">parts: ${parts.map(esc).join(", ")}</div>` : ""}` : ""}</td>
      <td class="br" title="${esc(branch)}">${esc(branch)}${ready ? "" : `<div class="state-stale small">${esc(g.held ? "held: " + g.held : g.stale_reason || "no longer available")}</div>`}</td>
      <td>${srcs[0].commit ? `<span class="commit">${esc(short(srcs[0].commit))}</span>` : `<span class="dim">none</span>`}${srcs[0].dirty ? ` <span class="changed">local changes</span>` : ""}${others}</td>
      <td title="${esc(when(g.id))}, ${esc(ago(g.id))}">${esc(builtAt(g.id))}</td>
      <td>${bytes(g.bytes)}<div class="dim small">${g.files} files${g.parent && g.new_bytes != null ? `, ${bytes(g.new_bytes)} new` : ""}</div></td>
      ${withTests ? `<td>${test ? testBadge(test) : `<span class="dim">none</span>`}</td>` : ""}
      <td>${actions}</td></tr>`;
    if (prev) html += `<tr class="older"><td></td><td class="dim">previous</td><td>${prev.source && prev.source.commit ? `<span class="commit">${esc(short(prev.source.commit))}</span>` : ""}</td>
      <td class="dim" title="${esc(when(prev.id))}">${esc(builtAt(prev.id))}</td><td class="dim">${bytes(prev.bytes)}</td>${withTests ? "<td></td>" : ""}
      <td><div class="row-actions">${iconBtn("fetch", "Fetch the previous build", `data-output="${esc(o.name)}" data-gen="${esc(prev.id)}"`)}
        ${iconBtn("browse", "Browse the previous build's files", `data-output="${esc(o.name)}" data-gen="${esc(prev.id)}"`)}
        <span class="icon-spacer"></span>
        ${o.manage ? iconBtn("delete", "Delete the previous build", `data-output="${esc(o.name)}" data-gen="${esc(prev.id)}" data-branch="${esc(branch)}"`, "danger") : ""}</div></td></tr>`;
    first = false;
  }
  return html;
}

function clock(iso) {
  const d = iso ? new Date(iso) : null;
  return d && !isNaN(d) ? d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" }) : "";
}
function minutesFrom(iso) {
  const d = iso ? new Date(iso) : null;
  return d && !isNaN(d) ? Math.round((d.getTime() - Date.now()) / 60000) : null;
}
function span(m) {
  const a = Math.abs(m);
  return a < 60 ? `${a} min` : `${Math.floor(a / 60)} h ${a % 60} min`;
}

function renderDevices(b) {
  const list = b.devices || [];
  if (!list.length) return card(b.name + ":devices", `<div class="card-title"><h3>Devices</h3><p>No devices are configured on this broker.</p></div>`,
    `<p class="muted">The operator lists consoles, test computers and phones under "devices" in the broker's configuration. A test job with <code>device=NAME</code> then holds its device until it finishes.</p>`, "", true);
  const busy = list.filter((d) => d.state === "busy").length;
  const rowList = list.map((d) => {
    const left = minutesFrom(d.expected_end);
    let status = "Free", cls = "free";
    if (d.state === "busy") { status = d.overdue ? "Overdue" : "Busy"; cls = d.overdue ? "overdue" : "busy"; }
    if (d.state === "maintenance") { status = "Maintenance"; cls = "maint"; }
    if (d.state === "offline") { status = "Offline"; cls = "offline"; }
    let who = "", bar = "";
    if (d.state === "busy") {
      const started = d.since ? new Date(d.since) : null;
      const end = d.expected_end ? new Date(d.expected_end) : null;
      const pct = d.progress ? Number(d.progress) : (started && end ? (Date.now() - started) / (end - started) * 100 : 0);
      const eta = end ? (left >= 0 ? `until ${clock(d.expected_end)}, ${span(left)} left` : `${span(left)} late`) : `since ${clock(d.since)}`;
      // A job that has not reported for a while may belong to a script that was killed.
      const silent = d.job_silent_minutes >= 15
        ? ` <span class="changed" title="The job holding this device last reported at ${esc(clock(d.job_updated))}; the broker ends it at ${esc(clock(d.ends_by))}">no update for ${esc(span(d.job_silent_minutes))}</span>`
        : "";
      who = `<b>${esc(d.holder)}</b>${d.purpose ? ` <span class="dim">${esc(d.purpose)}</span>` : ""} <span class="dim">${esc(eta)}</span>${silent}`;
      bar = `<div class="progress mini${d.overdue ? " fail" : ""}"><i data-pct="${Math.max(2, Math.min(100, pct || 0)).toFixed(1)}"></i></div>`;
    } else if (d.state !== "free") {
      who = `<span class="dim">${esc(d.purpose || "")}</span>`;
    }
    const actions = [];
    const dv = `data-device="${esc(d.name)}"`;
    if (d.state === "free" && d.reserve) actions.push(iconBtn("reserve", "Reserve", dv, "small primary", "lock"));
    if (d.state === "busy") actions.push(iconBtn("devact", "Release", dv + ' data-act="release"', "small", "unlock"));
    if (d.manage && d.state !== "maintenance" && d.state !== "busy") actions.push(iconBtn("devact", "Take out of use (service)", dv + ' data-act="maintenance"', "small", "service"));
    if (d.manage && (d.state === "maintenance" || d.state === "offline")) actions.push(iconBtn("devact", "Back in use", dv + ' data-act="free"', "small primary", "service"));
    if (d.manage) actions.push(d.restricted
      ? iconBtn("devact", "Ask first is on: let agents use it without asking", dv + ' data-act="allow"', "small warn", "shield")
      : iconBtn("devact", "Agents may use it: make them ask a person first", dv + ' data-act="restrict"', "small", "shieldoff"));
    return `<div class="dev-row ${cls}" title="${esc(d.note || "")}"><span class="dot ${cls === "free" ? "on" : cls === "busy" || cls === "overdue" ? "busy" : ""}"></span>
      <span class="dev-name">${esc(d.name)}</span>
      <span class="dev-ident">${d.serial ? (d.name.toLowerCase().includes(d.serial.toLowerCase()) ? "" : `<span class="commit" title="Serial number">${esc(d.serial)}</span>`) : `<span class="changed">serial not set</span>`}
        ${d.address ? `<span class="dim" title="Address">${esc(d.address)}</span>` : `<span class="changed">address not set</span>`}
        ${d.owner ? `<span title="Owner">owner <b>${esc(d.owner)}</b></span>` : `<span class="changed">owner not set</span>`}</span>
      <span class="dim dev-kind">${esc([d.kind, d.label].filter(Boolean).join(", "))}</span>
      ${d.restricted ? `<span class="ask-first" title="Agents use it only with a person's permission">ask first</span>` : ""}
      <span class="dev-state ${cls}">${esc(status)}</span><span class="dev-who">${who}</span>${bar}<span class="dev-actions">${actions.join("")}</span></div>`;
  });
  // Rows grouped by family; configured groups show even when empty.
  const rowOf = new Map(list.map((d, i) => [d.name, rowList[i]]));
  const groupNames = [...new Set([...list.map((d) => d.group || d.kind || "other"), ...(b.device_groups || [])])];
  const grouped = groupNames.map((g) => {
    const members = list.filter((d) => (d.group || d.kind || "other") === g);
    const busyHere = members.filter((d) => d.state === "busy").length;
    const key = b.name + ":devgroup:" + g;
    const remembered = state.open[key];
    const open = remembered === undefined ? members.length > 0 : remembered;
    return `<details class="dev-group" data-open="${esc(key)}"${open ? " open" : ""}><summary><span class="dev-group-name">${esc(g)}</span>
        <span class="group-count${busyHere ? " busy" : ""}" title="${busyHere} busy of ${members.length}">${busyHere}/${members.length} busy</span></summary>
      ${members.length ? members.map((d) => rowOf.get(d.name)).join("") : `<p class="none">none</p>`}</details>`;
  }).join("");
  return card(b.name + ":devices", `<div class="card-title"><h3>Devices <span class="kind-badge ${busy ? "kind-cooked" : "kind-other"}">${busy} of ${list.length} busy</span></h3>
    <p>Who holds a device, for what and until about when. A test job on a device holds it until it finishes.</p></div>`, `<div class="dev-list">${grouped}</div>`);
}

function reserveDialog(b, name) {
  const d = (b.devices || []).find((x) => x.name === name) || {};
  const who = [d.serial, d.address, d.owner && "owner " + d.owner].filter(Boolean).join(", ");
  openModal(`<form id="reserve-form" data-device="${esc(name)}"><div class="dlg-head"><h3>Reserve ${esc(name)}</h3>
    <p>${who ? esc(who) + ". " : ""}Others see that you hold it, for what and until when. Release it when you are done.</p>
    ${d.restricted ? `<div class="error">This device is marked ask first${d.owner ? "; it belongs to " + esc(d.owner) : ""}. Make sure you may use it.</div>` : ""}</div>
    <div class="dlg-body">
      <div class="field"><label for="rpurpose">For</label><input type="text" id="rpurpose" class="full" placeholder="manual check of the new build" maxlength="200"></div>
      <div class="field"><label for="rminutes">For about</label><select id="rminutes">
        <option value="30">30 minutes</option><option value="60" selected>1 hour</option><option value="120">2 hours</option>
        <option value="240">4 hours</option><option value="480">a working day</option><option value="0">until I release it</option></select></div>
      <div id="reserve-error"></div></div>
    <div class="dlg-foot"><button type="button" class="btn ghost" data-action="close">Cancel</button><button class="btn" type="submit">Reserve</button></div></form>`);
}

function renderTestsTab(b, tests) {
  const devices = renderDevices(b);
  if (!tests.length) {
    return devices + card(b.name + ":tests-empty", `<div class="card-title"><h3>No test runs yet</h3><p>Test runs appear here when a test step reports to the broker.</p></div>`,
      `<ol class="muted"><li>Start a job that names the build it tests: <code>hgs-executor broker-job CONFIG start NAME kind=test output=OUTPUT branch=BRANCH generation=ID</code></li>
      <li>Finish it from the report: <code>hgs-executor broker-test CONFIG JOB REPORT</code> (JUnit XML or an automation index.json).</li>
      <li>Automation runs followed with <code>broker-ue follow</code> are counted from their log.</li></ol>`);
  }
  // The latest result of every tested build first, then every run.
  const latest = new Map();
  for (const j of tests) {
    const f = j.fields || {};
    const k = `${f.output || ""}|${f.branch || ""}`;
    if (!latest.has(k)) latest.set(k, j);
  }
  const summary = [...latest.values()].map((j) => {
    const f = j.fields || {};
    return `<div class="row compact"><div><div class="title">${esc(f.output || "unnamed build")}</div><div class="sub">${esc(f.branch ? "branch " + f.branch : "")}${f.generation ? `, build ${esc(when(f.generation))}` : ""}</div></div>
      <div>${testCounts(j)}</div><div>${testBadge(j)}</div></div>`;
  }).join("");
  let html = devices + card(b.name + ":tests-latest", `<div class="card-title"><h3>Latest result per build</h3><p>The newest test run of every tested output and branch.</p></div>`, summary);
  for (const j of tests) {
    const f = j.fields || {};
    const failed = Number(f.failed || 0);
    const head = `<div class="out-head"><span class="output-name">${esc(j.name)}</span>
      <span class="out-sum">${esc([f.output, f.branch].filter(Boolean).join(", "))} <span class="dim">${esc((j.updated || "").replace("T", " ").replace("Z", ""))}</span></span>
      <span class="tools">${testBadge(j)}</span></div>`;
    const fails = (j.failures || []).length ? `<div class="k-title">Failed tests</div><ul class="fail-list">${j.failures.map((x) => `<li><code>${esc(x)}</code></li>`).join("")}</ul>` : "";
    const body = `<div class="facts">
        <div class="fact"><div class="k">Tested build</div><div class="v">${esc(f.output || "not named")}${f.branch ? `, branch <b>${esc(f.branch)}</b>` : ""}${f.generation ? `<div class="dim">${esc(when(f.generation))}</div>` : ""}</div></div>
        <div class="fact"><div class="k">Result</div><div class="v">${testCounts(j)}</div></div>
        <div class="fact"><div class="k">Started</div><div class="v">${esc((j.started || "").replace("T", " ").replace("Z", ""))}</div></div>
      </div>${fails}`;
    html += card("test:" + j.id, head, body, "output" + (failed ? " failing" : ""), !failed);
  }
  return html;
}

function testCounts(j) {
  const f = j.fields || {};
  const total = Number(f.total || 0), failed = Number(f.failed || 0), passed = Number(f.passed || 0), skipped = Number(f.skipped || 0);
  return `<div class="test-counts">${j.state === "running" ? `<span class="status-word status-running">running</span>` : ""}
    <span class="count-pill ok">${passed} passed</span>${failed ? `<span class="count-pill bad">${failed} failed</span>` : ""}${skipped ? `<span class="count-pill">${skipped} skipped</span>` : ""}
    ${total ? `<div class="stack"><i class="ok" data-pct="${(passed / total * 100).toFixed(1)}"></i><i class="bad" data-pct="${(failed / total * 100).toFixed(1)}"></i></div>` : ""}</div>`;
}

function pullConfig(b, output, branch) {
  return JSON.stringify({
    identity: "C:\\BrokerClient\\identity", endpoint: b.endpoint, broker_fingerprint: b.fingerprint,
    output, branch, parts: [], destination: "D:\\Pulled\\" + output, state: "D:\\Pulled\\.state-" + output,
  }, null, 2);
}

function fetchScript(b, output, branch) {
  const q = (v) => "'" + String(v).replace(/'/g, "''") + "'";
  return `# Fetch ${output} (branch ${branch}) from ${b.name}.
# Needs hgs-executor.exe: it comes with every Zerus release, beside hgs.exe.
$exe  = 'hgs-executor.exe'                      # or its full path
$dir  = Join-Path $env:LOCALAPPDATA 'ZerusBrokerClient'   # the key Zerus and the page use too
$dest = ${q("D:\\Pulled\\" + output)}           # where the files go

New-Item -ItemType Directory -Force $dir | Out-Null
if (-not (Test-Path "$dir\\identity")) {
    Set-Content "$dir\\identity-init.json" '{}'
    & $exe identity-init "$dir\\identity-init.json" | Out-Null
}
$key = (Get-Content "$dir\\identity\\public.json" -Raw | ConvertFrom-Json).fingerprint
$config = "$dir\\pull-${output}.json"
[ordered]@{
    identity = "$dir\\identity"; endpoint = ${q(b.endpoint)}; broker_fingerprint = ${q(b.fingerprint)}
    output = ${q(output)}; branch = ${q(branch)}; destination = $dest; state = "$dir\\state-${output}"
} | ConvertTo-Json | Set-Content $config
& $exe broker-pull $config
if ($LASTEXITCODE -ne 0) {
    "If the broker refused this computer, send this key to its operator and run the script again:"
    $key
}
`;
}

function renderHow(b, d) {
  const outs = outputsOf(b);
  const options = [];
  for (const o of outs) for (const br of branchesOf(o).keys()) options.push([o.name, br]);
  const pick = state.howOutput && options.find(([o, br]) => o + "|" + br === state.howOutput) ? state.howOutput : options.length ? options[0][0] + "|" + options[0][1] : "";
  const [po, pb] = pick ? pick.split("|") : ["OUTPUT", "BRANCH"];
  const fp = (d.client && d.client.fingerprint) || "";
  const way = state.howWay || "script";
  const line = (label, value, what) => `<div class="how-row"><span class="k">${label}</span><code>${esc(value)}</code>
    <button class="mini" data-action="copy" data-text="${esc(value)}" data-what="${what}">Copy</button></div>`;
  const pickRow = options.length ? `<div class="how-row"><span class="k">What</span><select data-action="howpick">${options.map(([o, br]) => `<option value="${esc(o + "|" + br)}"${o + "|" + br === pick ? " selected" : ""}>${esc(o)}, branch ${esc(br)}</option>`).join("")}</select></div>` : "";
  let body = "";
  if (way === "script") {
    const script = fetchScript(b, po, pb);
    body = `${pickRow}<p class="how-note">One PowerShell script does everything: makes this computer's key if it has none, writes the configuration and fetches. Run it again to update the folder; only what changed travels.</p>
      <div class="how-actions"><button class="mini accent" data-action="copy" data-text="${esc(script)}" data-what="Script">Copy script</button>
      <button class="mini" data-action="download" data-name="fetch-${esc(po)}.ps1" data-text="${esc(script)}">Download fetch-${esc(po)}.ps1</button></div>
      <pre>${esc(script)}</pre>`;
  } else if (way === "config") {
    const cfg = pullConfig(b, po, pb);
    body = `${pickRow}<p class="how-note">For a script or an agent that already has a key: save this as pull.json, set destination and state to your folders, run <code>hgs-executor broker-pull pull.json</code>.</p>
      <div class="how-actions"><button class="mini accent" data-action="copy" data-text="${esc(cfg)}" data-what="pull.json">Copy pull.json</button>
      <button class="mini" data-action="copy" data-text="hgs-executor broker-pull pull.json" data-what="Command">Copy command</button></div>
      <pre>${esc(cfg)}</pre>
      <p class="how-note">"parts": ["NAME"] fetches parts only; "remove_extra": true deletes local files the build does not have; "generation" pins one build.</p>`;
  } else {
    body = `<p class="how-note">What a new client needs. The operator admits your key with <code>hgs-executor broker-access CONFIG add YOUR-NAME FINGERPRINT</code>.</p>
      ${line("Your key", fp || "no key yet", "Fingerprint")}${line("Address", b.endpoint, "Address")}${line("Broker key", b.fingerprint, "Fingerprint")}`;
  }
  const tab = (id, label) => `<button class="${way === id ? "on" : ""}" data-action="howway" data-way="${id}">${label}</button>`;
  return card(b.name + ":how", `<div class="card-title"><h3>Fetch by hand or from a script</h3>
      <p>Three ways: a ready script, a configuration for your own tools, or the connection details.</p></div>`,
    `<div class="seg wide">${tab("script", "Script (recommended)")}${tab("config", "pull.json and command")}${tab("details", "Connection details")}</div>
    <div class="how-list">${body}</div>`, "", true);
}

function openModal(html, wide) {
  $("#modal-body").innerHTML = html;
  modal.className = wide ? "wide" : "";
  if (!modal.open) modal.showModal();
}
function closeModal() { if (modal.open) modal.close(); }

function findOutput(b, name) { return outputsOf(b).find((o) => o.name === name); }

function fetchDialog(b, outputName, genId, d) {
  const o = findOutput(b, outputName);
  const g = (o.generations || []).find((x) => x.id === genId);
  const parts = Object.keys(g.parts || {}).sort();
  const dest = (d.prefs && d.prefs.destinations && d.prefs.destinations[b.name + "/" + outputName]) || "";
  const sources = sourcesOf(o, g).map((s) => `${s.name ? s.name + " " : ""}${s.branch}${s.commit ? " " + short(s.commit) : ""}`).join(", ");
  openModal(`<form id="fetch-form" data-output="${esc(outputName)}" data-gen="${esc(genId)}" data-branch="${esc(branchOf(g))}">
    <div class="dlg-head"><h3>Fetch ${esc(outputName)}</h3><p>${esc(sources)}, published ${esc(when(g.id))}, ${bytes(g.bytes)} in ${g.files} files</p></div>
    <div class="dlg-body">
      <div class="field"><label for="dest">Into folder</label>
        <div class="inline"><input type="text" id="dest" value="${esc(dest)}" placeholder="D:\\Builds\\${esc(outputName)}" required>
        <button type="button" class="btn ghost" data-action="pick">Choose</button></div>
        <div class="hint">Files already in the folder are kept; only what differs travels. Use the same folder next time to update it.</div></div>
      ${parts.length ? `<div class="field"><label>Parts</label>
        ${parts.map((p) => `<label class="check"><input type="checkbox" name="part" value="${esc(p)}" checked><span>${esc(p)} <span class="dim">${g.parts[p].files} files, ${bytes(g.parts[p].bytes)}</span></span></label>`).join("")}</div>` : ""}
      <div class="field"><label>Options</label>
        <label class="check"><input type="checkbox" id="remove"><span>Delete files in the folder that this build does not have <span class="dim">(whole output only)</span></span></label>
        <label class="check"><input type="checkbox" id="full"><span>Fetch whole files instead of differences</span></label></div>
      <div id="fetch-error"></div>
    </div>
    <div class="dlg-foot"><button type="button" class="btn ghost" data-action="close">Cancel</button><button class="btn" type="submit">Start fetching</button></div></form>`);
}

async function submitFetch(form) {
  const b = currentBroker();
  const all = [...form.querySelectorAll('input[name="part"]')];
  const chosen = all.filter((c) => c.checked).map((c) => c.value);
  const parts = all.length && chosen.length < all.length ? chosen : [];
  if (all.length && !chosen.length) { $("#fetch-error").innerHTML = `<div class="error">Pick at least one part.</div>`; return; }
  try {
    await api("/api/pull", {
      broker: b.name, output: form.dataset.output, branch: form.dataset.branch, generation: form.dataset.gen, parts,
      destination: $("#dest").value.trim(), remove_extra: $("#remove").checked, full: $("#full").checked,
    });
    closeModal();
    toast("Fetching started");
    refresh();
  } catch (e) { $("#fetch-error").innerHTML = `<div class="error">${esc(e.message)}</div>`; }
}

const browse = { output: "", gen: "", dir: "", find: "" };
async function browseDialog(outputName, genId) {
  Object.assign(browse, { output: outputName, gen: genId, dir: "", find: "" });
  openModal(`<div class="dlg-head"><h3>${esc(outputName)}</h3><p>Browse the files of this build and download single ones.</p></div>
    <div class="dlg-body"><input type="text" id="find" placeholder="Find files by name" class="full">
    <div id="browse" class="gap-top"><p class="muted">Loading</p></div></div>
    <div class="dlg-foot"><button class="btn ghost" data-action="close">Close</button></div>`, true);
  loadBrowse();
}
async function loadBrowse() {
  const b = currentBroker();
  const q = new URLSearchParams({ broker: b.name, output: browse.output, generation: browse.gen, dir: browse.dir, find: browse.find });
  const box = $("#browse");
  try {
    const r = await api("/api/browse?" + q);
    const crumbs = [`<button data-action="dir" data-dir="">${esc(browse.output)}</button>`];
    let acc = "";
    if (!browse.find) for (const seg of r.dir ? r.dir.split("/") : []) { acc = acc ? acc + "/" + seg : seg; crumbs.push(`<span class="dim">/</span><button data-action="dir" data-dir="${esc(acc)}">${esc(seg)}</button>`); }
    const file = (f) => {
      const href = "/api/file?" + new URLSearchParams({ broker: b.name, output: browse.output, generation: browse.gen, key: f.key, name: f.name, token: TOKEN, ...(LAUNCH ? { launch: LAUNCH } : {}) });
      return `<div class="file-row"><span class="file-glyph"></span><span class="n" title="${esc(f.path)}">${esc(browse.find ? f.path : f.name)}</span>
        <span class="s">${bytes(f.size)}</span><span class="s"><a href="${esc(href)}" download>Download</a></span></div>`;
    };
    const dirs = (r.dirs || []).map((x) => `<div class="file-row"><span class="folder-glyph"></span>
      <button class="dir-btn n" data-action="dir" data-dir="${esc(r.dir ? r.dir + "/" + x.name : x.name)}">${esc(x.name)}</button>
      <span class="s">${bytes(x.bytes)}</span><span class="s">${x.files} files</span></div>`).join("");
    const note = browse.find ? `<p class="muted">${r.matches} found${r.matches > 300 ? ", showing 300" : ""}</p>` : r.more ? `<p class="muted">${r.more} more files here; use Find</p>` : "";
    box.innerHTML = `${browse.find ? "" : `<div class="crumbs">${crumbs.join("")}</div>`}${note}
      <div class="files">${dirs}${(r.files || []).map(file).join("") || (dirs ? "" : `<p class="muted" class="pad">Nothing here</p>`)}</div>`;
  } catch (e) { box.innerHTML = `<div class="error">${esc(e.message)}</div>`; }
}

function addDialog(d) {
  const fp = (d.client && d.client.fingerprint) || "";
  openModal(`<form id="add-form"><div class="dlg-head"><h3>Add a broker</h3><p>You need the broker's connection from its operator, and the operator needs your key.</p></div>
    <div class="dlg-body">
      <div class="field"><label>Your key's fingerprint</label><div class="copyline"><code>${esc(fp)}</code>
        <button type="button" class="btn ghost small" data-action="copy" data-text="${esc(fp)}" data-what="Fingerprint">Copy</button></div>
        <div class="hint">The operator admits it with <code>hgs-executor broker-access CONFIG add YOUR-NAME FINGERPRINT</code>.</div></div>
      <div class="field"><label for="bname">Name</label><input type="text" id="bname" placeholder="build-pc-1" class="full" required>
        <div class="hint">How this broker is listed here, usually the computer's name.</div></div>
      <div class="field"><label for="bconn">Connection</label>
        <textarea id="bconn" placeholder='{"endpoints": ["https://10.0.0.5:7450"], "broker_fingerprint": "..."}' required></textarea>
        <div class="hint">What <code>hgs-executor broker-connection CONFIG</code> prints on the broker.</div></div>
      <div id="add-error"></div></div>
    <div class="dlg-foot"><button type="button" class="btn ghost" data-action="close">Cancel</button><button class="btn" type="submit">Add broker</button></div></form>`);
}

function keyDialog(d) {
  const fp = (d.client && d.client.fingerprint) || "";
  openModal(`<div class="dlg-head"><h3>My key</h3><p>One key for this computer, used with every broker. It never leaves this computer; only its fingerprint is shared.</p></div>
    <div class="dlg-body"><div class="copyline"><code>${esc(fp || "no key yet")}</code>
      <button class="btn ghost small" data-action="copy" data-text="${esc(fp)}" data-what="Fingerprint">Copy</button></div>
      <p class="muted">Send it to a broker's operator. Once admitted, that broker shows as Online here.</p></div>
    <div class="dlg-foot"><button class="btn" data-action="close">Done</button></div>`);
}

function deleteDialog(b, outputName, genId, branch) {
  const o = findOutput(b, outputName);
  const all = (o.generations || []).filter((g) => branchOf(g) === branch);
  const g = all.find((x) => x.id === genId) || all[0];
  openModal(`<form id="delete-form" data-output="${esc(outputName)}"><div class="dlg-head"><h3>Delete from ${esc(b.name)}</h3>
    <p>Deleted builds disappear for everyone and cannot be fetched again; the next publication makes new ones.</p></div>
    <div class="dlg-body">
      <label class="check"><input type="radio" name="what" value="gen:${esc(g.id)}" checked><span>This build of <b>${esc(outputName)}</b>, branch ${esc(branch)}, published ${esc(when(g.id))}, ${bytes(g.bytes)}</span></label>
      ${all.length > 1 ? `<label class="check"><input type="radio" name="what" value="branch:${esc(branch)}"><span>All ${all.length} builds of branch ${esc(branch)}</span></label>` : ""}
      <p class="muted">Folders people already fetched stay as they are. The broker frees the space once no other build uses the same data.</p>
      <div id="delete-error"></div></div>
    <div class="dlg-foot"><button type="button" class="btn ghost" data-action="close">Keep</button><button class="btn danger" type="submit">Delete</button></div></form>`);
}

function removeDialog(name) {
  openModal(`<div class="dlg-head"><h3>Remove ${esc(name)}?</h3><p>The broker disappears from this list. Folders you fetched stay as they are, and you can add the broker again.</p></div>
    <div class="dlg-foot"><button class="btn ghost" data-action="close">Keep</button><button class="btn danger" data-action="confirm-remove" data-broker="${esc(name)}">Remove</button></div>`);
}

// ---------- events ----------

document.addEventListener("click", async (ev) => {
  const el = ev.target.closest("[data-action]");
  if (!el || el.tagName === "SELECT") return;
  const a = el.dataset.action;
  const d = state.data;
  const b = currentBroker();
  try {
    if (el.closest("summary")) ev.preventDefault();
    if (a === "select") { state.broker = el.dataset.broker; save(); render(); }
    else if (a === "tab") { state.tab = el.dataset.tab; save(); render(); window.scrollTo(0, 0); }
    else if (a === "howway") { state.howWay = el.dataset.way; render(); }
    else if (a === "refresh") {
      const id = el.dataset.job;
      const before = (b.jobs || []).find((j) => j.id === id);
      for (const btn of document.querySelectorAll('[data-action="refresh"]')) btn.classList.add("spinning");
      await refresh();
      const after = (currentBroker().jobs || []).find((j) => j.id === id);
      state.checked[id] = new Date().toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" });
      render();
      if (!after) toast("The job has finished; see Recent jobs");
      else if (before && after.updated === before.updated) {
        const mins = Math.max(0, Math.round((Date.now() - new Date(after.updated)) / 60000));
        toast(`Nothing new from ${after.name} since ${mins} min ago: the job reports its own progress`, true);
      } else toast("Updated");
    }
    else if (a === "download") {
      const url = URL.createObjectURL(new Blob([el.dataset.text], { type: "text/plain" }));
      const link = document.createElement("a");
      link.href = url; link.download = el.dataset.name; document.body.appendChild(link); link.click(); link.remove();
      setTimeout(() => URL.revokeObjectURL(url), 2000);
    }
    else if (a === "branch") { state.branch[el.dataset.key] = el.dataset.branch; save(); render(); }
    else if (a === "fetch") fetchDialog(b, el.dataset.output, el.dataset.gen, d);
    else if (a === "browse") browseDialog(el.dataset.output, el.dataset.gen);
    else if (a === "copyconfig") copy(pullConfig(b, el.dataset.output, el.dataset.branch), "pull.json");
    else if (a === "copy") copy(el.dataset.text, el.dataset.what || "Text");
    else if (a === "close") closeModal();
    else if (a === "add") addDialog(d);
    else if (a === "key") keyDialog(d);
    else if (a === "remove") removeDialog(el.dataset.broker);
    else if (a === "delete") deleteDialog(b, el.dataset.output, el.dataset.gen, el.dataset.branch);
    else if (a === "admit") admitDialog(b, el.dataset.fp, el.dataset.name);
    else if (a === "ask") {
      const r = await api("/api/request", { broker: el.dataset.broker });
      toast(r.state === "admitted" ? "This computer is already admitted" : `Request sent. Your key starts with ${String(r.fingerprint || "").slice(0, 16)}`);
      refresh();
    }
    else if (a === "dismiss") { await api("/api/access", { broker: b.name, action: "dismiss", fingerprint: el.dataset.fp }); toast("Request dismissed"); refresh(); }
    else if (a === "reserve") reserveDialog(b, el.dataset.device);
    else if (a === "devact") { await api("/api/device", { broker: b.name, device: el.dataset.device, action: el.dataset.act, purpose: "", minutes: 0 }); toast("Done"); refresh(); }
    else if (a === "confirm-remove") { await api("/api/brokers/remove", { name: el.dataset.broker }); closeModal(); refresh(); }
    else if (a === "cancel") { await api("/api/cancel", { id: el.dataset.id }); refresh(); }
    else if (a === "open") await api("/api/open", { id: el.dataset.id });
    else if (a === "dir") { browse.dir = el.dataset.dir; browse.find = ""; $("#find").value = ""; loadBrowse(); }
    else if (a === "pick") {
      el.disabled = true;
      const r = await api("/api/pick", { start: $("#dest").value });
      el.disabled = false;
      if (r.path) $("#dest").value = r.path;
    }
  } catch (e) { el.disabled = false; toast(e.message, true); }
});
document.addEventListener("change", (ev) => {
  if (ev.target.dataset.action === "howpick") { state.howOutput = ev.target.value; render(); }
});
document.addEventListener("toggle", (ev) => {
  const key = ev.target.dataset && ev.target.dataset.open;
  if (key) { state.open[key] = ev.target.open; save(); }
}, true);
document.addEventListener("submit", async (ev) => {
  ev.preventDefault();
  if (ev.target.id === "fetch-form") submitFetch(ev.target);
  if (ev.target.id === "reserve-form") {
    try {
      await api("/api/device", { broker: currentBroker().name, device: ev.target.dataset.device, action: "reserve",
        purpose: $("#rpurpose").value.trim(), minutes: Number($("#rminutes").value) });
      closeModal(); toast("Reserved"); refresh();
    } catch (e) { $("#reserve-error").innerHTML = `<div class="error">${esc(e.message)}</div>`; }
  }
  if (ev.target.id === "delete-form") {
    const [kind, value] = ev.target.querySelector('input[name="what"]:checked').value.split(/:(.*)/s);
    const body = { broker: currentBroker().name, output: ev.target.dataset.output };
    if (kind === "gen") body.generation = value; else body.branch = value;
    try { await api("/api/delete", body); closeModal(); toast("Deleting on the broker"); refresh(); }
    catch (e) { $("#delete-error").innerHTML = `<div class="error">${esc(e.message)}</div>`; }
  }
  if (ev.target.id === "admit-form") {
    try {
      await api("/api/access", { broker: currentBroker().name, action: "admit", fingerprint: ev.target.dataset.fp, name: $("#admit-name").value.trim() });
      closeModal(); toast("Admitted"); refresh();
    } catch (e) { $("#admit-error").innerHTML = `<div class="error">${esc(e.message)}</div>`; }
  }
  if (ev.target.id === "add-form") {
    try {
      await api("/api/brokers/add", { name: $("#bname").value, connection: $("#bconn").value });
      state.broker = $("#bname").value.trim(); save(); closeModal(); toast("Broker added"); refresh();
    } catch (e) { $("#add-error").innerHTML = `<div class="error">${esc(e.message)}</div>`; }
  }
});
let findTimer;
document.addEventListener("input", (ev) => {
  if (ev.target.id === "find") {
    clearTimeout(findTimer);
    findTimer = setTimeout(() => { browse.find = ev.target.value.trim(); loadBrowse(); }, 250);
  }
});

let linked = false;
// Deep links: #broker=NAME&fetch=OUTPUT or &browse=OUTPUT (Zerus opens the page this way).
function followLink() {
  if (linked || !state.data) return;
  linked = true;
  const q = new URLSearchParams(location.hash.slice(1));
  if (q.get("broker")) { state.broker = q.get("broker"); save(); render(); }
  if (q.get("tab")) { state.tab = q.get("tab"); save(); render(); }
  const b = currentBroker();
  const name = q.get("fetch") || q.get("browse");
  const o = b && name ? findOutput(b, name) : null;
  if (!o || !(o.generations || []).length) return;
  const g = o.generations[0];
  if (q.get("fetch")) fetchDialog(b, o.name, g.id, state.data);
  else browseDialog(o.name, g.id);
}

async function refresh() {
  try { state.data = await api("/api/status"); render(); followLink(); }
  catch (e) { $("#main").innerHTML = `<div class="empty"><div class="card"><h2>The page lost its local service</h2><p class="muted">${esc(e.message)}. Start it again with hgs-executor broker-web.</p></div></div>`; }
}
refresh();
setInterval(() => { if (!document.hidden) refresh(); }, 4000);
