"""Favorite is an exact durable mutation, never a read acknowledgement."""
import tempfile
import unittest
import uuid
from unittest.mock import AsyncMock, Mock, patch

from relay_oracle import validate_request
from zerus_mobile.connector import Connector, MUTATIONS
from zerus_mobile.context import READ_OPERATIONS
from zerus_mobile.session_favorite import HELP_MARKER, result_valid, validate

ID = "77b61747-effa-4b24-a12b-f0bd2bf02eef"
NAME = "codex/example/favorite"


def payload(**changes):
    return {"run_id": "fixture-run", "conversation_id": "fixture-conversation", "session_id": ID,
            "favorite": True, "expected_revision": 0, **changes}


def request(value=None):
    return {"request_id": str(uuid.uuid4()), "operation": "session_favorite", "session": NAME,
            "payload": payload() if value is None else value}


def receipt():
    return {"ok": True, "applied": True, "run_id": "fixture-run", "conversation_id": "fixture-conversation",
            "session_id": ID, "favorite": True, "revision": 1}


class FavoriteValidation(unittest.TestCase):
    def test_exact_types_and_mutation_class(self):
        self.assertIn("session_favorite", MUTATIONS)
        self.assertNotIn("session_favorite", READ_OPERATIONS)
        validate(payload())
        validate(payload(favorite=False, expected_revision=(1 << 63) - 1))
        invalid = [payload(favorite=1), payload(favorite="false"), payload(expected_revision=True),
                   payload(expected_revision=-1), payload(expected_revision=1.0), payload(expected_revision=1 << 63),
                   payload(session_id=ID.upper()), payload(session_id=str(uuid.UUID(int=0))),
                   payload(session_id=ID.replace("-", "")), payload(run_id=""), payload(run_id="é" * 65), payload(conversation_id="é" * 129),
                   payload(run_id="line\nbreak"), payload(conversation_id="x" * 257), {**payload(), "reply_id": "old"},
                   {key: value for key, value in payload().items() if key != "session_id"}, None]
        for value in invalid:
            with self.subTest(value=value), self.assertRaises(ValueError):
                validate(value)

    def test_reference_relay_accepts_same_finite_payload(self):
        value = {**request(), "computer_id": str(uuid.uuid4())}
        validate_request(value)
        with self.assertRaises(ValueError):
            validate_request({**value, "payload": payload(expected_revision=False)})

    def test_only_exact_host_confirmation_is_accepted(self):
        self.assertTrue(result_valid(receipt(), payload()))
        self.assertTrue(result_valid({**receipt(), "applied": False, "revision": 0}, payload()))
        self.assertFalse(result_valid({**receipt(), "revision": 1 << 63}, payload(expected_revision=(1 << 63) - 1)))
        for key, value in [("run_id", "other"), ("conversation_id", "other"), ("session_id", ID.upper()),
                           ("ok", 1), ("applied", 1), ("favorite", 1), ("favorite", False), ("revision", 2),
                           ("revision", True), ("extra", None)]:
            self.assertFalse(result_valid({**receipt(), key: value}, payload()))
        for error in ("not_found", "stale_identity", "conflict", "capacity", "revision_exhausted"):
            self.assertTrue(result_valid({"ok": False, "error": error}, payload()))
            self.assertFalse(result_valid({"ok": False, "error": error, "applied": False}, payload()))
        self.assertFalse(result_valid({"ok": False, "error": "unknown"}, payload()))


class FavoriteConnector(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.connector = Connector({"server_url": "https://relay.example.invalid", "node_token": "fixture-token", "state_dir": self.temp.name})
        self.connector.sessions = {NAME}
        self.connector.session_favorite_supported = True

    async def asyncTearDown(self):
        self.connector.journal.close()
        self.temp.cleanup()

    async def test_exact_native_call_and_durable_replay_never_write_twice(self):
        value = request()
        with patch.object(self.connector, "native", AsyncMock(return_value=receipt())) as native:
            first = await self.connector.execute(value)
            self.assertEqual(first, {"state": "completed", "result": receipt(), "error": None})
            self.assertEqual(await self.connector.execute(value), first)
            self.assertEqual(native.await_count, 1)
            self.assertEqual(native.call_args.args, (["favorite", NAME, "--json"], value["payload"]))
            self.assertEqual(native.call_args.kwargs, {"failure_json": True})

    async def test_stale_revision_is_a_native_refusal_not_success_or_retry(self):
        conflict = {"ok": False, "error": "conflict"}
        value = request()
        with patch.object(self.connector, "native", AsyncMock(return_value=conflict)) as native:
            first = await self.connector.execute(value)
            self.assertEqual(first["result"], conflict)
            self.assertEqual(await self.connector.execute(value), first)
            self.assertEqual(native.await_count, 1)

    async def test_missing_marker_invalid_target_and_payload_never_call_native(self):
        for value in [request(payload(favorite="true")), {**request(), "session": "codex/unknown"}]:
            with patch.object(self.connector, "native", AsyncMock()) as native:
                self.assertEqual((await self.connector.execute(value))["state"], "failed")
                native.assert_not_awaited()
        self.connector.session_favorite_supported = False
        with patch.object(self.connector, "native", AsyncMock()) as native:
            self.assertEqual((await self.connector.execute(request()))["state"], "failed")
            native.assert_not_awaited()

    async def test_peer_requires_the_gateway_marker_as_well(self):
        gateway = Mock(session_favorite_supported=False)
        self.connector.session_favorite_gateway = gateway
        with patch.object(self.connector, "native", AsyncMock()) as native:
            self.assertEqual((await self.connector.execute(request()))["state"], "failed")
            native.assert_not_awaited()
        gateway.session_favorite_supported = True
        self.assertTrue(self.connector.session_favorite_available())

    async def test_help_marker_is_exact_and_never_implies_shared_read(self):
        for help_text, expected in [("favorite <session> --json", False), (HELP_MARKER + "0", False),
                                    (HELP_MARKER + " suffix", False), ("  " + HELP_MARKER + "  ", True)]:
            self.connector.capabilities_next_poll = 0
            with patch.object(self.connector, "native", AsyncMock(return_value=help_text)):
                await self.connector.probe_capabilities()
            self.assertIs(self.connector.session_favorite_supported, expected)
            self.assertFalse(self.connector.read_supported)

    async def test_wrong_native_receipt_is_uncertain_after_attempted_mutation(self):
        bad = {**receipt(), "revision": 7}
        with patch.object(self.connector, "native", AsyncMock(return_value=bad)):
            self.assertEqual((await self.connector.execute(request()))["state"], "uncertain")
