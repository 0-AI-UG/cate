import SwiftUI

extension Worktree {
    /// Palette keys use system colors; custom worktree colors use sRGB.
    var tint: Color {
        switch color {
        case "green": .green
        case "cyan": .cyan
        case "magenta": .pink
        case "yellow": .yellow
        case "brightGreen": .mint
        case "brightCyan": .teal
        case "brightMagenta": .purple
        case "brightYellow": .orange
        case "blue": .blue
        case "brightBlue": .indigo
        case "red", "brightRed": .red
        default: Self.hexTint(color) ?? .gray
        }
    }

    private static func hexTint(_ color: String) -> Color? {
        guard color.hasPrefix("#") else { return nil }
        let digits = color.dropFirst()
        let expanded: String
        switch digits.count {
        case 3, 4: expanded = String(digits.flatMap { [$0, $0] })
        case 6, 8: expanded = String(digits)
        default: return nil
        }
        guard expanded.allSatisfy(\.isHexDigit), let bits = UInt32(expanded, radix: 16) else { return nil }
        let rgba = expanded.count == 6 ? (bits << 8) | 0xff : bits
        return Color(.sRGB,
                     red: Double((rgba >> 24) & 0xff) / 255,
                     green: Double((rgba >> 16) & 0xff) / 255,
                     blue: Double((rgba >> 8) & 0xff) / 255,
                     opacity: Double(rgba & 0xff) / 255)
    }
}
