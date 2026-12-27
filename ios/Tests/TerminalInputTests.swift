// Run: swiftc ios/Cate/App/TerminalInput.swift ios/Tests/TerminalInputTests.swift -o /tmp/cate-terminal-tests && /tmp/cate-terminal-tests
import Foundation

@main
enum TerminalInputTests {
    static func check(_ condition: Bool, _ name: String, line: Int = #line) {
        precondition(condition, "line \(line): \(name)")
    }

    static func main() {
        keys()
        modifiers()
        cells()
        taps()
        swipes()
        links()
        print("Terminal input tests passed")
    }

    static func bytes(_ key: TerminalKey, app: Bool = false, ctrl: Bool = false, alt: Bool = false) -> String {
        String(decoding: key.bytes(applicationCursor: app, ctrl: ctrl, alt: alt), as: UTF8.self)
    }

    static func keys() {
        check(bytes(.esc) == "\u{1b}", "esc")
        check(bytes(.tab) == "\t", "tab")
        check(bytes(.shiftTab) == "\u{1b}[Z", "shift tab")
        check(bytes(.enter) == "\r", "enter")
        check(bytes(.interrupt) == "\u{3}", "ctrl c")
        check(bytes(.up) == "\u{1b}[A" && bytes(.down) == "\u{1b}[B", "arrows")
        check(bytes(.right) == "\u{1b}[C" && bytes(.left) == "\u{1b}[D", "arrows")
        check(bytes(.up, app: true) == "\u{1b}OA", "application cursor")
        check(bytes(.home, app: true) == "\u{1b}OH" && bytes(.end) == "\u{1b}[F", "home and end")
        check(bytes(.pageUp) == "\u{1b}[5~" && bytes(.pageDown) == "\u{1b}[6~", "pages")
        check(bytes(.left, app: true, ctrl: true) == "\u{1b}[1;5D", "ctrl arrow")
        check(bytes(.right, alt: true) == "\u{1b}[1;3C", "alt arrow")
        check(bytes(.pageUp, ctrl: true) == "\u{1b}[5;5~", "ctrl page")
        check(bytes(.text("|")) == "|", "a symbol")
        check(bytes(.text("c"), ctrl: true) == "\u{3}", "ctrl letter")
        check(bytes(.text("\\"), ctrl: true) == "\u{1c}", "ctrl symbol")
        check(bytes(.text("$"), ctrl: true) == "$", "no control code")
        check(bytes(.text("b"), alt: true) == "\u{1b}b", "alt letter")
    }

    static func modifiers() {
        var sticky = StickyModifiers()
        sticky.ctrl = true
        let first = sticky.take()
        check(first.ctrl && !first.alt, "the next key takes ctrl")
        let second = sticky.take()
        check(!second.ctrl && !second.alt, "only the next key")
    }

    static func cells() {
        let cell = CGSize(width: 5, height: 10)
        func at(_ x: CGFloat, _ y: CGFloat, scrolled: CGFloat = 0) -> TerminalCell? {
            TerminalCell.at(CGPoint(x: x, y: y), scrolled: scrolled, cell: cell, cols: 80, rows: 24)
        }
        check(at(0, 0) == TerminalCell(col: 0, row: 0), "first cell")
        check(at(12, 25) == TerminalCell(col: 2, row: 2), "a cell")
        // Scrollback above the screen does not count.
        check(at(12, 1025, scrolled: 1000) == TerminalCell(col: 2, row: 2), "scrolled")
        check(at(400.3, 240.3) == TerminalCell(col: 79, row: 23), "the edge")
        check(at(500, 10) == nil && at(10, 300) == nil && at(-10, 10) == nil, "outside")
    }

    static func taps() {
        check(TerminalTap.of(selecting: false, link: nil, takesMouse: true) == .click, "mouse")
        check(TerminalTap.of(selecting: false, link: nil, takesMouse: false) == .keyboard, "keyboard")
        check(TerminalTap.of(selecting: false, link: "https://a.b", takesMouse: true) == .openLink("https://a.b"), "link")
        check(TerminalTap.of(selecting: true, link: "https://a.b", takesMouse: true) == .clearSelection, "selection")
    }

    static func swipes() {
        check(TerminalSwipe.of(takesMouse: true, fullScreen: false) == .wheel, "wheel")
        check(TerminalSwipe.of(takesMouse: true, fullScreen: true) == .wheel, "wheel full screen")
        check(TerminalSwipe.of(takesMouse: false, fullScreen: true) == .arrows, "less without mouse")
        check(TerminalSwipe.of(takesMouse: false, fullScreen: false) == .view, "scrollback")
    }

    static func links() {
        let line = "see (https://cate.sh/a_(b)), or http://x.y."
        check(TerminalLinkText.url(in: line, at: 8) == "https://cate.sh/a_(b)", "parentheses")
        check(TerminalLinkText.url(in: line, at: 35) == "http://x.y", "full stop")
        check(TerminalLinkText.url(in: line, at: 1) == nil, "plain text")
        check(TerminalLinkText.url(in: line, at: 27) == nil, "after the address")
        check(TerminalLinkText.uri(ofPayload: "id=1;file:///a;b") == "file:///a;b", "osc 8")
        check(TerminalLinkText.uri(ofPayload: ";") == nil, "osc 8 end")
    }
}
