import { describe, expect, it } from "vitest";
import { receiptFiles, buildTranscript, isDetailedActivityEvent, mergeAttachmentMessages, createActivityProjections, localFileAvailable, mergeLocal, createTranscriptProjection, timeText, toolPreview, TOOL_PREVIEW_SCAN } from "./transcript";
import type { ActivityEvent, EventAttachment, LocalMessage, TerminalOutboxReceipt } from "../../types";
import type { ActivityItem, MediaMessage } from "./types";
import { cardTarget, rowScope } from "./attachment-card";
import { translateWithCatalog } from "../../i18n";
import catalog from "../../i18n.ru.json";
import codexTerminalAttachment from "../../../../tests/fixtures/codex-terminal-attachment-receipt.json";

const local = (status: "sending" | "error" | "sent", uncertain = false, extra: Partial<LocalMessage> = {}): LocalMessage => ({
  id: `l-${status}-${uncertain}`, text: "hello", status, attachments: [], run_id: "r", conversation_id: "c",
  submitted_at: 1_793_000_000, error: status === "error" ? "hgs: refused" : "", uncertain, message_id: null, submitted_text: null, source: null, voice: null,
  ...extra,
});

it.each(["receipt", "history"])("shows one sent card after Resume and send, %s first", first => {
  const project = createTranscriptProjection();
  const scope = { run_id: "resumed", conversation_id: "conversation" };
  const id = "00000000-0000-4000-8000-000000000021";
  const input = { uuid: "00000000-0000-4000-8000-000000000022", prompt_id: "00000000-0000-4000-8000-000000000023" };
  const detail = "Sync the repository";
  const sent = local("sent", false, { ...scope, id, message_id: id, text: detail, submitted_at: 99,
    claude_native_input: input });
  const hook = { ...scope, type: "UserPromptSubmit", seq: 2, at: 101, detail, claude_prompt_id: input.prompt_id };
  const body = { type: "UserMessageBody", source: "claude_transcript", conversation_id: scope.conversation_id,
    at: 100.9, detail, message_id: input.uuid, claude_prompt_id: input.prompt_id };
  const history = { ...scope, user_message_bodies: [body], message_events: [hook] };
  const events = [{ type: "SessionStart", run_id: scope.run_id, seq: 1, at: 100 }, hook];
  if (first === "receipt") project.build([], scope, [sent]);
  else project.build(events, history, []);
  for (const rows of [[sent], [sent], []]) {
    const cards = project.build(events, history, rows, [], [], { terminalScope: scope })
      .filter(item => item.kind === "user");
    expect(cards).toMatchObject([{ id: `local-${id}`, body: detail, receipt: "Sent" }]);
  }
  // A separate native submission of identical text is a separate card.
  const repeated = { ...hook, seq: 3, at: 102, claude_prompt_id: "00000000-0000-4000-8000-000000000024" };
  expect(project.build([...events, repeated], history, [sent]).filter(item => item.kind === "user"))
    .toMatchObject([{ id: `local-${id}` }, { id: "s3" }]);
});

it("keeps a pre-Switch Codex terminal send on its inherited parent row", () => {
  const request = "78456006-9c7c-4ee9-bab7-893489a3a29a";
  const parent = { run_id: "parent-run", conversation_id: "parent-conversation" };
  const child = { run_id: "child-run", conversation_id: "child-conversation" };
  const hook: ActivityEvent = { ...parent, type: "UserPromptSubmit", seq: 4, at: 100,
    detail: "Before Switch", codex_terminal_request_id: request };
  const sent = local("sent", false, { ...parent, id: request, text: hook.detail, submitted_at: 99 });
  const projection = createTranscriptProjection();
  expect(projection.build([hook], parent, [sent]).filter(item => item.kind === "user"))
    .toMatchObject([{ id: `local-${request}`, body: "Before Switch" }]);
  const inherited = { ...hook, inherited_from: "codex/example/parent" };
  expect(projection.build([inherited], child, [sent]).filter(item => item.kind === "user"))
    .toMatchObject([{ id: `local-${request}`, body: "Before Switch" }]);
  const foreign = { ...sent, run_id: "different-parent-run" };
  expect(createTranscriptProjection().build([inherited], child, [foreign]).filter(item => item.kind === "user"))
    .toHaveLength(2);
});

it("displays inherited Codex prompts and keeps a reused native ID scoped to its thread", () => {
  const source: ActivityEvent = { type: "UserPromptSubmit", at: 100, source: "codex_transcript",
    inherited_from: "codex/example/parent", conversation_id: "parent", message_id: "reused", detail: "Parent prompt" };
  const parentReply: ActivityEvent = { ...source, type: "AgentMessage", at: 101, detail: "Parent reply" };
  const childReply: ActivityEvent = { ...parentReply, inherited_from: undefined, conversation_id: "child", at: 102, detail: "Child reply" };
  const inherited = (event: ActivityEvent) => ({ ...event, inherited_type: event.type, type: "Inherited" });
  expect(buildTranscript([], { provider_messages: [inherited(source), inherited(parentReply), childReply] }).filter(item => item.kind !== "context"))
    .toMatchObject([{ kind: "user", body: "Parent prompt" }, { kind: "agent", body: "Parent reply" },
      { kind: "agent", body: "Child reply" }]);
});

it("retains all 32 receipt positions and rejects excess or shifted files", () => {
  const files = Array.from({ length: 32 }, (_, index) => ({
    request_id: "request", index, name: "shot.png", mime: "image/png", bytes: 42, reference: `[Image #${index + 1}]`,
  }));
  expect(receiptFiles("request", files)).toBe(true);
  expect(receiptFiles("request", [...files, { ...files[0], index: 32 }])).toBe(false);
  expect(receiptFiles("request", files.slice(1))).toBe(false);
});

describe("direct Claude attachments", () => {
  const scope = { run_id: "run-1", conversation_id: "conversation-1" };
  const caption = "Review [Image #1] and [File #2]";
  const raw = 'Review [Image #1] (Inspect the attached image at "/fixture/image.png") and [File #2]…';
  const id = (n: number) => `12800000-2000-4000-8000-${String(n).padStart(12, "0")}`;
  const send = (seq: number) => {
    const request = id(seq), uuid = id(seq + 10), prompt_id = id(seq + 20);
    const files = [
      { request_id: request, index: 0, name: "image.png", mime: "image/png", bytes: 68, reference: "[Image #1]" },
      { request_id: request, index: 1, name: "note.txt", mime: "text/plain", bytes: 12, reference: "[File #2]" },
    ];
    const receipt = {
      ...scope, type: "UserPromptSubmit", source: "hgs_delivery", message_id: request,
      claude_terminal: true, claude_native_input: { uuid, prompt_id }, at: 100 + seq * 10,
      detail: caption, submitted_text: `${raw} private terminal suffix`, attachments: files,
    };
    const hook = {
      ...scope, type: "UserPromptSubmit", seq, at: receipt.at + 1, detail: raw,
      message_text_truncated: true, claude_prompt_id: prompt_id,
    };
    const body = {
      ...scope, type: "UserMessageBody", source: "claude_transcript", message_id: uuid,
      claude_prompt_id: prompt_id, detail: raw, at: hook.at,
    };
    const row = local("sent", false, {
      ...scope, id: request, message_id: request, text: caption, attachments: files,
      submitted_at: receipt.at, submitted_text: receipt.submitted_text,
    });
    return { receipt, hook, body, row, files };
  };
  const first = send(1), second = send(2);
  const summary = (sends: ReturnType<typeof send>[]) => ({
    ...scope, attachment_messages: sends.map(send => send.receipt), user_message_bodies: sends.map(send => send.body),
  });

  it("uses the original file indexes on the single native row in live and reopened Activity", () => {
    const hooks = [first.hook, second.hook], locals = [first.row, second.row];
    const detail = summary([first, second]);
    const live = createTranscriptProjection();
    live.build(hooks, scope, locals);
    expect(live.build(hooks, { ...detail, user_message_bodies: [] }, locals)).toHaveLength(4);
    const expected = [first, second].map(({ row, files }) => ({
      id: `local-${row.id}`, body: caption, receipt: "Sent",
      attachments: files.map(({ request_id, index }) => ({ request_id, index })),
    }));
    expect(live.build(hooks, detail, locals)).toMatchObject(expected);
    expect(live.build(hooks, detail)).toMatchObject(expected);
    const recorded = expected.map((item, index) => ({ ...item, id: `s${index + 1}` }));
    expect(createTranscriptProjection().build(hooks, detail)).toMatchObject(recorded);
    expect(createTranscriptProjection().build(hooks, { ...detail, run_id: "resumed-run" })).toMatchObject(recorded);
    expect(buildTranscript(hooks, detail, locals)).toMatchObject(expected);
    expect(createTranscriptProjection().build([first.receipt, ...hooks], detail, locals)).toMatchObject(expected);
  });

  it("keeps the settled original after a 100-entry journal replacement drops its hook", () => {
    const live = createTranscriptProjection(), { hook, receipt, row, files } = first;
    const tail: ActivityEvent[] = Array.from({ length: 100 }, (_, i) => ({
      ...scope, type: "AgentMessage", seq: i + 2, at: hook.at + i + 1, detail: `Reply ${i}`,
    }));
    const detail = summary([first]), userRows = (items: ReturnType<typeof live.build>) => items.filter(item => item.kind === "user");
    live.build([hook], detail, [row]);
    const settled = userRows(live.build([hook], detail));
    const attachments = files.map(({ request_id, index }) => ({ request_id, index }));
    expect(settled).toMatchObject([{ id: `local-${row.id}`, body: caption, receipt: "Sent", attachments }]);

    const window = { ...detail, message_events: tail };
    const replaced = live.build(tail, window);
    expect(userRows(replaced)).toEqual(settled);
    expect(replaced[0]).toEqual(settled[0]);
    expect(replaced).toHaveLength(101);

    for (const conflicting of [
      { ...receipt, claude_native_input: { ...receipt.claude_native_input, prompt_id: id(90) }, detail: "A different claim" },
      { ...receipt, attachments: [{ ...files[0], name: "changed.png" }, files[1]] },
    ]) {
      const different = userRows(live.build(tail, { ...window, attachment_messages: [conflicting] }));
      expect(different).toMatchObject([...settled, { id: `r${row.id}`, attachments: [{ name: conflicting.attachments[0].name }, attachments[1]] }]);
    }

    const restored = live.build([hook, ...tail], window);
    expect(restored).toEqual(replaced);
    const cold = createTranscriptProjection().build(tail, window);
    expect(userRows(cold)).toMatchObject([{ id: `r${row.id}`, body: caption, receipt: "Sent", receiptHint: "Submitted to terminal", attachments }]);
  });

  it("keeps changed file evidence separate when the hook returns across a 100-entry tail", () => {
    const live = createTranscriptProjection(), { hook, receipt, row, files } = first;
    const detail = summary([first]);
    const tail: ActivityEvent[] = Array.from({ length: 100 }, (_, i) => ({
      ...scope, type: "AgentMessage", seq: i + 2, at: hook.at + i + 1, detail: `Reply ${i}`,
    }));
    const changed = { ...receipt, attachments: [{ ...files[0], name: "other.png" }, files[1]] };
    const conflict = { ...detail, message_events: tail, attachment_messages: [changed] };
    const view = (events: ActivityEvent[], state: Record<string, unknown>) => live.build(events, state).filter(item => item.kind === "user");
    live.build([hook], detail, [row]);
    const original = view([hook], detail);
    expect(original).toMatchObject([{ id: `local-${row.id}`, receipt: "Sent", attachments: [{ name: "image.png" }, { name: "note.txt" }] }]);

    const without = view(tail, conflict);
    expect(without).toMatchObject([...original, { id: `r${row.id}`, attachments: [{ name: "other.png" }, { name: "note.txt" }] }]);
    expect(view([hook, ...tail], conflict)).toEqual(without);
    expect(view([hook, ...tail], detail)).toEqual(original);
  });

  it.each(["Watch conflict", "summary conflict", "Watch copy", "composer copy"] as const)("keeps receipt identity across a %s", lane => {
    const live = createTranscriptProjection(), { hook, receipt, row, files } = first;
    const detail = summary([first]);
    const changed = { ...receipt, attachments: [{ ...files[0], name: "other.png" }, files[1]] };
    const watch = lane === "Watch conflict" ? changed : receipt;
    const attachmentPage = lane === "Watch copy" ? [] : [lane === "summary conflict" ? changed : receipt];
    const state = { ...detail, attachment_messages: attachmentPage }, composerCopy = lane === "composer copy";
    const view = (events: ActivityEvent[], summary: Record<string, unknown>, local: LocalMessage[] = []) =>
      live.build(events, summary, local).filter(item => item.kind === "user");
    live.build([hook], detail, [row]);
    const original = view([hook], detail);
    const expected = lane === "Watch copy" || composerCopy ? original : [...original,
      { id: `r${row.id}`, attachments: [{ name: "other.png" }, { name: "note.txt" }] }];

    const events = composerCopy ? [] : [watch];
    for (const window of [events, [...events, hook]]) {
      expect(view(window, state, composerCopy ? [row] : [])).toMatchObject(expected);
    }
  });

  it("keeps the original and the native prompt separate when exact proof conflicts", () => {
    const detail = summary([first]);
    const { hook, body, receipt } = first;
    for (const [events, bodies] of [
      [[hook], []],
      [[{ ...hook, run_id: "another-run" }], [body]],
      [[{ ...hook, conversation_id: "another-conversation" }], [body]],
      [[hook], [{ ...body, message_id: second.body.message_id }]],
      [[{ ...hook, source: "claude_transcript", message_id: body.message_id, claude_prompt_id: undefined }], []],
      [[{ ...hook, attachment_request_id: id(90) }], [body]],
      [[hook, { ...hook, seq: 3 }], [body]],
      [[hook], [body, { ...body, claude_prompt_id: second.body.claude_prompt_id }]],
      [[{ ...hook, claude_outbox_request_id: id(90) }], [body]],
    ] as const) {
      const rows = createTranscriptProjection().build(events, { ...detail, user_message_bodies: bodies }) as ActivityItem[];
      expect(rows).toHaveLength(events.length + 1);
      expect(rows.find(row => row.body === caption)?.attachments)
        .toMatchObject(receipt.attachments.map(({ request_id, index }) => ({ request_id, index })));
      expect(rows.filter(row => row.body === raw).every(row => !row.attachments?.length)).toBe(true);
    }

    const badFiles = { ...receipt, attachments: [{ ...receipt.attachments[0], index: 1 }] };
    expect(createTranscriptProjection().build([hook], { ...detail, attachment_messages: [badFiles] }))
      .toMatchObject([{ id: "s1", body: raw }]);
    const uncertain = { ...first.row, status: "error", uncertain: true } as const;
    expect(createTranscriptProjection().build([hook], detail, [uncertain]))
      .toEqual(expect.arrayContaining([expect.objectContaining({ local: expect.objectContaining({ uncertain: true }) })]));

    const conflicting = { ...second.receipt, claude_native_input: receipt.claude_native_input };
    expect(createTranscriptProjection().build([hook], { ...detail, attachment_messages: [receipt, conflicting] }))
      .toHaveLength(3);
  });
});

it("keeps Claude's queued file receipt across reload without matching equal native text", () => {
  const request = "78456006-9c7c-4ee9-bab7-893489a3a29a";
  const file = { request_id: request, index: 0, name: "changes.txt", mime: "text/plain", bytes: 12, reference: "[File #1]" };
  const receipt: ActivityEvent = { type: "UserPromptSubmit", source: "hgs_delivery", at: 10,
    detail: "Review [File #1]", submitted_text: "Review [File #1] (private file)", message_id: request,
    attachments: [file], run_id: "run-1", conversation_id: "conversation-1", claude_outbox: true, claude_queued_outbox: true };
  const same: ActivityEvent = { type: "UserPromptSubmit", seq: 4, detail: receipt.detail, at: 11 };
  const summary = { run_id: "run-1", conversation_id: "conversation-1", attachment_messages: [receipt] };
  const [original, native] = mergeAttachmentMessages([same], summary);
  expect(native).toBe(same);
  expect(original).toMatchObject({ attachment_request_id: request, attachments: [file] });
  const reload = buildTranscript([same], summary) as ActivityItem[];
  expect(reload.filter(item => item.attachments?.length)).toMatchObject([
    { kind: "user", body: receipt.detail, receipt: "Sent", receiptHint: "Submitted to terminal",
      attachments: [{ name: file.name, mime: file.mime, request_id: request, index: 0 }] },
  ]);
  expect(mergeAttachmentMessages([same, original], summary)).toHaveLength(2);
  expect(mergeAttachmentMessages([same], { ...summary, run_id: "another-run" })).toEqual([same]);
  expect(mergeAttachmentMessages([same], { ...summary, attachment_messages: [receipt, receipt] })).toEqual([same]);

  const projection = createTranscriptProjection();
  const pending = { request_id: request, run_id: summary.run_id, conversation_id: summary.conversation_id,
    handle: 4, preview: receipt.detail!, state: "unknown" } as const;
  for (const state of ["waiting", "reserved", "unknown"] as const) {
    const items = projection.build([same], summary, [], [], [{ ...pending, state }]) as ActivityItem[];
    expect(items.map(item => item.id)).toEqual(["s4", `local-${request}`]);
    expect(items[1]).toMatchObject({ receipt: "Sent", receiptHint: "Submitted to terminal" });
  }
  const settled = projection.build([same], summary) as ActivityItem[];
  expect(settled.filter(item => item.attachments?.length)).toHaveLength(1);
  expect(settled[1]).toMatchObject({ id: `local-${request}`, receipt: "Sent", receiptHint: "Submitted to terminal" });
  expect(settled[1].outbox).toBeUndefined();
});

it("only binds a queued Claude receipt to one exact scoped request and keeps ambiguous originals", () => {
  const request = "78456006-9c7c-4ee9-bab7-893489a3a29a";
  const prompt = "a9970498-1588-4794-8cc6-d45bd6c33d22";
  const scope = { run_id: "run-1", conversation_id: "conversation-1" };
  const file = { request_id: request, index: 0, name: "image.png", mime: "image/png", bytes: 68, reference: "[Image #1]" };
  const body = "Review [Image #1]";
  const raw = 'Review [Image #1] (Inspect the attached image at "/fixture/attachments/message-A1/01-image.png")';
  const receipt: ActivityEvent = { ...scope, type: "UserPromptSubmit", source: "hgs_delivery", at: 10,
    detail: body, submitted_text: raw, message_id: request, attachments: [file],
    claude_outbox: true, claude_queued_outbox: true };
  const hook: ActivityEvent = { ...scope, type: "UserPromptSubmit", seq: 4, detail: raw, at: 11,
    claude_prompt_id: prompt, claude_outbox_request_id: request };
  const summary = { ...scope, attachment_messages: [receipt] };
  const original = local("sent", false, { ...scope, id: request, source: "zerus_claude_outbox", text: body,
    message_id: null, submitted_text: raw, attachments: [file], submitted_at: 10 });
  const known = createTranscriptProjection().build([hook], summary, [original]);
  expect(known).toMatchObject([{ id: `local-${request}`, kind: "user", body, receipt: "Sent",
    attachments: [{ request_id: request, index: 0 }] }]);

  const unbound = { ...hook, claude_outbox_request_id: undefined };
  const foreign = { ...hook, run_id: "another-run" };
  const otherConversation = { ...hook, conversation_id: "another-chat" };
  const unrelated = { ...hook, source: "opencode_native" };
  for (const event of [unbound, foreign, otherConversation, unrelated]) {
    const reopened = buildTranscript([event], summary);
    expect(reopened).toMatchObject([
      { body, receipt: "Sent", receiptHint: "Submitted to terminal", attachments: [{ request_id: request, index: 0 }] },
      { id: "s4", body: raw },
    ]);
  }
  const competing = { ...hook, seq: 5, at: 12 };
  expect(buildTranscript([hook, competing], summary)).toMatchObject([
    { body, receipt: "Sent", receiptHint: "Submitted to terminal", attachments: [{ request_id: request, index: 0 }] },
    { id: "s4", body: raw }, { id: "s5", body: raw },
  ]);
  const terminalOnly = [{ ...scope, request_id: request, queued_at: 10, preview: body, attachments: [file] }];
  expect(createTranscriptProjection().build([hook, competing], summary, [], [], [], { terminalOnly })).toMatchObject([
    { id: `local-${request}`, body, receipt: "Sent", receiptHint: "Submitted to terminal", attachments: [{ request_id: request, index: 0 }] },
    { id: "s4", body: raw }, { id: "s5", body: raw },
  ]);
});

it("displays a typed child policy advisory as a system notice", () => {
  const child = "codex/example/child";
  const notice: ActivityEvent = {
    seq: 1, type: "Notification", source: "zerus_child_policy", origin: "task_notification",
    detail: "The provider blocked a request in " + child + ".", at: 11,
    child_policy_advisory: {
      scope: "session", child: { name: child, session_id: "child", run_id: "run", conversation_id: "chat" },
      event: { kind: "provider_policy", source: "codex_native_transcript", event_id: "refusal", turn_id: "turn", at: 10 },
    },
  };
  expect(buildTranscript([notice])).toMatchObject([
    { kind: "system", sender: "Child provider refusal", body: "The provider blocked a request in " + child + "." },
  ]);
  expect(buildTranscript([{ type: "UserPromptSubmit", detail: notice.detail, at: 11 }]))
    .toMatchObject([{ kind: "user" }]);
  expect(translateWithCatalog(catalog, "ru", "Child provider refusal")).toBe("Отказ провайдера дочернего сеанса");
  expect(translateWithCatalog(catalog, "ru", "The provider blocked a request in %1.", child))
    .toBe("Провайдер заблокировал запрос в сеансе " + child + ".");
});

it("displays a typed advisor consultation as a system notice naming both sides", () => {
  const requester = "claude/zerus-work-a5495212/advisor";
  const name = "codex/zerus-work-a5495212/advisor-review";
  // The production notice constructor's wire format, asserted in Rust
  // (the_notice_constructor_writes_the_wire_format_the_transcript_reads): a
  // seconds `at`, a bare outcome word, and both sides' exact identity. The
  // fixture mirrors those bytes so a wire-format regression cannot hide here.
  const notice: ActivityEvent = {
    seq: 1, type: "Notification", source: "zerus_advisor", origin: "task_notification",
    detail: "Advisor consultation consulted by " + requester + " with " + name + " (codex) at checkpoint before-report-attempt.",
    at: 11,
    advisor_consultation: {
      outcome: "consulted", requester_name: requester,
      requester_reference: "zerus://session?machine=m1&name=claude%2Fexample%2Frequester&conversation=q1&run=rq1",
      advisor_name: name, advisor_agent: "codex",
      advisor_account: "advisor@example.invalid", checkpoint: "before-report-attempt", wait_id: "wa1",
    },
  };
  const [item] = buildTranscript([notice]) as ActivityItem[];
  expect(item.kind).toBe("system");
  expect(item.sender).toBe("Advisor consultation");
  const body = item.body ?? "";
  expect(body).toContain("consulted");
  // Both sides with their exact identity: the advisor and the requesting session.
  expect(body).toContain("with " + name + " (codex)");
  expect(body).toContain("Requested by " + requester);
  expect(body).toContain("Account advisor@example.invalid");
  expect(body).toContain("Checkpoint before-report-attempt; wait wa1");
  // A different event type is never this notice.
  expect(buildTranscript([{ type: "UserPromptSubmit", detail: notice.detail, at: 11 }]))
    .toMatchObject([{ kind: "user" }]);
  expect(translateWithCatalog(catalog, "ru", "Advisor consultation")).toBe("Консультация советника");
  expect(translateWithCatalog(catalog, "ru", "consulted")).toBe("консультация состоялась");
  expect(translateWithCatalog(catalog, "ru", "Requested by %1", requester)).toBe("Запрошено сессией " + requester);
});

it("displays Advisor assignment changes as system notices", () => {
  const name = "codex/example/advisor";
  const notices = (["assigned", "changed", "removed"] as const).map((change, seq): ActivityEvent => ({
    seq, at: seq + 1, type: "Notification", source: "zerus_advisor", origin: "task_notification",
    detail: `Advisor ${change} ${name}`,
    advisor_assignment: { change, advisor_name: name },
  }));
  expect(buildTranscript(notices)).toMatchObject([
    { kind: "system", sender: "Advisor", body: `Assigned ${name}` },
    { kind: "system", sender: "Advisor", body: `Changed to ${name}` },
    { kind: "system", sender: "Advisor", body: `Removed advisor ${name}` },
  ]);
});

it("places delayed Advisor notices before a newer local terminal submission", () => {
  const projection = createTranscriptProjection();
  const previous: ActivityEvent = { seq: 1, at: 10, type: "Stop", detail: "Earlier response" };
  const message = local("sent", false, { text: "Continue", submitted_at: 40, source: "zerus_terminal_status" });
  expect(projection.build([previous], undefined, [message])).toMatchObject([{ body: "Earlier response" }, { body: "Continue" }]);

  const notices = [20, 30].map((at, index): ActivityEvent => ({
    seq: index + 2, at, type: "Notification", detail: "Advisor changed", source: "zerus_advisor",
    origin: "task_notification", message_id: `assignment-${index}`,
    advisor_assignment: { change: "changed", advisor_name: `codex/example/advisor-${index}` },
  }));
  expect(projection.build([previous, ...notices], undefined, [message])).toMatchObject([
    { body: "Earlier response" }, { body: "Changed to codex/example/advisor-0" },
    { body: "Changed to codex/example/advisor-1" }, { body: "Continue" },
  ]);
});

describe("OpenCode inbox messages (ActivityView.cpp:1036-1038, 1072-1087; zerus-5wmh.13.6)", () => {
  const row = (delivery: string, message_id = "msg_queued01"): ActivityEvent =>
    ({ type: "UserPromptSubmit", at: 10, detail: "later", source: "opencode_native", message_id, delivery_state: delivery });
  const summary = { run_id: "run-1", conversation_id: "conv-1", allowed_actions: ["rename", "forget", "remove_queued"] };

  it("a queued message is stamped Queued and offers nothing", () => {
    const [item] = buildTranscript([row("queued")], summary) as ActivityItem[];
    expect(item).toMatchObject({ kind: "user", receipt: "Queued",
      inbox: { state: "queued", messageId: "msg_queued01", run: "run-1", conversation: "conv-1", removable: false } });
  });

  it("keeps native enqueue time through reconciliation, reopen and projection restart", () => {
    const event = { ...row("queued"), queued_at: 1795684020 };
    const projection = createTranscriptProjection();
    const read = () => (projection.build([event], summary) as ActivityItem[])[0].at;
    const initial = read();
    expect(initial).not.toBe("Queue time unavailable");
    expect(read()).toBe(initial);
    projection.reset();
    expect(read()).toBe(initial);
    const restarted = createTranscriptProjection();
    expect((restarted.build([event], summary) as ActivityItem[])[0].at).toBe(initial);
  });

  it("a message not delivered after Stop is stamped and removable only while the session offers it", () => {
    const [item] = buildTranscript([row("not_delivered")], summary) as ActivityItem[];
    expect(item).toMatchObject({ receipt: "Not delivered",
      inbox: { state: "not_delivered", messageId: "msg_queued01", run: "run-1", conversation: "conv-1", removable: true } });
    const [unoffered] = buildTranscript([row("not_delivered")], { ...summary, allowed_actions: ["rename", "forget"] }) as ActivityItem[];
    expect(unoffered.inbox?.removable).toBe(false);
    const [unknown] = buildTranscript([row("not_delivered")]) as ActivityItem[];
    expect(unknown.inbox?.removable).toBe(false);
    const [nameless] = buildTranscript([row("not_delivered", "")], summary) as ActivityItem[];
    expect(nameless.inbox?.removable).toBe(false);
  });

  it("an ordinary prompt keeps Sent and Queued at this time, and no stamp carries a separator dot", () => {
    const items = buildTranscript([{ seq: 1, type: "UserPromptSubmit", at: 10, detail: "sent" },
      { seq: 2, type: "UserPromptQueued", at: 11, detail: "waits" }, row("not_delivered")], summary) as ActivityItem[];
    expect(items.map((i) => i.receipt)).toEqual(["Sent", "Queued at this time", "Not delivered"]);
    expect(items.slice(0, 2).every((i) => i.inbox === undefined)).toBe(true);
    expect(items.every((i) => !i.receipt?.includes("\u00b7"))).toBe(true);
  });

  it("joins a confirmed offer to its exact native receipt in either arrival order", () => {
    const receipt = local("sent", false, { id: "request-1", source: "opencode_native", message_id: "msg_1" });
    const pending = { ...receipt, status: "sending" as const, message_id: null };
    const event = { ...row("queued", "msg_1"), detail: receipt.text };
    const projection = createTranscriptProjection();
    expect(projection.build([], summary, [receipt])[0]).toMatchObject({ local: { stamp: "Submitted to OpenCode" } });
    expect(projection.build([event], summary, [])).toMatchObject([{ id: "local-request-1", receipt: "Queued" }]);
    expect(projection.build([{ ...event, delivery_state: undefined }], summary, [])).toMatchObject([{ id: "local-request-1", receipt: "Sent" }]);
    projection.reset();
    const early = { ...event, request_id: "request-1" };
    expect(projection.build([early], summary, [pending])).toMatchObject([{ id: "local-request-1", receipt: "Queued" }]);
    expect(projection.build([event], summary, [])).toMatchObject([{ id: "local-request-1", receipt: "Queued" }]);
    projection.reset();
    projection.build([], summary, [pending]);
    expect(projection.build([event], summary, [])).toMatchObject([
      { id: "p:opencode:msg_1" }, { id: "local-request-1" },
    ]);
  });

  it("preserves equal text, contradictory claims and distinct failed or uncertain attempts", () => {
    const offer = local("sent", false, { id: "reply", text: "same", source: "opencode_native", message_id: "msg_1" });
    const native = (message_id: string, extra: Partial<ActivityEvent> = {}) => ({ ...row("", message_id), detail: "same", ...extra });
    const other = native("msg_2");
    const exact = native("msg_1", { request_id: "reply" });
    const falseProof = native("msg_1", { request_id: "other" });
    const failed = { ...offer, id: "error", status: "error" as const, message_id: null };
    const unknown = { ...failed, id: "unknown", uncertain: true };
    expect(buildTranscript([other, exact], summary, [offer])).toHaveLength(2);
    expect(buildTranscript([other, falseProof], summary, [offer])).toHaveLength(3);
    expect(buildTranscript([exact], summary, [failed, unknown])).toMatchObject([
      { receipt: "Sent" }, { local: { stamp: "Not sent" } }, { local: { stamp: "Delivery not confirmed" } },
    ]);
  });

  it("keeps the exact native OpenCode echo when the transport acknowledgement is lost", () => {
    const pending = local("sending", false, { id: "original", source: "opencode_native" });
    const echo = { ...row("", "msg_original"), delivery_state: undefined, request_id: pending.id,
      run_id: pending.run_id, conversation_id: pending.conversation_id, detail: pending.text };
    const projection = createTranscriptProjection();
    expect(projection.build([echo], summary, [pending])).toMatchObject([{ id: "local-original", receipt: "Sent" }]);
    const uncertain = { ...pending, status: "error" as const, uncertain: true };
    expect(projection.build([echo], summary, [uncertain])).toMatchObject([{ id: "local-original", receipt: "Sent" }]);
    expect(projection.build([echo], summary, [])).toMatchObject([{ id: "local-original", receipt: "Sent" }]);
  });
});

describe("local message rows (ActivityView.cpp:665-720, 1053-1068)", () => {
  it("binds Antigravity receipts by request and preserves an exact earlier reply", () => {
    const details = { backend: "agy", run_id: "r", conversation_id: "c" };
    const offered = (seq: number, request_id: string, more: Partial<ActivityEvent> = {}): ActivityEvent => ({
      source: "agy_acp", type: "UserPromptSubmit", seq, request_id, detail: "hello", ...more,
    });
    const events = [offered(1, "earlier"),
      { ...offered(2, "earlier"), type: "AgentMessage", detail: "Earlier reply" },
      offered(3, "current", { delivery_state: "unconfirmed", run_id: "r", conversation_id: "c" }),
      { ...offered(4, "current"), type: "ProviderError", detail: "No proof" }];
    const withoutLocal = buildTranscript(events, details) as ActivityItem[];
    expect(withoutLocal[0]).toMatchObject({ receipt: "Sent" });
    expect(withoutLocal[1]).toMatchObject({ body: "Earlier reply" });
    expect(withoutLocal[2]).toMatchObject({ receipt: "Delivery not confirmed", receiptUnconfirmed: true });
    const current = local("error", true, { id: "current" });
    const bound = buildTranscript(events, details, [current]) as ActivityItem[];
    expect(bound).toHaveLength(4);
    expect(bound[0].receipt).toBe("Sent");
    expect(bound[2].local).toMatchObject({ id: "current", stamp: "Delivery not confirmed", inspectLabel: "Check Activity" });
    const wrong = buildTranscript(events, details, [{ ...current, conversation_id: "other" }]) as ActivityItem[];
    expect(wrong).toHaveLength(5);
    expect(wrong.find(i => i.receiptUnconfirmed)?.local).toBeUndefined();
    const control = buildTranscript([offered(1, "silent", { delivery_state: "submitted" })], details) as ActivityItem[];
    expect(control[0]).toMatchObject({ receipt: "Sent" });
  });

  it("a native queued prompt keeps its queued label before answer labels", () => {
    const events: ActivityEvent[] = [{ seq: 1, type: "UserPromptQueued", at: 10, detail: "also lint",
      question_replies: [{ question: "Which checks?", answer: "Lint" }] }];
    expect(buildTranscript(events)[0]).toMatchObject({ label: "You (queued)", receipt: "Queued at this time" });
    events.push({ seq: 2, type: "UserPromptSubmit", at: 11, detail: "also lint" });
    expect(buildTranscript(events)[0]).toMatchObject({ label: "You (queued)", receipt: "Sent" });
  });

  it("local rows follow Qt's stamps and buttons", () => {
    const items = buildTranscript([], {}, [local("sending"), local("error"), local("error", true), local("sent")]) as ActivityItem[];
    expect(items.map((i) => i.local?.stamp)).toEqual(["Sending…", "Not sent", "Delivery not confirmed", "Sent"]);
    expect(items.at(-1)?.local).toMatchObject({ transport: "terminal", stampHint: "Submitted to terminal" });
    expect(items[1].local?.actions).toEqual(["retry", "delete"]);
    expect(items[2].local?.actions).toEqual(["inspect", "delete"]);
    expect(items[2].local?.inspectLabel).toBe("Check Terminal");
    expect(buildTranscript([], { native_ui_available: true }, [local("error", true)])[0]).toMatchObject({ local: { inspectLabel: "Check native UI" } });
  });

  it("keeps the send time across statuses and shows recovery actions only on failure", () => {
    const items = buildTranscript([], {}, [local("sending"), local("sent"), local("error")]) as ActivityItem[];
    const sentAt = timeText(local("sending").submitted_at);
    expect(items.map((i) => i.local?.actions)).toEqual([[], [], ["retry", "delete"]]);
    expect(items.map((i) => i.local?.error)).toEqual(["", "", "hgs: refused"]);
    expect(items.map((i) => [i.id, i.kind, i.at, i.body])).toEqual([
      ["local-l-sending-false", "user", sentAt, "hello"],
      ["local-l-sent-false", "user", sentAt, "hello"],
      ["local-l-error-false", "user", sentAt, "hello"],
    ]);
    expect(items.every((i) => i.receipt === undefined)).toBe(true);
  });

  it("a row is placed by its time, after the events of the same time", () => {
    const events: ActivityEvent[] = [
      { seq: 1, type: "Stop", detail: "earlier reply", at: 100 },
      { seq: 2, type: "Stop", detail: "same time", at: 200 },
      { seq: 3, type: "Stop", detail: "later reply", at: 300 },
    ];
    const items = buildTranscript(events, {}, [local("error", false, { submitted_at: 200, text: "mine" })]) as ActivityItem[];
    expect(items.map((i) => i.body)).toEqual(["earlier reply", "same time", "mine", "later reply"]);
    const first = buildTranscript(events, {}, [local("error", false, { submitted_at: 50, text: "first" })]) as ActivityItem[];
    expect(first.map((i) => i.body)).toEqual(["first", "earlier reply", "same time", "later reply"]);
  });

  it("a sent row takes over its own prompt event instead of showing twice", () => {
    const events: ActivityEvent[] = [{ seq: 4, type: "UserPromptSubmit", detail: "hello there", at: 1_793_000_003 }];
    const sent = local("sent", false, { text: "hello there" });
    const items = buildTranscript(events, {}, [sent]) as ActivityItem[];
    expect(items).toHaveLength(1);
    expect(items[0]).toMatchObject({ id: `local-${sent.id}`, kind: "user", body: "hello there", receipt: "Sent" });
    // More than 10 s away, or a failed row: never the same message.
    expect(buildTranscript(events, {}, [{ ...sent, submitted_at: 1_793_000_020 }])).toHaveLength(2);
    expect(buildTranscript(events, {}, [local("error", false, { text: "hello there" })])).toHaveLength(2);
    // A subagent's prompt is never this app's.
    expect(buildTranscript([{ ...events[0], agent_id: "a-1" }], {}, [sent]).filter((i) => i.kind === "user")).toHaveLength(1);
  });

  it("a sent row with files binds the one prompt with exactly its text, and its event shows the files", () => {
    const file = { name: "notes.txt", mime: "text/plain", bytes: 2048, reference: "[File #1]", request_id: "req-9", index: 0 };
    const sent = local("sent", false, { text: "see [File #1]", attachments: [file], submitted_text: "see [File #1]" });
    const events: ActivityEvent[] = [{ seq: 7, type: "UserPromptSubmit", detail: "see [File #1]", at: 1_793_000_500 }];
    const merged = mergeLocal(events, [sent]);
    expect(merged).toHaveLength(1);
    expect(merged[0]).toMatchObject({ seq: 7, activity_key: "local-l-sent-false", attachments: [file] });
    // Two such rows compete: neither binds, and both show as rows.
    expect(mergeLocal(events, [sent, { ...sent, id: "other" }])).toHaveLength(3);
    // Two exact events: Qt binds none without its remembered binding.
    expect(mergeLocal([...events, { ...events[0], seq: 8 }], [sent])).toHaveLength(3);
  });

  it("a voice row the journal already holds is left out", () => {
    const voice = local("sent", false, { id: "voice-m-1", source: "hgs_voice", message_id: "m-1", voice: { id: "m-1", state: "submitted", audio: {} } });
    expect(mergeLocal([{ seq: 1, source: "hgs_voice", message_id: "m-1", voice: { id: "m-1" }, at: 1 }], [voice])).toHaveLength(1);
    const items = buildTranscript([], {}, [voice]);
    expect(items).toMatchObject([{ kind: "media", id: "vm-1" }]);
  });

  it("a local row's file is available with its request or its cached copy (Qt's rule)", () => {
    expect(localFileAvailable({ request_id: "req-1" })).toBe(true);
    expect(localFileAvailable({ local_path: "/cache/ab.bin" })).toBe(true);
    expect(localFileAvailable({ request_id: "", local_path: "" })).toBe(false);
    expect(localFileAvailable({})).toBe(false);
    const row = local("error", false, { attachments: [{ name: "a.png", local_path: "/cache/a.bin" }, { name: "b.png" }] });
    expect((buildTranscript([], {}, [row])[0] as ActivityItem).local?.available).toEqual([true, false]);
  });

  it("without events the recorded context comes first, then the local rows", () => {
    const items = buildTranscript([], { prompt: "earlier request" }, [local("error")]) as ActivityItem[];
    expect(items.map((i) => i.kind)).toEqual(["context", "user", "user"]);
    expect(items[2].local?.stamp).toBe("Not sent");
    expect(buildTranscript([], { prompt: "earlier request" })).toHaveLength(2);
  });
});


describe("local-to-recorded display identity", () => {
  const event = (seq: number, detail = "hello", at = 1_793_000_001): ActivityEvent => ({seq,type:"UserPromptSubmit",detail,at});
  const exact = (prompt: ActivityEvent, id: string) => ({ ...prompt, source: "hgs_delivery", message_id: id,
    run_id: "r", conversation_id: "c" });
  it("keeps one key and body before acknowledgement, at acknowledgement and after local receipt removal", () => {
    const projection=createTranscriptProjection(), row=local("sending",false,{id:"request-one",text:"**hello**\n\n- one\n- two"});
    const initial=projection.build([],{},[row]);
    const acknowledged=projection.build([exact(event(4,row.text),row.id)],{},[{...row,status:"sent"}]);
    const recorded=projection.build([exact(event(4,row.text),row.id)],{},[]);
    expect(initial).toHaveLength(1);expect(acknowledged).toHaveLength(1);expect(recorded).toHaveLength(1);
    expect([initial[0].id,acknowledged[0].id,recorded[0].id]).toEqual(Array(3).fill("local-request-one"));
    expect([(initial[0] as ActivityItem).body,(acknowledged[0] as ActivityItem).body,(recorded[0] as ActivityItem).body]).toEqual(Array(3).fill(row.text));
  });
  it("binds when Rust drops a sending receipt before the journal batch arrives, without a blank handoff frame", () => {
    const projection=createTranscriptProjection(),row=local("sending");projection.build([],{},[row]);
    expect(projection.build([],{},[]).map(item=>item.id)).toEqual([`local-${row.id}`]);
    expect(projection.build([exact(event(8),row.id)],{},[]).map(item=>item.id)).toEqual([`local-${row.id}`]);
    projection.reset();expect(projection.build([event(8)],{},[]).map(item=>item.id)).toEqual(["s8"]);
  });
  describe("across a child visit (zerus-isrzi)", () => {
    const ids = (items: readonly { id: string }[]) => items.map((item) => item.id);
    const row = local("sent", false, { id: "sent-one" });
    /** A parent showing `row` after Rust dropped it, still before its journal event. */
    const inHandoff = () => {
      const build = createActivityProjections();
      build(false, "parent", [], {}, [row]);
      expect(ids(build(false, "parent", [], {}, []))).toEqual(["local-sent-one"]);
      return build;
    };
    it("keeps the parent's receipt through a visit, then binds it to its journal event", () => {
      const build = inHandoff();
      expect(build(true, "parent/child", [], {}, [])).toEqual([]);
      expect(ids(build(false, "parent", [], {}, []))).toEqual(["local-sent-one"]);
      expect(ids(build(false, "parent", [exact(event(8),row.id)], {}, []))).toEqual(["local-sent-one"]);
    });
    it("keeps it through several children", () => {
      const build = inHandoff();
      build(true, "parent/one", [], {}, []); build(true, "parent/two", [], {}, []);
      expect(ids(build(false, "parent", [], {}, []))).toEqual(["local-sent-one"]);
    });
    it("shows a child's receipt in no other child and not in its parent", () => {
      const build = createActivityProjections();
      build(true, "parent/one", [], {}, [row]);
      expect(ids(build(true, "parent/one", [], {}, []))).toEqual(["local-sent-one"]);
      expect(build(true, "parent/two", [], {}, [])).toEqual([]);
      expect(build(true, "parent/one", [], {}, [])).toEqual([]);
      build(true, "parent/one", [], {}, [row]);
      expect(build(false, "parent", [], {}, [])).toEqual([]);
    });
    it("retains nothing of a session once another is shown", () => {
      const build = inHandoff();
      build(true, "parent/child", [], {}, [local("sent", false, { id: "child-one" })]);
      expect(build(false, "other", [], {}, [])).toEqual([]);
      expect(build(false, "parent", [], {}, [])).toEqual([]);
      expect(build(true, "parent/child", [], {}, [])).toEqual([]);
    });
    it("keeps its receipt when another session's child opens and that session is never shown", () => {
      const build = inHandoff();
      expect(build(true, "other/child", [], {}, [])).toEqual([]);
      expect(ids(build(false, "parent", [], {}, []))).toEqual(["local-sent-one"]);
    });
    it("stays within the projection's bound of 50 receipts", () => {
      const build = createActivityProjections();
      const many = Array.from({ length: 60 }, (_, i) => local("sent", false, { id: `sent-${i}`, text: `message ${i}` }));
      build(false, "parent", [], {}, many);
      build(true, "parent/child", [], {}, []);
      const kept = ids(build(false, "parent", [], {}, []));
      expect(kept).toHaveLength(50);
      expect(kept).toContain("local-sent-59");
      expect(kept).not.toContain("local-sent-9");
    });
  });
  it("never makes two distinct equal-text sends adopt one event or swap already bound keys", () => {
    const projection=createTranscriptProjection(),one=local("sent",false,{id:"one"}),two=local("sent",false,{id:"two",submitted_at:1_793_000_002});
    const original = exact(event(1), one.id), later = exact(event(2,"hello",1_793_000_002), two.id);
    const first=projection.build([original],{},[one]);expect(first.map(item=>item.id)).toEqual(["local-one"]);
    const both=projection.build([original,later],{},[one,two]);
    expect(both.map(item=>item.id)).toEqual(["local-one","local-two"]);
    expect(projection.build([original,later],{},[]).map(item=>item.id)).toEqual(["local-one","local-two"]);
    expect(mergeLocal([event(1)],[one,two])).toHaveLength(2);
  });
  it("preserves exact attachment receipts while keeping the local display key", () => {
    const projection=createTranscriptProjection();
    const file={name:"notes.txt",mime:"text/plain",bytes:12,reference:"[File #1]",request_id:"request",index:0};
    const row=local("sending",false,{id:"request",text:"Read [File #1]",attachments:[{...file,request_id:""}]});
    projection.build([],{},[row]);
    const items=projection.build([{...event(3,row.text),source:"hgs_delivery",message_id:"request",run_id:"r",conversation_id:"c",attachments:[file]}],{},[]) as ActivityItem[];
    expect(items).toHaveLength(1);expect(items[0].id).toBe("local-request");expect(items[0].attachments?.[0]).toMatchObject({request_id:"request",index:0});
  });
  it("does not resurrect a deleted failed local row or bind it to another prompt", () => {
    const projection=createTranscriptProjection(),row=local("error");projection.build([],{},[row]);
    expect(projection.build([event(1)],{},[]).map(item=>item.id)).toEqual(["s1"]);
  });
});

describe('real image receipt races',()=>{
 const shapes=[{width:2560,height:720},{width:720,height:2560},{width:80,height:50},{width:2400,height:1200},{width:800,height:1200}];
 for(const count of [1,2,3]) for(const shape of shapes) it(`retains geometry for ${count} image(s) at ${shape.width}x${shape.height} when journal precedes acknowledgement`,()=>{
  const files=Array.from({length:count},(_,index)=>({name:`image${index}.png`,mime:'image/png',bytes:100,reference:`[Image #${index+1}]`,image_size:shape,preview_path:`cache/${'a'.repeat(64)}/image${index}.png`}));
  const text='Above\n'+files.map(f=>f.reference).join('\n')+'\nBelow';
  const row=local('sending',false,{id:'request',text,attachments:files});
  const raw=text.replace(/\[Image #(\d+)\]/g,(_,n)=>`[Image #${n}] (Inspect the attached image at "/home/example/.local/state/hgs/sessions/attachments/message-test/${String(n).padStart(2,'0')}-image${Number(n)-1}.png")`);
  const event={seq:4,type:'UserPromptSubmit',source:'hgs_delivery',message_id:row.id,
    run_id:row.run_id,conversation_id:row.conversation_id,at:row.submitted_at+.2,detail:text};
  const metadata=files.map((f,index)=>{const {image_size,preview_path,...base}=f;void image_size;void preview_path;return {...base,request_id:'request',index};});
  const receipt={source:'hgs_delivery',type:'UserPromptSubmit',message_id:'request',detail:text,submitted_text:raw,attachments:metadata};
  const projection=createTranscriptProjection();const first=projection.build([],{},[row]) as ActivityItem[];
  const echo=projection.build([event],{},[row]) as ActivityItem[];
  // Rust may reconcile away the local row without publishing its Sent state.
  const recorded=projection.build([event],{run_id:row.run_id,conversation_id:row.conversation_id,attachment_messages:[receipt]},[]) as ActivityItem[];
  for(const items of [first,echo,recorded]){
   expect(items).toHaveLength(1);expect(items[0].id).toBe('local-request');expect(items[0].body).toBe(text);
   expect(items[0].attachments?.map(f=>[f.image_size,f.preview_path])).toEqual(files.map(f=>[f.image_size,f.preview_path]));
  }
  expect(recorded[0].attachments?.map(f=>[f.request_id,f.index])).toEqual(files.map((_,i)=>['request',i]));
 });
 it('cannot acquire a private local preview path from journal JSON',()=>{
  const items=buildTranscript([{seq:1,type:'UserPromptSubmit',attachments:[{name:'x.png',mime:'image/png',bytes:1,reference:'[Image #1]',request_id:'r',index:0,preview_path:`cache/${'a'.repeat(64)}/x.png`,image_size:{width:20,height:20}} as unknown as EventAttachment]}]) as ActivityItem[];
  expect(items[0].attachments?.[0].preview_path).toBeUndefined();expect(items[0].attachments?.[0].own).toBeUndefined();
 });
});

it('keeps equal-text image sends distinct when their separate receipts arrive',()=>{
 const image={name:'x.png',mime:'image/png',bytes:1,reference:'[Image #1]',image_size:{width:20,height:30},preview_path:`cache/${'a'.repeat(64)}/x.png`};
 const one=local('sending',false,{id:'one',text:'See [Image #1]',attachments:[image]}),two={...one,id:'two',submitted_at:one.submitted_at+1};
 const raw=(name:string)=>`See [Image #1] (Inspect the attached image at "/home/example/.local/state/hgs/sessions/attachments/message-${name}/01-x.png")`;
 const events=[one,two].map((row,index)=>({seq:index+1,type:'UserPromptSubmit',source:'hgs_delivery',
   message_id:row.id,run_id:row.run_id,conversation_id:row.conversation_id,at:row.submitted_at+.2,detail:row.text}));
 const projection=createTranscriptProjection();projection.build([],{},[one,two]);
 expect(projection.build(events,{},[one,two]).map(r=>r.id)).toEqual(['local-one','local-two']);
 const receipts=[one,two].map(r=>({source:'hgs_delivery',message_id:r.id,detail:r.text,submitted_text:raw(r.id),attachments:[{name:image.name,mime:image.mime,bytes:1,reference:image.reference,request_id:r.id,index:0}]}));
 const final=projection.build(events,{run_id:one.run_id,conversation_id:one.conversation_id,attachment_messages:receipts},[]) as ActivityItem[];
 expect(final.map(r=>r.id)).toEqual(['local-one','local-two']);expect(final.map(r=>r.attachments?.[0].request_id)).toEqual(['one','two']);
});

describe("main message window outside the tool-event tail", () => {
  const base = 1_793_000_000;
  const messages: ActivityEvent[] = Array.from({ length: 30 }, (_, i) => ({
    seq: 10 + i * 500, type: i % 2 ? "Stop" : "UserPromptSubmit", source: "codex_hooks",
    at: base + i * 300, detail: `${i % 2 ? "Reply" : "Request"} ${i}`,
  }));
  const tools: ActivityEvent[] = Array.from({ length: 100 }, (_, i) => ({
    seq: 25_000 + i, type: i % 2 ? "PostToolUse" : "PreToolUse", source: "codex_hooks",
    at: base + 40_000 + i, tool: "Bash", detail: `tool ${i}`,
  }));
  const summary = { message_events: messages, history_truncated: false, message_events_truncated: false };

  it("renders all 30 bounded journal messages before the 100 recent tools on cold open", () => {
    for (const build of [buildTranscript, createTranscriptProjection().build]) {
      const items = build(tools, summary);
      const conversation = items.filter(item => item.kind === "user" || item.kind === "agent");
      expect(conversation).toHaveLength(30);
      expect(conversation.map(item => "body" in item ? item.body : undefined)).toEqual(messages.map(event => event.detail));
      expect(items[0]).toMatchObject({ id: "s10", kind: "user", body: "Request 0" });
      expect(items.filter(item => item.kind === "tools")).toHaveLength(5);
    }
  });

  it("deduplicates by journal identity when an older tool page also carries the messages", () => {
    const projection = createTranscriptProjection();
    const before = projection.build(tools, summary);
    const after = projection.build([...messages, ...tools], summary);
    expect(after).toEqual(before);
    expect(new Set(after.map(item => item.id)).size).toBe(after.length);
    expect(tools).toHaveLength(100);
    expect(messages).toHaveLength(30);
  });

  it("merges a provider response with its older Stop and retains equal-text messages with different sequences", () => {
    const stop = { ...messages[1], agent_id: "main" };
    const window = [messages[0], stop, ...messages.slice(2), { ...messages[0], seq: 20, at: base + 1 }];
    const items = buildTranscript(tools, { ...summary, message_events: window,
      provider_messages: [{ type: "AgentMessage", source: "codex_transcript", message_id: "provider-1", agent_id: "main", at: stop.at, detail: `${stop.detail} in full` }] });
    expect(items.filter(item => item.kind === "user" && item.body === messages[0].detail)).toHaveLength(2);
    expect(items.filter(item => item.kind === "agent" && item.body === `${stop.detail} in full`)).toHaveLength(1);
    expect(items.filter(item => item.kind === "agent" && item.body === stop.detail)).toHaveLength(0);
  });
});

describe("delayed Claude replies in desktop Activity", () => {
  const base = 1_793_000_035;
  const prompt: ActivityEvent = { seq: 101, run_id: "run", type: "UserPromptSubmit", at: base, detail: "Check the result" };
  const reply = (id: string, at: number, detail: string): ActivityEvent =>
    ({ type: "AgentMessage", source: "claude_transcript", agent_id: "", message_id: id, at: base + at, detail });
  const stop = (detail: string, at = 7): ActivityEvent =>
    ({ seq: 104, run_id: "run", type: "Stop", at: base + at, detail });
  const rows = (items: ReturnType<typeof buildTranscript>) => items
    .flatMap(item => item.kind === "agent" && "body" in item ? [{ id: item.id, body: item.body, at: item.at }] : []);
  const render = (message_events: ActivityEvent[], provider_messages: ActivityEvent[]) =>
    createActivityProjections()(false, "claude", [], { message_events, provider_messages });

  it("joins a reply to its Stop six seconds later and keeps the journal row identity and time", () => {
    const body = "The result is ready.";
    const progress = reply("progress", 0.5, "I found the result.");
    const complete = stop(body);
    const journalRows = rows(render([prompt, complete], []));
    const final = reply("reply", 1, body);
    expect(rows(render([prompt], [final]))[0].at).not.toBe(journalRows[0].at);
    const items = render([prompt, complete], [progress, final]);
    expect(rows(items)).toEqual([...rows(render([prompt], [progress])), ...journalRows]);
    expect(items.map(item => item.id)).toEqual(["s101", "pclaude_transcript:AgentMessage:progress", "s104"]);
  });

  it.each([
    ["another run", { run_id: "another-run" }],
    ["commentary", { message_phase: "commentary" }],
  ])("keeps both rows when delayed provider metadata says %s", (_, metadata) => {
    const body = "The result is ready.";
    const final = { ...reply("reply", 1, body), ...metadata };
    expect(rows(render([prompt, stop(body)], [final])).map(item => item.id))
      .toEqual(["pclaude_transcript:AgentMessage:reply", "s104"]);
    expect(rows(render([prompt, stop(body, 2)], [final])).map(item => item.id)).toEqual(["s104"]);
  });

  it("joins a reply to its Stop thirteen seconds later", () => {
    const body = "The result is ready.";
    expect(rows(render([prompt, stop(body, 14)], [reply("reply", 1, body)])).map(item => item.id)).toEqual(["s104"]);
    expect(rows(render([prompt, stop(body, 61)], [reply("reply", 1, body)])).map(item => item.id)).toEqual(["s104"]);
    expect(rows(render([prompt, stop(body, 62)], [reply("reply", 1, body)])).map(item => item.id))
      .toEqual(["pclaude_transcript:AgentMessage:reply", "s104"]);
  });

  it("keeps the original Stop once when Claude updates, replies and then finishes with the same text", () => {
    const body = "Everything passed.";
    const update = { ...reply("progress:thinking", 0.5, body + "\n\n"), type: "AgentThinking", display: "updates" };
    const answer = reply("reply", 1, body);
    const complete = stop(body, 14);
    const projection = createActivityProjections();
    for (const detailed of [false, true]) {
      const view = (message_events: ActivityEvent[], provider_messages: ActivityEvent[]) =>
        projection(false, "claude", [], { message_events, provider_messages }, [], [], [], { detailed });
      expect(view([prompt], [update]).at(-1)).toMatchObject({ kind: "agent", label: "Progress", body });
      expect(rows(view([prompt], [update, answer])).map(row => row.id)).toEqual(["pclaude_transcript:AgentMessage:reply"]);
      for (const messages of [[update], [update, answer]]) {
        expect(rows(view([prompt, complete], messages))).toEqual(rows(render([prompt, complete], [])));
      }
    }
  });

  it("joins the delayed reply with explicit same-run final metadata", () => {
    const body = "The result is ready.";
    const final = { ...reply("reply", 1, body), run_id: "run", message_phase: "final" };
    expect(rows(render([prompt, stop(body)], [final])).map(item => item.id)).toEqual(["s104"]);
  });

  it.each(["shared ID", "same body and time"])("counts a later reply even when display deduplicates it by %s", (identity) => {
    const body = "The result is ready.";
    const earlier = reply("reply", 1, body);
    const later = reply(identity === "shared ID" ? "later" : "", 3, body + " A second check is pending.");
    // The journal observed this row after Stop even though its occurrence time is earlier.
    const journalCopy = { ...later, seq: 105 };
    const items = render([prompt, stop(body), journalCopy], [earlier, later]);
    expect(rows(items).map(item => item.id)).toEqual(["pclaude_transcript:AgentMessage:reply", "s105", "s104"]);
  });

  it("keeps both real replies in order when a nearby Stop shares their clipped prefix", () => {
    const first = "The result is from the first check.";
    const second = "The result is from the second check.";
    const complete = stop("The result is from the …", 7);
    const earlier = reply("first", 1, first), later = reply("second", 6, second);
    const joined = { ...complete, detail: second };
    expect(rows(render([prompt, complete], [earlier, later]))).toEqual([
      ...rows(render([prompt], [earlier])), ...rows(render([prompt, joined], [])),
    ]);
  });

  it("leaves identical replies ambiguous even when both occur in the visible turn", () => {
    const body = "The result is ready.";
    const items = render([prompt, stop(body)], [reply("first", 0.5, body), reply("second", 1, body)]);
    expect(rows(items).map(item => item.id)).toEqual([
      "pclaude_transcript:AgentMessage:first", "pclaude_transcript:AgentMessage:second", "s104",
    ]);
  });

  it("keeps the Stop when only a delayed prefix matches or a later reply could own it", () => {
    const body = "The result is ready.";
    const earlier = reply("reply", 1, body);
    expect(rows(render([prompt, stop("The result…")], [earlier])).map(item => item.id))
      .toEqual(["pclaude_transcript:AgentMessage:reply", "s104"]);
    const later = reply("later", 2, body + " A second check is pending.");
    expect(rows(render([prompt, stop(body)], [earlier, later])).map(item => item.id))
      .toEqual(["pclaude_transcript:AgentMessage:reply", "pclaude_transcript:AgentMessage:later", "s104"]);
  });

  it("leaves ambiguous time ranges intact when two visible Stops could claim one reply", () => {
    const body = "The result is ready.";
    const earlier = reply("reply", 1, body);
    const first = { ...stop(body), seq: 102 };
    const secondPrompt = { ...prompt, seq: 103, at: base + 0.5 };
    expect(rows(render([prompt, first, secondPrompt, stop(body, 8)], [earlier])).map(item => item.id))
      .toEqual(["pclaude_transcript:AgentMessage:reply", "s102", "s104"]);
  });

  it("keeps a late Stop across a new turn or when the turn start is outside the available history", () => {
    const body = "The result is ready.";
    const earlier = reply("reply", 1, body);
    const nextPrompt = { ...prompt, seq: 103, at: base + 3, detail: "Check something else" };
    const nextTurn = { ...nextPrompt, type: "TurnStarted", detail: "" };
    for (const [events, complete] of [
      [[prompt, nextPrompt], stop(body)],
      [[prompt, nextTurn], stop(body)],
      [[], stop(body)],
      [[prompt], { ...stop(body), run_id: "another-run" }],
      [[prompt], { ...stop(body), message_text_truncated: true }],
      [[prompt], stop(body, 62)],
    ] as const) {
      expect(rows(render([...events, complete], [earlier])).map(item => item.id))
        .toEqual(["pclaude_transcript:AgentMessage:reply", "s104"]);
    }
  });
});

describe("bounded message-window input", () => {
  it("renders main UserMessage rows and excludes nested child messages and operational rows", () => {
    const items = buildTranscript([], { message_events: [
      { seq: 1, type: "UserMessage", agent_id: "main", detail: "Main request", at: 1 },
      { seq: 2, type: "Stop", agent_id: "child", detail: "Child reply", at: 2 },
      { seq: 3, type: "PreToolUse", detail: "Not a main message", at: 3 },
    ] });
    expect(items).toHaveLength(1);
    expect(items[0]).toMatchObject({ kind: "user", body: "Main request" });
  });

  it("retains at most the native 100-message window without growing a history cache", () => {
    const message_events = Array.from({ length: 140 }, (_, i) => ({ seq: i + 1, type: "Stop", detail: `Reply ${i}`, at: i + 1 }));
    const items = buildTranscript([], { message_events });
    expect(items).toHaveLength(100);
    expect(items[0]).toMatchObject({ id: "s41", body: "Reply 40" });
    expect(items.at(-1)).toMatchObject({ id: "s140", body: "Reply 139" });
  });
});

// zerus-b4qk: a fork's Activity shows the history it began from, read-only.
describe("inherited fork history", () => {
  const ev = (seq: number, type: string, detail: string, inherited_from?: string): ActivityEvent =>
    ({ seq, type, at: seq, detail, agent_id: "", ...(inherited_from ? { inherited_from } : {}) });
  it("labels each source, marks its rows and shows where the fork begins", () => {
    const items = buildTranscript([
      ev(1, "UserPromptSubmit", "root request", "codex/p/root"),
      ev(2, "PreToolUse", "ls", "codex/p/root"),
      ev(3, "PostToolUse", "ls", "codex/p/root"),
      ev(4, "Stop", "root reply", "codex/p/root"),
      ev(5, "UserPromptSubmit", "first request", "codex/p/first"),
      ev(6, "PreToolUse", "cat", "codex/p/first"),
      ev(7, "PreToolUse", "rg"),
      ev(8, "UserPromptSubmit", "own request"),
      ev(9, "Stop", "own reply"),
    ]) as ActivityItem[];
    expect(items.map((i) => [i.kind, i.body, !!i.inherited])).toEqual([
      ["context", "Inherited from codex/p/root: the history this fork began from", false],
      ["user", "root request", true],
      ["tools", "ls", true],
      ["agent", "root reply", true],
      ["context", "Inherited from codex/p/first: the history this fork began from", false],
      ["user", "first request", true],
      // Tool groups never cross a source or the fork point.
      ["tool", "cat", true],
      ["context", "Forked here: this session's own activity continues below", false],
      ["tool", "rg", false],
      ["user", "own request", false],
      ["agent", "own reply", false],
    ]);
    // Never a local row's actions on an inherited row.
    expect(items.filter((i) => i.inherited).every((i) => !i.local)).toBe(true);
  });
  // #1235 review R2: an inherited recording is the source's, muted and never
  // played or opened through the fork.
  it("an inherited voice message is a muted card with no file in the fork", () => {
    const voice: ActivityEvent = { ...ev(1, "UserPromptSubmit", "spoken request", "codex/p/root"), source: "hgs_voice",
      voice: { state: "submitted", audio: { request_id: "source-request", index: 0, duration_ms: 1200 } } };
    const items = buildTranscript([voice, ev(2, "UserPromptSubmit", "own request")]);
    const card = items.find((i) => i.kind === "media") as MediaMessage;
    expect(card.inherited).toBe(true);
    expect(card.file).toMatchObject({ request_id: "source-request" });
    const scope = { computer: "studio", name: "codex/p/fork", conversation_id: "c-fork", archive_id: null };
    expect(cardTarget(card.file!, rowScope(card, scope))).toBeUndefined();
    expect(items.map((i) => [i.kind, !!(i as ActivityItem).inherited])).toEqual([["context", false], ["media", true], ["context", false], ["user", false]]);
  });
  it("a session that is not a fork has no inherited sections", () => {
    const items = buildTranscript([ev(1, "UserPromptSubmit", "request"), ev(2, "Stop", "reply")]) as ActivityItem[];
    expect(items.map((i) => i.kind)).toEqual(["user", "agent"]);
    expect(items.some((i) => i.inherited)).toBe(false);
  });
  it("a fork with only inherited rows so far ends on them, marked", () => {
    const items = buildTranscript([ev(1, "UserPromptSubmit", "request", "codex/p/root"), ev(2, "Stop", "reply", "codex/p/root")]) as ActivityItem[];
    expect(items.map((i) => [i.kind, !!i.inherited])).toEqual([["context", false], ["user", true], ["agent", true]]);
  });
});

describe("keep-warm ping turns", () => {
  const PING = "[Zerus keep-warm] Reply with exactly OK and do nothing else.";
  const row = (seq: number, type: string, detail: string, extra: Partial<ActivityEvent> = {}): ActivityEvent => ({ seq, type, at: 1_793_000_000 + seq, detail, agent_id: "", ...extra });

  it("folds the ping, its reply and its Stop into one dim row", () => {
    const items = buildTranscript([
      row(1, "UserPromptSubmit", "Fix the tests"), row(2, "Stop", "Done."),
      row(3, "UserPromptSubmit", PING, { origin: "keep_warm", turn_origin: "keep_warm" }),
      // The provider's own copy of the reply carries no mark.
      { seq: 0, type: "AgentMessage", at: 1_793_000_003.5, detail: "OK", source: "provider" },
      row(4, "Stop", "OK", { turn_origin: "keep_warm" }),
      row(5, "UserPromptSubmit", "Next task"), row(6, "Stop", "Done again."),
    ]) as ActivityItem[];
    expect(items.map((i) => [i.kind, i.title ?? i.body])).toEqual([
      ["user", "Fix the tests"], ["agent", "Done."], ["warm", "Cache kept warm"], ["user", "Next task"], ["agent", "Done again."],
    ]);
    expect(items[2].lines).toEqual([PING, "OK"]);
  });

  it("a running ping and a stray tagged row stay out of the person's messages", () => {
    const running = buildTranscript([row(1, "Stop", "Done."), row(2, "UserPromptSubmit", PING, { origin: "keep_warm", turn_origin: "keep_warm" })]) as ActivityItem[];
    expect(running.map((i) => i.kind)).toEqual(["agent", "warm"]);
    const stray = buildTranscript([row(1, "Stop", "OK", { turn_origin: "keep_warm" }), row(2, "UserPromptSubmit", "Hello")]) as ActivityItem[];
    expect(stray.map((i) => i.kind)).toEqual(["user"]);
  });
});

describe("tool rows (ActivityView.cpp:1105-1140, zerus-5wmh.13.8.1)", () => {
  // The preview as it was: the whole text flattened, then cut.
  const before = (text: string) => {
    const flat = text.replace(/\s+/g, " ").trim();
    return flat.length > 110 ? `${flat.slice(0, 109)}…` : flat;
  };
  const big = "line of output\n".repeat(400_000);

  it("an expanded row carries each event's whole output, and the collapsed row keeps its preview", () => {
    const process = "a".repeat(32);
    const items = buildTranscript([
      { seq: 1, type: "PreToolUse", tool: "Bash", at: 10, detail: "npm test", process_id: process },
      { seq: 2, type: "PostToolUse", tool: "Bash", at: 11, detail: big },
    ]) as ActivityItem[];
    expect(items).toHaveLength(1);
    const [row] = items;
    expect(row).toMatchObject({ kind: "tools", body: "Bash" });
    expect(row.events!.map((e) => [e.label, e.size, e.process])).toEqual([
      ["Tool started / Bash", 8, process], ["Tool finished / Bash", big.length, undefined],
    ]);
    expect(row.events![1].detail()).toBe(big);
    // What Activity serializes to see a row change stays small.
    expect(JSON.stringify(row).length).toBeLessThan(1000);
  });

  it("a single event keeps its 110-character preview", () => {
    const [row] = buildTranscript([{ seq: 1, type: "PostToolUse", tool: "Read", at: 10, detail: big }]) as ActivityItem[];
    expect(row).toMatchObject({ kind: "tool", title: "Tool finished / Read", body: before(big) });
    expect(row.events![0].detail()).toBe(big);
  });

  it("the preview reads only as far as it shows, with the same text as before", () => {
    const texts = [
      "", "   ", "short", "  lead and trail  ", "a\n\tb\r\nc", "x".repeat(109), "x".repeat(110), "x".repeat(111),
      `${" ".repeat(5000)}${"word ".repeat(100)}`, `${"y".repeat(108)}  \n  z`, `${"y".repeat(109)} z`,
      "\u00a0nbsp\u2028line\u2029para\ufeffbom\u3000ideo", `${"😀".repeat(60)}`, big,
    ];
    for (const text of texts) expect(toolPreview(text)).toBe(before(text));
    expect(toolPreview(undefined)).toBe("");
  });

  it("reads at most a bounded start of a whitespace-heavy output, and says when it stopped there (zerus-1nsc6)", () => {
    const spaces = " ".repeat(5_000_000);
    // Whitespace before, as, or after the preview: the preview reads only TOOL_PREVIEW_SCAN characters.
    expect(toolPreview(`${spaces}abcd`)).toBe("…");
    expect(toolPreview(spaces)).toBe("…");
    expect(toolPreview(`${"x".repeat(110)}${spaces}`)).toBe(`${"x".repeat(109)}…`);
    expect(toolPreview(`${"x".repeat(50)}${spaces}tail`)).toBe(`${"x".repeat(50)}…`);
    // Within the bound, the preview is the one it always was.
    expect(toolPreview(`${" ".repeat(TOOL_PREVIEW_SCAN - 10)}abcd`)).toBe("abcd");
    expect(toolPreview(" ".repeat(TOOL_PREVIEW_SCAN))).toBe("");
    const started = performance.now();
    for (let i = 0; i < 100; i++) toolPreview(`${spaces}${i}`);
    expect(performance.now() - started).toBeLessThan(2000);
  });
});


it("shows complete queued text and keeps the preview-only fallback", () => {
  const texts = [
    `English ${"x".repeat(600 - "English ".length)}`,
    `English ${"x".repeat(6000 - "English ".length)}`,
    `Русский ${"я".repeat(600 - "Русский ".length)}`,
    `Русский ${"я".repeat(6000 - "Русский ".length)}`,
  ];
  const queued = texts.map((text, index) => ({ request_id: `queue-${index}`, handle: index,
    run_id: "run", conversation_id: "conversation", state: "waiting" as const,
    preview: `${text.slice(0, 240)}…`, text, attachments: [] }));
  const items = createTranscriptProjection().build([], undefined, [], [], queued) as ActivityItem[];
  expect(items.map(item => item.body)).toEqual(texts);
  const terminalOnly = queued.map(row => ({ ...row, queued_at: 100 }));
  const receipts = createTranscriptProjection().build([], undefined, [], [], [], { terminalOnly }) as ActivityItem[];
  expect(receipts.map(item => item.body)).toEqual(texts);
  const fallback = { ...queued[0], text: undefined, preview: "Existing preview" };
  expect((createTranscriptProjection().build([], undefined, [], [], [fallback]) as ActivityItem[])[0].body).toBe("Existing preview");
  expect((createTranscriptProjection().build([], undefined, [], [], [], { terminalOnly: [{ ...terminalOnly[0], text: undefined, preview: "Existing preview" }] }) as ActivityItem[])[0].body)
    .toBe("Existing preview");
});


it("keeps equal queued texts distinct and hands one exact receipt to the same Activity key", () => {
  const rows = createTranscriptProjection();
  const one = { request_id: "queue-one", handle: 4, preview: "same text", state: "unknown", queued_at: 200,
    run_id: "r", conversation_id: "c" } as const;
  const two = { ...one, request_id: "queue-two", state: "waiting", queued_at: 199 } as const;
  const ordinary = { type: "UserPromptSubmit", detail: "same text", seq: 1, at: 150 };
  const receipt = { ...ordinary, seq: 2, at: 205, source: "hgs_delivery", message_id: one.request_id, run_id: one.run_id, conversation_id: one.conversation_id };
  const now = rows.build([ordinary, receipt], undefined, [], [], [one, two]);
  expect(now.map(item => item.id)).toEqual(["s1", "local-queue-one", "local-queue-two"]);
  expect(now[1]).toMatchObject({ receipt: "Sent" });
  const settled = rows.build([ordinary, receipt], undefined, [], [], [two]);
  expect(settled.map(item => item.id)).toEqual(now.map(item => item.id));
  expect(settled[1]).toMatchObject({ kind: "user", body: "same text", receipt: "Sent" });
  expect(settled[1]).not.toHaveProperty("outbox");
  rows.reset();
  expect(rows.build([receipt]).map(item => item.id)).not.toContain("local-queue-one");
});


it("does not give an earlier equal-text native prompt the later FIFO request's identity", () => {
  const projection = createTranscriptProjection();
  const pending = { request_id: "request-b", handle: 9, preview: "repeat", state: "reserved", queued_at: 5000 } as const;
  const earlier = { seq: 41, type: "UserPromptSubmit", source: "codex_transcript", detail: "repeat", at: 5000 };
  const submitted = local("sent", false, { id: pending.request_id, source: "zerus_outbox",
    text: "repeat", submitted_at: 5001, message_id: pending.request_id });
  const ids = (items: ReturnType<typeof projection.build>) => items.map(item => item.id);
  expect(ids(projection.build([earlier], undefined, [], [], [pending]))).toEqual(["s41", "local-request-b"]);
  expect(ids(projection.build([earlier], undefined, [submitted]))).toEqual(["s41", "local-request-b"]);
  const late = { ...earlier, seq: 42, at: 5002 };
  expect(ids(projection.build([earlier, late], undefined, [submitted]))).toEqual(["s41", "local-request-b", "s42"]);
  const exact = { ...late, source: "hgs_delivery", message_id: submitted.id, run_id: submitted.run_id, conversation_id: submitted.conversation_id };
  expect(ids(projection.build([earlier, exact], undefined, [submitted]))).toEqual(["s41", "local-request-b"]);
});

it("hands an OpenCode outbox row to its exact native prompt without merging equal text", () => {
  const projection = createTranscriptProjection();
  const first = { request_id: "first", handle: 1, run_id: "run", conversation_id: "conversation",
    preview: "same text", state: "unknown" } as const;
  const second = { ...first, request_id: "second", state: "waiting" } as const;
  const event = { type: "UserPromptSubmit", source: "opencode_native", detail: "same text",
    at: 10, message_id: "msg_Earlier", run_id: first.run_id, conversation_id: first.conversation_id };
  const original = { ...event, request_id: first.request_id, message_id: "msg_Original", at: 11 };
  const earlierKey = buildTranscript([event])[0].id;
  expect(projection.build([event, original], undefined, [], [], [first, second]).map(row => row.id))
    .toEqual([earlierKey, "local-first", "local-second"]);
  expect(projection.build([event, original], undefined, [], [], [second]).map(row => row.id))
    .toEqual([earlierKey, "local-first", "local-second"]);
  const otherRequest = { ...original, request_id: undefined, message_id: "msg_Unrelated" };
  projection.reset();
  const onlyLocal = projection.build([otherRequest], undefined, [], [], [first, second]);
  expect(onlyLocal).toHaveLength(3);
  expect(onlyLocal[1]).toMatchObject({ id: "local-first", outbox: { state: "unknown" } });
});

it("keeps equal Claude prompts separate and attaches each outbox file only to its exact hook", () => {
  const text = 'Inspect [File #1] (Read the attached file at "/root/attachments/message-X1/01-patch.txt")';
  const file = { request_id: "first", index: 0, reference: "[File #1]", mime: "text/plain", name: "patch.txt", bytes: 5 };
  const first = { type: "UserPromptSubmit", run_id: "run", conversation_id: "conversation", seq: 1, at: 1,
    claude_prompt_id: "a9970498-1588-4794-8cc6-d45bd6c33d22", claude_outbox_request_id: "first", detail: text };
  const second = { ...first, seq: 2, at: 2, claude_prompt_id: "02cbc28b-d40b-4cf8-a97a-d67d458d745a", claude_outbox_request_id: "second" };
  const receipt = { type: "UserPromptSubmit", source: "hgs_delivery", message_id: "first",
    submitted_text: text, detail: "Inspect [File #1]", attachments: [file], claude_outbox: true,
    claude_prompt_id: first.claude_prompt_id, conversation_id: first.conversation_id, run_id: first.run_id };
  const events = mergeAttachmentMessages([first, second], { attachment_messages: [receipt] });
  expect(events).toHaveLength(2);
  expect(events[0]).toMatchObject({ attachment_request_id: "first", attachments: [file] });
  expect(events[1]).toEqual(second);
  const withoutId = { ...receipt, claude_prompt_id: undefined };
  expect(mergeAttachmentMessages([second], { attachment_messages: [withoutId] })).toEqual([second]);

  const row = local("sent", false, { id: "first", source: "zerus_claude_outbox", text: receipt.detail,
    message_id: first.claude_prompt_id, run_id: first.run_id, conversation_id: first.conversation_id });
  const projection = createTranscriptProjection();
  expect(projection.build([first, second], undefined, [row]).map(item => item.id)).toEqual(["local-first", "s2"]);
  expect(projection.build([second], undefined, [row])).toHaveLength(2);
});

it("uses the exact Claude prompt to render files even when the author reordered their references", () => {
  const text = '[File #2] (Read the attached file at "/root/attachments/message-X1/02-two.txt") then [File #1] (Read the attached file at "/root/attachments/message-X1/01-one.txt")';
  const files = ["one.txt", "two.txt"].map((name, index) => ({ request_id: "original", index,
    reference: `[File #${index + 1}]`, mime: "text/plain", name, bytes: 3 }));
  const event = { type: "UserPromptSubmit", run_id: "run", conversation_id: "conversation",
    claude_prompt_id: "a9970498-1588-4794-8cc6-d45bd6c33d22", claude_outbox_request_id: "original", detail: text };
  const receipt = { ...event, source: "hgs_delivery", message_id: "original", submitted_text: text,
    detail: "[File #2] then [File #1]", attachments: files, claude_outbox: true };
  const [rendered] = mergeAttachmentMessages([event], { attachment_messages: [receipt] });
  expect(rendered).toMatchObject({ attachment_request_id: "original", attachments: files, detail: receipt.detail });
  const mismatched = { ...receipt, attachments: [{ ...files[0], request_id: "other" }, files[1]] };
  expect(mergeAttachmentMessages([event], { attachment_messages: [mismatched] })).toEqual([event]);
});

it("never gives a native queue hook the original Claude file after the typed row leaves the page", () => {
  const text = 'Inspect [File #1] (Read the attached file at "/root/attachments/message-X1/01-patch.txt")';
  const event = { type: "UserPromptSubmit", run_id: "run", conversation_id: "conversation",
    claude_prompt_id: "a9970498-1588-4794-8cc6-d45bd6c33d22", claude_outbox_request_id: "original",
    seq: 1, at: 1, detail: text } satisfies ActivityEvent;
  const queued = { ...event, seq: 2, at: 2, claude_outbox_request_id: undefined };
  const file = { request_id: "original", index: 0, name: "patch.txt", mime: "text/plain", reference: "[File #1]", bytes: 5 };
  const receipt = { ...event, source: "hgs_delivery", message_id: "original", submitted_text: text,
    detail: "Inspect [File #1]", attachments: [file], claude_outbox: true };
  const summary = { attachment_messages: [receipt] };
  expect(mergeAttachmentMessages([queued], summary)).toEqual([queued]);
  const [original, next] = mergeAttachmentMessages([event, queued], summary);
  expect(original).toMatchObject({ attachment_request_id: "original", attachments: [file] });
  expect(next).toEqual(queued);
  const row = local("sent", false, { id: "original", source: "zerus_claude_outbox",
    message_id: event.claude_prompt_id, run_id: event.run_id, conversation_id: event.conversation_id });
  const projection = createTranscriptProjection();
  expect(projection.build([queued], undefined, [row]).map(item => item.id)).toEqual(["s2", "local-original"]);
});

it("matches a DeepSeek outbox file only by its native receipt in the same conversation", () => {
  const event = { type: "UserPromptSubmit", source: "dsh_native", seq: 1, at: 1,
    dsh_request_id: "original", dsh_message_id: "message-one", run_id: "run",
    conversation_id: "session-one", detail: "Read [File #1]" } satisfies ActivityEvent;
  const wrong = { ...event, seq: 2, at: 2, dsh_request_id: "other" };
  const foreign = { ...event, seq: 3, at: 3, conversation_id: "session-other" };
  const file = { request_id: "original", index: 0, name: "changes.txt", mime: "text/plain", reference: "[File #1]", bytes: 12 };
  const receipt = { ...event, dsh_outbox: true, source: "hgs_delivery", message_id: "original",
    submitted_text: "Read [File #1]", attachments: [file] };
  const summary = { attachment_messages: [receipt] };
  const merged = mergeAttachmentMessages([event, wrong, foreign], summary);
  expect(merged[0]).toMatchObject({ attachment_request_id: "original", attachments: [file] });
  expect(merged.slice(1)).toEqual([wrong, foreign]);
  expect(mergeAttachmentMessages([wrong, foreign], summary)).toEqual([wrong, foreign]);
  const differentNative = { ...event, dsh_message_id: "message-other" };
  expect(mergeAttachmentMessages([differentNative], summary)).toEqual([differentNative]);

  const row = local("sent", false, { id: "original", source: "zerus_dsh_outbox",
    message_id: event.dsh_message_id, run_id: event.run_id, conversation_id: event.conversation_id });
  const projection = createTranscriptProjection();
  expect(projection.build([event, wrong], undefined, [row]).map(item => item.id)).toEqual(["local-original", "s2"]);
  expect(projection.build([wrong], undefined, [row]).map(item => item.id)).toEqual(["local-original", "s2"]);
});

it("holds the original unknown when multiple native messages claim the same request", () => {
  const projection = createTranscriptProjection();
  const scope = { run_id: "run", conversation_id: "conversation" };
  const outbox = { ...scope, request_id: "original", handle: 1, preview: "same", state: "unknown" } as const;
  const first = { ...scope, type: "UserPromptSubmit", source: "opencode_native", detail: "same",
    request_id: outbox.request_id, message_id: "msg_First" };
  const second = { ...first, message_id: "msg_Second" };
  projection.build([], scope, [], [], [outbox]);
  expect(projection.build([first], scope, [], [], [outbox])).toMatchObject([{ id: "local-original", receipt: "Sent" }]);
  const rows = projection.build([first, second], scope, [], [], [outbox]) as ActivityItem[];
  expect(rows.map(item => item.id)).toEqual(["local-original", "p:opencode:msg_First", "p:opencode:msg_Second"]);
  expect(rows[0]).toMatchObject({ outbox: { state: "unknown" } });
});

it("binds an ordered Kimi turn by host-stamped request and conversation only", () => {
  const projection = createTranscriptProjection();
  const scope = { run_id: "run", conversation_id: "conversation" };
  const outbox = { ...scope, request_id: "original", handle: 1, preview: "same", state: "unknown" } as const;
  const previous = { ...scope, seq: 1, type: "TurnStarted", turn_origin: "user", detail: "same",
    kimi_turn_id: 1, kimi_conversation_id: scope.conversation_id, kimi_request_id: "previous" };
  const submitted = { ...previous, seq: 3, kimi_turn_id: 2, kimi_request_id: outbox.request_id };
  projection.build([previous], scope, [], [], [outbox]);
  const foreign = projection.build([previous, { ...submitted, kimi_conversation_id: "wrong" }], scope, [], [], [outbox]) as ActivityItem[];
  expect(foreign.map(item => item.id)).toEqual(["s1", "local-original", "s3"]);
  expect(foreign[1]).toMatchObject({ outbox: { state: "unknown" } });
  expect(projection.build([previous, submitted], scope, [], [], [outbox])).toMatchObject([
    { id: "s1", receipt: "Sent" }, { id: "local-original", receipt: "Sent" },
  ]);
});

it("puts older late-loaded native history ahead of the existing original and retires only exact transport-only rows", () => {
  const projection = createTranscriptProjection();
  const scope = { run_id: "run", conversation_id: "conversation" };
  const original = { ...scope, request_id: "original", handle: 1, preview: "same", state: "waiting", queued_at: 200 } as const;
  const later = { ...original, request_id: "later", queued_at: 210 };
  const older = { ...scope, type: "UserPromptSubmit", seq: 1, detail: "same", at: 150 };
  const newer = { ...scope, type: "AgentMessage", seq: 4, detail: "Unrelated reply", at: 225 };
  expect(projection.build([], scope, [], [], [original, later]).map(row => row.id)).toEqual(["local-original", "local-later"]);
  expect(projection.build([older, newer], scope, [], [], [original, later]).map(row => row.id))
    .toEqual(["s1", "local-original", "local-later", "s4"]);
  const transportOnly = { ...older, seq: 2, at: 205 };
  expect(projection.build([older, transportOnly, newer], scope, [], [], [later], { removed: [original.request_id] }).map(row => row.id))
    .toEqual(["s1", "s2", "local-later", "s4"]);
});

it("retires only the native message whose removal returned a confirmed receipt", () => {
  const projection = createTranscriptProjection();
  const scope = { run_id: "run", conversation_id: "conversation" };
  const outbox = { ...scope, request_id: "remove", handle: 1, preview: "same", state: "waiting", queued_at: 100 } as const;
  const event = { ...scope, source: "opencode_native", type: "UserPromptSubmit", detail: "same", at: 100,
    request_id: outbox.request_id, message_id: "msg_Removable", delivery_state: "not_delivered" };
  projection.build([], scope, [], [], [outbox]);
  expect(projection.build([event], scope, [], [], [])).toMatchObject([{ id: "local-remove", receipt: "Not delivered" }]);
  expect(projection.build([event], scope, [], [], [], { removed: ["remove"], removedNative: ["msg_Removable"] })).toEqual([]);
});

it("keeps submitted receipts chronological when their earlier Activity window is replaced", () => {
  const projection = createTranscriptProjection();
  const scope = { run_id: "run", conversation_id: "conversation" };
  const receipt = (id: string, queued_at: number) => ({
    ...scope, request_id: id, preview: id, queued_at, attachments: [],
  });
  const terminalOnly = [receipt("second", 130), receipt("first", 110)];
  const reply = (seq: number, at: number): ActivityEvent => ({ ...scope, type: "AgentMessage", seq, at, detail: `Reply ${seq}` });
  const rows = (events: ActivityEvent[]) => projection.build(events, scope, [], [], [], { terminalOnly });

  expect(rows([reply(1, 90), reply(2, 100), reply(3, 120)]).map(row => row.id))
    .toEqual(["s1", "s2", "local-first", "s3", "local-second"]);
  rows([reply(4, 140), reply(5, 150)]);
  expect(rows([reply(4, 140), reply(5, 150), reply(6, 160)])).toMatchObject([
    { id: "local-first", receipt: "Sent", receiptHint: "Submitted to terminal" },
    { id: "local-second", receipt: "Sent", receiptHint: "Submitted to terminal" },
    { id: "s4" }, { id: "s5" }, { id: "s6" },
  ]);
  expect(rows([reply(3, 120), reply(4, 140), reply(5, 150), reply(6, 160)]).map(row => row.id))
    .toEqual(["local-first", "s3", "local-second", "s4", "s5", "s6"]);
});

it("places a delayed native reply before an outgoing card with a later time", () => {
  const projection = createTranscriptProjection();
  const scope = { run_id: "run", conversation_id: "conversation" };
  const first: ActivityEvent = { ...scope, type: "UserPromptSubmit", seq: 1, at: 110, detail: "Continue" };
  const reply: ActivityEvent = { source: "claude_transcript", type: "AgentMessage", message_id: "reply",
    at: 120, detail: "I resumed the work." };
  const second = { ...scope, handle: 1, request_id: "second", state: "waiting" as const, queued_at: 130,
    text: "Progress?", preview: "Progress?", attachments: [] };
  const bodies = (rows: ReturnType<typeof projection.build>) => rows.map(row => "body" in row ? row.body : undefined);
  expect(bodies(projection.build([first], scope, [], [], [second]))).toEqual(["Continue", "Progress?"]);

  const history = { ...scope, provider_messages: [reply] };
  expect(bodies(projection.build([first], history, [], [], [second])))
    .toEqual(["Continue", "I resumed the work.", "Progress?"]);
  const sent = projection.build([first], history, [], [], [], { terminalOnly: [second] });
  expect(bodies(sent)).toEqual(["Continue", "I resumed the work.", "Progress?"]);
  expect(sent[2]).toMatchObject({ id: "local-second", receipt: "Sent" });
});

it.each(["newer reply", "recorded context"] as const)("inserts the restored queue before later traffic starting with %s", start => {
  const projection = createTranscriptProjection();
  const scope = { run_id: "run", conversation_id: "conversation", ...(start === "recorded context" ? { prompt: "Recorded" } : {}) };
  const original = { ...scope, request_id: "original", handle: 1, preview: "same", state: "waiting", queued_at: 200 } as const;
  const later = { ...original, request_id: "later", queued_at: 230 };
  const older = { type: "UserPromptSubmit", seq: 1, detail: "Older input", at: 150 };
  const newer = { type: "AgentMessage", seq: 2, detail: "Newer reply", at: 225 };
  projection.build(start === "newer reply" ? [newer] : [], scope, [], [], [original, later]);
  expect(projection.build([older, newer], scope, [], [], [original, later]).map(row => row.id))
    .toEqual(["s1", "local-original", "s2", "local-later"]);
});

it("preserves an original with transport-only acknowledgement and leaves unrelated native input visible", () => {
  const projection = createTranscriptProjection();
  const scope = { run_id: "run", conversation_id: "conversation" };
  const outbox = { ...scope, request_id: "first", handle: 1, preview: "same", state: "reserved", queued_at: 200 } as const;
  const before = { ...scope, type: "UserPromptSubmit", seq: 1, detail: "same", at: 150 };
  const unbound = { ...scope, type: "UserPromptSubmit", seq: 2, detail: "same", at: 210 };
  expect(projection.build([before], scope, [], [], [outbox]).map(item => item.id)).toEqual(["s1", "local-first"]);
  const accepted = { terminalOnly: [{ ...outbox, attachments: [] }] };
  expect(projection.build([before], scope, [], [], [], accepted)[1]).toMatchObject({ id: "local-first", receipt: "Sent", receiptHint: "Submitted to terminal" });
  expect(projection.build([before, unbound], scope, [], [], [], accepted)).toMatchObject([
    { id: "s1" }, { id: "local-first", receipt: "Sent", receiptHint: "Submitted to terminal" }, { id: "s2", receipt: "Sent" },
  ]);
  projection.reset();
  expect(projection.build([before, unbound], scope, [], [], [], accepted)).toMatchObject([
    { id: "s1" }, { id: "local-first", body: "same", receipt: "Sent", receiptHint: "Submitted to terminal" }, { id: "s2", receipt: "Sent" },
  ]);
  const transport = { ...unbound, seq: 3, source: "hgs_delivery", message_id: outbox.request_id };
  expect(projection.build([before, unbound, transport], scope, [], [], [], accepted)).toMatchObject([
    { id: "s1" }, { id: "local-first", receipt: "Sent", receiptHint: "Submitted to terminal" }, { id: "s2", receipt: "Sent" },
  ]);
  const bound = { ...unbound, seq: 4, claude_outbox_request_id: outbox.request_id, claude_prompt_id: "exact-prompt" };
  const original = () => ({ id: "local-first", receipt: "Sent", receiptHint: "Submitted to terminal" });
  const foreign = { ...bound, conversation_id: "successor" };
  expect(projection.build([before, unbound, transport, foreign], scope, [], [], [], accepted)[1]).toMatchObject(original());
  const conflict = { ...bound, seq: 5, claude_prompt_id: "conflicting-prompt" };
  expect(projection.build([before, unbound, transport, bound, conflict], scope, [], [], [], accepted)[1]).toMatchObject(original());
  expect(projection.build([before, unbound, transport, bound], scope, [], [], [], accepted)).toMatchObject([
    { id: "s1" }, { id: "local-first", receipt: "Sent" }, { id: "s2", receipt: "Sent" },
  ]);
});

it("keeps the authored attachment text while the exact Codex prompt and file page race", () => {
  const copy = codexTerminalAttachment;
  const scope = { run_id: copy.run_id, conversation_id: copy.conversation_id };
  const entry = { ...scope, request_id: copy.message_id, text: copy.detail, preview: copy.detail,
    queued_at: 99, attachments: copy.attachments.map(({ request_id, index, ...file }) => file) };
  const native: ActivityEvent = { ...scope, seq: 5, at: 101, type: "UserPromptSubmit", codex_terminal_request_id: copy.message_id,
    detail: copy.submitted_text, message_text: copy.submitted_text, message_text_truncated: false };
  for (const filesFirst of [true, false]) {
    const projection = createTranscriptProjection();
    const frame = (events: ActivityEvent[], files: boolean, original: boolean) => projection.build(events,
      files ? { ...scope, attachment_messages: [copy] } : scope, [], [], [],
      { terminalOnly: original ? [entry] : [], terminalScope: scope });
    const check = (rows: ReturnType<typeof frame>) => expect(rows).toMatchObject([
      { id: "local-" + copy.message_id, body: copy.detail, attachments: [{ name: "report.png" }] },
    ]);
    check(frame([], false, true));
    if (filesFirst) check(frame([], true, true));
    else check(frame([native], false, false));
    const attached = frame([native], true, true);
    check(attached);
    expect(attached[0]).toMatchObject({ attachments: [{ request_id: copy.message_id, index: 0 }] });
    check(frame([native], false, false));
  }
});

it("joins each confirmed Codex terminal original to its own prompt across Activity refresh", () => {
  const copy = codexTerminalAttachment;
  const scope = { run_id: copy.run_id, conversation_id: copy.conversation_id };
  const first = copy.message_id;
  const second = "d8a188a5-8645-4048-9333-13e3a666a407";
  const third = "2d909135-2766-48ad-b72b-7cb8de5ec263";
  const [file] = copy.attachments;
  const { detail: body, submitted_text: expanded } = copy;
  const summary = { ...scope, attachment_messages: [copy] };
  const locals = [
    local("sent", false, { ...scope, id: first, source: "zerus_terminal_status", submitted_at: 100,
      message_id: first, text: body, submitted_text: expanded, attachments: [file] }),
    local("sent", false, { ...scope, id: second, source: "zerus_terminal_status", submitted_at: 102,
      message_id: second, text: "equal", submitted_text: "equal" }),
    local("error", true, { ...scope, id: "unknown", source: "zerus_terminal_status", submitted_at: 108, text: "equal" }),
  ];
  const terminalOnly = [{ ...scope, request_id: third, preview: "equal", queued_at: 104, attachments: [] }];
  const prompt = (seq: number, at: number, detail: string, request?: string): ActivityEvent => ({
    ...scope, seq, at, type: "UserPromptSubmit", detail, message_text: detail,
    ...(request ? { codex_terminal_request_id: request } : {}),
  });
  const native = [
    prompt(1, 101, expanded, first),
    prompt(2, 103, "equal", second),
    prompt(3, 105, "equal", third),
    prompt(4, 107, "equal"),
    prompt(5, 109, "equal"),
  ];
  const projection = createTranscriptProjection();
  projection.build([], summary, locals, [], [], { terminalOnly, terminalScope: scope });
  const rows = projection.build([], { ...summary, message_events: native }, locals, [], [], { terminalOnly, terminalScope: scope });
  expect(rows).toHaveLength(6);
  expect(rows).toEqual(expect.arrayContaining([
    expect.objectContaining({ id: `local-${first}`, body, receipt: "Sent", receiptHint: "Submitted to terminal",
      attachments: [expect.objectContaining({ request_id: first, name: file.name })] }),
    expect.objectContaining({ id: `local-${second}`, body: "equal", receipt: "Sent", receiptHint: "Submitted to terminal" }),
    expect.objectContaining({ id: `local-${third}`, body: "equal", receipt: "Sent", receiptHint: "Submitted to terminal" }),
    expect.objectContaining({ id: "s4", body: "equal", receipt: "Sent" }),
    expect.objectContaining({ id: "s5", body: "equal", receipt: "Sent" }),
    expect.objectContaining({ id: "local-unknown", local: expect.objectContaining({ uncertain: true, actions: ["inspect", "delete"] }) }),
  ]));
  const reopened = createTranscriptProjection().build(native, summary);
  expect(reopened).toHaveLength(native.length);
  expect(reopened[0]).toMatchObject({ body, attachments: [{ request_id: first }], receipt: "Sent", receiptHint: "Submitted to terminal" });
  expect(reopened.slice(1).map(entry => {
    const row = entry as ActivityItem;
    return row.receiptHint ?? row.receipt;
  })).toEqual([
    "Submitted to terminal", "Submitted to terminal", "Sent", "Sent",
  ]);
});

it("keeps a Codex attachment receipt separate when the equal native prompt lacks turn proof", () => {
  const receipt = codexTerminalAttachment;
  const scope = { run_id: receipt.run_id, conversation_id: receipt.conversation_id };
  const native = { ...scope, seq: 1, type: "UserPromptSubmit", at: 110,
    detail: receipt.submitted_text, message_text: receipt.submitted_text };
  const summary = { ...scope, attachment_messages: [receipt] };
  expect(createTranscriptProjection().build([native], summary)).toMatchObject([
    { body: receipt.detail, receipt: "Sent", receiptHint: "Submitted to terminal", echoBody: undefined,
      attachments: [{ request_id: receipt.message_id, index: 0 }] },
    { id: "s1", body: native.detail, receipt: "Sent", attachments: undefined },
  ]);
  const foreign = { ...summary, attachment_messages: [{ ...receipt, conversation_id: "different" }] };
  expect(createTranscriptProjection().build([native], foreign)).toMatchObject([
    { id: "s1", body: native.detail, receipt: "Sent", attachments: undefined },
  ]);
  const differentRun = { ...native, run_id: "another-run", codex_terminal_request_id: receipt.message_id };
  expect(createTranscriptProjection().build([differentRun], summary)).toMatchObject([
    { body: receipt.detail, attachments: [{ request_id: receipt.message_id }] },
    { id: "s1", body: native.detail, attachments: undefined },
  ]);
});

describe("Codex terminal attachment echoes without a request binding", () => {
  const receipt = codexTerminalAttachment;
  const scope = { run_id: receipt.run_id, conversation_id: receipt.conversation_id };
  const prompt = (raw: string): ActivityEvent => ({
    type: "UserPromptSubmit", seq: 10, at: receipt.at + 0.5, run_id: scope.run_id, codex_activity_turn: "turn",
    detail: raw, message_text: raw, message_text_truncated: false,
  });

  it.each([1, 3])("shows one authored message for %i pasted images on delivery and reopen", count => {
    const attachments = Array.from({ length: count }, (_, index) => ({
      ...receipt.attachments[0], index, name: "pasted-image.png", reference: `[Image #${index + 1}]`,
    }));
    const detail = attachments.map(file => file.reference).join("  ") + "  Проверь окно";
    const raw = detail.replace(/\[Image #(\d)\]/g, '$& (Inspect the attached image at "/fixture/attachments/message-A123/0$1-pasted-image.png")');
    const page = { ...receipt, detail, submitted_text: raw, attachments };
    const summary = { ...scope, attachment_messages: [page], codex_busy_activity_matches: [] };
    const event = prompt(raw);
    const entry = { ...scope, request_id: page.message_id, text: detail, preview: detail, queued_at: receipt.at, attachments };
    const live = createTranscriptProjection();
    live.build([], scope, [], [], [], { terminalScope: scope, terminalOnly: [entry] });
    for (const rows of [
      live.build([event], summary, [], [], [], { terminalScope: scope, terminalOnly: [entry] }),
      live.build([event], summary),
      createTranscriptProjection().build([], { ...summary, message_events: [event] }),
      buildTranscript([event], summary),
    ]) {
      expect(rows).toHaveLength(1);
      expect(rows[0]).toMatchObject({ body: detail, receiptHint: "Submitted to terminal", attachments: attachments.map(
        ({ request_id, index }) => ({ request_id, index, image: true })),
        codexBusyMatch: { body: raw }, echoBody: undefined });
    }
    expect(event.codex_terminal_request_id).toBeUndefined();
  });

  it("keeps ambiguous, incomplete, unscoped and independently identified prompts separate", () => {
    const event = prompt(receipt.submitted_text);
    const build = (events: ActivityEvent[], receipts: ActivityEvent[] = [receipt]) =>
      createTranscriptProjection().build(events, { ...scope, attachment_messages: receipts });
    for (const change of [{ run_id: "other" }, { conversation_id: "other" }, { at: 99 }, { at: 103 },
      { codex_activity_turn: undefined }, { message_text_truncated: true }, { codex_client_id: "native-id" },
      { codex_terminal_request_id: "78456006-9c7c-4ee9-bab7-893489a3a29b" },
      { message_text: receipt.submitted_text.replace("message-example", "message-other") }]) {
      expect(build([{ ...event, ...change }])).toHaveLength(2);
    }
    expect(build([event, { ...event, seq: 11 }])).toHaveLength(3);
    const bound = { ...event, ...scope, seq: 11, codex_terminal_request_id: receipt.message_id };
    expect(build([event, bound])).toHaveLength(2);
    const second = "78456006-9c7c-4ee9-bab7-893489a3a29b";
    const another = { ...receipt, message_id: second, attachments: [{ ...receipt.attachments[0], request_id: second }] };
    expect(build([event], [receipt, another])).toHaveLength(3);
    const different = { ...another, submitted_text: receipt.submitted_text.replace("message-example", "message-other") };
    const rows = build([event, { ...prompt(different.submitted_text), seq: 11 }], [receipt, different]);
    expect(rows).toHaveLength(2);
    expect(rows.map(row => (row as ActivityItem).attachments?.[0].request_id)).toEqual([receipt.message_id, second]);
  });
});

it("groups a busy Codex match for display without changing the original's delivery or losing a native prompt", () => {
  const scope = { run_id: "run", conversation_id: "conversation" };
  const request = "78456006-9c7c-4ee9-bab7-893489a3a29a";
  // The first native prompt may be the equal manual input after a swallowed
  // desktop Enter. The match does not assign the original's request to it.
  const first: ActivityEvent = { ...scope, type: "UserPromptSubmit", seq: 7, at: 101, detail: "equal" };
  const later = { ...first, seq: 8, at: 103 };
  const native = [first, later];
  const match = { request_id: request, native_seq: 7, submitted_at: 100, has_files: false };
  const summary = { ...scope, codex_busy_activity_matches: [match] };
  const original = local("error", true, { ...scope, id: request, text: "equal", submitted_at: 100,
    source: "zerus_terminal_status" });
  const projection = createTranscriptProjection();
  const rows = (frame: Record<string, unknown>) => projection.build(native, frame, [original]);
  expect(rows(scope)).toHaveLength(3);
  expect(rows(summary)).toMatchObject([
    { id: `local-${request}`, local: { uncertain: true, actions: ["inspect", "delete"] },
      codexBusyMatch: { body: "equal" } },
    { id: "s8", receipt: "Sent" },
  ]);
  expect(rows({ ...summary, run_id: "replacement" })).toHaveLength(3);
  expect(createTranscriptProjection().build(native, summary)).toMatchObject([
    { id: "s7", receipt: "Sent" },
    { id: "s8", receipt: "Sent" },
  ]);
  expect(createTranscriptProjection().build(native, { ...scope,
    codex_busy_activity_matches: [{ ...match, request_id: "3ece5afe-1a66-4d09-b52e-2883de996d11" }, match],
  }, [original])).toMatchObject([
    { id: `local-${request}`, local: { uncertain: true }, codexBusyMatch: { body: "equal" } },
    { id: "s8", receipt: "Sent" },
  ]);
  expect(first.codex_terminal_request_id).toBeUndefined();
});

it("keeps distinct equal busy sends as distinct Activity rows in one native turn", () => {
  const scope = { run_id: "run", conversation_id: "conversation" };
  const originals = ["Equal", "Different", "Equal"].map((preview, index) => ({
    ...scope, preview, queued_at: 100 + index * 6, attachments: [],
    request_id: `78456006-9c7c-4ee9-bab7-${String(index + 1).padStart(12, "0")}`,
  }));
  const native = originals.map((row, index) => ({
    ...scope, type: "UserPromptSubmit", seq: 10 + index,
    at: row.queued_at + 3, detail: row.preview, codex_activity_turn: "one-native-turn",
  }));
  const matches = originals.map((row, index) => ({
    request_id: row.request_id, native_seq: native[index].seq, submitted_at: row.queued_at, has_files: false,
  })).reverse();
  const unknown = local("error", true, { ...scope, id: "uncertain", text: "Equal",
    submitted_at: 121, source: "zerus_terminal_status" });
  const rows = createTranscriptProjection().build(native, { ...scope, codex_busy_activity_matches: matches },
    [unknown], [], [], { terminalOnly: originals });
  expect(rows).toHaveLength(4);
  for (const row of originals) {
    expect(rows.find(item => item.id === `local-${row.request_id}`)).toMatchObject({
      body: row.preview, receipt: "Sent", receiptHint: "Submitted to terminal", codexBusyMatch: { body: row.preview },
    });
  }
  const uncertain = rows.find(row => row.id === "local-uncertain");
  expect(uncertain).toMatchObject({ local: { uncertain: true, actions: ["inspect", "delete"] } });
  expect(uncertain).not.toHaveProperty("codexBusyMatch");
});

it("groups only a unique, complete Kimi input with a successful terminal submission, without binding it", () => {
  const scope = { run_id: "run", conversation_id: "conversation" };
  const id = "request", text = "Check again";
  const send = local("sent", false, { ...scope, id, message_id: id, text, submitted_text: text, submitted_at: 100 });
  const hook = { run_id: scope.run_id, type: "UserPromptSubmit", detail: "", seq: 10, at: 100.3 };
  const turn = { run_id: scope.run_id, type: "TurnStarted", seq: 11, at: 100.63, turn_origin: "user", kimi_turn_id: 58,
    kimi_conversation_id: scope.conversation_id, detail: text, message_text: text, message_text_truncated: false };
  const again = { ...send, id: "another", message_id: "another", submitted_at: 100.22 };
  const twice = { ...turn, seq: 12, at: 100.95, kimi_turn_id: 59 };
  const project = (events: ActivityEvent[], rows = [send], detailed = false) => createTranscriptProjection().build(events,
    scope, rows, [], [], { terminalScope: scope, detailed });
  expect(project([hook, turn])).toMatchObject([{ id: "local-request", body: text, kimiInputAt: timeText(turn.at),
    local: { stamp: "Sent", stampHint: "Submitted to terminal" } }]);
  expect(project([hook, turn], [send], true)).toMatchObject([
    { id: "local-request" }, { kind: "tool" }, { id: "s11", compactNativeInput: "kimi", body: text },
  ]);
  expect(project([hook, turn], [])).toMatchObject([{ id: "s11", body: text }]);
  expect(project([turn, twice])).toHaveLength(3);
  expect(project([turn], [send, again])).toHaveLength(3);
  expect(project([turn, twice], [send, again])).toHaveLength(4);
  for (const change of [{ run_id: "other" }, { kimi_conversation_id: "other" }, { kimi_turn_id: -1 }, { at: 99 },
    { at: 103 }, { turn_origin: "cron_job" }, { message_text_truncated: true }, { kimi_request_id: "foreign" },
    { message_text: "Check again!" }, { message_text: undefined }, { source: "kimi_wire" }]) {
    expect(project([{ ...turn, ...change }]), JSON.stringify(change)).toHaveLength(2);
  }
  for (const change of [{ uncertain: true }, { status: "sending" as const }, { status: "error" as const },
    { submitted_text: "different" }, { message_id: null }, { attachments: [{ name: "test.txt" }] }]) {
    expect(project([turn], [{ ...send, ...change }]), JSON.stringify(change)).toHaveLength(2);
  }
  const projection = createTranscriptProjection();
  const build = (events: ActivityEvent[]) => projection.build(events, scope, [send], [], [], { terminalScope: scope, detailed: false });
  expect(build([turn])).toHaveLength(1);
  expect(build([turn, twice])).toHaveLength(3);
  expect(build([])[0]).not.toHaveProperty("kimiInputAt");
  expect(build([{ ...turn, ...scope, kimi_request_id: id }])).toMatchObject([{ id: "local-request", receipt: "Sent" }]);
});

it("keeps one visible copy beside an unbound Codex terminal receipt without claiming delivery", () => {
  const scope = { run_id: "run", conversation_id: "conversation" };
  const request = "78456006-9c7c-4ee9-bab7-893489a3a29b";
  const receipt = { ...scope, request_id: request, text: "Check the build", preview: "Check the build", queued_at: 100, attachments: [] };
  const native: ActivityEvent = { run_id: scope.run_id, type: "UserPromptSubmit", seq: 10, at: 100.44,
    codex_activity_turn: "native-turn", detail: receipt.text, message_text: receipt.text, message_text_truncated: false };
  const build = (events: ActivityEvent[], terminalOnly: TerminalOutboxReceipt[] = [receipt]) => createTranscriptProjection().build(events, scope,
    [], [], [], { terminalOnly, terminalScope: scope });
  const original = (rows: ReturnType<typeof build>) => rows.find(row => row.id === `local-${request}`);
  const rows = build([native]);
  expect(rows).toHaveLength(2);
  expect(original(rows)).toMatchObject({ body: receipt.text, receipt: "Sent", receiptHint: "Submitted to terminal", compactTerminalReceipt: true });
  expect(original(rows)).not.toHaveProperty("codexBusyMatch");
  expect(rows.find(row => row.id === "s10")).toMatchObject({ body: receipt.text, receipt: "Sent" });
  expect(original(build([]))).not.toHaveProperty("compactTerminalReceipt");
  expect(original(build([{ ...native, at: 103 }]))).not.toHaveProperty("compactTerminalReceipt");
  expect(original(build([{ ...native, run_id: "other-run" }]))).not.toHaveProperty("compactTerminalReceipt");
  expect(original(build([native], [{ ...receipt, text: undefined }]))).not.toHaveProperty("compactTerminalReceipt");
  expect(original(build([native, { ...native, seq: 11, at: 100.82 }]))).not.toHaveProperty("compactTerminalReceipt");
  expect(original(build([native], [receipt, { ...receipt, request_id: "another-request" }]))).not.toHaveProperty("compactTerminalReceipt");
});

it("folds only an adjacent, unique, complete Codex input after an acknowledged task queue send", () => {
  const scope = { run_id: "run", conversation_id: "conversation" };
  const request = "78456006-9c7c-4ee9-bab7-893489a3a29b";
  const send = local("sent", false, { ...scope, id: request, source: "zerus_outbox", text: "Check the build",
    submitted_at: 100, message_id: request, codex_task_queue_id: "78456006-9c7c-4ee9-bab7-893489a3a29c" });
  const native: ActivityEvent = { run_id: scope.run_id, type: "UserPromptSubmit", seq: 10, at: 103.07,
    codex_activity_turn: "native-turn", detail: send.text, message_text: send.text, message_text_truncated: false };
  const build = (events: ActivityEvent[], local = [send]) =>
    createTranscriptProjection().build(events, scope, local, [], [], { terminalScope: scope });
  expect(build([native])).toMatchObject([
    { id: "local-" + request, body: send.text, local: { stamp: "Sent", transport: "codex-queue", stampHint: "Accepted into the Codex queue" } },
    { id: "s10", body: send.text, compactNativeInput: "codex" },
  ]);
  const expectSeparate = (rows: ReturnType<typeof build>) => expect(rows.some(item => "compactNativeInput" in item)).toBe(false);
  for (const change of [{ run_id: "other" }, { conversation_id: "other" }, { at: 99 }, { at: 114 },
    { message_text: "Different" }, { message_text_truncated: true }, { codex_client_id: "independent" }]) {
    expectSeparate(build([{ ...native, ...change }]));
  }
  for (const change of [{ codex_task_queue_id: undefined }, { uncertain: true }, { message_id: "different" },
    { conversation_id: "other" }, { run_id: "other" }]) expectSeparate(build([native], [{ ...send, ...change }]));
  expectSeparate(build([native, { ...native, seq: 11, at: 104 }]));
  expectSeparate(build([{ type: "UserPromptSubmit", seq: 9, at: 101, detail: "Another message" }, native]));
  const repeat = build([native], [send, { ...send, id: "another", message_id: "another", submitted_at: 101 }]);
  expectSeparate(repeat);
  expect(repeat).toHaveLength(3);
});

it("keeps the full bounded page of hydrated transport acknowledgements eligible for exact binding", () => {
  const scope = { run_id: "run", conversation_id: "conversation" };
  const terminalOnly = Array.from({ length: 64 }, (_, index) => ({
    ...scope, request_id: `receipt-${index}`, preview: "equal", queued_at: 200 + index, attachments: [],
  }));
  const exact = { ...scope, type: "UserPromptSubmit", source: "hgs_delivery", message_id: "receipt-0",
    seq: 42, detail: "equal", at: 201 };
  const rows = createTranscriptProjection().build([exact], scope, [], [], [], { terminalOnly });
  expect(rows).toHaveLength(64);
  expect(rows[0]).toMatchObject({ id: "local-receipt-0", receipt: "Sent", receiptHint: "Submitted to terminal" });
  expect(rows[1]).toMatchObject({ id: "local-receipt-1", receipt: "Sent", receiptHint: "Submitted to terminal" });
});

it("projects a direct terminal acknowledgement from the exact attachment receipt after the local row retires", () => {
  const projection = createTranscriptProjection();
  const scope = { run_id: "r", conversation_id: "c" };
  const file = { request_id: "original", index: 0, name: "report.txt", mime: "text/plain", bytes: 3, reference: "" };
  const original = local("sending", false, { ...scope, id: "original", source: "zerus_terminal_status", attachments: [file] });
  const manual = { ...scope, type: "UserPromptSubmit", seq: 42, detail: original.text, at: original.submitted_at + 2 };
  projection.build([manual], scope, [original]);
  const copy = { ...scope, type: "UserPromptSubmit", source: "hgs_delivery", message_id: original.id,
    detail: original.text, submitted_text: original.text, attachments: [file], at: original.submitted_at + 1 };
  expect(projection.build([manual], { ...scope, attachment_messages: [copy] })).toMatchObject([
    { id: "local-original", body: original.text, receipt: "Sent", receiptHint: "Submitted to terminal", attachments: [{ name: file.name }] },
    { id: "s42", receipt: "Sent" },
  ]);
});

it("keeps an undated FIFO head ahead of a dated follower when Activity hydrates with newer history", () => {
  const scope = { run_id: "r", conversation_id: "c" };
  const head = { ...scope, handle: 1, request_id: "head", state: "unknown", preview: "first", delivery_in_composer: true } as const;
  const follower = { ...head, request_id: "follower", state: "waiting", preview: "second", queued_at: 200 } as const;
  const recent = { ...scope, type: "AgentMessage", seq: 42, detail: "newer", at: 250 };
  expect(createTranscriptProjection().build([recent], scope, [], [], [head, follower]).map(row => row.id))
    .toEqual(["local-head", "local-follower", "s42"]);
});

it("moves the terminal acknowledgement without consuming independent equal native input", () => {
  const projection = createTranscriptProjection();
  const scope = { run_id: "run", conversation_id: "conversation" };
  const terminalOnly = [{ ...scope, request_id: "original", preview: "equal", queued_at: 200,
    attachments: [{ name: "report.txt" }], delivery_in_composer: true }];
  const native = { ...scope, type: "UserPromptSubmit", seq: 1, detail: "equal", at: 201 };
  const original = { id: "local-original", body: "equal", receipt: "Sent", receiptHint: "Submitted to terminal",
    attachments: [{ name: "report.txt" }] };
  expect(projection.build([], scope, [], [], [], { terminalOnly })).toMatchObject([original]);
  expect(projection.build([native], scope, [], [], [], { terminalOnly })).toMatchObject([original, { id: "s1" }]);
  const manual = { ...native, seq: 2, at: 204 };
  projection.reset();
  const rows = projection.build([native, manual], scope, [], [], [], { terminalOnly });
  expect(rows).toMatchObject([original, { id: "s1" }, { id: "s2" }]);
  expect(rows.slice(1).every(row => !("attachments" in row) || !row.attachments?.length)).toBe(true);

  const copy = { ...native, seq: 3, at: 202, source: "hgs_delivery", message_id: "original" };
  projection.reset();
  const hydrated = projection.build([native, copy, manual], scope, [], [], [], { terminalOnly });
  expect(hydrated).toMatchObject([original, { id: "s1" }, { id: "s2" }]);
  expect((hydrated[0] as ActivityItem).at).toBe((rows[0] as ActivityItem).at);
  expect(projection.build([native, copy, manual], scope)).toMatchObject([original, { id: "s1" }, { id: "s2" }]);
});

const inheritedPrompt: ActivityEvent = { type: "UserPromptSubmit", source: "codex_transcript",
  inherited_from: "codex/example/parent", conversation_id: "parent", detail: "Repeat" };
const inheritedRow = (id: string, millis: number, extra: Partial<ActivityEvent> = {}): ActivityEvent => ({
  ...inheritedPrompt, at: 100 + millis / 1000, message_id: id, ...extra,
});
const firstClient = "12800000-2000-4000-8000-000000000001";
const secondClient = "12800000-2000-4000-8000-000000000002";
const inheritedProjection = (lane: string, rows: ActivityEvent[]) => {
  if (lane === "watch") {
    const provider_messages = rows.map(({ type, ...row }) => ({ ...row, type: "Inherited", inherited_type: type }));
    return createTranscriptProjection().build([], { provider_messages });
  }
  return buildTranscript([], { inherited_history: rows, inherited_history_detached: lane === "detached" });
};

const retainCorpus: Record<string, ActivityEvent[]> = {
  "alternating independent responses": [
    inheritedRow("msg_first", 0), inheritedRow("parent:420", 4), inheritedRow("msg_third", 8),
  ],
  "a mirror between independent responses": [
    inheritedRow("parent:100", 0), inheritedRow("msg_second", 2),
    inheritedRow("parent:420", 4, { codex_client_id: firstClient }), inheritedRow("msg_third", 8),
  ],
  "adjacent no-client response then fallback": [inheritedRow("msg_first", 0), inheritedRow("parent:420", 4)],
  "adjacent no-client fallback then response": [inheritedRow("parent:420", 0), inheritedRow("msg_second", 4)],
  "right-only client ID on an unrelated event": [
    inheritedRow("msg_first", 0), inheritedRow("parent:420", 4, { codex_client_id: secondClient }),
  ],
  "reversed event and response with an offset suffix match": [
    inheritedRow("parent:420", 0, { codex_client_id: firstClient }), inheritedRow("msg_420", 4),
  ],
  "untimed rows": [inheritedRow("msg_first", 0, { at: 0 }), inheritedRow("parent:420", 4, { at: 0 })],
  "distinct client IDs": [
    inheritedRow("msg_first", 0, { codex_client_id: firstClient }),
    inheritedRow("parent:420", 4, { codex_client_id: secondClient }),
  ],
  "two independently provable pairs": [
    inheritedRow("msg_first", 0), inheritedRow("parent:140", 2, { codex_client_id: firstClient }),
    inheritedRow("msg_second", 4), inheritedRow("parent:440", 6, { codex_client_id: secondClient }),
  ],
  "a provable pair and same-text bystander": [
    inheritedRow("msg_first", 0), inheritedRow("parent:140", 2, { codex_client_id: firstClient }),
    inheritedRow("msg_unpaired", 100),
  ],
  "same-text rows separated in occurrence": [
    inheritedRow("msg_first", 0), inheritedRow("parent:140", 2), inheritedRow("msg_unpaired", 100),
  ],
  "an alternating sequence with similar text": [
    inheritedRow("msg_first", 0, { detail: "Repeat one" }),
    inheritedRow("parent:420", 4, { detail: "Repeat two" }),
    inheritedRow("msg_second", 8, { detail: "Repeat one" }),
  ],
  "a canonical event and two fallback rows": [
    inheritedRow("msg_first", 0), inheritedRow("parent:420", 4, { codex_client_id: firstClient }),
    inheritedRow("parent:421", 8),
  ],
};
for (const [name, rows] of Object.entries(retainCorpus)) {
  it.each(["settled", "watch", "detached"])(`retains every inherited row: ${name} in %s`, lane => {
    const expected = rows.map(row => `pcodex_transcript:parent:UserPromptSubmit:${row.message_id}`);
    expect(inheritedProjection(lane, rows).filter(item => item.kind === "user").map(row => row.id)).toEqual(expected);
  });
}

it.each(["settled", "watch", "detached"])("retains inherited prompts around an intervening reply in %s", lane => {
  const first = inheritedRow("msg_first", 0, { source_offset: "parent:100", codex_client_id: firstClient });
  const reply = inheritedRow("parent-reply", 4, { type: "AgentMessage", source_offset: "parent:200", detail: "Done" });
  const second = inheritedRow("parent:420", 8, { source_offset: "parent:420" });
  expect(inheritedProjection(lane, [first, reply, second]).filter(item => item.kind !== "context").map(row => row.id))
    .toEqual(["pcodex_transcript:parent:UserPromptSubmit:msg_first",
      "pcodex_transcript:parent:AgentMessage:parent-reply",
      "pcodex_transcript:parent:UserPromptSubmit:parent:420"]);
});

it("orders Antigravity turns chronologically, deduplicates Stop vs agy_transcript, and folds agy_terminal_request_id", () => {
  const scope = { run_id: "run-agy", conversation_id: "conv-agy" };
  const reqId = "11111111-2222-4333-8444-555555555555";
  const events: ActivityEvent[] = [
    { ...scope, seq: 1, type: "UserPromptSubmit", at: 1000.3, detail: "hello", message_text: "hello" },
    { ...scope, seq: 2, type: "Stop", at: 1003.6, detail: "Hello! How can I help you today?" },
    { ...scope, seq: 3, type: "UserPromptSubmit", at: 1030.4, detail: "yo", message_text: "yo", agy_terminal_request_id: reqId },
    { ...scope, seq: 4, type: "Stop", at: 1033.8, detail: "Yo! What's up?" },
  ];
  const summary = {
    ...scope,
    provider_messages: [
      { source: "agy_transcript", type: "AgentMessage", at: 1000.95, message_id: "agy-step-1", agent_id: "", detail: "Hello! How can I help you today?" },
      { source: "agy_transcript", type: "AgentMessage", at: 1030.95, message_id: "agy-step-3", agent_id: "", detail: "Yo! What's up?" },
    ],
  };
  const sentLocal = local("sent", false, { ...scope, id: reqId, text: "yo", submitted_at: 1030.1 });
  const projection = createTranscriptProjection();
  const withLocal = projection.build(events, summary, [sentLocal]);
  expect(withLocal).toMatchObject([
    { kind: "user", body: "hello", receipt: "Sent" },
    { kind: "agent", body: "Hello! How can I help you today?" },
    { kind: "user", body: "yo" },
    { kind: "agent", body: "Yo! What's up?" },
  ]);
  expect(withLocal).toHaveLength(4);
  const settled = projection.build(events, summary, []);
  expect(settled).toMatchObject([
    { kind: "user", body: "hello", receipt: "Sent" },
    { kind: "agent", body: "Hello! How can I help you today?" },
    { kind: "user", body: "yo", receipt: "Sent" },
    { kind: "agent", body: "Yo! What's up?" },
  ]);
  expect(settled).toHaveLength(4);
});

it("folds first-turn Antigravity local row sent before conversation_id existed", () => {
  const reqId = "bf181fa4-fd49-4be7-89f3-732858ca796a";
  const runId = "4722929c-cdff-4039-b563-1bac8e9daf94";
  const convId = "7a0d7901-78fa-4eb2-b801-87536fa6cd25";
  const firstLocal = local("sent", false, {
    id: reqId,
    run_id: runId,
    conversation_id: "",
    text: "First message straight from Activity tab",
    submitted_at: 1000.1,
  });
  const projection = createTranscriptProjection();
  // Poll 1: local row submitted before conversation_id exists.
  const pending = projection.build([], { run_id: runId }, [firstLocal]);
  expect(pending).toMatchObject([
    { id: `local-${reqId}`, kind: "user", body: "First message straight from Activity tab" },
  ]);
  // Poll 2: Rust drops local row when conversation_id appears, and journal reports SessionStart + UserPromptSubmit + Stop.
  const events: ActivityEvent[] = [
    { run_id: runId, seq: 1, type: "SessionStart", at: 1000.7, detail: "" },
    {
      run_id: runId,
      conversation_id: convId,
      seq: 2,
      type: "UserPromptSubmit",
      at: 1000.9,
      detail: "First message straight from Activity tab",
      message_text: "First message straight from Activity tab",
      agy_terminal_request_id: reqId,
    },
    { run_id: runId, seq: 3, type: "Stop", at: 1004.0, detail: "Loud and clear!" },
  ];
  const summary = {
    run_id: runId,
    conversation_id: convId,
    provider_messages: [
      { source: "agy_transcript", type: "AgentMessage", at: 1000.95, message_id: "agy-step-1", agent_id: "", detail: "Loud and clear!" },
    ],
  };
  const settled = projection.build(events, summary, []);
  expect(settled.filter((item) => item.kind === "user")).toHaveLength(1);
  expect(settled).toMatchObject([
    { id: `local-${reqId}`, kind: "user", body: "First message straight from Activity tab", receipt: "Sent" },
    { id: "s1", kind: "tool" },
    { kind: "agent", body: "Loud and clear!" },
  ]);
  const reopened = createTranscriptProjection().build(events, summary, []);
  expect(reopened).toMatchObject([
    { id: "s1", kind: "tool" },
    { kind: "user", body: "First message straight from Activity tab", receipt: "Sent" },
    { kind: "agent", body: "Loud and clear!" },
  ]);
});

// Claude Code's `thinkingDisplay: "updates"` shows these blocks in
// the terminal as the agent's own lines; a mid-turn answer can be one of them.
describe("Claude thinking shown as updates", () => {
  const update: ActivityEvent = { seq: 2, type: "AgentThinking", source: "claude_transcript", display: "updates",
    detail: "All files are downloaded; the next step can start.\n\n" };
  const thinking: ActivityEvent = { seq: 3, type: "AgentThinking", source: "claude_transcript", detail: "Internal reasoning" };
  it("an update is the agent's text, private thinking stays folded", () => {
    const items = buildTranscript([update, thinking]).filter((item) => item.kind !== "context");
    expect(items.map((item) => [item.kind, (item as ActivityItem).body])).toEqual([
      ["agent", "All files are downloaded; the next step can start."],
      ["thinking", "Internal reasoning"],
    ]);
  });
  it("the concise view keeps an update and hides private thinking", () => {
    expect(isDetailedActivityEvent(update)).toBe(false);
    expect(isDetailedActivityEvent(thinking)).toBe(true);
    const unrelated = [thinking, { ...update, source: "agy_transcript" }, { ...update, source: undefined },
      { ...update, agent_id: "child" }, { ...update, display: "other" }, { ...update, detail: "  " }];
    const items = createTranscriptProjection().build([update, ...unrelated], undefined, [], [], [], { detailed: false });
    expect(items).toMatchObject([{ kind: "agent", label: "Progress", body: update.detail!.trim() }]);
  });

  it("can identify two blocks of one Claude row even on a page without the prompt", () => {
    const first = { ...update, message_id: "row:thinking" };
    const next = { ...update, seq: 3, display: undefined, type: "AgentMessage", message_id: "row" };
    expect(buildTranscript([first, next])).toMatchObject([{ kind: "agent", id: "s3" }]);
    expect(buildTranscript([first, { ...next, message_id: "different" }])).toHaveLength(2);
  });

  it("preserves progress across turn boundaries and ambiguous, partial or unrelated replies", () => {
    const prompt = { seq: 1, type: "UserPromptSubmit", at: 100, run_id: "a", detail: "Check" };
    const first = { ...update, at: 101, run_id: "a", conversation_id: "one" };
    const final = { seq: 4, type: "Stop", at: 114, run_id: "a", detail: first.detail };
    for (const events of [
      [first, final], [prompt, first, { ...final, at: 162 }], [prompt, first, { ...final, run_id: "b" }],
      [prompt, first, { ...final, conversation_id: "two" }], [prompt, first, { ...final, message_text_truncated: true }],
      [prompt, first, { ...final, message_phase: "commentary" }], [prompt, first, { ...final, source: "agy_transcript" }],
      [prompt, first, { ...prompt, seq: 3, at: 103 }, final],
      [prompt, { seq: 9, type: "PreToolUse" }, { seq: 10, type: "Interrupt" }, first, final],
      [prompt, { ...first, detail: "Same prefix…\n" }, { ...final, detail: "Same prefix…" }],
    ]) {
      expect(buildTranscript(events).filter(item => item.kind === "agent")).toHaveLength(2);
    }
  });
});

it("updates one Cursor streaming reply and retains the final journal reply", () => {
  const scope = { run_id: "cursor-run", conversation_id: "cursor-conversation" };
  const prompt = { ...scope, type: "UserPromptSubmit", seq: 1, at: 100, detail: "Hello" };
  const stream = { ...scope, type: "AgentMessage", source: "cursor_acp", message_id: "turn-1", at: 101, detail: "Partial" };
  const projection = createTranscriptProjection();
  const replies = (items: ReturnType<typeof buildTranscript>) => items.filter(item => item.kind === "agent");
  expect(replies(projection.build([prompt], { ...scope, provider_messages: [stream] }))).toMatchObject([{ body: "Partial" }]);
  expect(replies(projection.build([prompt], { ...scope, provider_messages: [{ ...stream, detail: "Complete reply" }] }))).toMatchObject([{ body: "Complete reply" }]);
  const stop = { ...scope, type: "Stop", seq: 2, at: 102, detail: "Complete reply" };
  expect(replies(projection.build([prompt, stop], { ...scope, provider_messages: [] }))).toMatchObject([{ body: "Complete reply" }]);
});
