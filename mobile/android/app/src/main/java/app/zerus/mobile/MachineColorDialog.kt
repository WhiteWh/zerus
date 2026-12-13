package app.zerus.mobile

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp

/** The override belongs only to this phone's exact machine profile. */
@Composable internal fun MachineColorDialog(name: String, key: MachineKey, selected: String?, saving: Boolean,
    onSave: (String?) -> Unit, onDismiss: () -> Unit) {
    var draft by remember(key, selected) { mutableStateOf(selected.orEmpty()) }
    val choice = runCatching { MachineColors.checked(draft) }.getOrNull()
    val automatic = MachineColors.automatic(key)
    ZerusAlertDialog(onDismissRequest = { if (!saving) onDismiss() }, title = { Text("Machine label color") }, text = {
        Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            MachineLabel(name, colorHex = choice ?: automatic)
            LabelColorPicker(draft, automatic, !saving) { draft = it }
            Text("Saved only on this phone for this machine in this workspace. You can change it while offline.",
                style = MaterialTheme.typography.bodySmall)
        }
    }, confirmButton = {
        TextButton(onClick = { onSave(choice) }, enabled = !saving && (draft.isEmpty() || choice != null)) {
            Text(if (saving) "Saving…" else "Apply")
        }
    }, dismissButton = { TextButton(onClick = onDismiss, enabled = !saving) { Text("Cancel") } })
}
