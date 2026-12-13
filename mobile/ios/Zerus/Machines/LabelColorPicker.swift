import SwiftUI
import UIKit
import ZerusKit

/// Editing presets do not affect the palette used to derive automatic colors.
private let labelSwatches = [
    "#ffcf33", "#ff9234", "#f85c63", "#e45dbf", "#a96bf5", "#6677ff",
    "#2b97ff", "#23c5dd", "#00aa7f", "#41c86b", "#a6cc38", "#8796aa",
    "#ffe598", "#ffbb82", "#fba2a3", "#f598d6", "#d0affc", "#abb0ff",
    "#92caff", "#80e3f2", "#84e5c4", "#95e6a1", "#d0ed86", "#ced5df",
]

private struct PickerHSV {
    var hue: CGFloat = 0
    var saturation: CGFloat = 0
    var brightness: CGFloat = 1

    var color: Color { Color(hue: hue, saturation: saturation, brightness: brightness) }
    var hex: String {
        let rgb = UIColor(hue: hue, saturation: saturation, brightness: brightness, alpha: 1)
        var r: CGFloat = 0, g: CGFloat = 0, b: CGFloat = 0
        rgb.getRed(&r, green: &g, blue: &b, alpha: nil)
        return String(format: "#%02x%02x%02x", Int((r * 255).rounded()), Int((g * 255).rounded()), Int((b * 255).rounded()))
    }

    mutating func read(_ hex: String) {
        guard hex != self.hex, let rgb = UInt32(hex.dropFirst(), radix: 16) else { return }
        let color = UIColor(red: CGFloat(rgb >> 16) / 255, green: CGFloat((rgb >> 8) & 255) / 255,
                            blue: CGFloat(rgb & 255) / 255, alpha: 1)
        var nextHue: CGFloat = 0
        color.getHue(&nextHue, saturation: &saturation, brightness: &brightness, alpha: nil)
        if saturation > 0 { hue = nextHue }
    }
}

struct LabelColorPicker: View {
    @Binding var value: String
    let automatic: String
    @State private var hsv = PickerHSV()

    private var parsed: String? { value.isEmpty ? automatic : try? MachineColors.checked(value) }
    private func unit(_ value: CGFloat) -> CGFloat { min(max(0, value), 1) }

    private func adjust(_ key: WritableKeyPath<PickerHSV, CGFloat>, _ amount: CGFloat) {
        hsv[keyPath: key] = unit(hsv[keyPath: key] + amount)
        value = hsv.hex
    }

    private var cursor: some View {
        Circle().fill(hsv.color).frame(width: 20, height: 20)
            .overlay(Circle().stroke(.white, lineWidth: 2)).shadow(radius: 2).allowsHitTesting(false)
    }

    private var plane: some View {
        GeometryReader { area in
            let pure = Color(hue: hsv.hue, saturation: 1, brightness: 1)
            LinearGradient(colors: [.white, pure], startPoint: .leading, endPoint: .trailing)
                .overlay(LinearGradient(colors: [.black.opacity(0), .black], startPoint: .top, endPoint: .bottom))
                .clipShape(RoundedRectangle(cornerRadius: 8))
                .overlay {
                    cursor.position(x: area.size.width * hsv.saturation, y: area.size.height * (1 - hsv.brightness))
                }
                .contentShape(Rectangle())
                .gesture(DragGesture(minimumDistance: 0).onChanged { event in
                    hsv.saturation = unit(event.location.x / max(1, area.size.width))
                    hsv.brightness = unit(1 - event.location.y / max(1, area.size.height))
                    value = hsv.hex
                })
        }
        .frame(height: 154)
        .accessibilityElement()
        .accessibilityLabel("Saturation and brightness")
        .accessibilityValue(hsv.hex)
        .accessibilityAction(named: "Increase saturation") { adjust(\.saturation, 0.05) }
        .accessibilityAction(named: "Decrease saturation") { adjust(\.saturation, -0.05) }
        .accessibilityAction(named: "Brighter") { adjust(\.brightness, 0.05) }
        .accessibilityAction(named: "Darker") { adjust(\.brightness, -0.05) }
    }

    private var hueStrip: some View {
        GeometryReader { area in
            let ramp = (0...6).map { Color(hue: Double($0) / 6, saturation: 1, brightness: 1) }
            ZStack {
                Capsule().fill(LinearGradient(colors: ramp, startPoint: .leading, endPoint: .trailing)).frame(height: 14)
                Circle().fill(Color(hue: hsv.hue, saturation: 1, brightness: 1)).frame(width: 20, height: 20)
                    .overlay(Circle().stroke(.white, lineWidth: 2)).shadow(radius: 1)
                    .position(x: area.size.width * hsv.hue, y: area.size.height / 2)
            }
            .frame(width: area.size.width, height: area.size.height)
            .contentShape(Rectangle())
            .gesture(DragGesture(minimumDistance: 0).onChanged { event in
                hsv.hue = unit(event.location.x / max(1, area.size.width))
                value = hsv.hex
            })
        }
        .frame(height: 44)
        .accessibilityElement()
        .accessibilityLabel("Hue")
        .accessibilityValue("\(Int((hsv.hue * 360).rounded()))°")
        .accessibilityAdjustableAction { direction in adjust(\.hue, direction == .increment ? 1 / 36 : -1 / 36) }
    }

    var body: some View {
        VStack(spacing: 6) {
            plane
            hueStrip
            LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 0), count: 6), spacing: 0) {
                ForEach(labelSwatches, id: \.self) { hex in
                    let selected = !value.isEmpty && parsed == hex
                    Button { value = hex } label: {
                        Circle().fill(Color(projectHex: hex) ?? .gray).frame(width: 30, height: 30)
                            .overlay { if selected { Image(systemName: "checkmark").bold().foregroundStyle(.black) } }
                            .frame(maxWidth: .infinity, minHeight: 44).contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel(hex)
                    .accessibilityAddTraits(selected ? .isSelected : [])
                }
            }
            HStack {
                RoundedRectangle(cornerRadius: 5).fill(hsv.color).frame(width: 26, height: 26)
                TextField("Hex", text: $value, prompt: Text(automatic))
                    .textInputAutocapitalization(.never).autocorrectionDisabled().keyboardType(.asciiCapable)
                    .font(.body.monospaced()).textFieldStyle(.roundedBorder)
                    .onChange(of: value) { _, text in
                        if text.count == 6, (try? MachineColors.checked("#" + text)) != nil { value = "#" + text }
                    }
                Button("Automatic") { value = "" }.buttonStyle(.bordered)
                    .tint(value.isEmpty ? Theme.mint : .secondary)
                    .accessibilityAddTraits(value.isEmpty ? .isSelected : [])
            }
            if parsed == nil { Text("Enter a color in #RRGGBB format.").font(.footnote).foregroundStyle(.red) }
        }
        .padding(.vertical, 8)
        .onChange(of: parsed, initial: true) { _, hex in if let hex { hsv.read(hex) } }
    }
}
