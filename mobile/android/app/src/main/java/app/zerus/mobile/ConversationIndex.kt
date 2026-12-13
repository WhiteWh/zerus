package app.zerus.mobile

import org.json.JSONObject

/** Bounded encrypted navigation index. It carries no credentials or mutation capabilities. */
data class IndexedConversation(val target: Target, val title: String, val agent: String, val project: String,
    val preview: String, val computerName: String, val state: String, val archivedAt: Double = 0.0,
    val projectKey: ProjectKey? = null, val favorite: Boolean = false, val favoriteRevision: Long? = null,
    val reviewLater: Boolean = false, val muted: Boolean = false) {
    fun session(): Session = Session(target, title, agent, state, project, preview, 0, JSONObject().put("name",target.session)
        .put("run_id",target.run).put("conversation_id",target.conversation).put("state",state).put("archived_at",archivedAt)
        .put("archive_id",target.archiveId).put("last_known",true).put("session_id",target.sessionId)
        .put("favorite",favorite).put("favorite_revision",favoriteRevision)
        .put("review_later",reviewLater).put("saved_mute_badge",muted), projectKey)
}

/** Empty projects are part of the list too. A saved project has no launch folders. */
data class IndexedProject(val key: ProjectKey, val name: String, val color: String, val catalogued: Boolean) {
    fun encode(): JSONObject = JSONObject().put("connection",key.connectionId).put("swarm",key.swarmId)
        .put("id",key.id).put("name",name).put("color",color).put("catalogued",catalogued)
    companion object {
        const val limit = 1000
        fun capture(projects: List<ProjectSummary>) = projects.take(limit).map {
            IndexedProject(it.key, it.name.take(512), it.color.take(16), it.catalogued)
        }
        fun decode(raw: JSONObject) = IndexedProject(ProjectKey(raw.getString("connection"), raw.getString("swarm"),
            raw.getString("id")), raw.string("name").take(512), raw.string("color").take(16), raw.optBoolean("catalogued"))
        fun restore(saved: List<IndexedProject>, rows: List<IndexedConversation>): List<ProjectSummary> {
            val members = rows.groupBy { it.projectKey }
            return saved.distinctBy { it.key }.map {
                ProjectSummary(it.key, it.name, it.color, emptyList(),
                    members[it.key].orEmpty().associate { row -> row.target.computerId to row.computerName },
                    stale = true, catalogued = it.catalogued)
            }
        }
    }
}

object ConversationIndex {
    private const val limit = 1000
    fun capture(sessions: List<Session>, machines: List<Machine>): List<IndexedConversation> {
        val names = machines.associate { MachineKey(it.connectionId,it.id) to it.nativeName.take(512) }
        // Prefer starred rows over the tail, retaining catalog order without sorting the catalog.
        val stars = if (sessions.size <= limit) emptySet() else sessions.indices.asSequence()
            .filter { SessionFavorites.read(sessions[it])?.on == true }.take(limit).toSet()
        var spare = limit - stars.size
        return buildList {
            for ((i, session) in sessions.withIndex()) {
                if (size == limit) break
                if (i !in stars) { if (spare == 0) continue; spare-- }
                val star = SessionFavorites.read(session)
                add(IndexedConversation(session.target,session.title.take(512),session.agent.take(120),session.project.take(4096),
                    session.preview.take(1024), names[SessionFilters.machineKey(session.target)].orEmpty(),
                    session.raw.string("state").ifBlank { "running" },session.raw.optDouble("archived_at",0.0).takeIf { it.isFinite() } ?: 0.0,
                    session.projectKey, star?.on == true, star?.revision, session.raw.optBoolean("review_later"),
                    SessionNotificationPreferences.muted(session) || session.raw.optBoolean("last_known") && session.raw.optBoolean("saved_mute_badge")))
            }
        }
    }
    fun encode(row: IndexedConversation) = MessageCodec.targetJson(row.target).put("title",row.title).put("agent_name",row.agent)
        .put("project",row.project).put("preview",row.preview).put("computer_name",row.computerName).put("state",row.state)
        .put("archived_at",row.archivedAt).put("project_id",row.projectKey?.id).put("swarm",row.projectKey?.swarmId)
        .put("favorite",row.favorite).put("favorite_revision",row.favoriteRevision)
        .put("review_later",row.reviewLater).put("muted",row.muted)
    fun decode(row: JSONObject): IndexedConversation {
        val target = MessageCodec.target(row)
        val project = row.string("project_id").takeIf { it.isNotBlank() }?.let { ProjectKey(target.connectionId,row.string("swarm"),it) }
        return IndexedConversation(target,row.string("title").take(512),row.string("agent_name").take(120),row.string("project").take(4096),
            row.string("preview").take(1024),row.string("computer_name").take(512),row.string("state"),row.optDouble("archived_at",0.0).takeIf { it.isFinite() } ?: 0.0,
            project,row.optBoolean("favorite"),row.optLong("favorite_revision",-1).takeIf { it >= 0 },
            row.optBoolean("review_later"),row.optBoolean("muted"))
    }
}
