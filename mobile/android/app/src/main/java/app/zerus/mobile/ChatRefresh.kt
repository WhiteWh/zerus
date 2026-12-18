package app.zerus.mobile

import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.os.SystemClock
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.withTimeoutOrNull

/** A recovered default network is a wakeup for a read, never evidence of delivery. */
internal class ChatNetworkWakeup(private val manager: ConnectivityManager?) : AutoCloseable {
    private val recovered = Channel<Unit>(Channel.CONFLATED)
    private val callback = object : ConnectivityManager.NetworkCallback() {
        private var validated: Network? = null
        // When the app starts offline there may never be an onLost callback.
        private var lost = runCatching { manager?.activeNetwork == null }.getOrDefault(false)

        override fun onLost(network: Network) {
            if (validated == network || validated == null) {
                validated = null
                lost = true
            }
        }

        override fun onCapabilitiesChanged(network: Network, caps: NetworkCapabilities) {
            if (!caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED)) {
                if (validated == network) validated = null
                lost = true
                return
            }
            // Registration also reports an already-connected network.
            if (lost || (validated != null && validated != network)) recovered.trySend(Unit)
            validated = network
            lost = false
        }
    }

    private val registered = runCatching {
        manager?.registerDefaultNetworkCallback(callback)
        manager != null
    }.getOrDefault(false)

    suspend fun pause(millis: Long) {
        withTimeoutOrNull(millis) { recovered.receive() }
    }

    override fun close() {
        if (registered) runCatching { manager?.unregisterNetworkCallback(callback) }
        recovered.close()
    }
}

internal object ChatRefresh {
    fun pause(elapsed: Long, offlineFailures: Int, failed: Boolean, quiet: Boolean, question: Boolean): Long =
        when {
            offlineFailures == 1 -> 350L
            offlineFailures > 1 || failed || question -> 5_000L
            quiet -> 5_000L
            else -> maxOf(200L, 2_000L - elapsed)
        }

    suspend fun poll(model: ZerusViewModel, target: Target, question: Boolean) {
        val manager = model.getApplication<android.app.Application>().getSystemService(ConnectivityManager::class.java)
        val network = ChatNetworkWakeup(manager)
        try {
            var started = SystemClock.elapsedRealtime()
            var failures = 0
            while (model.selected?.target == target) {
                model.awaitActivityRead()
                if (model.selected?.target != target) return
                failures = if (model.conversationReadOffline(target)) failures + 1 else 0
                val delay = pause(SystemClock.elapsedRealtime() - started, failures,
                    model.conversationReadFailure(target).isNotBlank(), model.quietConversation(target), question)
                network.pause(delay)
                if (model.selected?.target != target) return
                started = SystemClock.elapsedRealtime()
                model.refreshActivity()
            }
        } finally {
            network.close()
        }
    }
}
