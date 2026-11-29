package app.zerus.mobile

import org.junit.Assert.*
import org.junit.Test
import org.json.JSONArray
import org.json.JSONObject

class SessionIdentityRebindTest {
    private fun session(computer: String, label: String, run: String, conv: String, sessionId: String) =
        Session(Target(computer, label, run, conv, "workspace", sessionId = sessionId), label, "claude", "active", "", "", 0, JSONObject())

    @Test fun targetKeyUsesTheDurableSessionIdNotTheLabel() {
        val before = Target("computer", "old-name", "run", "conversation", "workspace", sessionId = "11111111-1111-4111-8111-111111111111")
        val renamed = before.copy(session = "new-name")
        assertEquals(before.key, renamed.key)
        val reused = Target("computer", "old-name", "run", "conversation", "workspace", sessionId = "22222222-2222-4222-8222-222222222222")
        assertNotEquals(before.key, reused.key)
    }

    @Test fun renameRebindsTheStoredDraftToTheDurableIdAndCurrentLabel() {
        val oldDraft = Draft(Target("computer", "old-name", "run", "conversation", "workspace"), "saved text",
            attachments = listOf(Attachment("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa", "note.txt", "text/plain", 5, "a".repeat(64))))
        val catalog = listOf(session("computer", "new-name", "run", "conversation", "11111111-1111-4111-8111-111111111111"))
        val rebound = SessionIdentityRebind.state(MessageState(drafts = listOf(oldDraft)), catalog)
        val draft = rebound.drafts.single()
        assertEquals("11111111-1111-4111-8111-111111111111", draft.target.sessionId)
        assertEquals("new-name", draft.target.session)
        assertEquals("saved text", draft.text)
        assertEquals(oldDraft.attachments, draft.attachments)
    }

    @Test fun renameRebindsTheViewportRecord() {
        val record = ConversationReadRecord(
            Target("computer", "old-name", "run", "conversation", "workspace"),
            seen = listOf("event-1"),
            viewport = SavedConversationViewport("event-1", 40, following = true))
        val state = ConversationReadState(records = listOf(record))
        val catalog = listOf(session("computer", "new-name", "run", "conversation", "11111111-1111-4111-8111-111111111111"))
        val rebound = SessionIdentityRebind.readState(state, catalog)
        val r = rebound.records.single()
        assertEquals("11111111-1111-4111-8111-111111111111", r.target.sessionId)
        assertEquals("new-name", r.target.session)
        assertEquals("event-1", r.viewport!!.eventId)
        assertEquals(40, r.viewport!!.offset)
        assertEquals(listOf("event-1"), r.seen)
    }

    @Test fun readStateKeyIsStableAcrossRename() {
        val before = Target("computer", "old-name", "run", "conversation", "workspace", sessionId = "11111111-1111-4111-8111-111111111111")
        val renamed = before.copy(session = "new-name")
        assertEquals(ConversationReadPolicies.key(before), ConversationReadPolicies.key(renamed))
    }

    @Test fun restartRoundTripPreservesDraftAndRebindsItToTheDurableId() {
        val oldDraft = Draft(Target("computer", "old-name", "run", "conversation", "workspace"), "saved text",
            attachments = listOf(Attachment("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa", "note.txt", "text/plain", 5, "a".repeat(64))))
        // Simulate an app restart: persist, then reload from storage.
        val reloaded = MessageCodec.state(JSONObject(MessageCodec.stateJson(MessageState(drafts = listOf(oldDraft))).toString()))
        assertEquals(oldDraft, reloaded.drafts.single())
        // After restart, the fresh catalog rebinds the persisted draft to the durable ID.
        val catalog = listOf(session("computer", "new-name", "run", "conversation", "11111111-1111-4111-8111-111111111111"))
        val rebound = SessionIdentityRebind.state(reloaded, catalog)
        val draft = rebound.drafts.single()
        assertEquals("11111111-1111-4111-8111-111111111111", draft.target.sessionId)
        assertEquals("new-name", draft.target.session)
        assertEquals("saved text", draft.text)
        assertEquals(oldDraft.attachments, draft.attachments)
    }

    @Test fun duplicateRowsDoNotMoveAStoredDraft() {
        val oldDraft = Draft(Target("computer", "old-name", "run", "conversation", "workspace"), "saved text")
        val catalog = listOf(
            session("computer", "first", "run", "conversation", "11111111-1111-4111-8111-111111111111"),
            session("computer", "second", "run", "conversation", "22222222-2222-4222-8222-222222222222"))
        val rebound = SessionIdentityRebind.state(MessageState(drafts = listOf(oldDraft)), catalog)
        assertEquals(oldDraft, rebound.drafts.single())
        assertEquals("", rebound.drafts.single().target.sessionId)
    }

    @Test fun alreadyBoundTargetIsNeverChanged() {
        val bound = Draft(Target("computer", "stale-label", "run", "conversation", "workspace", sessionId = "11111111-1111-4111-8111-111111111111"), "saved text")
        val catalog = listOf(session("computer", "fresh-label", "run", "conversation", "11111111-1111-4111-8111-111111111111"))
        val rebound = SessionIdentityRebind.state(MessageState(drafts = listOf(bound)), catalog)
        assertEquals(bound, rebound.drafts.single())
        assertEquals("stale-label", rebound.drafts.single().target.session)
    }

    @Test fun aCompetingRowWithoutAUuidAlsoBlocksRebind() {
        val oldDraft = Draft(Target("computer", "old-name", "run", "conversation", "workspace"), "saved text")
        val catalog = listOf(
            session("computer", "first", "run", "conversation", "11111111-1111-4111-8111-111111111111"),
            Session(Target("computer", "second", "run", "conversation", "workspace"), "second", "claude", "active", "", "", 0, JSONObject()))
        val rebound = SessionIdentityRebind.state(MessageState(drafts = listOf(oldDraft)), catalog)
        assertEquals(oldDraft, rebound.drafts.single())
        assertEquals("", rebound.drafts.single().target.sessionId)
    }

    @Test fun composerFindsABoundDraftAcrossRenameByDurableIdentity() {
        val bound = Draft(Target("computer", "old-label", "run", "conversation", "workspace", sessionId = "11111111-1111-4111-8111-111111111111"), "saved text")
        val renamed = bound.target.copy(session = "new-label")
        val found = QuestionPolicies.savedDraft(listOf(bound), renamed, null)
        assertNotNull(found)
        assertEquals("saved text", found!!.text)
    }

    @Test fun legacyUncertainSendNeedsItsRetainedProofAfterTheCatalogGainsAUuid() {
        val legacy = OutgoingMessage("11111111-1111-4111-8111-111111111111",
            Target("computer", "name", "run", "conversation", "workspace"), "text", emptyList(), 100.0, status = "uncertain")
        val bound = Target("computer", "name", "run", "conversation", "workspace", sessionId = "33333333-3333-4333-8333-333333333333")
        val intent = SendReceiptRecovery.freeze(legacy.target, legacy.requestId, legacy.text,
            "codex", "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa", bound.sessionId, "compact")!!
        val proved = legacy.copy(sendIntent = intent)
        assertTrue(legacy.belongsTo(legacy.target))
        assertTrue(proved.belongsTo(bound.copy(session = "renamed")))
        assertTrue(proved.blocksSending)
        assertFalse(legacy.belongsTo(bound))
        assertFalse(proved.belongsTo(bound.copy(run = "other-run")))
        assertFalse(proved.belongsTo(bound.copy(sessionId = "44444444-4444-4444-8444-444444444444")))
        assertFalse(proved.copy(text = "changed after capture").belongsTo(bound))
    }

    @Test fun firstConversationCannotResolveToAConflictingOrUnprovedUuid() {
        val initial = Target("computer", "name", "run", "", "workspace", sessionId = "33333333-3333-4333-8333-333333333333")
        val started = initial.copy(session = "renamed", conversation = "started")
        val replacement = started.copy(session = initial.session, sessionId = "44444444-4444-4444-8444-444444444444")
        assertFalse(initial.resolvesTo(replacement))
        assertFalse(initial.copy(sessionId = "").resolvesTo(replacement))
        assertTrue(initial.resolvesTo(started))
    }

    @Test fun enqueueBindsTheOutgoingRowToTheVerifiedCurrentTarget() {
        val staleDraft = Draft(Target("computer", "old-label", "run", "conversation", "workspace", sessionId = "33333333-3333-4333-8333-333333333333"), "text")
        val current = staleDraft.target.copy(session = "new-label")
        val request = "11111111-1111-4111-8111-111111111111"
        val machine = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"
        val proposed = OutgoingMessage(request, current, staleDraft.text, staleDraft.attachments, 100.0)
        val payload = current.json().put("request_id", request).put("text", staleDraft.text).put("attachments", JSONArray())
        val intent = NativeSendOutcome.freeze(proposed, payload, "codex", machine, current.sessionId, "compact")!!
        val saved = MessageState(drafts = listOf(staleDraft))
        val committed = saved.enqueue(staleDraft, request, 100.0, nativeSendIntent = intent, currentTarget = current)
        val message = committed.outgoing.single()
        assertEquals(current, message.target)
        assertEquals(current, committed.drafts.single().target)
        assertEquals("", committed.drafts.single().text)
        assertEquals(intent, message.nativeSendIntent)
        assertTrue(intent.matches(message))
        val replacement = current.copy(sessionId = "44444444-4444-4444-8444-444444444444")
        assertNull(NativeSendOutcome.freeze(proposed, payload, "codex", machine, replacement.sessionId, "compact"))
        assertThrows(IllegalArgumentException::class.java) {
            saved.enqueue(staleDraft, request, 100.0, nativeSendIntent = intent, currentTarget = replacement)
        }
        assertEquals(staleDraft, saved.drafts.single())
    }

    @Test fun reusedOldNameGetsNothing() {
        // A legacy draft under (old-name, R1, C1) with no session id.
        val oldDraft = Draft(Target("computer", "old-name", "run-a", "conversation-a", "workspace"), "stale text")
        // A brand-new session that reuses "old-name" has a different run/conversation and a new session id.
        val reused = listOf(session("computer", "old-name", "run-b", "conversation-b", "22222222-2222-4222-8222-222222222222"))
        val rebound = SessionIdentityRebind.state(MessageState(drafts = listOf(oldDraft)), reused)
        val draft = rebound.drafts.single()
        assertEquals("", draft.target.sessionId)
        assertEquals("old-name", draft.target.session)
        assertEquals("run-a", draft.target.run)
        // The reused-name session's key never equals the stale draft's key.
        assertNotEquals(reused.single().target.key, draft.target.key)
    }

    @Test fun unprovenDataStaysUnderItsLegacyKey() {
        val oldDraft = Draft(Target("computer", "missing", "run", "conversation", "workspace"), "kept")
        // No catalog session matches run/conversation, so nothing is rebound or lost.
        val empty = emptyList<Session>()
        val rebound = SessionIdentityRebind.state(MessageState(drafts = listOf(oldDraft)), empty)
        assertEquals(oldDraft, rebound.drafts.single())
        assertEquals(oldDraft.target.key, rebound.drafts.single().target.key)
    }
}
