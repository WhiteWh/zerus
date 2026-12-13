package app.zerus.mobile

enum class ConversationSyncPhase { Idle, Opening, Refreshing, Reconnecting, Paging, Saved, Failed }

/**
 * Presentation for the selected conversation, including children and archives. No action
 * or read authority. [refreshing] includes quiet automatic checks. Use [phase] for visible
 * progress so a fast poll doesn't replace settled content, an empty result or a failure.
 * [observedAt] is the phone's Unix time in milliseconds at inspection start, if known.
 */
data class ConversationSyncState(
    val loaded: Boolean = false,
    val cached: Boolean = false,
    val refreshing: Boolean = false,
    val refreshVisible: Boolean = false,
    val checkingCache: Boolean = false,
    val paging: Boolean = false,
    val offline: Boolean = false,
    val failure: String = "",
    val observedAt: Long? = null,
    private val quietPaging: Boolean = false,
) {
    val phase: ConversationSyncPhase get() = when {
        refreshVisible && (failure.isNotBlank() || offline) -> ConversationSyncPhase.Reconnecting
        !loaded && (checkingCache || refreshing && failure.isBlank()) -> ConversationSyncPhase.Opening
        refreshVisible -> ConversationSyncPhase.Refreshing
        paging && !quietPaging -> ConversationSyncPhase.Paging
        failure.isNotBlank() -> ConversationSyncPhase.Failed
        cached -> ConversationSyncPhase.Saved
        else -> ConversationSyncPhase.Idle
    }
}
