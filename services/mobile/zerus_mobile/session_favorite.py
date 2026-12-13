"""Shared session favorites. The native host alone applies a revision."""

import uuid

OPERATION = "session_favorite"
HELP_MARKER = "session-favorite-v1"
MAX_REVISION = (1 << 63) - 1
IDENTITY = ("run_id", "conversation_id", "session_id")
FIELDS = frozenset({*IDENTITY, "favorite", "expected_revision"})
SUCCESS = frozenset({*IDENTITY, "ok", "applied", "favorite", "revision"})
REFUSALS = frozenset({"not_found", "stale_identity", "conflict", "capacity", "revision_exhausted"})


def validate(payload):
    invalid = "invalid session favorite request"
    if not isinstance(payload, dict) or set(payload) != FIELDS:
        raise ValueError(invalid)
    for field, maximum in (("run_id", 128), ("conversation_id", 256)):
        value = payload[field]
        if (not isinstance(value, str) or not value or len(value.encode("utf-8")) > maximum
                or any(ord(c) < 32 or ord(c) == 127 for c in value)):
            raise ValueError(invalid)
    session_id = payload["session_id"]
    if not isinstance(session_id, str) or len(session_id) != 36:
        raise ValueError(invalid)
    try:
        parsed = uuid.UUID(session_id)
    except ValueError:
        raise ValueError(invalid) from None
    if not parsed.int or str(parsed) != session_id:
        raise ValueError(invalid)
    if (type(payload["favorite"]) is not bool or type(payload["expected_revision"]) is not int
            or not 0 <= payload["expected_revision"] <= MAX_REVISION):
        raise ValueError(invalid)


def result_valid(result, payload):
    if not isinstance(result, dict) or type(result.get("ok")) is not bool:
        return False
    if not result["ok"]:
        return (set(result) == {"ok", "error"} and isinstance(result["error"], str)
                and result["error"] in REFUSALS)
    return (set(result) == SUCCESS and type(result["applied"]) is bool
            and all(result[key] == payload[key] for key in IDENTITY)
            and result["favorite"] is payload["favorite"]
            and type(result["revision"]) is int and 0 <= result["revision"] <= MAX_REVISION
            and result["revision"] == payload["expected_revision"] + int(result["applied"]))
