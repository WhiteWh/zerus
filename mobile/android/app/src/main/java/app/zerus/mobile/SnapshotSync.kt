package app.zerus.mobile

import java.io.ByteArrayOutputStream
import java.nio.ByteBuffer
import java.security.MessageDigest
import java.util.zip.Inflater
import org.json.JSONObject

/** Called after verifying the envelope. Only complete frames enter the cache. */
internal class SnapshotSync {
    companion object {
        const val FIELD = "snapshot_sync_v1"
        const val LIMIT = 1024 * 1024
        private val hash = Regex("[0-9a-f]{64}")
    }

    private data class Key(val connection: String, val workspace: String, val head: String,
        val gateway: String, val route: String, val recipient: String, val machine: String)
    private data class Base(val digest: String, val bytes: ByteArray)
    private val bases = LinkedHashMap<Key, Base>()

    /** A cache miss withholds only this route until a fresh complete frame arrives. */
    fun decode(connection: String, header: WorkspaceHeader, machine: String, frame: JSONObject): ByteArray? {
        WorkspaceProtocol.exactFields(frame, setOf("machine_id", "base", "hash", "zlib"))
        require(WorkspaceProtocol.string(frame, "machine_id") == machine)
        WorkspaceProtocol.identifier(machine)
        val digest = WorkspaceProtocol.string(frame, "hash")
        require(hash.matches(digest))
        val key = Key(connection, header.workspaceId, header.membershipHead, header.gatewayId,
            header.routeId, header.recipientDeviceId, machine)
        val base = if (frame.isNull("base")) null else {
            val expected = WorkspaceProtocol.string(frame, "base")
            require(hash.matches(expected))
            synchronized(bases) { bases[key]?.takeIf { it.digest == expected } } ?: return null
        }
        val data = inflate(WorkspaceProtocol.decode(WorkspaceProtocol.string(frame, "zlib"), max = LIMIT))
        val bytes = if (base == null) data else applyPatch(base.bytes, data)
        val actual = MessageDigest.getInstance("SHA-256").digest(bytes).joinToString("") { "%02x".format(it) }
        require(actual == digest)
        if (base == null) synchronized(bases) {
            bases.remove(key)
            if (bases.size >= 16) bases.remove(bases.keys.first())
            bases[key] = Base(digest, bytes)
        }
        return bytes
    }

    private fun inflate(data: ByteArray): ByteArray {
        val inflater = Inflater()
        try {
            inflater.setInput(data)
            val out = ByteArrayOutputStream()
            val block = ByteArray(16384)
            while (!inflater.finished()) {
                val n = inflater.inflate(block)
                require((n > 0 || inflater.finished()) && n <= LIMIT - out.size())
                out.write(block, 0, n)
            }
            require(inflater.remaining == 0)
            return out.toByteArray()
        } finally {
            inflater.end()
        }
    }

    private fun applyPatch(base: ByteArray, patch: ByteArray): ByteArray {
        val input = ByteBuffer.wrap(patch)
        val out = ByteArrayOutputStream()
        var records = 0
        while (input.hasRemaining()) {
            require(input.remaining() >= 8 && ++records <= 16385)
            val offset = input.int
            val length = input.int
            require(length in 1..(LIMIT - out.size()))
            if (offset == -1) {
                require(length <= input.remaining())
                out.write(patch, input.position(), length)
                input.position(input.position() + length)
            } else {
                require(offset >= 0 && length <= base.size - offset)
                out.write(base, offset, length)
            }
        }
        return out.toByteArray()
    }
}
