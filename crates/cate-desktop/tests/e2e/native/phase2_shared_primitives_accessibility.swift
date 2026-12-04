import AppKit
import ApplicationServices
import Foundation

@main
enum SharedControlsProbe {
    struct Loading: Encodable {
        let label: String
        let enabled: Bool?
        let busy: Bool?
    }

    @MainActor
    static func main() async throws {
        _ = NSApplication.shared
        guard CommandLine.arguments.count == 2, let pid = Int32(CommandLine.arguments[1]),
              pid > 0, AXIsProcessTrusted() else {
            throw CocoaError(.fileReadNoPermission)
        }
        let app = AXUIElementCreateApplication(pid)
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(4))
        repeat {
            if let button = loadingButton(app, pid: pid) {
                let outcome = Loading(
                    label: "Saving", enabled: attribute(button, kAXEnabledAttribute) as? Bool,
                    busy: attribute(button, "AXBusy") as? Bool
                )
                print(String(decoding: try JSONEncoder().encode(outcome), as: UTF8.self))
                return
            }
            try await clock.sleep(for: .milliseconds(100))
        } while clock.now < deadline
        throw CocoaError(.fileNoSuchFile)
    }

    static func loadingButton(_ app: AXUIElement, pid: Int32) -> AXUIElement? {
        var pending = attribute(app, kAXWindowsAttribute) as? [AXUIElement] ?? []
        var seen = Set<AXUIElement>()
        while let element = pending.popLast(), seen.count < 64 {
            var owner: pid_t = 0
            guard seen.insert(element).inserted, AXUIElementGetPid(element, &owner) == .success,
                  owner == pid else { continue }
            if attribute(element, kAXRoleAttribute) as? String == kAXButtonRole,
               [kAXTitleAttribute, kAXDescriptionAttribute].contains(where: {
                   attribute(element, $0) as? String == "Saving"
               }) {
                return element
            }
            pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
        }
        return nil
    }

    static func attribute(_ element: AXUIElement, _ name: String) -> CFTypeRef? {
        var value: CFTypeRef?
        return AXUIElementCopyAttributeValue(element, name as CFString, &value) == .success ? value : nil
    }
}
