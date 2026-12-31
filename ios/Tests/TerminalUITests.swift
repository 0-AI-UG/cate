import XCTest

/// Touches and keys on the production terminal view (--terminal-fixture).
final class TerminalUITests: XCTestCase {
    @MainActor
    private func launch(_ arguments: String...) -> XCUIApplication {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["--terminal-fixture"] + arguments
        app.launch()
        XCTAssertTrue(app.buttons["Escape"].waitForExistence(timeout: 15))
        return app
    }

    @MainActor
    private func expect(_ app: XCUIApplication, _ format: String, _ value: String) {
        let label = app.staticTexts["sent"]
        let wait = XCTNSPredicateExpectation(predicate: NSPredicate(format: "label \(format) %@", value), object: label)
        XCTAssertEqual(XCTWaiter.wait(for: [wait], timeout: 5), .completed, "sent: \(label.label)")
    }

    @MainActor
    private func expect(_ app: XCUIApplication, _ sent: String) {
        expect(app, "==", sent)
    }

    /// A cell of the fixture's 48 by 30 grid.
    @MainActor
    private func cell(_ app: XCUIApplication, col: Int, row: Int) -> XCUICoordinate {
        let grid = app.descendants(matching: .any)["terminal"].frame
        return app.coordinate(withNormalizedOffset: .zero).withOffset(CGVector(
            dx: grid.minX + (CGFloat(col) + 0.5) * grid.width / 48,
            dy: grid.minY + (CGFloat(row) + 0.5) * grid.height / 30
        ))
    }

    @MainActor
    func testATerminalInUseElsewhereShowsNothingOfItsScreenBeforeSayingSo() {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["--terminal-fixture", "--terminal-held"]
        app.launch()
        XCTAssertTrue(app.buttons["Escape"].waitForExistence(timeout: 15))
        // Transparent views are not in the accessibility tree.
        XCTAssertFalse(app.descendants(matching: .any)["terminal"].exists)
        XCTAssertFalse(app.buttons["Use here"].exists)
        app.buttons["Say held"].tap()
        XCTAssertTrue(app.buttons["Use here"].waitForExistence(timeout: 10))
        XCTAssertTrue(app.staticTexts["In use on Studio"].exists)
        app.buttons["Use here"].tap()
        XCTAssertTrue(app.buttons["Use here"].waitForNonExistence(timeout: 5))
        XCTAssertTrue(app.descendants(matching: .any)["terminal"].waitForExistence(timeout: 5))
    }

    /// Every way the app shows and covers a terminal (--terminal-places): it
    /// takes the PTY for this screen only while the person looks at it, so the
    /// desktop has it back under a chat and on the canvas.
    @MainActor
    func testOnlyATerminalInViewIsTakenForThisScreen() {
        continueAfterFailure = true
        let app = XCUIApplication()
        app.launchArguments = ["--terminal-places"]
        app.launch()
        func pty(_ state: String, _ when: String) {
            let label = app.staticTexts["pty"]
            let wait = XCTNSPredicateExpectation(predicate: NSPredicate(format: "label == %@", state), object: label)
            XCTAssertEqual(XCTWaiter.wait(for: [wait], timeout: 5), .completed, "\(when): \(label.label)")
        }
        XCTAssertTrue(app.buttons["Open Terminal"].waitForExistence(timeout: 15))
        pty("free", "on the canvas")
        app.buttons["Open Terminal"].tap()
        pty("taken", "in its terminal")
        app.buttons["Chat"].tap()
        XCTAssertTrue(app.staticTexts["The chat"].waitForExistence(timeout: 5))
        pty("free", "in the chat over it")
        app.navigationBars.buttons.firstMatch.tap()
        pty("taken", "back from the chat")
        app.buttons["Dock"].tap()
        pty("free", "behind another dock panel")
        app.buttons["Dock"].tap()
        pty("taken", "picked in the dock again")
        app.buttons["Sheet"].tap()
        XCTAssertTrue(app.buttons["Done"].waitForExistence(timeout: 5))
        app.buttons["Done"].tap()
        pty("taken", "after a sheet")
        app.navigationBars.buttons.firstMatch.tap()
        XCTAssertTrue(app.buttons["Open Terminal"].waitForExistence(timeout: 5))
        pty("free", "back on the canvas")
        app.buttons["Open Terminal"].tap()
        pty("taken", "in its terminal again")
        XCUIDevice.shared.press(.home)
        app.activate()
        pty("taken", "back in the app")
    }

    @MainActor
    func testATapReachesAProgramThatTakesTheMouseWithTheKeyboardHidden() {
        let app = launch()
        app.buttons["Mouse"].tap()
        cell(app, col: 10, row: 6).tap()
        expect(app, "ESC [<0;11;7MESC [<0;11;7m")
        XCTAssertFalse(app.keyboards.firstMatch.exists)
    }

    @MainActor
    func testATapBringsUpTheKeyboardWithoutAMouseAndTypingArrives() {
        let app = launch()
        cell(app, col: 10, row: 6).tap()
        XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 5))
        expect(app, "nothing sent")
        app.typeText("ls")
        expect(app, "ls")
    }

    /// The keys lie over the terminal, which keeps its size and place.
    @MainActor
    func testTheKeyboardComesAndGoesOverATerminalThatKeepsItsSize() {
        let app = launch()
        let grid = app.descendants(matching: .any)["terminal"]
        let before = grid.frame
        app.buttons["Show keyboard"].tap()
        XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 5))
        XCTAssertEqual(grid.frame.size, before.size)
        app.buttons["Hide keyboard"].tap()
        XCTAssertTrue(app.buttons["Show keyboard"].waitForExistence(timeout: 5))
        expectation(for: NSPredicate { _, _ in grid.frame == before }, evaluatedWith: nil)
        waitForExpectations(timeout: 5)
    }

    /// A program that fills the screen, as an agent does: its last line is
    /// never behind the keys, whichever of them are up.
    @MainActor
    func testTheLastLineRestsAboveTheKeys() {
        let app = launch("--terminal-full")
        let grid = app.descendants(matching: .any)["terminal"]
        let above = { (key: String) in
            self.expectation(for: NSPredicate { _, _ in
                let gap = app.buttons[key].frame.minY - grid.frame.maxY
                return gap >= 0 && gap < 20
            }, evaluatedWith: nil)
            self.waitForExpectations(timeout: 5)
        }
        above("Escape")
        app.buttons["More keys"].tap()
        above("Home")
        app.buttons["Fewer keys"].tap()
        app.buttons["Show keyboard"].tap()
        XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 5))
        above("Escape")
        app.typeText("ls")
        above("Escape")
        app.buttons["Hide keyboard"].tap()
        above("Escape")
    }

    /// The terminal may first be laid out in less than its height, as while it
    /// opens: it fills the rest once it has it.
    @MainActor
    func testTheTerminalFillsTheHeightItGetsAfterOpening() {
        let app = launch("--terminal-full", "--terminal-fit")
        let grid = app.descendants(matching: .any)["terminal"]
        let sent = app.staticTexts["sent"]
        expectation(for: NSPredicate { _, _ in
            let below = app.buttons["Escape"].frame.minY - grid.frame.maxY
            let above = grid.frame.minY - sent.frame.maxY
            return below >= 0 && below < 20 && above < 40
        }, evaluatedWith: nil)
        waitForExpectations(timeout: 8)
    }

    @MainActor
    func testATapBesideTheGridBringsUpTheKeyboard() {
        let app = launch()
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.72)).tap()
        XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 5))
    }

    @MainActor
    func testATapOnAWrittenAddressOpensIt() {
        let app = launch()
        cell(app, col: 4, row: 0).tap()
        expect(app, "open https://cate.sh/docs")
    }

    @MainActor
    func testTheBarSendsKeysAndCtrlHoldsForOneKey() {
        let app = launch()
        app.buttons["Escape"].tap()
        app.buttons["Shift Tab"].tap()
        app.buttons["Up"].tap()
        app.buttons["Enter"].tap()
        expect(app, "ESC ESC [ZESC [A<13>")
        app.buttons["Clear"].tap()
        app.buttons["Control"].tap()
        XCTAssertTrue(app.buttons["Control"].isSelected)
        app.buttons["Left"].tap()
        app.buttons["Left"].tap()
        expect(app, "ESC [1;5DESC [D")
        XCTAssertFalse(app.buttons["Control"].isSelected)
        app.buttons["Clear"].tap()
        app.buttons["Control"].tap()
        app.buttons["Show keyboard"].tap()
        app.typeText("rr")
        expect(app, "<18>r")
        XCTAssertFalse(app.buttons["Control"].isSelected)
    }

    @MainActor
    func testAHeldArrowRepeats() {
        let app = launch()
        app.buttons["Down"].press(forDuration: 1.5)
        expect(app, "BEGINSWITH", "ESC [BESC [BESC [B")
    }

    @MainActor
    func testRarelyUsedKeysAreOneTapAway() {
        let app = launch()
        XCTAssertFalse(app.buttons["Page up"].exists)
        app.buttons["More keys"].tap()
        app.buttons["Page up"].tap()
        app.buttons["|"].tap()
        expect(app, "ESC [5~|")
    }

    @MainActor
    func testASwipeScrollsAFullScreenProgram() {
        let app = launch()
        app.buttons["Pager"].tap()
        cell(app, col: 20, row: 8).press(forDuration: 0.05, thenDragTo: cell(app, col: 20, row: 4))
        expect(app, "BEGINSWITH", "ESC [BESC [B")
    }

    @MainActor
    func testALongPressStillSelectsAndCopies() {
        let app = launch()
        cell(app, col: 2, row: 2).press(forDuration: 1.2)
        let select = app.menuItems["Select"]
        XCTAssertTrue(select.waitForExistence(timeout: 5))
        select.tap()
        XCTAssertTrue(app.menuItems["Copy"].waitForExistence(timeout: 5))
    }

    @MainActor
    func testTheKeyboardForgetsWhatItTypedOnceTheCursorMoves() {
        let app = launch()
        app.buttons["Show keyboard"].tap()
        app.typeText("ls")
        app.buttons["Held"].tap()
        app.buttons["Left"].tap()
        app.buttons["Held"].tap()
        expect(app, "ls heldESC [D forgot")
    }

    @MainActor
    func testPasteSendsTheClipboard() {
        let app = launch()
        app.buttons["Paste"].tap()
        expect(app, "echo hi")
    }

    @MainActor
    func testATapStillHitsItsCellOnAZoomedGrid() {
        let app = launch()
        app.buttons["Mouse"].tap()
        app.descendants(matching: .any)["terminal"].pinch(withScale: 3, velocity: 3)
        cell(app, col: 24, row: 6).tap()
        expect(app, "ESC [<0;25;7MESC [<0;25;7m")
    }
}
