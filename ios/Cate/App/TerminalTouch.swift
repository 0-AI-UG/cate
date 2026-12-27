// Touches on the terminal (TerminalInput.swift says what they mean). Mouse
// reports go through SwiftTerm's negotiated protocol and the terminal's byte
// stream. SwiftTerm's own taps are off: they spend the first one on the
// keyboard, never open a link by touch and hold each tap back for a second.

import SwiftTerm
import UIKit

final class TerminalTouch: NSObject, UIGestureRecognizerDelegate {
    private weak var viewport: TerminalViewport?
    private weak var terminal: CateTerminalView?
    /// The grid is shown at its fitted scale, so a swipe is the terminal's.
    var gridFits = true
    lazy var pan = UIPanGestureRecognizer(target: self, action: #selector(scroll(_:)))
    private lazy var tap = UITapGestureRecognizer(target: self, action: #selector(tapped(_:)))
    /// A tap beside the grid.
    private lazy var besideTap = UITapGestureRecognizer(target: self, action: #selector(tappedBeside))
    /// Ctrl and alt armed on the bar, which a click takes.
    var takeModifiers: (() -> (ctrl: Bool, alt: Bool))?

    init(viewport: TerminalViewport, terminal: CateTerminalView) {
        self.viewport = viewport
        self.terminal = terminal
        super.init()
        for case let other as UITapGestureRecognizer in terminal.gestureRecognizers ?? [] {
            other.isEnabled = false
        }
        pan.delegate = self
        pan.maximumNumberOfTouches = 1
        terminal.addGestureRecognizer(pan)
        terminal.addGestureRecognizer(tap)
        besideTap.delegate = self
        viewport.addGestureRecognizer(besideTap)
    }

    private var takesMouse: Bool {
        guard let terminal else { return false }
        return terminal.allowMouseReporting && terminal.getTerminal().mouseMode != .off
    }

    private var swipe: TerminalSwipe {
        .of(takesMouse: takesMouse, fullScreen: terminal?.getTerminal().isCurrentBufferAlternate == true)
    }

    private func cell(at point: CGPoint) -> TerminalCell? {
        guard let terminal else { return nil }
        let grid = terminal.getTerminal()
        return TerminalCell.at(point, scrolled: terminal.contentOffset.y, cell: terminal.cellSize, cols: grid.cols, rows: grid.rows)
    }

    func gestureRecognizer(_ gestureRecognizer: UIGestureRecognizer, shouldReceive touch: UITouch) -> Bool {
        gestureRecognizer !== besideTap || touch.view === viewport
    }

    func gestureRecognizerShouldBegin(_ gestureRecognizer: UIGestureRecognizer) -> Bool {
        guard gestureRecognizer === pan, let terminal else { return true }
        let translation = pan.translation(in: terminal)
        return gridFits && swipe != .view && !terminal.selectionActive && abs(translation.y) > abs(translation.x)
    }

    @objc private func tappedBeside() {
        _ = terminal?.becomeFirstResponder()
    }

    @objc private func tapped(_ gesture: UITapGestureRecognizer) {
        guard let terminal else { return }
        let point = gesture.location(in: terminal)
        guard let cell = cell(at: point) else { return }
        switch TerminalTap.of(selecting: terminal.selectionActive, link: terminal.link(at: cell), takesMouse: takesMouse) {
        case .clearSelection:
            terminal.selectNone()
        case .openLink(let link):
            terminal.terminalDelegate?.requestOpenLink(source: terminal, link: link, params: [:])
        case .click:
            click(cell, at: point)
        case .keyboard:
            _ = terminal.becomeFirstResponder()
        }
    }

    private func click(_ cell: TerminalCell, at point: CGPoint) {
        guard let view = terminal else { return }
        view.forgetTypedText()
        let held = takeModifiers?() ?? (ctrl: false, alt: false)
        let terminal = view.getTerminal()
        func send(release: Bool) {
            let flags = terminal.encodeButton(button: 0, release: release, shift: false, meta: held.alt, control: held.ctrl)
            terminal.sendEvent(buttonFlags: flags, x: cell.col, y: cell.row, pixelX: Int(point.x), pixelY: Int(point.y - view.contentOffset.y))
        }
        send(release: false)
        // X10 reports presses only.
        if terminal.mouseMode != .x10 { send(release: true) }
    }

    @objc private func scroll(_ gesture: UIPanGestureRecognizer) {
        guard let view = terminal else { return }
        let height = view.cellSize.height
        guard height > 0 else { return }
        let translation = gesture.translation(in: view)
        let lines = Int(translation.y / height)
        guard lines != 0 else { return }
        let terminal = view.getTerminal()
        let point = gesture.location(in: view)
        let count = min(abs(lines), 64)
        switch swipe {
        case .wheel:
            let cell = cell(at: point) ?? TerminalCell(col: 0, row: 0)
            let flags = terminal.encodeButton(button: lines > 0 ? 4 : 5, release: false, shift: false, meta: false, control: false)
            for _ in 0..<count {
                terminal.sendEvent(buttonFlags: flags, x: cell.col, y: cell.row, pixelX: Int(point.x), pixelY: Int(point.y - view.contentOffset.y))
            }
        case .arrows:
            view.forgetTypedText()
            let key: TerminalKey = lines > 0 ? .up : .down
            let bytes = key.bytes(applicationCursor: terminal.applicationCursor)
            for _ in 0..<count { view.send(bytes) }
        case .view:
            return
        }
        gesture.setTranslation(CGPoint(x: 0, y: translation.y - CGFloat(lines) * height), in: view)
    }
}

extension CateTerminalView {
    /// The address of the link in a cell of the visible screen: an OSC 8
    /// hyperlink's, else one written out, across the rows it wraps over.
    func link(at cell: TerminalCell) -> String? {
        let terminal = getTerminal()
        if let payload = terminal.getCharData(col: cell.col, row: cell.row)?.getPayload() as? String {
            return TerminalLinkText.uri(ofPayload: payload)
        }
        var first = cell.row
        while first > 0, terminal.getLine(row: first)?.isWrapped == true { first -= 1 }
        var last = cell.row
        while terminal.getLine(row: last + 1)?.isWrapped == true { last += 1 }
        var line = ""
        for row in first...last {
            for col in 0..<terminal.cols {
                let character = terminal.getCharacter(col: col, row: row) ?? " "
                line.append(character == "\0" ? " " : character)
            }
        }
        return TerminalLinkText.url(in: line, at: (cell.row - first) * terminal.cols + cell.col)
    }

    /// Makes the keyboard forget what was typed. The cursor has moved on, so
    /// a correction or dictation must not delete it to rewrite it.
    func forgetTypedText() {
        guard hasText else { return }
        markedTextRange = nil
        selectedTextRange = textRange(from: beginningOfDocument, to: endOfDocument)
        setMarkedText(nil, selectedRange: NSRange())
    }
}
