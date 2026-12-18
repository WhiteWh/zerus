package app.zerus.mobile

import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import java.util.zip.DeflaterOutputStream
import java.io.ByteArrayOutputStream

class ChatSyncTest {
    private val connection = Connection("fixture", "Test", "https://relay.example.test", "synthetic", 2)
    private val target = Target("machine", "chat", "run", "conversation", connection.id, sessionId = "id")
    private val events = "e".repeat(64)
    private val providers = "c".repeat(64)
    @Test fun restoredActivityCanOnlySelectOneMatchingLiveParentInThePrivateIndex() {
        fun session(t: Target, archived: Double = 0.0) =
            IndexedConversation(t, "Chat", "codex", "", "", "Computer", "idle", archived).session()
        val saved = requireNotNull(ChatRestore.token(target))
        val chat = session(target)
        assertSame(chat, ChatRestore.resolve(saved, listOf(chat)))
        assertNull(ChatRestore.resolve(saved, listOf(chat, chat)))
        assertNull(ChatRestore.resolve(saved, listOf(session(target, 1.0))))
        for (different in listOf(target.copy(run = "other"), target.copy(conversation = "other"),
            target.copy(sessionId = "other"), target.copy(connectionId = "other"), target.copy(computerId = "other")))
            assertNull(ChatRestore.resolve(saved, listOf(session(different))))
        for (invalid in listOf(target.copy(archiveId = "archived"), target.copy(agentId = "child"),
            target.copy(run = ""), target.copy(conversation = ""))) assertNull(ChatRestore.token(invalid))
    }

    private fun row() = JSONObject("""{"name":"chat","session_id":"id","run_id":"run","conversation_id":"conversation","cursor":17}""")
    private fun receipt(result: JSONObject, revisions: Map<String,String>) = JSONObject().put("result", result)
        .put(ChatSync.FIELD, JSONObject().put("revisions", JSONObject(revisions)))
    private fun base() = ChatSync.Inspection(row().put("events",JSONArray("[1]")).put("provider_messages", JSONArray("[2]"))
        .put("current_read","old").put("allowed_actions", JSONArray("[1]")), mapOf("events" to events, "provider_messages" to providers))

    @Test fun onlyLiveV2ParentsSendHintsAndOnlyMatchingFramesSupplyTokens() {
        assertNull(ChatSync.request(connection.copy(protocolVersion = 1),target,base(),false))
        assertNull(ChatSync.request(connection,target.copy(connectionId = "other"),base(),false))
        assertNull(ChatSync.request(connection,target.copy(archiveId = "archive"),base(),false))
        assertNull(ChatSync.request(connection,target.copy(agentId = "agent"),base(),false))
        for (different in listOf(target.copy(run="new"), target.copy(conversation="new"), target.copy(sessionId="new"))) {
            assertEquals(0, ChatSync.request(connection,different,base(),false)!!.hint().getJSONObject("known").length())
        }
        val hint = ChatSync.request(connection,target,base(),true)!!.hint()
        assertTrue(hint.getBoolean("processes"))
        assertEquals(2, hint.getJSONObject("known").length())
    }

    @Test fun sameCursorCanReplaceAProviderReplyWithoutReusingAuthority() {
        val old = base()
        val sync = ChatSync.request(connection,target,old,false)!!
        val next = row().put("provider_messages",JSONArray("[3]")).put("pending_questions",JSONArray("[4]"))
        val result = sync.restore(receipt(next,mapOf("events" to events, "provider_messages" to "a".repeat(64))))
        assertSame(old.raw.get("events"), result.raw.get("events"))
        assertEquals("[3]",result.raw.getJSONArray("provider_messages").toString())
        assertEquals("[4]",result.raw.getJSONArray("pending_questions").toString())
        assertFalse(result.raw.has("current_read"))
        assertFalse(result.raw.has("allowed_actions"))
        val deleted = sync.restore(receipt(row(),mapOf("events" to events)))
        assertFalse(deleted.raw.has("provider_messages"))
        val full = sync.restore(JSONObject().put("result",row()))
        assertTrue(full.revisions.isEmpty())
        assertFalse(full.raw.has("events"))
    }

    @Test fun rejectUnboundReferencesAndFieldsOutsideTheMessageStreams() {
        val sync = ChatSync.request(connection,target,base(),false)!!
        for (invalid in listOf(receipt(row().put("conversation_id","new"),mapOf("events" to events)),
            receipt(row().put("session_id","other"),mapOf("events" to events)),
            receipt(row(),mapOf("events" to providers)),receipt(row(),mapOf("events" to "short")),
            receipt(row(),mapOf("current_read" to events)))) {
            assertTrue(runCatching { sync.restore(invalid) }.isFailure)
        }
        val empty = ChatSync.request(connection,target,null,false)!!
        assertTrue(runCatching { empty.restore(receipt(row(),mapOf("events" to events))) }.isFailure)
    }

    private fun compress(text: String): ByteArray = ByteArrayOutputStream().let { buffer ->
        DeflaterOutputStream(buffer).use { it.write(text.toByteArray()) }
        buffer.toByteArray()
    }

    @Test fun compressedReadsHaveAStrictExpandedLimitAndNoTrailingStream() {
        val sync = ChatSync.request(connection,target,base(),false)!!
        fun restore(bytes: ByteArray, result:JSONObject=JSONObject()): ChatSync.Inspection {
            val receipt = receipt(result,mapOf("events" to events))
            receipt.getJSONObject(ChatSync.FIELD).put("zlib", WorkspaceProtocol.encode(bytes))
            return sync.restore(receipt)
        }
        val encoded = compress(row().put("text","тест".repeat(3000)).toString())
        val ok = restore(encoded)
        assertEquals("тест".repeat(3000),ok.raw.getString("text"))
        assertEquals("[1]",ok.raw.getJSONArray("events").toString())
        for (bad in listOf(encoded.copyOf(encoded.size-1), encoded+encoded, compress(row().put("text","a".repeat(1 shl 20)).toString()))) {
            assertTrue(runCatching { restore(bad) }.isFailure)
        }
        assertTrue(runCatching { restore(encoded,row()) }.isFailure)
    }

    @Test fun quickFirstRetryAndQuietPollingPreserveActiveCadence() {
        assertEquals(350L,ChatRefresh.pause(120,1,true,false,false))
        assertEquals(5000L,ChatRefresh.pause(120,2,true,false,false))
        assertEquals(5000L,ChatRefresh.pause(120,0,false,true,false))
        assertEquals(5000L,ChatRefresh.pause(120,0,false,false,true))
        assertEquals(1880L,ChatRefresh.pause(120,0,false,false,false))
        assertEquals(200L,ChatRefresh.pause(8000,0,false,false,false))
    }
}
