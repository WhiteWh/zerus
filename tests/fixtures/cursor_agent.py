#!/usr/bin/env python3
"""Synthetic ACP peer. No network, credentials, subprocesses or model calls."""
import json
import os
from pathlib import Path
import sys

SID = "8e4a8f42-8fbe-4096-b70e-9ef3997b12aa"
args = sys.argv[1:]
assert not any(os.environ.get(key) for key in ["CURSOR_API_KEY", "XAI_API_KEY", "GROK_API_KEY", "GROK_BUILD_API_KEY"])
cursor = os.environ.get("CURSOR_FIXTURE_DIALECT") != "grok"
legacy = os.environ.get("CURSOR_FIXTURE_DIALECT") == "legacy"
if args == ["--version"]:
    print("2026.12.10-fixture" if cursor else "grok 2.0.21 (fixture, public fixture) [unified]")
    sys.exit()
if args == ["--help"]:
    print("--workspace --resume --print" if cursor else "Grok Build TUI\n--cwd --session-id --resume --model\nagent login")
    sys.exit()
if args == ["acp", "--help"]:
    assert cursor
    if legacy:
        sys.exit(1)
    print("Usage: agent acp [options] - Agent Client Protocol")
    sys.exit()
if args == ["agent", "--help"]:
    assert not cursor
    print("agent --no-leader stdio")
    sys.exit()
if args in (["whoami", "--format", "json"], ["usage", "--json"]):
    scenario = os.environ.get("CURSOR_FIXTURE_ACCOUNT")
    calls = Path(os.environ["CURSOR_FIXTURE_LOG"]).with_name("account-calls")
    with calls.open("a") as stream:
        print(args[0], file=stream)
    if args[0] == "whoami":
        after_usage = "usage" in calls.read_text().splitlines()
        switched = scenario in ("switch", "switch-offline") and after_usage
        address = "second@example.com" if switched else "first@example.com"
        signed_out = scenario == "out" or (scenario == "logout" and after_usage)
        user = 987654321 if scenario == "changed-id" and after_usage else 123456789
        print(json.dumps(dict(isAuthenticated=not signed_out,
                              userInfo=dict(email=address, userId=user, extra="fixture-private"))))
        sys.exit()
    assert not cursor
    if scenario in ("offline", "switch-offline"):
        sys.exit("fixture-private service error")
    if scenario == "malformed":
        print("fixture-private invalid JSON")
        sys.exit()
    print(json.dumps(dict(status="ok", plan="Example Pro", period="monthly", usedPercent=37.25,
                          resetsAt="2030-01-01T03:00:00+03:00", payAsYouGo=dict(mode="fixture-private"),
                          partialFailure="fixture-private" if scenario == "partial" else None)))
    sys.exit()
if args == ["login"]:
    print("Native fixture login; no credentials written")
    sys.exit()
if legacy or not args:
    print("Native terminal fixture ready", flush=True)
    for _ in sys.stdin:
        pass
    sys.exit()
if cursor:
    assert args[-1] == "acp", args
else:
    assert args[:2] == ["agent", "--no-leader"] and args[-1] == "stdio", args
assert not any(arg in args for arg in ["--always-approve", "--force", "--yolo"])
log = Path(os.environ["CURSOR_FIXTURE_LOG"])


def emit(value):
    print(json.dumps(dict(jsonrpc="2.0", **value)), flush=True)


def reply(request, value):
    emit(dict(id=request["id"], result=value))


def update(kind, **fields):
    emit(dict(method="session/update", params=dict(sessionId=SID, update=dict(sessionUpdate=kind, **fields))))


def finish(request, text="Fixture reply"):
    update("agent_message_chunk", content=dict(type="text", text=text))
    reply(request, dict(stopReason="end_turn"))


turn = None
for line in sys.stdin:
    request = json.loads(line)
    with log.open("a") as output:
        output.write(json.dumps(request) + "\n")
    method = request.get("method")
    if method == "initialize":
        reply(request, dict(protocolVersion=1, agentCapabilities=dict(loadSession=True),
                            authMethods=[dict(id="grok.com", name="Cursor")],
                            _meta=dict(modelState=dict(currentModelId="fixture-model", availableModels=[dict(modelId="fixture-model", name="Fixture model")]))))
    elif method in ("session/new", "session/load"):
        assert Path(request["params"]["cwd"]).resolve() == Path.cwd()
        if method == "session/load":
            assert request["params"]["sessionId"] == SID
        reply(request, dict(sessionId=SID))
    elif method == "session/prompt":
        assert turn is None, "concurrent prompt"
        turn = request
        text = request["params"]["prompt"][0]["text"]
        if text in ("permission", "permission-deny"):
            update("tool_call", toolCallId="tool-1", title="Read fixture file", status="pending", rawInput=dict(path="example.txt"))
            emit(dict(id=71, method="session/request_permission", params=dict(sessionId=SID,
                toolCall=dict(toolCallId="tool-1", title="Read fixture file?"), options=[
                    dict(optionId="once", name="Allow once", kind="allow_once"),
                    dict(optionId="always", name="Always allow", kind="allow_always"),
                    dict(optionId="deny", name="Deny", kind="reject_once") ])))
        elif cursor and text in ("question", "multiple"):
            emit(dict(id="question-71", method="cursor/ask_question" if text == "question" else "_cursor/ask_question",
                      params=dict(toolCallId="ask-1", title="Pick", questions=[
                          dict(id="q7", prompt="Which color?", allowMultiple=text == "multiple",
                               options=[dict(id="az12", label="Blue"), dict(id="ag34", label="Green")])])))
        elif text in ("question", "other"):
            emit(dict(id="question-71", method="_x.ai/ask_user_question", params=dict(sessionId=SID,
                toolCallId="ask-1", questions=[dict(question="Which color?", header="Color", multiSelect=False,
                options=[dict(label="Blue", description="Blue banner"), dict(label="Green", description="Green banner")]) ])))
        elif text == "wait":
            update("agent_message_chunk", content=dict(type="text", text="Waiting for cancellation"))
        elif text == "disconnect":
            sys.exit(7)
        else:
            finish(turn, "Fixture reply: " + text)
            turn = None
    elif method == "session/cancel":
        assert turn
        reply(turn, dict(stopReason="cancelled"))
        turn = None
    elif request.get("id") == 71 and "result" in request:
        denied = turn["params"]["prompt"][0]["text"] == "permission-deny"
        assert request["result"]["outcome"] == dict(outcome="selected", optionId="deny" if denied else "once")
        if denied:
            update("tool_call_update", toolCallId="tool-1", status="failed", rawOutput="Permission denied")
            finish(turn, "Permission denied")
        else:
            update("tool_call_update", toolCallId="tool-1", status="completed", rawOutput="fixture contents")
            finish(turn, "Permission answered exactly once")
        turn = None
    elif request.get("id") == "question-71" and "result" in request:
        text = turn["params"]["prompt"][0]["text"]
        if cursor:
            ids = ["az12", "ag34"] if text == "multiple" else ["az12"]
            assert request["result"] == dict(outcome=dict(outcome="answered", answers=[dict(questionId="q7", selectedOptionIds=ids)]))
        elif text == "other":
            assert request["result"] == dict(outcome="accepted", answers={"Which color?": ["Other"]},
                                            annotations={"Which color?": {"notes": "Purple"}})
        else:
            assert request["result"] == dict(outcome="accepted", answers={"Which color?": ["Blue"]})
        finish(turn, "Question answered")
        turn = None
    else:
        raise AssertionError(request)
