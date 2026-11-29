package app.zerus.mobile

/**
 * Narrow plain-Kotlin production entry for the live parent Terminal's Check delivery action
 * (zerus-4ayxb). The ViewModel delegates its terminal-scoped `checkOutgoing` here, so the
 * admission gate and the read are testable with a fake repository.
 */
class TerminalDeliveryReview(
    private val currentGeneration: () -> Long,
    private val selectedTarget: () -> Target?,
    private val terminalVisible: () -> Boolean,
    private val outgoing: () -> List<OutgoingMessage>,
    private val checkDelivery: suspend (OutgoingMessage) -> Unit,
) {
    /** Admission: the captured navigation generation and the whole blocking row must both still be current. */
    fun allowed(message: OutgoingMessage, capturedGeneration: Long): Boolean =
        TerminalBlocker.allowed(message, capturedGeneration, currentGeneration(), selectedTarget(), terminalVisible(), outgoing())

    /** Check delivery for the exact blocking row; a stale callback is a no-op (no receipt read). */
    suspend fun check(message: OutgoingMessage, capturedGeneration: Long) {
        if (!allowed(message, capturedGeneration)) return
        checkDelivery(message)
    }
}
