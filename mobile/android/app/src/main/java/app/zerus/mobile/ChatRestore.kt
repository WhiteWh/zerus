package app.zerus.mobile

import java.security.MessageDigest
import java.util.Base64

/** A system-restored Activity can select an existing local row, never supply
 * a target, a message body or authority for a command through the Bundle. */
internal object ChatRestore {
    const val KEY = "zerus.openChat"

    fun token(target: Target): String? {
        if (target.run.isBlank() || target.conversation.isBlank() ||
            target.agentId.isNotBlank() || target.archiveId.isNotBlank()) return null
        val hash = MessageDigest.getInstance("SHA-256").digest(target.key.toByteArray())
        return Base64.getUrlEncoder().withoutPadding().encodeToString(hash)
    }

    fun resolve(saved: String, sessions: List<Session>): Session? =
        sessions.singleOrNull { it.raw.optDouble("archived_at", 0.0) == 0.0 && token(it.target) == saved }
}
