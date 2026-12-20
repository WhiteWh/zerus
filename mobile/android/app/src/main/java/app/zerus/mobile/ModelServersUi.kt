package app.zerus.mobile

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.Stop
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import java.text.DateFormat
import java.util.Date

private val Mint = Color(0xFF67E8CB)
private val Amber = Color(0xFFF2C94C)
private val Danger = Color(0xFFFF8A80)
private val CardColor = Color(0xFF1A2225)
private val Muted = Color(0xFF9AACB2)

/** WhiteWh fork: the model servers of one computer, while [ZerusViewModel.modelServersKey] is set. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable internal fun ModelServersSheet(model: ZerusViewModel) {
    val key = model.modelServersKey ?: return
    val name = model.machines.find { it.connectionId == key.connectionId && it.id == key.computerId }?.name.orEmpty()
    var stopping by remember(key) { mutableStateOf<Pair<String, ModelRow>?>(null) }
    var filter by remember(key) { mutableStateOf(false) }
    ModalBottomSheet(onDismissRequest = { model.closeModelServers() }, sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)) {
        Column(Modifier.fillMaxWidth().padding(horizontal = 16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Column(Modifier.weight(1f)) {
                    Text("Model servers", style = MaterialTheme.typography.titleLarge, fontWeight = FontWeight.SemiBold)
                    Text(name, color = Muted, style = MaterialTheme.typography.bodySmall)
                }
                if (model.modelServersLoading) CircularProgressIndicator(Modifier.size(20.dp), color = Mint, strokeWidth = 2.dp)
                IconButton(onClick = { model.refreshModelServers() }, enabled = !model.modelServersLoading) { Icon(Icons.Default.Refresh, "Refresh") }
            }
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text("Running only", Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium)
                Switch(filter, { filter = it })
            }
            if (model.modelServersError.isNotBlank()) Text(model.modelServersError, color = Danger, style = MaterialTheme.typography.bodySmall)
            if (model.modelServersCheckedAt > 0) Text("Checked at " + DateFormat.getTimeInstance(DateFormat.SHORT).format(Date(model.modelServersCheckedAt)),
                color = Muted, style = MaterialTheme.typography.bodySmall)
            else if (model.modelServersError.isBlank()) Text("Reading the servers…", color = Muted, style = MaterialTheme.typography.bodySmall)
        }
        LazyColumn(Modifier.fillMaxWidth().heightIn(max = 640.dp), contentPadding = PaddingValues(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            if (model.modelServersCheckedAt > 0 && model.modelServerRows.isEmpty()) item {
                Text("No model servers are configured on this computer. Add them in Zerus on the computer: Settings, Model servers.", color = Muted)
            }
            model.modelServerRows.forEach { server ->
                item(key = "server:" + server.name) {
                    Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        Text(server.name, style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
                        if (server.memory.isNotBlank()) Text(server.memory, color = Muted, style = MaterialTheme.typography.bodySmall)
                        if (server.error.isNotBlank()) Text(server.error, color = Danger, style = MaterialTheme.typography.bodySmall)
                        if (server.truncated) Text("Only the first models are shown.", color = Muted, style = MaterialTheme.typography.bodySmall)
                    }
                }
                val shown = server.models.filter { !filter || it.running || model.modelActions.containsKey("${server.name}/${it.name}") }
                items(shown, key = { "model:${server.name}/${it.name}" }) { row ->
                    ModelCard(model, server, row, onStop = { stopping = server.name to row })
                }
            }
        }
    }
    stopping?.let { (server, row) ->
        ZerusAlertDialog(onDismissRequest = { stopping = null }, title = { Text("Stop ${row.label}?") }, text = {
            Text("Zerus on the computer runs the stop command of $server for this model. The server may be shared: sessions and other people using this model lose it until it is started again.")
        }, confirmButton = {
            TextButton(onClick = { stopping = null; model.modelServerDown(server, row.name) }) { Text("Stop", color = Danger) }
        }, dismissButton = { TextButton(onClick = { stopping = null }) { Text("Cancel") } })
    }
}

@Composable private fun ModelCard(model: ZerusViewModel, server: ModelServerRow, row: ModelRow, onStop: () -> Unit) {
    val slot = "${server.name}/${row.name}"
    val busy = slot in model.modelServerBusy
    val action = model.modelActions[slot]
    Card(colors = CardDefaults.cardColors(containerColor = CardColor)) {
        Column(Modifier.fillMaxWidth().padding(12.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Column(Modifier.weight(1f)) {
                    Text(row.label, fontWeight = FontWeight.Medium, maxLines = 2, overflow = TextOverflow.Ellipsis)
                    Text(row.state.ifBlank { "unknown" }, color = if (row.running) Mint else Muted, style = MaterialTheme.typography.labelMedium)
                }
                if (busy) CircularProgressIndicator(Modifier.size(20.dp), color = Mint, strokeWidth = 2.dp)
                else if (row.running && row.canDown) OutlinedButton(onClick = onStop) {
                    Icon(Icons.Default.Stop, null, Modifier.size(18.dp)); Spacer(Modifier.width(4.dp)); Text("Down")
                } else if (!row.running && row.canUp) Button(onClick = { model.modelServerUp(server.name, row.name) }) {
                    Icon(Icons.Default.PlayArrow, null, Modifier.size(18.dp)); Spacer(Modifier.width(4.dp)); Text("Up")
                }
            }
            ModelServersProtocol.details(row).takeIf(String::isNotBlank)?.let { Text(it, color = Muted, style = MaterialTheme.typography.bodySmall) }
            if (row.useFor.isNotBlank()) Text(row.useFor, color = Muted, style = MaterialTheme.typography.bodySmall, maxLines = 3, overflow = TextOverflow.Ellipsis)
            action?.let {
                Text(it.message, style = MaterialTheme.typography.bodySmall,
                    color = when (it.status) { "failed", "refused" -> Danger; "running", "sending" -> Amber; else -> Mint })
            }
        }
    }
}
