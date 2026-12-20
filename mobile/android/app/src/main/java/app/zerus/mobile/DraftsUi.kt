package app.zerus.mobile

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.DeleteOutline
import androidx.compose.material.icons.filled.OpenInNew
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

@Composable internal fun MobileSectionTitle(text: String, count: Int? = null, page: Boolean = false) {
    Row(Modifier.fillMaxWidth().padding(vertical = 4.dp), verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(text, style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.SemiBold,
            fontSize = if (page) 18.sp else 15.sp, lineHeight = if (page) 24.sp else 20.sp)
        if (count != null) Text(count.toString(), color = MaterialTheme.colorScheme.onSurfaceVariant,
            style = MaterialTheme.typography.labelMedium)
    }
}

@Composable internal fun CompactAction(text: String, enabled: Boolean = true, onClick: () -> Unit) {
    TextButton(onClick = onClick, enabled = enabled, contentPadding = PaddingValues(horizontal = 8.dp, vertical = 2.dp)) {
        Text(text, fontSize = 13.sp, lineHeight = 17.sp)
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable private fun SavedMessageRow(model: ZerusViewModel, target: Target, label: String, warning: Boolean,
    time: Long, text: String, files: List<Attachment>, session: Session?, error: String = "",
    removeLabel: String? = null, canRemove: Boolean = false, onRemove: () -> Unit = {},
    actions: @Composable () -> Unit = {}) {
    var expanded by rememberSaveable { mutableStateOf(false) }
    val colors = MaterialTheme.colorScheme
    val date = remember(time) { SimpleDateFormat("d MMM HH:mm", Locale.getDefault()).format(Date(time)) }
    val machine = model.machineName(target.connectionId, target.computerId)
    val details = listOf(machine, date).filter(String::isNotBlank).joinToString(" / ")
    Surface(color = colors.surface, shape = RoundedCornerShape(10.dp)) {
        Column(Modifier.fillMaxWidth().padding(start = 12.dp, end = 4.dp)) {
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f).padding(vertical = 7.dp)) {
                    Text(target.session, fontWeight = FontWeight.SemiBold, style = MaterialTheme.typography.titleSmall,
                        maxLines = 1, overflow = TextOverflow.Ellipsis)
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                        Text(label, color = if (warning) colors.secondary else colors.primary, style = MaterialTheme.typography.labelMedium)
                        Text(details, style = MaterialTheme.typography.bodySmall, color = colors.onSurfaceVariant,
                            maxLines = 1, overflow = TextOverflow.Ellipsis)
                    }
                }
                if (session != null) IconButton(onClick = { model.open(session) }) {
                    Icon(Icons.Default.OpenInNew, if (session.target == target) "Open conversation" else "Open current conversation",
                        modifier = Modifier.size(18.dp), tint = colors.primary)
                }
                if (removeLabel != null) IconButton(onClick = onRemove, enabled = canRemove,
                    colors = IconButtonDefaults.iconButtonColors(contentColor = colors.onSurfaceVariant)) {
                    Icon(Icons.Default.DeleteOutline, removeLabel, Modifier.size(20.dp))
                }
            }
            Column(Modifier.fillMaxWidth().clickable(onClickLabel = if (expanded) "Collapse details" else "Show details") {
                expanded = !expanded
            }.padding(end = 8.dp, bottom = 8.dp), verticalArrangement = Arrangement.spacedBy(3.dp)) {
                if (text.isNotBlank()) {
                    if (expanded) SelectionContainer { Text(text, style = MaterialTheme.typography.bodyMedium) }
                    else Text(text.take(512), style = MaterialTheme.typography.bodyMedium, maxLines = 2, overflow = TextOverflow.Ellipsis)
                }
                if (files.isNotEmpty()) {
                    if (expanded) AttachmentList(files.map(Attachment::displayed), target, model.attachments)
                    else Text(files.joinToString(", ") { it.name }, maxLines = 1, overflow = TextOverflow.Ellipsis,
                        color = colors.primary, style = MaterialTheme.typography.bodySmall)
                }
                if (error.isNotBlank()) Text(error, style = MaterialTheme.typography.bodySmall, color = colors.secondary,
                    maxLines = if (expanded) Int.MAX_VALUE else 1, overflow = TextOverflow.Ellipsis)
                if (expanded) SelectionContainer {
                    Text(target.session + "\nRun " + target.run, color = colors.onSurfaceVariant,
                        style = MaterialTheme.typography.bodySmall)
                }
            }
            FlowRow(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) { actions() }
        }
    }
}

@Composable internal fun DraftsScreen(model: ZerusViewModel, onReview: (Draft) -> Unit,
    onReviewOutgoing: (OutgoingMessage) -> Unit, onDiscard: (Draft) -> Unit) {
    val unsent = remember(model.drafts) {
        model.drafts.filter { (it.text.isNotBlank() || it.attachments.isNotEmpty() || it.answers.isNotBlank()) &&
            it.status !in listOf("submitted", "recorded") }.sortedByDescending { it.updatedAt }
    }
    val unresolved = remember(model.outgoing) { model.outgoing.filter { it.inDrafts }.sortedByDescending { it.createdAt } }
    val commands = remember(model.contextOperations) {
        model.contextOperations.filter { it.status in listOf("sending", "submitted", "uncertain", "failed") }.sortedByDescending { it.createdAt }
    }
    val actions = remember(model.sessionActions) {
        model.sessionActions.filter { it.status in listOf("sending", "uncertain", "failed") || it.needsProjectReview }.sortedByDescending { it.createdAt }
    }
    val voice = model.speech.draft != null || model.speech.outgoing.any { it.needsDraftReview }
    var reviewContext by remember { mutableStateOf<ContextOperation?>(null) }
    var removing by remember { mutableStateOf<OutgoingMessage?>(null) }
    val muted = MaterialTheme.colorScheme.onSurfaceVariant
    LazyColumn(Modifier.fillMaxSize(), contentPadding = PaddingValues(horizontal = 12.dp, vertical = 8.dp),
        verticalArrangement = Arrangement.spacedBy(6.dp)) {
        item("heading") {
            Column {
                MobileSectionTitle("Saved drafts", (unsent.size + unresolved.size).takeIf { it > 0 }, page = true)
                Text("Private to this phone", style = MaterialTheme.typography.bodySmall, color = muted)
            }
        }
        if (voice) item("voice") { VoiceSavedMessages(model) }
        if (model.actionResultNotice.isNotBlank()) item("notice") {
            Text(model.actionResultNotice, color = MaterialTheme.colorScheme.secondary, style = MaterialTheme.typography.bodySmall)
        }
        if (unresolved.isNotEmpty()) item("outbox") { MobileSectionTitle("Outgoing messages", unresolved.size) }
        items(unresolved, key = { "outgoing:" + it.requestId }) { message ->
            val busy = "outgoing:" + message.requestId in model.receiptFlights || "dismiss:" + message.requestId in model.receiptFlights
            SavedMessageRow(model, message.target, MessageDeliveryPresentation.label(message.status), true,
                (message.createdAt * 1000).toLong(), message.text, message.attachments, model.sessions.find { message.belongsTo(it.target) },
                error = if (message.deliveryDismissed) "" else message.error,
                removeLabel = when (message.status) {
                    "failed" -> "Delete local message"
                    "uncertain" -> "Remove from Drafts"
                    else -> null
                }, canRemove = model.canRemoveOutgoing(message), onRemove = { removing = message }) {
                if (message.status == "uncertain") CompactAction("Check delivery", !busy) { model.checkOutgoing(message) }
                if (message.status == "failed" || message.status == "uncertain")
                    CompactAction("Review", "dismiss:${message.requestId}" !in model.receiptFlights) { onReviewOutgoing(message) }
            }
        }
        if (unsent.isNotEmpty() && unresolved.isNotEmpty()) item("drafts-title") {
            MobileSectionTitle("Unsent drafts", unsent.size)
        }
        items(unsent, key = { "draft:" + it.key }) { draft ->
            val session = model.sessions.find { it.target == draft.target }
                ?: model.sessions.find { ContextPolicies.sameSessionRun(it.target, draft.target) }
            val label = if (draft.status == "editing") "Draft" else MessageDeliveryPresentation.label(draft.status)
            val editable = draft.status != "submitting" && draft.key !in model.receiptFlights &&
                !model.answerInFlight(draft) && !QuestionTracking.locked(draft)
            SavedMessageRow(model, draft.target, if (draft.questionId.isBlank()) label else "Answer " + label.lowercase(),
                draft.status != "editing", draft.updatedAt, draft.text.ifBlank { if (draft.answers.isBlank()) "" else "Saved question answer" },
                draft.attachments, session, removeLabel = "Discard draft", canRemove = editable, onRemove = { onDiscard(draft) }) {
                model.confirmedDraftAction(draft)?.let { action ->
                    CompactAction("Restore draft to confirmed session") { model.restoreDraftToConfirmedResult(draft, action) }
                }
                if (draft.detachedId.isNotBlank()) CompactAction("Restore") { model.restoreDetached(draft) }
                if (draft.status != "editing") CompactAction("Review", editable) { onReview(draft) }
            }
        }
        if (model.pickerDraft != null) item("picker") { PendingAttachmentSelection(model) }
        if (commands.isNotEmpty()) item("commands") { MobileSectionTitle("Context commands", commands.size) }
        items(commands, key = { "context:" + it.requestId }) { op ->
            val available = "context:" + op.requestId !in model.receiptFlights
            SavedMessageRow(model, op.target, contextOperationLabel(op.operation, op.status), true,
                op.createdAt, op.error.ifBlank { "This command is never repeated automatically." }, emptyList(),
                model.sessions.find { ContextPolicies.sameSessionRun(it.target, op.target) }) {
                if (op.status in listOf("submitted", "uncertain")) CompactAction("Check result",
                    available && model.connections.any { it.id == op.target.connectionId }) { model.checkContextOperation(op) }
                if (op.status in listOf("failed", "uncertain")) CompactAction("Review", available) { reviewContext = op }
            }
        }
        if (actions.isNotEmpty()) item("actions") { MobileSectionTitle("Native actions", actions.size) }
        items(actions, key = { "action:" + it.requestId }) { action -> SessionActionRecoveryCard(model, action) }
        if (unsent.isEmpty() && unresolved.isEmpty() && commands.isEmpty() && actions.isEmpty() && !voice && model.pickerDraft == null)
            item("empty") { Text("Your unsent messages will appear here.", color = muted,
                style = MaterialTheme.typography.bodyMedium, modifier = Modifier.padding(vertical = 20.dp)) }
    }
    reviewContext?.let { operation -> ContextOperationReview(model, operation, onDismiss = { reviewContext = null }) }
    removing?.let { message ->
        ObscureConversation()
        val rejected = message.status == "failed"
        val current = model.outgoing.singleOrNull { it.requestId == message.requestId }
        val allowed = current == message && model.canRemoveOutgoing(message)
        ZerusAlertDialog(onDismissRequest = { removing = null },
            title = { Text(if (rejected) "Delete local message?" else "Remove from Drafts?") },
            text = { Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(message.target.session, style = MaterialTheme.typography.titleSmall)
                Text(if (!allowed) "Delivery changed. Close this dialog and check the message again."
                    else if (rejected) "Delete this rejected message and its unshared attachments from this phone? Your current draft stays."
                    else "Delivery is unknown. This hides the message in Drafts and clears its warning. It may still arrive. The conversation keeps the original message and its delivery check.",
                    style = MaterialTheme.typography.bodyMedium)
                if (message.text.isNotBlank()) Text(message.text, maxLines = 2, overflow = TextOverflow.Ellipsis,
                    style = MaterialTheme.typography.bodySmall, color = muted)
            } },
            confirmButton = { TextButton(enabled = allowed, onClick = { model.removeOutgoing(message); removing = null }) {
                Text(if (rejected) "Delete" else "Remove", color = if (allowed) MaterialTheme.colorScheme.error else muted)
            } },
            dismissButton = { TextButton(onClick = { removing = null }) { Text("Cancel") } })
    }
}
