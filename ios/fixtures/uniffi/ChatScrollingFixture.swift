import UIKit

@MainActor
struct ChatScrollingFixture {
    let view: UIView
    let messages: UITableView

    private struct Failure: Error, CustomStringConvertible {
        let description: String
    }

    func verifyKeyboard(_ prompt: UITextView) async throws {
        let tail = latestRow
        let initial = view.keyboardLayoutGuide.layoutFrame.height
        try revealNewestRow(tail)
        try require(prompt.isEditable && prompt.becomeFirstResponder(), "focus the live Conversation composer")
        defer { prompt.resignFirstResponder() }
        try await wait("show the software keyboard in the live workspace") {
            prompt.isFirstResponder && view.keyboardLayoutGuide.layoutFrame.height > initial + 100
        }
        try await wait("keep the newest message end visible above the software keyboard") {
            rowEndIsVisible(tail, label: "Assistant, Fixture reply 18")
        }
    }

    func verifyIncoming(loadEarlier: () async throws -> Void, append: (Int) throws -> Void) async throws {
        let tail = latestRow
        try revealNewestRow(tail)
        var label = "Assistant, Fixture reply 18"
        for chunk in 1...3 {
            try append(chunk)
            label += "\n\nStream chunk \(chunk)."
            try await wait("follow incoming reply chunk \(chunk) to its visible end") {
                rowEndIsVisible(tail, label: label)
            }
        }

        while messages.numberOfRows(inSection: 0) < 36 {
            let loaded = messages.numberOfRows(inSection: 0)
            try await loadEarlier()
            try await wait("load an earlier page of the 36-message fixture") {
                messages.numberOfRows(inSection: 0) > loaded
            }
        }
        let older = IndexPath(row: 8, section: 0)
        messages.scrollToRow(at: older, at: .top, animated: false)
        messages.layoutIfNeeded()
        messages.setContentOffset(
            CGPoint(x: 0, y: messages.rectForRow(at: older).minY + 12), animated: false
        )
        messages.layoutIfNeeded()
        let anchorLabel = "User, Fixture prompt 05"
        revealInOuterScroll(near: messages.rectForRow(at: older).midY)
        view.layoutIfNeeded()
        try require(messages.indexPathsForVisibleRows?.map(\.row).min() == older.row
                    && rowEndIsVisible(older, label: anchorLabel),
                    "establish a partially visible older row before the incoming reply")
        let before = rowY(older)
        try append(4)
        try await wait("mount an incoming reply while retaining all 36 earlier rows") {
            messages.numberOfRows(inSection: 0) == 37
        }
        try await Task.sleep(for: .seconds(1))
        try require(rowEndIsVisible(older, label: anchorLabel) && abs(rowY(older) - before) <= 1,
                    "keep the same older message within one point after the incoming reply")

        let newest = latestRow
        messages.scrollToRow(at: newest, at: .bottom, animated: false)
        revealInOuterScroll(near: messages.rectForRow(at: newest).maxY - 3)
        try await wait("confirm the fourth chunk reached the same displayed conversation") {
            rowEndIsVisible(newest, label: "Assistant, Stream chunk 4.")
        }
    }

    private var latestRow: IndexPath {
        IndexPath(row: messages.numberOfRows(inSection: 0) - 1, section: 0)
    }

    private func revealNewestRow(_ row: IndexPath) throws {
        guard row.row >= 0 else { throw Failure(description: "find the loaded newest message") }
        messages.scrollToRow(at: row, at: .bottom, animated: false)
        revealInOuterScroll(near: messages.rectForRow(at: row).maxY - 3)
        try require(rowEndIsVisible(row, label: "Assistant, Fixture reply 18"),
                    "start at the visible end of the exact latest message")
    }

    private func revealInOuterScroll(near y: CGFloat) {
        var container = messages.superview
        while let ancestor = container {
            if let scroll = ancestor as? UIScrollView {
                let end = CGRect(x: messages.bounds.midX - 1, y: y - 2, width: 2, height: 4)
                scroll.scrollRectToVisible(messages.convert(end, to: scroll), animated: false)
                break
            }
            container = ancestor.superview
        }
    }

    private func rowEndIsVisible(_ row: IndexPath, label: String) -> Bool {
        view.layoutIfNeeded()
        guard let cell = messages.cellForRow(at: row), cell.accessibilityLabel == label,
              let content = cell.contentConfiguration as? UIListContentConfiguration,
              let text = content.secondaryText,
              let body = bodyLabel(in: cell.contentView, text: text),
              let window = view.window else {
            return false
        }
        let rect = body.textRect(forBounds: body.bounds, limitedToNumberOfLines: body.numberOfLines)
        guard !rect.isEmpty else { return false }
        let end = body.convert(CGPoint(x: rect.midX, y: rect.maxY - 3), to: window)
        var container: UIView? = body
        while let ancestor = container {
            if ancestor.isHidden || (ancestor.clipsToBounds && !ancestor.bounds.contains(window.convert(end, to: ancestor))) {
                return false
            }
            container = ancestor.superview
        }
        let keyboard = view.convert(view.keyboardLayoutGuide.layoutFrame, to: window)
        return window.bounds.contains(end) && !keyboard.contains(end)
    }

    private func bodyLabel(in container: UIView, text: String) -> UILabel? {
        if let label = container as? UILabel, label.text == text { return label }
        for child in container.subviews {
            if let label = bodyLabel(in: child, text: text) { return label }
        }
        return nil
    }

    private func rowY(_ row: IndexPath) -> CGFloat {
        messages.convert(messages.rectForRow(at: row), to: view).minY
    }

    private func wait(_ description: String, until condition: () -> Bool) async throws {
        let deadline = ContinuousClock.now.advanced(by: .seconds(6))
        while !condition() {
            try require(ContinuousClock.now < deadline, description)
            try await Task.sleep(for: .milliseconds(50))
        }
    }

    private func require(_ condition: Bool, _ description: String) throws {
        if !condition { throw Failure(description: description) }
    }
}
