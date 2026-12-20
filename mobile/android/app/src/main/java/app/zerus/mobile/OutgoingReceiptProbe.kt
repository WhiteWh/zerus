package app.zerus.mobile

/** Only a verified presentation can start a read. Never queue work beyond the open conversation. */
internal class OutgoingReceiptProbe(private val nowMs: () -> Long = { System.nanoTime() / 1_000_000 }) {
    private val intervalsMs = longArrayOf(0, 10_000, 30_000, 90_000)
    private var attempted: Triple<Target, Long, String>? = null
    private var attempts = 0
    private var lastRead = 0L

    fun claim(target: Target, navigation: Long, message: OutgoingMessage, busy: Boolean): Boolean {
        if (busy || message.status != "uncertain" || message.deliveryDismissed || message.requestId.isBlank() ||
            !message.belongsTo(target)) return false
        val key = Triple(target, navigation, message.requestId)
        if (attempted != key) {
            attempted = key
            attempts = 0
        }
        val interval = intervalsMs.getOrNull(attempts) ?: return false
        val now = nowMs()
        if (attempts > 0 && now - lastRead < interval) return false
        attempts++
        lastRead = now
        return true
    }
}
