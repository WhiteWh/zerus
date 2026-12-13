package app.zerus.mobile

import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class OutgoingRemovalTest {
    private val target = Target("computer", "session", "run", "conversation", "workspace")
    private val file = Attachment("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa", "a.txt", "text/plain", 5, "a".repeat(64))
    private val original = OutgoingMessage("11111111-1111-4111-8111-111111111111", target, "First",
        listOf(file), 100.0, status = "uncertain")
    private val editor = Draft(target, "Second", attachments = listOf(file))
    private fun saved(vararg messages: OutgoingMessage) = MessageState(listOf(editor), messages.toList())
    private fun restart(state: MessageState) = MessageCodec.state(JSONObject(MessageCodec.stateJson(state).toString()))

    @Test fun deletingFailedPreservesSharedFilesInOtherRowsAndCurrentDraft() {
        for (dismissed in listOf(false, true)) {
            val rejected = original.copy(requestId = "22222222-2222-4222-8222-222222222222",
                status = "failed", deliveryDismissed = dismissed)
            assertTrue(rejected.inDrafts)
            val removed = MessageChanges.removeOutgoing(saved(rejected, original), rejected)
            assertEquals(saved(original), restart(removed))
        }
    }

    @Test fun removingUnknownRetainsExactOriginalForALateReceiptAndBlocksReusingItsId() {
        val removed = restart(MessageChanges.removeOutgoing(saved(original), original))
        assertEquals(saved(original.copy(deliveryDismissed = true, removedFromDrafts = true)), removed)
        assertFalse(removed.outgoing.single().inDrafts)
        assertFalse(removed.outgoing.single().blocksSending)
        assertThrows(IllegalArgumentException::class.java) { removed.enqueue(editor, original.requestId, 120.0) }
        val confirmed = MessageChanges.result(removed, original.requestId) { it.copy(status = "submitted", submittedAt = 109.0) }
        assertEquals("submitted", restart(confirmed).outgoing.single().status)
        assertEquals(editor, confirmed.drafts.single())
    }

    @Test fun ambiguousStaleOrUnsettledRowsAreNeverDeleted() {
        for (current in listOf(original.copy(status = "sending"), original.copy(status = "recorded"),
            original.copy(status = "submitted"), original.copy(text = "Changed"), original.copy(status = "failed"),
            original.copy(target = target.copy(run = "other")), original.copy(requestId = ""))) {
            val state = saved(current)
            assertSame(state, MessageChanges.removeOutgoing(state, original))
            if (current.status !in listOf("failed", "uncertain") || current.requestId.isBlank())
                assertSame(state, MessageChanges.removeOutgoing(state, current))
        }
        val duplicate = saved(original, original)
        assertSame(duplicate, MessageChanges.removeOutgoing(duplicate, original))
    }

    @Test fun onlyRecoveredSendingRowCanBeHiddenAfterRestart() {
        val sending = original.copy(status = "sending")
        val disk = saved(sending)
        val recovered = sending.recover()
        assertSame(disk, MessageChanges.removeOutgoing(disk, recovered))
        val hidden = MessageChanges.removeOutgoing(disk, recovered, recoverInterruptedSending = true)
        assertEquals(saved(recovered.copy(deliveryDismissed = true, removedFromDrafts = true)), restart(hidden))
    }

    @Test fun dismissingAWarningDoesNotRemoveTheMessageAndMalformedFlagsDoNotHideIt() {
        val dismissed = restart(MessageChanges.dismissOutgoing(saved(original), original)).outgoing.single()
        assertTrue(dismissed.inDrafts)
        assertFalse(MessageChanges.removeOutgoing(saved(dismissed), dismissed).outgoing.single().inDrafts)
        for (bad in listOf("true", JSONObject.NULL, 1, false))
            assertTrue(MessageCodec.outgoing(MessageCodec.outgoingJson(dismissed).put("removed_from_drafts", bad)).inDrafts)
        assertTrue(MessageCodec.outgoing(MessageCodec.outgoingJson(original).put("removed_from_drafts", true)).inDrafts)
    }
}
