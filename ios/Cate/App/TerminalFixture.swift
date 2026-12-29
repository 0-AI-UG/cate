#if DEBUG
import SwiftUI

/// Simulator-only fixture of the production terminal view over a pretend
/// program. Launch with --terminal-fixture; no runtime or paired computer
/// needed. It shows what the view sent. With --terminal-held another computer
/// has it, said late (its Say held button), as over a slow connection. With --terminal-full too its program
/// fills the screen; with --terminal-motion it also brings the keyboard up and down by itself, for looking at. With --terminal-fit its
/// program takes the grid the view asks for and fills it, and the view gets its
/// full height only after a moment, as when it opens.
struct TerminalFixture: View {
    @State private var controller = TerminalController()
    @State private var program = FixtureProgram()
    @State private var opening = ProcessInfo.processInfo.arguments.contains("--terminal-fit")

    var body: some View {
        NavigationStack {
            TerminalPanelView.Content(workspaceId: "fixture", panelId: "fixture", doing: nil, controller: controller, host: program)
                .background(Color.black)
                .preferredColorScheme(.dark)
                .navigationTitle("Terminal")
                .safeAreaInset(edge: .top) { if opening { Color.clear.frame(height: 80) } }
                .task {
                    guard opening, (try? await Task.sleep(for: .seconds(1))) != nil else { return }
                    opening = false
                }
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
                    if ProcessInfo.processInfo.arguments.contains("--terminal-held") {
                        ToolbarItem(placement: .topBarTrailing) { Button("Say held") { program.sayHeld() } }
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

/// The ways the app shows and covers a terminal, over the production view:
/// opened from a canvas with its zoom, a chat pushed over it, a sheet, and a
/// dock panel kept behind another. Launch with --terminal-places. It says
/// whether the terminal takes the PTY for this screen.
struct TerminalPlacesFixture: View {
    @State private var controller = TerminalController()
    @State private var program = FixtureProgram()
    @State private var path: [String] = []
    @State private var behind = false
    @State private var sheet = false
    @Namespace private var zoom

    var body: some View {
        NavigationStack(path: $path) {
            Button("Open Terminal") { path.append("terminal") }
                .matchedTransitionSource(id: "terminal", in: zoom)
                .navigationTitle("Canvas")
                .navigationDestination(for: String.self) { place in
                    if place == "terminal" {
                        terminal.navigationTransition(.zoom(sourceID: "terminal", in: zoom))
                    } else {
                        Text("The chat").navigationTitle("Chat")
                    }
                }
        }
        .overlay(alignment: .bottom) {
            Text(program.taken ? "taken" : "free").accessibilityIdentifier("pty")
        }
    }

    private var terminal: some View {
        TerminalPanelView.Content(workspaceId: "fixture", panelId: "fixture", doing: nil, controller: controller, host: program)
            .environment(\.panelOnScreen, !behind)
            .navigationTitle("Terminal")
            .toolbar {
                Button("Chat") { path.append("chat") }
                Button("Dock") { behind.toggle() }
                Button("Sheet") { sheet = true }
            }
            .sheet(isPresented: $sheet) { Button("Done") { sheet = false } }
    }
}

@MainActor
@Observable
final class FixtureProgram: TerminalHost {
    var sent = ""
    /// As the core has it: open, looked at, and asked for a grid.
    var taken: Bool { open && looking && asked }
    private var open = false
    private var looking = true
    private var asked = false
    @ObservationIgnored private var events: ((TerminalEvent) -> Void)?

    func sayHeld() {
        events?(.held(by: TerminalHolder(name: "Studio", isPhone: false)))
        events?(.settled(true))
    }

    func write(_ text: String) {
        events?(.output(Data(text.utf8)))
    }

    func openTerminal(_ terminalId: String, workspaceId: String, panelId: String, events: @escaping (TerminalEvent) -> Void) {
        self.events = events
        open = true
        looking = true
        asked = false
        // An animation that repeats (the cursor's blink) keeps a UI test's
        // app from ever coming to rest.
        let motion = ProcessInfo.processInfo.arguments.contains("--terminal-motion")
        UIView.setAnimationsEnabled(motion)
        let full = motion || ProcessInfo.processInfo.arguments.contains("--terminal-full")
        // The app's own clipboard content pastes without the system asking.
        UIPasteboard.general.string = "echo hi"
        Task {
            events(.size(cols: 48, rows: full ? 40 : 30))
            if ProcessInfo.processInfo.arguments.contains("--terminal-held") {
                write("a line laid out for the desktop")
                return
            }
            events(.settled(true))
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

    func fitTerminal(_ terminalId: String, cols: Int, rows: Int) {
        asked = true
        guard ProcessInfo.processInfo.arguments.contains("--terminal-fit") else { return }
        events?(.size(cols: cols, rows: rows))
        write("\u{1b}[H\u{1b}[2J" + (1...rows).map { "\($0) of \(rows) rows" }.joined(separator: "\r\n"))
    }

    func showTerminal(_ terminalId: String, shown: Bool) { looking = shown }

    func takeTerminal(_ terminalId: String) { events?(.held(by: nil)) }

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
    func closeTerminal(_ terminalId: String) {
        events = nil
        open = false
    }
}
#endif
