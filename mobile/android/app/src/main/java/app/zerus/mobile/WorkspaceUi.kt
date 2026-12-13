package app.zerus.mobile

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

/** Base the split on the window, including multi-window and foldables. Keep the
 * editor and the identity of the selected conversation intact on IME resize. */
internal fun catalogPaneWidth(width: Int, fontScale: Float): Int {
    val scale = fontScale.coerceIn(1f, 1.6f)
    val available = width - 64
    val minimum = (288 * scale).toInt()
    val maximum = available - (368 * scale).toInt()
    if (maximum < minimum) return 0
    return (available * .38f).toInt().coerceIn(minimum, minOf(maximum, (384 * scale).toInt()))
}

@Composable internal fun shortWindow(): Boolean {
    val size = androidx.compose.ui.platform.LocalWindowInfo.current.containerSize
    return with(androidx.compose.ui.platform.LocalDensity.current) { size.height.toDp() < 500.dp }
}

internal class ReadingPositions : LinkedHashMap<String, ConversationAnchor>(64, .75f, true) {
    override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, ConversationAnchor>?) = size > 64
}

internal val workspaceTabs = listOf(Triple(0, "Sessions", DesktopIcons.Sessions), Triple(1, "Projects", DesktopIcons.Projects),
    Triple(2, "Drafts", Icons.Default.EditNote), Triple(4, "Accounts", Icons.Default.AccountCircle),
    Triple(3, "Machines", DesktopIcons.Machines))

@Composable internal fun WorkspaceBottomBar(tab: Int, select: (Int) -> Unit) {
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val measurer = rememberTextMeasurer()
        val style = MaterialTheme.typography.labelMedium
        // Every tab shares one policy so a long name cannot shift an icon.
        val cell = (maxWidth - 16.dp) / workspaceTabs.size
        val available = with(androidx.compose.ui.platform.LocalDensity.current) { (cell - 4.dp).roundToPx() }
        val showLabels = workspaceTabs.all { (_, label, _) ->
            measurer.measure(label, style, maxLines = 1).size.width <= available
        }
        val barHeight = with(androidx.compose.ui.platform.LocalDensity.current) {
            if (showLabels) maxOf(68.dp, 50.dp + style.lineHeight.toDp()) else 56.dp
        }
        val background = MaterialTheme.colorScheme.surface
        NavigationBar(Modifier.background(background).windowInsetsPadding(NavigationBarDefaults.windowInsets)
            .height(barHeight),
            containerColor = background, windowInsets = WindowInsets(0)) {
            workspaceTabs.forEach { (id, label, icon) ->
                NavigationBarItem(selected = tab == id, onClick = { select(id) },
                    icon = { Icon(icon, if (showLabels) null else label) },
                    label = if (showLabels) {
                        { Text(label, style = style, maxLines = 1, softWrap = false) }
                    } else null)
            }
        }
    }
}

@Composable internal fun WorkspaceRail(tab: Int, select: (Int) -> Unit) {
    Column(Modifier.width(64.dp).fillMaxHeight().verticalScroll(rememberScrollState()).padding(vertical = 4.dp),
        horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(4.dp)) {
        workspaceTabs.forEach { (id, label, icon) ->
            val active = tab == id
            Surface(onClick = { select(id) }, shape = RoundedCornerShape(14.dp),
                color = if (active) MaterialTheme.colorScheme.primary.copy(.15f) else Color.Transparent,
                modifier = Modifier.size(48.dp).semantics { selected = active }) {
                Box(contentAlignment = Alignment.Center) {
                    Icon(icon, label, tint = if (active) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurfaceVariant)
                }
            }
        }
    }
}

@Composable internal fun ProjectSwitcher(model: ZerusViewModel, onDismiss: () -> Unit) {
    var query by remember { mutableStateOf("") }
    val projects = model.projects
    val visible = remember(query, projects) { projects.filter { it.name.contains(query.trim(), true) } }
    ZerusAlertDialog(onDismissRequest = onDismiss, title = { Text("Project") }, text = {
        Column {
            OutlinedTextField(query, { query = it }, singleLine = true, placeholder = { Text("Find project") },
                leadingIcon = { Icon(Icons.Default.Search, null) })
            LazyColumn(Modifier.heightIn(max = 360.dp)) {
                item { TextButton(onClick = { model.clearSessionScope(); onDismiss() }) { Text("All projects") } }
                items(visible, key = { it.key.key }) { project ->
                    ProjectShortcut(project, project.key == model.sessionProjectScope?.key) {
                        model.viewProjectSessions(project)
                        onDismiss()
                    }
                }
            }
        }
    }, confirmButton = { TextButton(onClick = onDismiss) { Text("Close") } })
}

@Composable private fun ProjectShortcut(project: ProjectSummary, selected: Boolean, onClick: () -> Unit) {
    val accent = remember(project.color) { runCatching { Color(android.graphics.Color.parseColor(project.color)) }.getOrNull() }
    Surface(onClick = onClick, color = Color.Transparent, shape = RoundedCornerShape(10.dp)) {
        Row(Modifier.fillMaxWidth().heightIn(min = 52.dp).padding(horizontal = 10.dp, vertical = 6.dp),
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            Box(Modifier.size(9.dp).background(accent ?: MaterialTheme.colorScheme.primary, CircleShape))
            Column(Modifier.weight(1f)) {
                Text(project.name, maxLines = 1, overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.titleSmall)
                Text(project.computers.values.joinToString(", ") + if (project.stale) " (saved)" else "",
                    style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
                    maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
            Icon(if (selected) Icons.Default.Check else Icons.Default.ChevronRight, null, Modifier.size(18.dp))
        }
    }
}

@Composable internal fun WorkspaceOverview(model: ZerusViewModel) {
    val projects = model.projects
    LazyColumn(Modifier.fillMaxSize(), contentPadding = PaddingValues(horizontal = 20.dp, vertical = 14.dp),
        verticalArrangement = Arrangement.spacedBy(4.dp)) {
        item {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text("Workspace", Modifier.weight(1f), fontSize = 21.sp, fontWeight = FontWeight.SemiBold)
                SyncButton(model)
            }
            Text("Select a session to see its activity here.", style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant)
            Spacer(Modifier.height(16.dp))
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text("Projects", Modifier.weight(1f), style = MaterialTheme.typography.titleMedium)
                if (model.sessionProjectScope != null) TextButton(onClick = { model.clearSessionScope() }) { Text("Show all") }
                else Text(projects.size.toString(), color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
            HorizontalDivider(Modifier.padding(top = 8.dp))
        }
        items(projects, key = { it.key.key }) { project ->
            ProjectShortcut(project, project.key == model.sessionProjectScope?.key) { model.viewProjectSessions(project) }
        }
    }
}

internal fun catalogStatus(state: CatalogRefreshState, visible: Boolean, online: Int, total: Int): String {
    val last = state.workspaces.mapNotNull { it.lastReceivedAt }.minOrNull()
    return when {
        visible && state.running -> state.workspaces.firstOrNull {
            it.stage in setOf(CatalogRefreshStage.Capabilities, CatalogRefreshStage.Reports, CatalogRefreshStage.Applying)
        }?.stage?.label ?: "Syncing"
        state.failures > 0 -> "Saved data"
        last == null -> "Waiting for relay"
        else -> "$online/$total online"
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable internal fun SyncButton(model: ZerusViewModel) {
    val state = model.catalogRefresh
    val machines = model.machines
    val online = machines.count { it.online && !it.lastKnown }
    var details by remember { mutableStateOf(false) }
    val label = if (model.demo) "Demo" else catalogStatus(state, model.catalogProgress, online, machines.size)
    val color = when {
        model.demo -> MaterialTheme.colorScheme.onSurfaceVariant
        state.failures > 0 || online == 0 -> MaterialTheme.colorScheme.secondary
        else -> MaterialTheme.colorScheme.primary
    }
    TextButton(onClick = { details = true }, contentPadding = PaddingValues(horizontal = 6.dp),
        modifier = Modifier.semantics { contentDescription = "Sync details, $label" }) {
        Box(Modifier.size(7.dp).background(color, CircleShape))
        Spacer(Modifier.width(6.dp))
        Text(label, color = color, style = MaterialTheme.typography.labelMedium, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
    if (details) {
        ObscureConversation()
        val now = rememberStatusNow()
        ModalBottomSheet(onDismissRequest = { details = false }, sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)) {
            LazyColumn(Modifier.fillMaxWidth(), contentPadding = PaddingValues(start = 20.dp, end = 20.dp, bottom = 24.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp)) {
                item {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Text("Workspace sync", Modifier.weight(1f), style = MaterialTheme.typography.titleLarge)
                        if (!model.demo) TextButton(onClick = { model.refresh(explicit = true) }, enabled = !model.catalogBusy) { Text("Sync now") }
                    }
                    Text(if (model.demo) "Preview data is stored on this phone." else
                        "The relay delivers machine reports. Open a session to check its messages directly.",
                        style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                }
                model.connections.forEach { connection ->
                    val report = state.workspaces.find { it.id == connection.id }
                    item {
                        HorizontalDivider(Modifier.padding(vertical = 8.dp))
                        Text(connection.displayName, style = MaterialTheme.typography.titleMedium)
                        val host = runCatching { java.net.URI(connection.endpoint).host }.getOrNull() ?: "Relay"
                        Text("$host / v${connection.protocolVersion}", style = MaterialTheme.typography.bodySmall)
                        Text(report?.stage?.label ?: "Waiting", color = if (report?.stage == CatalogRefreshStage.Current)
                            MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.secondary)
                        Text(report?.lastReceivedAt?.let { "Last received " + ConversationSyncStatus.age(now, (it * 1000).toLong()) }
                            ?: "No reports received since opening the app", style = MaterialTheme.typography.bodySmall)
                    }
                }
                items(machines) { machine ->
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Column(Modifier.weight(1f)) {
                            Text(machine.name, style = MaterialTheme.typography.titleSmall)
                            machine.lastSeenAt?.let { Text("Last seen " + ConversationSyncStatus.age(now, (it * 1000).toLong()),
                                color = MaterialTheme.colorScheme.onSurfaceVariant, style = MaterialTheme.typography.labelSmall) }
                        }
                        Text(when { machine.lastKnown -> "Saved"; machine.online -> "Online"; else -> "Offline" },
                            color = if (machine.online && !machine.lastKnown) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.secondary,
                            style = MaterialTheme.typography.labelMedium)
                    }
                }
            }
        }
    }
}
