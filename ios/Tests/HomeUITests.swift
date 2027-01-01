import XCTest

final class HomeUITests: XCTestCase {
    /// Home and the screens it opens share one bar: home lays its header over
    /// it, and every screen after home has its back button and swipe.
    @MainActor
    func testHomeSharesItsBarWithTheScreensItOpens() {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launch()
        let settings = app.buttons["Settings"]
        XCTAssertTrue(settings.waitForExistence(timeout: 20))
        XCTAssertTrue(app.navigationBars.firstMatch.exists, "Home hides the bar every screen shares")
        keep(app, "Home")

        app.buttons["Search"].tap()
        let field = app.textFields.firstMatch
        let focused = expectation(for: NSPredicate(format: "hasKeyboardFocus == true"), evaluatedWith: field)
        wait(for: [focused], timeout: 5)
        field.typeText("zzz")
        XCTAssertEqual(field.value as? String, "zzz")
        keep(app, "Search")
        app.buttons["Close search"].tap()
        XCTAssertTrue(settings.waitForExistence(timeout: 5))

        settings.tap()
        let opened = app.navigationBars["Settings"]
        XCTAssertTrue(opened.waitForExistence(timeout: 5))
        keep(app, "Settings")
        opened.buttons.firstMatch.tap()
        XCTAssertTrue(settings.waitForExistence(timeout: 5))

        settings.tap()
        XCTAssertTrue(opened.waitForExistence(timeout: 5))
        app.coordinate(withNormalizedOffset: CGVector(dx: 0, dy: 0.5))
            .press(forDuration: 0.05, thenDragTo: app.coordinate(withNormalizedOffset: CGVector(dx: 0.9, dy: 0.5)))
        XCTAssertTrue(settings.waitForExistence(timeout: 5), "The swipe did not go back")
        keep(app, "Home again")

        XCUIDevice.shared.orientation = .landscapeLeft
        sleep(1)
        keep(app, "Landscape")
        XCUIDevice.shared.orientation = .portrait
    }

    @MainActor
    private func keep(_ app: XCUIApplication, _ name: String) {
        let attachment = XCTAttachment(screenshot: app.screenshot())
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
    }
}
