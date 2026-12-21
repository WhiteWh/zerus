package app.zerus.mobile

import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class SnapshotSyncTest {
    private val fixture = JSONObject(javaClass.getResourceAsStream("/snapshot-sync-v1.json")!!.bufferedReader().use { it.readText() })
    private val sync = SnapshotSync()
    private val header = WorkspaceHeader("workspace", "gateway", "phone", 1, 1, "gateway", "gateway",
        "request", "snapshot", "read", 300, 1, WorkspaceProtocol.encode(ByteArray(32)))
    private fun read(name: String, h: WorkspaceHeader = header) =
        sync.decode("connection", h, "machine", fixture.getJSONObject(name))
    private fun summary(name: String) = JSONObject(String(read(name)!!)).getJSONObject("snapshot")
        .getJSONArray("sessions").getJSONObject(30).getString("summary")

    @Test fun skippedFrameAndColdCacheKeepExactScope() {
        assertNull(read("delta1"))
        assertEquals("initial", summary("full"))
        assertEquals("changed 🐈", summary("delta1"))
        assertEquals("first", summary("delta0"))
        assertNull(read("delta1", header.copy(routeId = "other")))
        assertNull(read("delta1", header.copy(recipientDeviceId = "new")))
        assertNull(read("delta1", header.copy(membershipHead = WorkspaceProtocol.encode(ByteArray(32) { 1 }))))
        assertThrows(IllegalArgumentException::class.java) {
            sync.decode("connection", header, "different", fixture.getJSONObject("full"))
        }
        assertEquals("read", WorkspaceProtocol.operationClass("snapshot_base_v1"))
    }

    @Test fun malformedOrOversizedFramesCannotReplaceTheSource() {
        read("full")
        for (field in listOf("truncated", "outside", "zero", "literal", "overrun", "tooLong", "hash", "trailing")) {
            val packet = JSONObject(fixture.getJSONObject("delta1").toString())
            when (field) {
                "hash" -> packet.put("hash", "0".repeat(64))
                "trailing" -> packet.put("zlib", WorkspaceProtocol.encode(WorkspaceProtocol.decode(packet.getString("zlib")) + 0.toByte()))
                else -> packet.put("zlib", fixture.getString(field))
            }
            assertThrows(field, Exception::class.java) { sync.decode("connection", header, "machine", packet) }
        }
        assertEquals("changed 🐈", summary("delta1"))
    }
}
