"""Keep separately packaged message readers and writers on the API v1 limit."""
import json
from pathlib import Path
import re
import unittest


ROOT = Path(__file__).resolve().parents[1]


class MessageAttachmentLimits(unittest.TestCase):
    def test_clients_and_adapters_match_the_wire_contract(self):
        protocol = json.loads((ROOT / "services/mobile/vectors/operations.json").read_text())
        count = protocol["constants"]["attachments.LIMITS"]["max_count"]
        for path, name in (
            ("client/core/src/attachments.rs", "MAX_ATTACHMENTS"),
            ("client/src/attachmentLimits.ts", "MAX_MESSAGE_ATTACHMENTS"),
            ("src/dsh/bridge.mjs", "MAX_MESSAGE_ATTACHMENTS"),
            ("services/mobile/relay/src/protocol.rs", "ATTACHMENT_COUNT_MAX"),
            ("services/mobile/zerus_mobile/attachments.py", "MAX_COUNT"),
            ("mobile/android/app/src/main/java/app/zerus/mobile/AttachmentPolicy.kt", "MAX_FILES"),
            ("mobile/ios/ZerusKit/Sources/ZerusKit/State.swift", "maxFiles"),
        ):
            with self.subTest(path=path):
                source = (ROOT / path).read_text(encoding="utf-8")
                self.assertRegex(source, rf"\b{re.escape(name)}(?:\s*:\s*usize)?\s*=\s*{count}\b")
