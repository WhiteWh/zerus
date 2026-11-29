package app.zerus.mobile

import org.junit.Assert.*
import org.junit.Test
import org.json.JSONArray
import org.json.JSONObject
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.runBlocking

/**
 * Contract for the live parent Terminal's Check delivery action (zerus-4ayxb):
 * it reuses [ZerusViewModel.checkOutgoing] and shares [TerminalBlocker.allowed] as its
 * first gate. The check is read-only (never sends, replays, presses Enter, clears native
 * input or changes the composer), and a stale Terminal callback (navigation round-trip or a
 * changed blocker) is a no-op.
 */
class TerminalDeliveryReviewTest {
    private val target = Target("computer", "session", "run", "conversation", "workspace")
    private val request = "11111111-1111-4111-8111-111111111111"
    private val file = Attachment("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa", "fixture.txt", "text/plain", 7, "a".repeat(64))
    private val original = OutgoingMessage(request, target, "Original saved message", listOf(file), 100.0,
        status = "uncertain", error = "Delivery is unconfirmed.")

    private fun vectors() = JSONObject(java.io.File("../../../services/mobile/vectors/send_outcome/outcomes.json").readText())
        .getJSONArray("vectors").objects()

    @Test fun terminalGenerationRejectsAStaleCallbackAcrossANavigationRoundTrip() {
        val targetA = target
        val targetB = target.copy(session = "session-b", run = "run-b", conversation = "conversation-b")
        // The button renders on A at generation 0; A -> B -> A advances it twice.
        val captured = 0L
        val afterRoundTrip = 2L
        // A stale callback captured before the round trip is a no-op.
        assertFalse(TerminalBlocker.allowed(original, captured, afterRoundTrip, targetA, terminalVisible = true, outgoing = listOf(original)))
        // A fresh callback rendered on A after returning still works.
        assertTrue(TerminalBlocker.allowed(original, afterRoundTrip, afterRoundTrip, targetA, terminalVisible = true, outgoing = listOf(original)))
        // A blocker replaced on A is a no-op even at the current generation.
        val next = original.copy(requestId = "22222222-2222-4222-8222-222222222222")
        assertFalse(TerminalBlocker.allowed(original, afterRoundTrip, afterRoundTrip, targetA, terminalVisible = true, outgoing = listOf(next)))
        // Same request id but a changed row (status/error/content) is also a no-op — full row identity.
        val changedRow = original.copy(error = "New receipt error")
        assertFalse(TerminalBlocker.allowed(original, afterRoundTrip, afterRoundTrip, targetA, terminalVisible = true, outgoing = listOf(changedRow)))
        assertFalse(TerminalBlocker.allowed(original, afterRoundTrip, afterRoundTrip, targetA, terminalVisible = true, outgoing = listOf(original.copy(status = "submitted"))))
        // Navigation to B and a closed Terminal both reject, independent of generation.
        assertFalse(TerminalBlocker.allowed(original, captured, captured, targetB, terminalVisible = true, outgoing = listOf(original)))
        assertFalse(TerminalBlocker.allowed(original, captured, captured, targetA, terminalVisible = false, outgoing = listOf(original)))
        // A changed connection/machine/session/run/conversation never matches.
        val moved = original.copy(target = target.copy(computerId = "other-computer"))
        assertFalse(TerminalBlocker.allowed(moved, captured, captured, targetA, terminalVisible = true, outgoing = listOf(moved)))
    }

    @Test fun terminalReviewEntryRejectsStaleAndChangedBlockersAndReadsOnceWhenFresh() = runBlocking {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        try {
            var reads = 0
            var currentGen = 0L
            var selectedTarget: Target? = target
            var terminalVisible = true
            var outgoing: List<OutgoingMessage> = listOf(original)

            val review = TerminalDeliveryReview(
                currentGeneration = { currentGen },
                selectedTarget = { selectedTarget },
                terminalVisible = { terminalVisible },
                outgoing = { outgoing },
                checkDelivery = { reads++ })

            // Stale A -> B -> A callback: captured generation 0, current 2 — zero receipt reads.
            currentGen = 2L
            review.check(original, capturedGeneration = 0L)
            assertEquals(0, reads)

            // Changed blocker under the same UUID — zero receipt reads.
            outgoing = listOf(original.copy(error = "New receipt error"))
            review.check(original, capturedGeneration = 2L)
            assertEquals(0, reads)

            // Fresh render: the current blocker matches — Check reads once.
            outgoing = listOf(original)
            review.check(original, capturedGeneration = 2L)
            assertEquals(1, reads)
        } finally { scope.cancel() }
    }

    @Test fun terminalCheckReadsOnlyTheLegacyOriginalWhoseNativeIntentProvesTheUuid() = runBlocking {
        val id = "33333333-3333-4333-8333-333333333333"
        val machine = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"
        for (conversation in listOf(target.conversation, "")) {
            val legacy = original.copy(target = target.copy(conversation = conversation))
            val payload = legacy.target.json().put("request_id", legacy.requestId).put("text", legacy.text)
                .put("attachments", JSONArray().put(JSONObject().put("name", file.name).put("sha256", file.sha256)))
            val intent = NativeSendOutcome.freeze(legacy, payload, "claude", machine, id, "compact")!!
            val frozen = legacy.copy(nativeSendIntent = intent)
            val persisted = MessageCodec.outgoing(MessageCodec.outgoingJson(frozen))
            val accepted = target.copy(session = "renamed", sessionId = id)
            val replacement = target.copy(sessionId = "44444444-4444-4444-8444-444444444444")
            var selected = replacement
            val reads = mutableListOf<OutgoingMessage>()
            val review = TerminalDeliveryReview(
                currentGeneration = { 1L },
                selectedTarget = { selected },
                terminalVisible = { true },
                outgoing = { listOf(persisted) },
                checkDelivery = { reads += it })

            assertFalse(review.allowed(persisted, 1L))
            review.check(persisted, 1L)
            assertTrue(reads.isEmpty())
            selected = accepted
            assertTrue(review.allowed(persisted, 1L))
            review.check(persisted, 1L)
            assertEquals(listOf(frozen), reads)
        }
    }

    @Test fun checkDeliverySettlesTheExactOriginalAndNeverEnqueuesANewSend() {
        for (v in vectors()) {
            val w = v.getJSONObject("send").getJSONObject("payload")
            val b = w.getJSONObject("binding"); val p = w.getJSONObject("payload")
            val t = Target(b.string("computer_id"), b.string("session"), b.string("run_id"), b.string("conversation_id"), "gateway")
            val files = if (p.getJSONArray("attachments").length() == 0) emptyList()
                else listOf(Attachment("55555555-5555-4555-8555-555555555555", "note.txt", "text/plain", 5, SendReceiptRecovery.hash("hello")))
            val row = OutgoingMessage(b.string("message_request_id"), t, p.string("text"), files, 1.0, "uncertain")
            val intent = NativeSendOutcome.freeze(row, p, b.string("provider"), b.string("machine_id"), b.string("session_id"), b.string("native_encoding"))!!
            val captured = row.copy(nativeSendIntent = intent)
            val state = MessageState(outgoing = listOf(captured))
            val receipt = JSONObject().put("request_id", captured.requestId).put("state", "failed").put("result", v.getJSONObject("not_sent"))
            val settled = NativeSendOutcome.settleReceipt(state, captured, receipt, 100, 99)
            // The check path only transitions the saved original; it never mints a new send row.
            assertEquals(1, settled.outgoing.size)
            assertEquals(setOf(captured.requestId), settled.outgoing.map { it.requestId }.toSet())
            assertTrue(settled.outgoing.none { it.status == "sending" })
            assertEquals("failed", settled.outgoing.single().status)
            assertEquals(captured.text, settled.outgoing.single().text)
            assertEquals(captured.attachments, settled.outgoing.single().attachments)
        }
    }
}
