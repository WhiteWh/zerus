package app.zerus.mobile

import org.json.JSONArray
import org.json.JSONObject
import org.junit.After
import org.junit.Assert.*
import org.junit.Before
import org.junit.Test
import java.io.File
import java.nio.file.Files
import java.nio.file.attribute.PosixFilePermission
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey

class ConversationCacheTest {
    private lateinit var temporary: File
    private lateinit var root: File
    private lateinit var key: SecretKey
    private lateinit var cache: EncryptedConversationFiles
    private var clock = 1_000_000L
    private val target = Target("computer", "session/name", "run", "conversation", "workspace")
    private fun raw(destination: Target = target, text: String = "Synthetic private history") = JSONObject()
        .put("name", destination.session).put("run_id", destination.run).put("conversation_id", destination.conversation)
        .also { if (destination.archiveId.isNotBlank()) it.put("archive_id", destination.archiveId).put("state", "archived") }
        .put("events", JSONArray().put(JSONObject().put("type", "UserPromptSubmit").put("seq", 1).put("at", 1).put("detail", text)))
    private fun engine(entries: Int = 20, bytes: Long = 20L * 1024 * 1024, rawBytes: Int = 1024 * 1024, ttl: Long = 7L * 86400 * 1000) =
        EncryptedConversationFiles(root, { key }, { clock }, entries, bytes, rawBytes, ttl)

    @Before fun setup() {
        temporary = Files.createTempDirectory("zerus-history-cache-test-").toFile()
        root = File(temporary, "cache")
        key = KeyGenerator.getInstance("AES").apply { init(256) }.generateKey()
        cache = engine()
    }
    @After fun cleanup() { temporary.deleteRecursively() }

    @Test fun startupDecryptsOnlyOneRecentEntryAndKeepsItsExactIdentity() {
        cache.write(target, raw())
        clock += 1000
        val next = target.copy(run = "other-run")
        cache.write(next, raw(next))
        var decryptions = 0
        val cold = EncryptedConversationFiles(root, { decryptions++; key }, { clock })
        assertNull(cold.recent(emptySet()))
        assertEquals(0, decryptions)
        assertEquals(next, cold.recent(setOf(target.connectionId))?.target)
        assertEquals(1, decryptions)
        assertNull(cold.getMemory(target))
        assertNotNull(cold.getMemory(next))
        assertEquals(raw().toString(), cold.read(target))
    }

    @Test fun startupCannotRestoreExpiredClearedOrDisconnectedData() {
        cache.write(target, raw())
        val cold = engine()
        val connected = setOf(target.connectionId)
        assertNull(cold.recent(setOf("other-workspace")))
        assertNull(cold.getMemory(target))
        cold.invalidate(target.connectionId)
        assertNull(cold.recent(connected))
        val clearing = engine()
        clearing.invalidate(null)
        assertNull(clearing.recent(connected))
        clock += 2000
        assertNull(engine(ttl = 1000).recent(connected))
    }

    @Test fun startupRejectsAFileWhoseEncryptedIdentityDoesNotMatchItsName() {
        cache.write(target, raw())
        val file = root.listFiles()!!.single()
        assertTrue(file.renameTo(File(root, "b".repeat(64) + ".bin")))
        assertNull(engine().recent(setOf(target.connectionId)))
    }

    @Test fun encryptedAtomicHistoryRestoresAfterRestartAndMemoryIsImmutable() {
        val history = raw(); cache.write(target, history)
        history.put("name", "changed")
        assertEquals(target.session, JSONObject(cache.getMemory(target)!!).getString("name"))
        val blob = root.listFiles()!!.single()
        assertFalse(String(blob.readBytes(), Charsets.ISO_8859_1).contains("Synthetic private history"))
        assertEquals(setOf(PosixFilePermission.OWNER_READ, PosixFilePermission.OWNER_WRITE), Files.getPosixFilePermissions(blob.toPath()))
        val reopened = engine()
        assertNull(reopened.getMemory(target))
        assertEquals(raw().toString(), reopened.read(target))
        assertEquals(raw().toString(), reopened.getMemory(target))
    }
    @Test fun workspaceComputerNameRunConversationAndArchiveNeverAlias() {
        cache.write(target, raw())
        listOf(target.copy(connectionId = "other"), target.copy(computerId = "other"), target.copy(session = "other"),
            target.copy(run = "other"), target.copy(conversation = "other"), target.copy(archiveId = "55555555-5555-4555-8555-555555555555")).forEach {
            assertNull(cache.getMemory(it)); assertNull(cache.read(it))
        }
        val archive = target.copy(archiveId = "55555555-5555-4555-8555-555555555555")
        cache.write(archive, raw(archive, "Archive"))
        assertNotEquals(cache.read(target), cache.read(archive))
    }
    @Test fun mismatchedReturnedIdentityIsNeverAdmitted() {
        listOf(raw().put("name", "other"), raw().put("run_id", "other"), raw().put("conversation_id", "other"),
            raw().put("archive_id", "other"), raw().put("state", "archived"), raw().removeField("name")).forEach {
            cache.write(target, it); assertNull(cache.getMemory(target))
        }
        assertFalse(root.exists())
    }
    @Test fun expiredAndFutureDatedEntriesAreIgnored() {
        cache = engine(ttl = 100)
        cache.write(target, raw()); clock += 101
        assertNull(cache.getMemory(target)); assertNull(engine(ttl = 100).read(target))
        assertEquals(0, root.listFiles()!!.size)
        cache.write(target, raw()); clock--
        assertNull(cache.getMemory(target)); assertNull(engine(ttl = 100).read(target))
    }
    @Test fun corruptTruncatedWrongKeyAndFileSwapNeverReturnHistory() {
        cache.write(target, raw()); val file = root.listFiles()!!.single(); val encrypted = file.readBytes()
        file.writeBytes(encrypted.copyOf(20)); assertNull(engine().read(target))
        cache.write(target, raw()); val bytes = file.readBytes(); bytes[bytes.lastIndex] = (bytes.last().toInt() xor 1).toByte()
        file.writeBytes(bytes); assertNull(engine().read(target))
        cache.write(target, raw())
        val wrong = KeyGenerator.getInstance("AES").generateKey()
        assertNull(EncryptedConversationFiles(root, { wrong }, { clock }).read(target))
        cache.write(target, raw())
        val second = target.copy(run = "second"); cache.write(second, raw(second))
        val other = root.listFiles()!!.single { it != file }; file.writeBytes(other.readBytes())
        assertNull(engine().read(target))
    }
    @Test fun entryAndByteBudgetsEvictOldestConfirmedFilesAndBoundMemory() {
        cache = engine(entries = 2)
        val second = target.copy(run = "second"); val third = target.copy(run = "third")
        cache.write(target, raw()); clock++; cache.write(second, raw(second)); clock++
        engine(entries = 2).read(target); clock++; cache.write(third, raw(third))
        assertEquals(2, root.listFiles()!!.size)
        assertNull(engine(entries = 2).read(target)); assertNull(cache.getMemory(target))
        cache.clear(); cache.invalidate(null)
        cache = engine(bytes = 1100)
        repeat(8) { index -> clock++; val destination = target.copy(run = "run-$index"); cache.write(destination, raw(destination)) }
        assertTrue(root.listFiles()!!.sumOf { it.length() } <= 1100)
        assertTrue(root.listFiles()!!.size < 8)
    }
    @Test fun utf8RawLimitAndOverBudgetObjectCannotPublish() {
        cache = engine(rawBytes = 1024)
        cache.write(target, raw(text = "λ".repeat(600)))
        assertNull(cache.getMemory(target)); assertFalse(root.exists())
        cache = engine(bytes = 100)
        cache.write(target, raw()); assertNull(cache.getMemory(target)); assertEquals(0, root.listFiles()!!.size)
    }
    @Test fun outOfDateWritesCannotReplaceNewerConfirmedHistoryEvenAfterRestart() {
        cache.write(target, raw(text = "Newer"), clock)
        clock += 10
        engine().write(target, raw(text = "Older"), clock - 11)
        assertTrue(engine().read(target)!!.contains("Newer"))
        cache.write(target, raw(text = "Newer still"), clock)
        cache.write(target, raw(text = "Older"), clock - 1)
        assertTrue(cache.getMemory(target)!!.contains("Newer still"))
    }
    @Test fun disconnectPurgesOnlyOwnWorkspaceAndInvalidatesPendingWrites() {
        val other = target.copy(connectionId = "another")
        cache.write(target, raw()); cache.write(other, raw(other))
        val pending = cache.generation(target.connectionId)
        cache.invalidate(target.connectionId); cache.purgeWorkspace(target.connectionId)
        cache.write(target, raw(), clock, pending)
        assertNull(cache.getMemory(target)); assertNull(engine().read(target))
        assertNotNull(engine().read(other))
        val old = cache.generation(other.connectionId)
        cache.invalidate(null); cache.clear(); cache.write(other, raw(other), clock, old)
        assertNull(cache.getMemory(other)); assertEquals(0, root.listFiles()!!.size)
    }
    @Test fun readAfterInvalidateBeforeQueuedPurgeCannotRestoreHistory() {
        cache.write(target, raw())
        cache.invalidate(target.connectionId)
        assertNull(cache.read(target)); assertNull(cache.getMemory(target))
        cache.write(target, raw(text = "Late network callback"))
        assertNull(cache.getMemory(target))
        cache.purgeWorkspace(target.connectionId)
        assertNull(engine().read(target))
    }
    @Test fun readAfterGlobalInvalidateBeforeQueuedClearCannotRestoreHistory() {
        cache.write(target, raw()); cache.invalidate(null)
        assertNull(cache.read(target)); assertNull(cache.getMemory(target))
        cache.write(target, raw(text = "Late callback during clear"))
        assertNull(cache.getMemory(target))
        cache.clear(); assertNull(engine().read(target))
    }
    @Test fun viewModelReplacementSharesInvalidationAndRejectsOldInstanceWritesAfterPurge() {
        val original = ConversationCacheEngines.get(root) { engine() }
        original.write(target, raw())
        val oldPending = original.generation(target.connectionId)
        val replacement = ConversationCacheEngines.get(File(root.parentFile, "./" + root.name)) { engine() }
        assertSame(original, replacement)
        replacement.invalidate(target.connectionId); replacement.purgeWorkspace(target.connectionId)
        original.write(target, raw(text = "Old instance late callback"), clock, oldPending)
        original.write(target, raw(text = "Old instance freshly captured generation"))
        assertNull(original.getMemory(target)); assertNull(replacement.read(target)); assertNull(engine().read(target))
    }
    @Test fun invalidationAfterAtomicRenameCannotResurrectMemoryForDisconnectOrClear() {
        listOf(false, true).forEach { globally ->
            lateinit var raced: EncryptedConversationFiles
            var invalidate = true
            raced = EncryptedConversationFiles(root, { key }, { clock }, syncDirectory = {
                if (invalidate) { invalidate = false; raced.invalidate(if (globally) null else target.connectionId) }
            })
            raced.write(target, raw())
            assertNull(raced.getMemory(target))
            if (globally) raced.clear() else raced.purgeWorkspace(target.connectionId)
            assertNull(engine().read(target))
        }
    }
    @Test fun symlinkObjectIsRejectedAndCrashPartIsRemoved() {
        cache.write(target, raw()); val file = root.listFiles()!!.single()
        val outside = File(temporary, "outside").apply { writeBytes(file.readBytes()) }
        file.delete(); Files.createSymbolicLink(file.toPath(), outside.toPath())
        assertNull(engine().read(target)); assertTrue(outside.exists())
        File(root, ".synthetic.part").writeText("unfinished")
        engine().read(target)
        assertEquals(0, root.listFiles()!!.size)
    }
    @Test fun repeatedCatalogChecksSkipAlreadyDurableFilesEvenAfterColdDiscovery() {
        var opens = 0
        val reopened = EncryptedConversationFiles(root, { opens++; Thread.sleep(10); key }, { clock })
        val catalog = (1..20).map { index ->
            val row = target.copy(sessionId = "durable-$index")
            cache.write(row, raw(row).put("session_id", row.sessionId))
            Session(row, row.session, "fixture", "idle", "", "", 0, JSONObject())
        }
        fun checkTime(): Long {
            val started = System.nanoTime()
            assertEquals(0, reopened.migrate(catalog))
            return (System.nanoTime() - started) / 1_000_000
        }
        val cold = checkTime()
        assertEquals(20, opens)
        val repeated = checkTime()
        println("Synthetic cache migration, 20 files at 10 ms per key access. Cold ${cold}ms, repeated ${repeated}ms")
        assertEquals(20, opens)
    }

    @Test fun warmReadDoesNotWaitBehindUnrelatedColdDiskMigration() {
        val first = target.copy(sessionId = "first")
        val second = target.copy(sessionId = "second")
        cache.write(first, raw(first).put("session_id", "first"), clock-100)
        cache.write(second, raw(second).put("session_id", "second"))
        val disk = java.util.concurrent.CountDownLatch(1)
        val release = java.util.concurrent.CountDownLatch(1)
        var block = false
        val reopened = EncryptedConversationFiles(root, {
            if (block) {
                disk.countDown()
                check(release.await(5, java.util.concurrent.TimeUnit.SECONDS))
            }
            key
        }, { clock })
        assertEquals(clock-100, reopened.readEntry(first)!!.observedAt)
        block = true
        val pool = java.util.concurrent.Executors.newFixedThreadPool(2)
        try {
            val migration = pool.submit<Int> { reopened.migrate(emptyList()) }
            assertTrue(disk.await(3, java.util.concurrent.TimeUnit.SECONDS))
            val warm = pool.submit<Long> { reopened.readEntry(first)!!.observedAt }
            assertEquals(clock-100, warm.get(2, java.util.concurrent.TimeUnit.SECONDS))
            release.countDown()
            assertEquals(0, migration.get(2, java.util.concurrent.TimeUnit.SECONDS))
        } finally {
            release.countDown()
            pool.shutdownNow()
        }
    }

    @Test fun legacyLabelKeyedHistoryMigratesToTheDurableSessionId() {
        val old = Target("computer", "old-name", "run", "conversation", "workspace")
        val history = JSONObject().put("name", "old-name").put("run_id", "run").put("conversation_id", "conversation")
            .put("session_id", "11111111-1111-4111-8111-111111111111")
            .put("events", JSONArray().put(JSONObject().put("type", "UserPromptSubmit").put("seq", 1).put("at", 1).put("detail", "kept")))
        cache.write(old, history)
        assertEquals(1, root.listFiles()!!.size)

        val catalog = listOf(Session(Target("computer", "new-name", "run", "conversation", "workspace", sessionId = "11111111-1111-4111-8111-111111111111"), "new-name", "claude", "active", "", "", 0, JSONObject()))
        assertEquals(1, cache.migrate(catalog))

        val renamed = Target("computer", "new-name", "run", "conversation", "workspace", sessionId = "11111111-1111-4111-8111-111111111111")
        val migrated = cache.read(renamed)
        assertNotNull(migrated)
        assertTrue(migrated!!.contains("kept"))
        assertNull(cache.read(old))
    }
    @Test fun declinedMigrationKeepsTheLegacyFile() {
        val old = Target("computer", "old-name", "run", "conversation", "workspace")
        // A raw record without session_id: the destination write declines its identity check.
        val history = JSONObject().put("name", "old-name").put("run_id", "run").put("conversation_id", "conversation")
            .put("events", JSONArray().put(JSONObject().put("type", "UserPromptSubmit").put("seq", 1).put("at", 1).put("detail", "kept")))
        cache.write(old, history)
        val catalog = listOf(Session(Target("computer", "new-name", "run", "conversation", "workspace", sessionId = "11111111-1111-4111-8111-111111111111"), "new-name", "claude", "active", "", "", 0, JSONObject()))
        assertEquals(0, cache.migrate(catalog))
        // The legacy file is kept on disk and still readable under the old label.
        assertNotNull(engine().read(old))
    }

    @Test fun coldRenameKeepsTheSameKeyCacheWhenOnlyTheLabelDiffers() {
        val old = Target("computer", "old-name", "run", "conversation", "workspace", sessionId = "11111111-1111-4111-8111-111111111111")
        val history = JSONObject().put("name", "old-name").put("run_id", "run").put("conversation_id", "conversation")
            .put("session_id", "11111111-1111-4111-8111-111111111111")
            .put("events", JSONArray().put(JSONObject().put("type", "UserPromptSubmit").put("seq", 1).put("at", 1).put("detail", "kept")))
        cache.write(old, history)
        val renamed = old.copy(session = "new-name")
        val reopened = engine()
        val read = reopened.read(renamed)
        assertNotNull(read)
        assertTrue(read!!.contains("kept"))
        assertEquals(1, root.listFiles()!!.size)
    }

    @Test fun declinedWriteKeepsTheSourceEvenWithAnOlderDestinationPresent() {
        val sid = "11111111-1111-4111-8111-111111111111"
        val destination = Target("computer", "new-name", "run", "conversation", "workspace", sessionId = sid)
        val destRaw = JSONObject().put("name", "new-name").put("run_id", "run").put("conversation_id", "conversation")
            .put("session_id", sid)
            .put("events", JSONArray().put(JSONObject().put("type", "UserPromptSubmit").put("seq", 1).put("at", 1).put("detail", "old-destination")))
        cache.write(destination, destRaw)
        clock += 10
        val old = Target("computer", "old-name", "run", "conversation", "workspace")
        val sourceRaw = JSONObject().put("name", "old-name").put("run_id", "run").put("conversation_id", "conversation")
            .put("events", JSONArray().put(JSONObject().put("type", "UserPromptSubmit").put("seq", 1).put("at", 1).put("detail", "source")))
        cache.write(old, sourceRaw)
        val catalog = listOf(Session(destination, "new-name", "claude", "active", "", "", 0, JSONObject()))
        assertEquals(0, cache.migrate(catalog))
        // The source survives: a fresh engine still reads it under the old label.
        assertNotNull(engine().read(old))
    }

    private fun JSONObject.removeField(name: String): JSONObject = apply { remove(name) }
}
