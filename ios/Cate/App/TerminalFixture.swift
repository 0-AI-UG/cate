#if DEBUG
import SwiftUI

/// Simulator-only fixture of the production terminal view over a pretend
/// program. Launch with --terminal-fixture; no runtime or paired computer
/// needed. It shows what the view sent. With --terminal-full too its program
/// fills the screen; with --terminal-motion it also brings the keyboard up and down by itself, for looking at.
struct TerminalFixture: View {
    @State private var controller = TerminalController()
    @State private var program = FixtureProgram()

    var body: some View {
        NavigationStack {
            TerminalSurface(workspaceId: "fixture", panelId: "fixture", controller: controller, host: program)
                .background(Color.black)
                .preferredColorScheme(.dark)
                .navigationTitle("Terminal")
                .task {
                    while ProcessInfo.processInfo.arguments.contains("--terminal-motion") {
                        guard (try? await Task.sleep(for: .seconds(2))) != nil else { return }
                        controller.toggleKeyboard()
                    }
                }
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .topBarLeading) {
                        Button("Mouse") { program.write("\u{1b}[?1002h\u{1b}[?1006h") }
                    }
                    ToolbarItem(placement: .topBarLeading) {
                        Button("Pager") { program.write("\u{1b}[?1002l\u{1b}[?1049h\u{1b}[Hpager\r\n") }
                    }
                    ToolbarItem(placement: .topBarTrailing) {
                        Button("Held") { program.sent += controller.keyboardRemembers ? " held" : " forgot" }
                    }
                    ToolbarItem(placement: .topBarTrailing) {
                        Button("Clear") { program.sent = "" }
                    }
                }
                .safeAreaInset(edge: .top) {
                    Text(program.sent.isEmpty ? "nothing sent" : program.sent)
                        .font(.caption.monospaced())
                        .lineLimit(3)
                        .frame(maxWidth: .infinity, minHeight: 44)
                        .accessibilityIdentifier("sent")
                }
        }
    }
}

@MainActor
@Observable
final class FixtureProgram: TerminalHost {
    var sent = ""
    @ObservationIgnored private var events: ((TerminalEvent) -> Void)?

    func write(_ text: String) {
        events?(.output(Data(text.utf8)))
    }

    func openTerminal(_ terminalId: String, workspaceId: String, panelId: String, events: @escaping (TerminalEvent) -> Void) {
        self.events = events
        // An animation that repeats (the cursor's blink) keeps a UI test's
        // app from ever coming to rest.
        let motion = ProcessInfo.processInfo.arguments.contains("--terminal-motion")
        UIView.setAnimationsEnabled(motion)
        let full = motion || ProcessInfo.processInfo.arguments.contains("--terminal-full")
        // The app's own clipboard content pastes without the system asking.
        UIPasteboard.general.string = "echo hi"
        Task {
            events(.size(cols: 48, rows: full ? 40 : 30))
            write("https://cate.sh/docs\r\n")
            for line in 1...40 { write("line \(line) of the shell's scrollback\r\n") }
            write("\u{1b}[H\u{1b}[2J")
            if full {
                write((1...40).map { "\u{1b}[3\($0 % 6 + 1)m\($0)  a line of an agent's screen" }.joined(separator: "\r\n"))
                write("\u{1b}[0m\u{1b}[38;3H")
                return
            }
            write("https://cate.sh/docs\r\n\r\nTap a cell, type, or use the keys.\r\n| ~ / $ { } [ ]\r\n$ ")
        }
    }

    func fitTerminal(_ terminalId: String, cols: Int, rows: Int) {}

    func showTerminal(_ terminalId: String, shown: Bool) {}

    func takeTerminal(_ terminalId: String) {}

    func terminalInput(_ terminalId: String, _ data: String) {
        sent += data.unicodeScalars.map { scalar in
            switch scalar {
            case "\u{1b}": "ESC "
            case _ where scalar.value < 0x20 || scalar.value == 0x7f: "<\(scalar.value)>"
            default: String(scalar)
            }
        }.joined()
    }

    func openTerminalLink(_ terminalId: String, uri: String) { sent += "open \(uri)" }
    func closeTerminal(_ terminalId: String) { events = nil }
}
#endif
