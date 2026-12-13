package app.zerus.mobile

import android.content.Context
import androidx.compose.foundation.layout.*
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.ExpandMore
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.sp
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

object NotificationSettings {
    internal val deliveryLock = Any()
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    val state = MutableStateFlow(NotificationPreferences())
    suspend fun load(context: Context) = withContext(Dispatchers.IO) {
        synchronized(deliveryLock) { state.value = PrivateStore(context).notificationPreferences() }
    }
    fun masterChanged(context: Context, enabled: Boolean) {
        val store = PrivateStore(context)
        val old = store.notificationPreferences()
        val generation = nextGeneration(old.generation)
        val next = old.copy(master = enabled, generation = generation,
            inputEnabledAt = if (enabled && old.input) generation else old.inputEnabledAt,
            errorsEnabledAt = if (enabled && old.errors) generation else old.errorsEnabledAt,
            finishedEnabledAt = if (enabled && old.finished) generation else old.finishedEnabledAt,
            optionalEnabledAt = if (enabled && old.optional) generation else old.optionalEnabledAt)
        store.saveNotificationPreferences(next)
        state.value = next
        SessionNotifications.cancelDisabled(context, next)
        scope.launch { store.connections().forEach { SessionNotifications.enqueue(context, it.id) } }
    }
    fun set(context: Context, kind: SessionAlertKind, enabled: Boolean) = synchronized(deliveryLock) {
        val store = PrivateStore(context)
        val old = store.notificationPreferences()
        val generation = nextGeneration(old.generation)
        val next = when (kind) {
            SessionAlertKind.Input -> old.copy(input = enabled, inputEnabledAt = if (enabled && !old.input) generation else old.inputEnabledAt)
            SessionAlertKind.Error -> old.copy(errors = enabled, errorsEnabledAt = if (enabled && !old.errors) generation else old.errorsEnabledAt)
            SessionAlertKind.Finished -> old.copy(finished = enabled, finishedEnabledAt = if (enabled && !old.finished) generation else old.finishedEnabledAt)
            SessionAlertKind.Optional -> old.copy(optional = enabled, optionalEnabledAt = if (enabled && !old.optional) generation else old.optionalEnabledAt)
        }.copy(generation = generation)
        store.saveNotificationPreferences(next)
        state.value = next
        SessionNotifications.cancelDisabled(context, next)
        scope.launch { store.connections().forEach { SessionNotifications.enqueue(context, it.id) } }
    }
    private fun nextGeneration(value: Long) = if (value == Long.MAX_VALUE) 0 else value + 1
}

@Composable internal fun NotificationToggle(caption: String, checked: Boolean, enabled: Boolean = true,
    hint: String = "", onChange: (Boolean) -> Unit) {
    val colors = MaterialTheme.colorScheme
    val thumb by animateDpAsState(if (checked) 16.dp else 0.dp, label = "Notification switch")
    Row(Modifier.fillMaxWidth().heightIn(min = 48.dp)
        .toggleable(checked, enabled = enabled, role = Role.Switch, onValueChange = onChange)
        .padding(vertical = 5.dp), verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Column(Modifier.weight(1f)) {
            Text(caption, color = if (enabled) colors.onSurface else colors.onSurfaceVariant,
                style = MaterialTheme.typography.bodyMedium, fontSize = 13.sp, lineHeight = 17.sp)
            if (hint.isNotBlank()) Text(hint, color = colors.onSurfaceVariant, style = MaterialTheme.typography.bodySmall)
        }
        Box(Modifier.size(36.dp, 20.dp).alpha(if (enabled) 1f else .45f)
            .background(if (checked) colors.primary else colors.outline, CircleShape).padding(3.dp)) {
            Box(Modifier.offset(x = thumb).size(14.dp)
                .background(if (checked) colors.onPrimary else colors.onSurfaceVariant, CircleShape))
        }
    }
}

@Composable internal fun NotificationTypeSettings(master: Boolean) {
    val context = LocalContext.current.applicationContext
    val preferences by NotificationSettings.state.collectAsState()
    val scope = rememberCoroutineScope()
    var ready by remember { mutableStateOf(false) }
    var saving by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf(false) }
    LaunchedEffect(Unit) {
        try { NotificationSettings.load(context); ready = true }
        catch (_: Exception) { error = true }
    }
    val choices = listOf(Triple(SessionAlertKind.Input, "Input and approvals", preferences.input),
        Triple(SessionAlertKind.Optional, "Optional questions", preferences.optional),
        Triple(SessionAlertKind.Error, "Errors", preferences.errors),
        Triple(SessionAlertKind.Finished, "Turn finished", preferences.finished))
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val columns = if (maxWidth >= 328.dp * LocalDensity.current.fontScale.coerceAtLeast(1f)) 2 else 1
        Column {
            choices.chunked(columns).forEach { group ->
                Row(horizontalArrangement = Arrangement.spacedBy(16.dp)) {
                    group.forEach { (kind, caption, checked) ->
                        Box(Modifier.weight(1f)) {
                            NotificationToggle(caption, checked, enabled = master && ready && !saving) { value ->
                                if (saving) return@NotificationToggle
                                saving = true
                                scope.launch {
                                    try { withContext(Dispatchers.IO) { NotificationSettings.set(context, kind, value) }; error = false }
                                    catch (_: Exception) { error = true }
                                    finally { saving = false }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    if (error) Text("Notification choices could not be saved. Try again.", style = MaterialTheme.typography.bodySmall,
        color = MaterialTheme.colorScheme.error)
}

/** A gateway stores one delivery schedule shared by all computers in this workspace. */
@Composable internal fun MobileDeliverySettings(model: ZerusViewModel) {
    if (model.connections.isEmpty()) return
    HorizontalDivider(color = MaterialTheme.colorScheme.outline)
    model.connections.forEach { connection ->
        val gateway = model.mobileDeliveryGateway(connection.id)
        val action = model.mobileDeliveryAction(connection.id)
        val reason = model.mobileDeliveryReason(connection.id)
        val now = System.currentTimeMillis()
        val selected = MobileDelivery.shown(gateway?.mobileDelivery.orEmpty(), action, now)
        DeliveryChoice(connection.displayName.takeIf { model.connections.size > 1 }, selected, reason.isBlank(),
            MobileDelivery.status(gateway?.name.orEmpty(), gateway?.mobileDelivery.orEmpty(), action, reason, now),
            connection.id) { value -> model.setMobileDelivery(connection.id, value) }
    }
    if (model.mobileDeliveryError.isNotBlank()) Row(verticalAlignment = Alignment.CenterVertically) {
        Text(model.mobileDeliveryError, Modifier.weight(1f), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error)
        CompactAction("Dismiss") { model.dismissMobileDeliveryError() }
    }
}

@Composable internal fun DeliveryChoice(workspace: String?, selected: String, enabled: Boolean,
    status: String, identity: String, onChange: (String) -> Unit) {
    var expanded by remember(identity, enabled, selected) { mutableStateOf(false) }
    val colors = MaterialTheme.colorScheme
    Box(Modifier.fillMaxWidth()) {
        Row(Modifier.fillMaxWidth().heightIn(min = 48.dp).clickable(enabled = enabled, role = Role.Button) { expanded = true }
            .padding(vertical = 8.dp), horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f)) {
                Text(if (workspace == null) "Phone delivery" else "Phone delivery / " + workspace,
                    color = colors.onSurfaceVariant, style = MaterialTheme.typography.labelMedium)
                Text(MobileDelivery.label(selected).ifBlank { "Not reported" },
                    style = MaterialTheme.typography.bodyMedium, fontSize = 13.sp, lineHeight = 18.sp,
                    color = if (enabled) colors.primary else colors.onSurface)
                Text(status, style = MaterialTheme.typography.bodySmall, color = colors.onSurfaceVariant)
            }
            if (enabled) Icon(Icons.Default.ExpandMore, "Change phone delivery", tint = colors.primary)
        }
        DropdownMenu(expanded = expanded && enabled, onDismissRequest = { expanded = false },
            modifier = Modifier.selectableGroup()) {
            MobileDelivery.values.forEach { value ->
                val chosen = value == selected
                DropdownMenuItem(text = { Text(MobileDelivery.label(value), fontSize = 13.sp, lineHeight = 18.sp) },
                    modifier = Modifier.semantics { this.selected = chosen },
                    leadingIcon = { if (chosen) Icon(Icons.Default.Check, null, tint = colors.primary) else Spacer(Modifier.size(24.dp)) },
                    onClick = {
                        expanded = false
                        if (!chosen && enabled) onChange(value)
                    })
            }
        }
    }
}
