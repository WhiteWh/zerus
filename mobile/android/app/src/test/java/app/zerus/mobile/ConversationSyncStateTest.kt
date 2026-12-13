package app.zerus.mobile

import org.junit.Assert.*
import org.junit.Test

class ConversationSyncStateTest {
    @Test fun openingCanShowSavedRowsWhileTheIndependentLiveCheckContinues() {
        val opening = ConversationSyncState(checkingCache = true, refreshing = true, refreshVisible = true)
        assertEquals(ConversationSyncPhase.Opening, opening.phase)
        val saved = opening.copy(checkingCache = false, loaded = true, cached = true, observedAt = 1200L)
        assertEquals(ConversationSyncPhase.Refreshing, saved.phase)
        val failed = saved.copy(refreshing = false, refreshVisible = false, failure = "Connection lost", offline = true)
        assertEquals(ConversationSyncPhase.Failed, failed.phase)
        val retry = failed.copy(refreshing = true)
        assertEquals(ConversationSyncPhase.Failed, retry.phase)
        assertEquals(ConversationSyncPhase.Reconnecting, retry.copy(refreshVisible = true).phase)
        assertEquals(1200L, retry.observedAt)
        assertEquals(ConversationSyncPhase.Saved, ConversationSyncState(loaded = true, cached = true).phase)
    }

    @Test fun quietPollsKeepResolvedEmptyContentAndHistoryRepairStill() {
        val read = ConversationSyncState(loaded = true, observedAt = 1234L)
        assertEquals(ConversationSyncPhase.Idle, read.copy(refreshing = true).phase)
        assertEquals(ConversationSyncPhase.Idle, read.copy(paging = true, quietPaging = true).phase)
        assertEquals(ConversationSyncPhase.Paging, read.copy(paging = true).phase)
        val failed = ConversationSyncState(failure = "Refused", refreshing = true)
        assertEquals(ConversationSyncPhase.Failed, failed.phase)
        assertNull(failed.observedAt)
    }
}
