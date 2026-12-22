package app.zerus.mobile

import org.junit.Assert.*
import org.junit.Test

class OutgoingReceiptProbeTest {
    private val target = Target("computer", "session", "run", "conversation", "workspace")
    private val message = OutgoingMessage("request", target, "Original message", emptyList(), 1.0, status = "uncertain")
    @Test fun rapidRefreshesCoalesceButReopeningOrANewRequestCanCheck() {
        val probe = OutgoingReceiptProbe()
        assertTrue(probe.claim(target, 1, message, false))
        repeat(20) { assertFalse(probe.claim(target, 1, message, false)) }
        assertTrue(probe.claim(target, 2, message, false))
        assertTrue(probe.claim(target, 2, message.copy(requestId = "new request"), false))
    }
    @Test fun verifiedRefreshBacksOffAndStopsWithoutConsumingReadsWhileBusy() {
        var clock = 0L
        val probe = OutgoingReceiptProbe { clock }
        fun check(busy: Boolean = false) = probe.claim(target, 1, message, busy)
        assertTrue(check())
        for (interval in listOf(10_000L, 30_000L, 90_000L)) {
            clock += interval - 1
            assertFalse(check())
            clock++
            assertFalse(check(busy = true))
            assertTrue(check())
            assertFalse(check())
        }
        clock += 24 * 60 * 60 * 1000
        assertFalse(check())
        assertTrue(probe.claim(target, 2, message, false))
    }

    @Test fun otherScopesAndActiveOrSettledDeliveriesNeverClaim() {
        val probe = OutgoingReceiptProbe()
        assertFalse(probe.claim(target, 1, message, true))
        assertFalse(probe.claim(target, 1, message.copy(deliveryDismissed = true), false))
        assertFalse(probe.claim(target, 1, message.copy(requestId = ""), false))
        for (status in listOf("sending", "submitted", "recorded", "reviewed", "failed"))
            assertFalse(probe.claim(target, 1, message.copy(status = status), false))
        for (other in listOf(target.copy(run = "other"), target.copy(conversation = "other"),
            target.copy(connectionId = "other"), target.copy(agentId = "child")))
            assertFalse(probe.claim(other, 1, message, false))
        assertTrue(probe.claim(target, 1, message, false))
    }
}
