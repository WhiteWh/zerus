package app.zerus.mobile

import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import java.util.UUID

class MobileWorkspaceTest {
    private val host = Machine("workspace", "machine", "Desk", true)
    private val project = ProjectSummary(ProjectKey(host.connectionId, "swarm", "project"), "Project", "#999999",
        emptyList(), mapOf(host.id to host.name))
    private fun row(index: Int, on: Boolean = false, revision: Long = 0): Session {
        val target = Target(host.id, "codex/p/$index", "r", "c$index", host.connectionId,
            sessionId = UUID.nameUUIDFromBytes("row$index".toByteArray()).toString())
        val raw = JSONObject().put("session_id", target.sessionId).put("name",target.session)
            .put("run_id",target.run).put("conversation_id",target.conversation).put("state","running")
            .put("favorite",on).put("favorite_revision",revision).put("phase","idle")
        return Session(target,"Session $index","codex","idle","Project","",0,raw,project.key)
    }

    @Test fun splitLeavesSpaceForTheComposerAndLargeFonts() {
        assertEquals(0, catalogPaneWidth(411, 1f))
        assertEquals(0, catalogPaneWidth(640, 1f))
        assertEquals(0, catalogPaneWidth(760, 1.4f))
        for (width in listOf(720, 780, 914, 1280)) {
            val pane = catalogPaneWidth(width, 1f)
            assertTrue(pane in 288..384)
            assertTrue(width - pane - 64 >= 368)
        }
        val lru = ReadingPositions()
        repeat(64) { lru[it.toString()] = ConversationAnchor("item",it,false) }
        assertNotNull(lru["0"])
        lru["next"] = ConversationAnchor("item",0,true)
        assertEquals(64,lru.size)
        assertFalse("1" in lru)
    }

    @Test fun favoritesScopeIncludesMachineSearchAndReadAll() {
        val first = row(1, true, 1)
        val rows = listOf(first, row(2), row(3,true,3).let { it.copy(target = it.target.copy(computerId = "other")) })
        fun list(text: String) = SessionListPresentation.prepare(rows, listOf(host, host.copy(id = "other")),
            listOf(project), setOf(MachineKey(host.connectionId,host.id)), text, project.key, SessionFilter.All,
            emptyList(), favoritesOnly = true)
        val result = list("")
        assertEquals(listOf(first), result.groups.single().sessions)
        assertEquals(1, result.favoriteCount)
        assertEquals(listOf(first.target), result.readAllTargets)
        assertTrue(list("Session 2").groups.isEmpty())
        assertEquals(1, result.machineCounts[MachineKey(host.connectionId,"other")])
    }

    @Test fun onlyAnExactReceiptUpdatesAStarAndLaterReportsWin() {
        val original = row(1)
        val payload = SessionFavorites.payload(original)
        assertEquals(5,payload.length())
        val action = SessionAction("request", original.target, SessionFavorites.operation, payload.toString())
        val result = JSONObject(payload.toString()).put("revision",1).put("applied",true).put("ok",true)
        result.remove("expected_revision")
        val receipt = JSONObject().put("request_id","request").put("state","completed").put("result",result)
        val confirmed = SessionActionPolicies.result(action,receipt)
        assertEquals("completed",confirmed.status)
        val persisted = MessageCodec.state(MessageCodec.stateJson(MessageState(sessionActions = listOf(confirmed))))
        val renamed = original.copy(target = original.target.copy(session = "codex/p/new"))
        val other = renamed.copy(target = renamed.target.copy(connectionId = "other"))
        val rows = SessionFavorites.merge(listOf(renamed,other,row(1,false,2)),emptyList(),persisted.sessionActions)
        assertEquals(listOf(true,false,false),rows.map { SessionFavorites.read(it)?.on })
        assertEquals(false,SessionFavorites.read(original)?.on)
        for (field in listOf("favorite","session_id","run_id","conversation_id","revision","applied")) {
            val bad = JSONObject(receipt.toString())
            bad.getJSONObject("result").put(field,"bad")
            assertEquals("uncertain",SessionActionPolicies.result(action,bad).status)
        }
        val stale = receipt.put("result",JSONObject().put("ok",false).put("error","conflict"))
        assertEquals("failed",SessionActionPolicies.result(action,stale).status)
    }

    @Test fun encryptedNavigationIndexKeepsStarsProjectsAndReviewWithoutCapabilities() {
        val last = row(1100,true,9)
        last.raw.put("token","never").put("review_later",true).put("allowed_actions","never")
        val empty = project.copy(key = project.key.copy(id = "empty"),name = "Empty")
        val saved = MessageState(conversationIndex = ConversationIndex.capture(List(1100) { row(it) } + last, listOf(host)),
            projectIndex = IndexedProject.capture(listOf(project,empty)))
        val encoded = MessageCodec.stateJson(saved)
        assertFalse(encoded.toString().contains("never"))
        val restored = MessageCodec.state(encoded)
        assertEquals(1000,restored.conversationIndex.size)
        val row = restored.conversationIndex.last().session()
        assertTrue(row.raw.optBoolean("last_known"))
        assertTrue(row.raw.optBoolean("review_later"))
        assertEquals(last.target,row.target)
        assertEquals(SessionFavorites.Star(true,9),SessionFavorites.read(row))
        val projects = IndexedProject.restore(restored.projectIndex,restored.conversationIndex)
        assertEquals(listOf(project.key,empty.key),projects.map { it.key })
        assertTrue(projects.all { it.stale && it.folders.isEmpty() })
        assertEquals(project.key,row.projectKey)
    }

    @Test fun quietSyncAndVisibleProgressHaveDifferentLabels() {
        val report = CatalogRefreshState().begin(1,listOf("a" to "Desk"))
        val done = report.finish(1,setOf("a"),1.0)
        val checking = done.begin(2,listOf("a" to "Desk")).stage(2,"a",CatalogRefreshStage.Reports)
        assertEquals("1/1 online",catalogStatus(checking,false,1,1))
        assertEquals("Reading machine reports",catalogStatus(checking,true,1,1))
        assertEquals("Saved data",catalogStatus(checking.finish(2,emptySet(),2.0),false,0,1))
    }
}
