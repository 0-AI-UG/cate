// Run: swiftc ios/Cate/Core/CoreModels.swift ios/Cate/App/WorktreeColor.swift
//      ios/Tests/WorktreeColorTests.swift -o /tmp/cate-color-tests && /tmp/cate-color-tests
import SwiftUI

@main
enum WorktreeColorTests {
    static func main() {
        func tint(_ value: String) -> Color {
            Worktree(id: "primary", label: "main", color: value, isPrimary: true).tint
        }

        let opaque = Color(.sRGB, red: 17.0 / 255, green: 34.0 / 255, blue: 204.0 / 255)
        let translucent = Color(.sRGB, red: 17.0 / 255, green: 34.0 / 255, blue: 204.0 / 255, opacity: 136.0 / 255)
        precondition(tint("#1122CC") == opaque)
        precondition(tint("#12c") == opaque)
        precondition(tint("#1122CC88") == translucent)
        precondition(tint("#12c8") == translucent)
        precondition(tint("brightCyan") == .teal)
        for invalid in ["unknown", "1122CC", "#12345", "#ggg", "#+1122"] {
            precondition(tint(invalid) == .gray, "Expected gray for \(invalid)")
        }
        print("Worktree color tests passed")
    }
}
