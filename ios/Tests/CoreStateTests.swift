// Run: swiftc -parse-as-library ios/Cate/Core/CoreModels.swift ios/Cate/Core/CanvasModel.swift ios/Tests/CoreStateTests.swift -o /tmp/cate-state-tests && /tmp/cate-state-tests crates/cate-mobile/tests/golden/boot-state.json
// Also run by crates/cate-mobile/tests/boot.rs.

import Foundation
import SwiftUI

/// Theme.swift needs UIKit; these models only name its color parser.
extension Color {
    init?(hex: String) { nil }
}

@main
enum CoreStateTests {
    static func main() throws {
        let data = try Data(contentsOf: URL(fileURLWithPath: CommandLine.arguments[1]))
        let state = try JSONDecoder().decode(CoreState.self, from: data)
        precondition(state.clientId == "client")
        precondition(state.theme?.id == "graphite" && state.theme?.ansi.count == 16)
        precondition(state.contextModes.map(\.label) == ["Auto", "Next", "Always", "Off"])
        precondition(state.machines.isEmpty && state.workspaces.isEmpty && state.linkOpenTarget == "ask")
        print("core state tests passed")
    }
}
