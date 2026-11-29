package app.zerus.mobile

/**
 * Guard for the live parent Terminal's Check delivery / Dismiss recovery actions (zerus-4ayxb).
 * A stale Terminal callback must not act on a message after the person navigated to another
 * session, after a navigation round-trip back to the same session, or after a different
 * outgoing became the blocker.
 */
object TerminalBlocker {
    /**
     * Terminal-scoped Check/Dismiss entry gate. Returns false unless the navigation generation
     * captured when the buttons rendered equals the current one, and [message] is still the exact
     * outgoing original blocking the currently open Terminal.
     */
    fun allowed(message: OutgoingMessage, capturedGeneration: Long, currentGeneration: Long,
        selectedTarget: Target?, terminalVisible: Boolean, outgoing: List<OutgoingMessage>): Boolean {
        if (capturedGeneration != currentGeneration) return false
        return matches(message, selectedTarget, terminalVisible, outgoing)
    }

    /** True only when [message] is still the exact current blocking row (full row equality, not just request id). */
    fun matches(message: OutgoingMessage, selectedTarget: Target?, terminalVisible: Boolean, outgoing: List<OutgoingMessage>): Boolean {
        val target = selectedTarget ?: return false
        if (!terminalVisible || !message.belongsTo(target)) return false
        val blocker = outgoing.lastOrNull { it.belongsTo(target) && it.blocksSending } ?: return false
        return blocker == message
    }
}
