// What touches and the input bar mean to the program in a terminal: the cell
// under a finger, what a tap or a swipe does, and the bytes a key sends. No
// UIKit, so it is tested on its own (ios/Tests/TerminalInputTests.swift).

import Foundation

enum TerminalKey: Equatable {
    case esc, tab, shiftTab, enter, interrupt
    case up, down, left, right, home, end, pageUp, pageDown
    case text(String)

    /// The key's bytes as xterm sends them. `applicationCursor` is the
    /// program's own choice for arrows, home and end.
    func bytes(applicationCursor: Bool, ctrl: Bool = false, alt: Bool = false) -> [UInt8] {
        let escape: UInt8 = 0x1b
        let modifier = 1 + (alt ? 2 : 0) + (ctrl ? 4 : 0)
        func csi(_ body: String) -> [UInt8] { [escape] + Array("[\(body)".utf8) }
        func cursor(_ final: String) -> [UInt8] {
            if modifier > 1 { return csi("1;\(modifier)\(final)") }
            return applicationCursor ? [escape] + Array("O\(final)".utf8) : csi(final)
        }
        func page(_ number: Int) -> [UInt8] {
            csi(modifier > 1 ? "\(number);\(modifier)~" : "\(number)~")
        }
        let meta: [UInt8] = alt ? [escape] : []
        switch self {
        case .esc: return meta + [escape]
        case .tab: return meta + [0x09]
        case .shiftTab: return meta + csi("Z")
        case .enter: return meta + [0x0d]
        case .interrupt: return [0x03]
        case .up: return cursor("A")
        case .down: return cursor("B")
        case .right: return cursor("C")
        case .left: return cursor("D")
        case .home: return cursor("H")
        case .end: return cursor("F")
        case .pageUp: return page(5)
        case .pageDown: return page(6)
        case .text(let text):
            if ctrl, let code = Self.control(text) { return meta + [code] }
            return meta + Array(text.utf8)
        }
    }

    /// The control code of a character that has one.
    private static func control(_ text: String) -> UInt8? {
        guard text.utf8.count == 1, let byte = text.utf8.first else { return nil }
        switch byte {
        case UInt8(ascii: "a")...UInt8(ascii: "z"): return byte - 0x60
        case UInt8(ascii: "@")...UInt8(ascii: "_"): return byte - 0x40
        case UInt8(ascii: " "): return 0
        case UInt8(ascii: "?"): return 0x7f
        default: return nil
        }
    }
}

/// Ctrl and alt on the bar: armed by a tap, taken by the next key.
struct StickyModifiers: Equatable {
    var ctrl = false
    var alt = false

    mutating func take() -> (ctrl: Bool, alt: Bool) {
        defer { self = StickyModifiers() }
        return (ctrl, alt)
    }
}

struct TerminalCell: Equatable {
    let col: Int
    let row: Int

    /// The cell of the visible screen under `point`, a point of the terminal's
    /// content that is scrolled by `scrolled`; nil outside the grid.
    static func at(_ point: CGPoint, scrolled: CGFloat, cell: CGSize, cols: Int, rows: Int) -> TerminalCell? {
        guard cell.width > 0, cell.height > 0 else { return nil }
        let col = Int((point.x / cell.width).rounded(.down))
        let row = Int(((point.y - scrolled) / cell.height).rounded(.down))
        // The view is half a point larger than its cells.
        guard col >= 0, row >= 0, col <= cols, row <= rows else { return nil }
        return TerminalCell(col: min(col, cols - 1), row: min(row, rows - 1))
    }
}

/// What a tap on the grid does.
enum TerminalTap: Equatable {
    case clearSelection
    case openLink(String)
    case click
    case keyboard

    static func of(selecting: Bool, link: String?, takesMouse: Bool) -> TerminalTap {
        if selecting { return .clearSelection }
        if let link { return .openLink(link) }
        return takesMouse ? .click : .keyboard
    }
}

/// What a one-finger swipe does.
enum TerminalSwipe: Equatable {
    /// Wheel reports to a program that takes the mouse.
    case wheel
    /// Arrow keys to a full-screen program that does not: its screen has no
    /// scrollback, as on the desktop.
    case arrows
    /// The view's own scrolling.
    case view

    static func of(takesMouse: Bool, fullScreen: Bool) -> TerminalSwipe {
        if takesMouse { return .wheel }
        return fullScreen ? .arrows : .view
    }
}

enum TerminalLinkText {
    /// The web address that covers character `index` of a line.
    static func url(in line: String, at index: Int) -> String? {
        let pattern = #/https?://[^\s"'<>`│┃|]+/#
        for match in line.matches(of: pattern) {
            var url = match.output
            while let last = url.last, ".,:;!?".contains(last) || unmatched(last, in: url) {
                url = url.dropLast()
            }
            let start = line.distance(from: line.startIndex, to: url.startIndex)
            if index >= start && index < start + url.count { return String(url) }
        }
        return nil
    }

    private static func unmatched(_ character: Character, in url: Substring) -> Bool {
        let open: Character
        switch character {
        case ")": open = "("
        case "]": open = "["
        case "}": open = "{"
        default: return false
        }
        return url.filter { $0 == character }.count > url.filter { $0 == open }.count
    }

    /// The address of an OSC 8 cell's payload, `params;uri`.
    static func uri(ofPayload payload: String) -> String? {
        guard let separator = payload.firstIndex(of: ";") else { return nil }
        let uri = payload[payload.index(after: separator)...]
        return uri.isEmpty ? nil : String(uri)
    }
}
