package app.zerus.mobile

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Check
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.luminance
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import kotlin.math.roundToInt

// The editable palette is independent of the seven stable automatic machine colors.
internal val labelSwatches = listOf(
    "#ffcf33", "#ff9234", "#f85c63", "#e45dbf", "#a96bf5", "#6677ff",
    "#2b97ff", "#23c5dd", "#00aa7f", "#41c86b", "#a6cc38", "#8796aa",
    "#ffe598", "#ffbb82", "#fba2a3", "#f598d6", "#d0affc", "#abb0ff",
    "#92caff", "#80e3f2", "#84e5c4", "#95e6a1", "#d0ed86", "#ced5df",
)

internal data class PickerHSV(val hue: Float, val saturation: Float, val brightness: Float) {
    companion object {
        fun from(hex: String, previousHue: Float = 0f): PickerHSV {
            fun channel(at: Int) = hex.substring(at, at + 2).toInt(16) / 255f
            val r = channel(1)
            val g = channel(3)
            val b = channel(5)
            val max = maxOf(r, g, b)
            val delta = max - minOf(r, g, b)
            if (delta == 0f) return PickerHSV(previousHue, 0f, max)
            val sector = when (max) {
                r -> (g - b) / delta
                g -> 2 + (b - r) / delta
                else -> 4 + (r - g) / delta
            }
            return PickerHSV((sector * 60 + 360) % 360, delta / max, max)
        }
    }

    fun hex(): String {
        fun channel(n: Int): String {
            val k = (n + hue / 60) % 6
            val c = brightness * (1 - saturation * minOf(k, 4 - k, 1f).coerceAtLeast(0f))
            return (c * 255).roundToInt().toString(16).padStart(2, '0')
        }
        return "#" + channel(5) + channel(3) + channel(1)
    }
}

private fun Modifier.colorDrag(enabled: Boolean, change: (Float, Float) -> Unit): Modifier =
    pointerInput(enabled) {
        if (!enabled) return@pointerInput
        awaitEachGesture {
            val down = awaitFirstDown()
            fun sample(point: Offset) = change((point.x / size.width).coerceIn(0f, 1f), (point.y / size.height).coerceIn(0f, 1f))
            down.consume()
            sample(down.position)
            while (true) {
                val point = awaitPointerEvent().changes.firstOrNull { it.id == down.id } ?: break
                if (!point.pressed) break
                point.consume()
                sample(point.position)
            }
        }
    }

@Composable
internal fun LabelColorPicker(value: String, automatic: String, enabled: Boolean, onChange: (String) -> Unit) {
    val parsed = if (value.isEmpty()) automatic else runCatching { MachineColors.checked(value) }.getOrNull()
    var hsv by remember { mutableStateOf(PickerHSV.from(parsed ?: automatic)) }
    LaunchedEffect(parsed) {
        if (parsed != null && parsed != hsv.hex()) hsv = PickerHSV.from(parsed, hsv.hue)
    }
    val change by rememberUpdatedState(onChange)
    fun update(next: PickerHSV) { hsv = next; change(next.hex()) }
    val gradient = remember { Brush.horizontalGradient((0..6).map { Color.hsv(it * 60f, 1f, 1f) }) }
    val pure = Color.hsv(hsv.hue, 1f, 1f)
    val color = Color.hsv(hsv.hue, hsv.saturation, hsv.brightness)
    Canvas(Modifier.fillMaxWidth().height(144.dp).clip(RoundedCornerShape(8.dp))
        .colorDrag(enabled) { x, y -> update(hsv.copy(saturation = x, brightness = 1 - y)) }
        .semantics {
            contentDescription = "Saturation and brightness"
            stateDescription = hsv.hex()
            if (enabled) customActions = listOf(
                CustomAccessibilityAction("Increase saturation") { update(hsv.copy(saturation = (hsv.saturation + .05f).coerceAtMost(1f))); true },
                CustomAccessibilityAction("Decrease saturation") { update(hsv.copy(saturation = (hsv.saturation - .05f).coerceAtLeast(0f))); true },
                CustomAccessibilityAction("Brighter") { update(hsv.copy(brightness = (hsv.brightness + .05f).coerceAtMost(1f))); true },
                CustomAccessibilityAction("Darker") { update(hsv.copy(brightness = (hsv.brightness - .05f).coerceAtLeast(0f))); true }
            )
        }) {
        drawRect(Brush.horizontalGradient(listOf(Color.White, pure)))
        drawRect(Brush.verticalGradient(listOf(Color.Transparent, Color.Black)))
        val point = Offset(size.width * hsv.saturation, size.height * (1 - hsv.brightness))
        drawCircle(Color.Black, 10.dp.toPx(), point)
        drawCircle(Color.White, 9.dp.toPx(), point)
        drawCircle(color, 7.dp.toPx(), point)
    }
    Canvas(Modifier.fillMaxWidth().height(36.dp)
        .colorDrag(enabled) { x, _ -> update(hsv.copy(hue = x * 360)) }
        .semantics {
            contentDescription = "Hue"
            progressBarRangeInfo = ProgressBarRangeInfo(hsv.hue, 0f..360f)
            if (enabled) setProgress { update(hsv.copy(hue = it.coerceIn(0f, 360f))); true }
        }) {
        val radius = 10.dp.toPx()
        val point = Offset((size.width * hsv.hue / 360).coerceIn(radius, size.width - radius), center.y)
        drawRoundRect(gradient, topLeft = Offset(0f, center.y - 7.dp.toPx()),
            size = size.copy(height = 14.dp.toPx()), cornerRadius = androidx.compose.ui.geometry.CornerRadius(7.dp.toPx()))
        drawCircle(pure, radius, point)
        drawCircle(Color.White, radius, point, style = Stroke(2.dp.toPx()))
    }
    Column {
        labelSwatches.chunked(6).forEach { row ->
            Row(Modifier.fillMaxWidth()) {
                row.forEach { hex ->
                    val fill = Color(hex.drop(1).toLong(16) or 0xff000000)
                    val selected = parsed == hex && value.isNotEmpty()
                    Box(Modifier.weight(1f).height(44.dp).selectable(selected, enabled, Role.RadioButton) { onChange(hex) }
                        .semantics { contentDescription = hex }, contentAlignment = Alignment.Center) {
                        Box(Modifier.size(30.dp).background(fill, CircleShape), contentAlignment = Alignment.Center) {
                            if (selected) Icon(Icons.Default.Check, null, Modifier.size(18.dp), tint = if (fill.luminance() > .2f) Color.Black else Color.White)
                        }
                    }
                }
            }
        }
    }
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Box(Modifier.size(26.dp).background(color, RoundedCornerShape(5.dp)))
        OutlinedTextField(value, { text ->
            if (text.length <= 7) onChange(if (text.matches(Regex("[a-fA-F0-9]{6}"))) "#" + text else text)
        }, Modifier.weight(1f), singleLine = true, label = { Text("Hex") }, enabled = enabled,
            placeholder = { Text(automatic) }, keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Ascii), isError = parsed == null)
        FilterChip(selected = value.isEmpty(), enabled = enabled, onClick = { onChange("") }, label = { Text("Automatic") })
    }
    if (parsed == null) Text("Enter a color in #RRGGBB format.", color = MaterialTheme.colorScheme.error)
}
