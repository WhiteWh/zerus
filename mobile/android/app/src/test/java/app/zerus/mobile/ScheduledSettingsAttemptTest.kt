package app.zerus.mobile

import kotlinx.coroutines.*
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class ScheduledSettingsAttemptTest {
    private val target=Target("computer","session","run","conversation","workspace")
    private val source=SessionAction("original",target,"settings",JSONObject().put("model","synthetic").put("effort","high").toString(),status="scheduled",pendingId="pending")
    private val attempt=SessionAction("attempt",target,"settings",JSONObject().put("model","synthetic").put("effort","high").put("expected_pending_id","pending").toString())
    @Test fun suspendedBackgroundApplyPersistsOneAttemptWithoutChangingAnotherComposer()=runBlocking {
        val other=target.copy(session="other",conversation="other-conversation")
        val draft=Draft(other,"Keep typing",attachments=emptyList())
        val initial=MessageState(drafts=listOf(draft),sessionActions=listOf(source))
        val entered=CompletableDeferred<Unit>();val release=CompletableDeferred<Unit>()
        val scope=CoroutineScope(SupervisorJob()+Dispatchers.Default)
        val writer=OrderedStatePersistence(initial,scope,{ entered.complete(Unit);release.await() },uiDispatcher=Dispatchers.Unconfined)
        val pending=async { writer.durable({ ScheduledSettingsAttempt.begin(it,source,attempt) }) }
        entered.await()
        writer.edit { MessageChanges.text(it,draft.copy(text="Newest text",revision="new")) }
        release.complete(Unit);pending.await();writer.flush()
        assertEquals("Newest text",writer.state.value.drafts.single().text)
        assertEquals(other,writer.state.value.drafts.single().target)
        assertEquals("attempt",writer.state.value.sessionActions.first { it.requestId == "original" }.applyAttemptId)
        assertThrows(IllegalStateException::class.java) { ScheduledSettingsAttempt.begin(writer.state.value,source,attempt.copy(requestId="second")) }
        scope.cancel()
    }
    @Test fun changedPendingOrRequestedModelCannotStartAttempt() {
        assertThrows(IllegalArgumentException::class.java) { ScheduledSettingsAttempt.begin(MessageState(sessionActions=listOf(source)),source,attempt.copy(arguments=JSONObject(attempt.arguments).put("expected_pending_id","changed").toString())) }
        assertThrows(IllegalArgumentException::class.java) { ScheduledSettingsAttempt.begin(MessageState(sessionActions=listOf(source)),source,attempt.copy(arguments=JSONObject(attempt.arguments).put("model","unseen").toString())) }
    }
    @Test fun originalOnceProofSurvivesTerminalReceiptPruning() {
        var state=ScheduledSettingsAttempt.begin(MessageState(sessionActions=listOf(source)),source,attempt)
        repeat(150) { state=state.action(attempt.copy(requestId="unrelated-$it",status="completed")) }
        assertEquals("attempt",state.sessionActions.first { it.requestId == "original" }.applyAttemptId)
        assertThrows(IllegalStateException::class.java) { ScheduledSettingsAttempt.begin(state,source,attempt.copy(requestId="second")) }
    }

    @Test fun renameCarriesTheDurableIdThroughRetryDispatch() {
        val a=Target("computer","session","run","conversation","workspace",sessionId="00000000-0000-4000-8000-000000000073")
        val b=a.copy(session="renamed")
        val pending="00000000-0000-4000-8000-000000000074"
        val original=SessionAction("original",a,"settings",JSONObject().put("model","synthetic").toString(),status="scheduled",pendingId=pending,applyAttemptId="child")
        val child=SessionAction("child",a,"settings",JSONObject().put("model","synthetic").put("expected_pending_id",pending).toString(),status="scheduled",pendingId=pending)
        val attemptB=SessionAction("attempt",b,"settings",JSONObject().put("model","synthetic").put("effort","high").put("expected_pending_id",pending).toString())
        val tracker=ScheduledSettingsRetry()
        val receipt=JSONObject().put("request_id",child.requestId).put("name",a.session).put("run_id",a.run).put("conversation_id",a.conversation)
            .put("status","scheduled").put("apply_when","ready").put("pending_settings_id",pending).put("model","synthetic").put("effort","high")
        assertTrue(tracker.register(original,child,1,receipt))
        val raw=JSONObject().put("name",b.session).put("session_id",b.sessionId).put("run_id",b.run).put("conversation_id",b.conversation)
            .put("pending_settings_id",pending).put("pending_model","synthetic").put("pending_effort","high")
            .put("phase","idle").put("activity","idle").put("settings_change_supported",true).put("settings_apply_when","ready")
        assertNull(tracker.inspect(original,child,b,raw,2,3,true,true))
        val grant=tracker.inspect(original,child,b,raw.put("settings_apply_when","now"),4,5,true,true)!!
        val consumed=tracker.consume(grant)!!
        val applied=ScheduledSettingsAttempt.begin(MessageState(sessionActions=listOf(original,child)),original,attemptB,consumed)
        assertEquals("attempt",applied.sessionActions.first { it.requestId==original.requestId }.applyAttemptId)
    }

    @Test fun firstApplicationAfterResumeAdmitsANewRun() {
        val before=target.copy(run="run-before",sessionId="00000000-0000-4000-8000-000000000075")
        val after=before.copy(run="run-after")
        val sourceR=SessionAction("original",before,"settings",JSONObject().put("model","synthetic").toString(),status="scheduled",pendingId="pending")
        val attemptR=SessionAction("attempt",after,"settings",JSONObject().put("model","synthetic").put("expected_pending_id","pending").toString())
        val applied=ScheduledSettingsAttempt.begin(MessageState(sessionActions=listOf(sourceR)),sourceR,attemptR)
        assertEquals("attempt",applied.sessionActions.first { it.requestId==sourceR.requestId }.applyAttemptId)
    }
}
