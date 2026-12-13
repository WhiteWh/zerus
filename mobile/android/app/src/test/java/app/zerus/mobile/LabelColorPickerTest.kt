package app.zerus.mobile

import org.junit.Assert.*
import org.junit.Test

class LabelColorPickerTest {
    @Test fun rgbAndPickerStayInSync() {
        assertEquals(24, labelSwatches.toSet().size)
        for (hex in labelSwatches + MachineColors.palette + listOf("#ffffff", "#000000", "#123456", "#ff00ff")) {
            assertEquals(hex, PickerHSV.from(hex).hex())
        }
        assertEquals("#00ffff", PickerHSV(180f, 1f, 1f).hex())
        assertEquals("#ff0000", PickerHSV(360f, 1f, 1f).hex())
        assertEquals(278f, PickerHSV.from("#808080", 278f).hue)
    }
}
