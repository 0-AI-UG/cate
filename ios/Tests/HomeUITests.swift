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

    /// A bar hidden under an open screen comes back, with its back button and
    /// the swipe.
    @MainActor
    func testAHiddenBarComesBack() {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["--navigation-bar-fixture"]
        app.launch()
        let settings = app.buttons["Settings"]
        XCTAssertTrue(settings.waitForExistence(timeout: 20))
        let opened = app.navigationBars["Settings"]
        for round in 0..<2 {
            settings.tap()
            XCTAssertTrue(opened.waitForExistence(timeout: 5))
            app.buttons["Hide bar \(round)"].tap()
            XCTAssertTrue(app.buttons["Hide bar \(round + 1)"].waitForExistence(timeout: 5), "The bar was not hidden")
            XCTAssertTrue(opened.buttons.firstMatch.waitForExistence(timeout: 5), "The bar stayed hidden")
            keep(app, "Bar is back")
            if round == 0 {
                opened.buttons.firstMatch.tap()
            } else {
                app.coordinate(withNormalizedOffset: CGVector(dx: 0, dy: 0.5))
                    .press(forDuration: 0.05, thenDragTo: app.coordinate(withNormalizedOffset: CGVector(dx: 0.9, dy: 0.5)))
            }
            XCTAssertTrue(settings.waitForExistence(timeout: 5))
        }
    }

    /// Notifications open their agents with the bar, whatever the app showed
    /// before: launched by one, home after that, and another agent.
    @MainActor
    func testNotificationsOpenChatsWithTheirBar() {
        continueAfterFailure = false
        let app = XCUIApplication()
        let board = XCUIApplication(bundleIdentifier: "com.apple.springboard")
        app.launchArguments = ["--navigation-bar-fixture"]
        app.launch()
        app.buttons["Notify"].tap()
        let allow = board.alerts.buttons.element(boundBy: 1)
        if allow.waitForExistence(timeout: 3) { allow.tap() }
        app.terminate()
        for before in ["closed", "home", "chat"] {
            if before == "home" {
                app.navigationBars.buttons["BackButton"].tap()
                XCTAssertTrue(app.buttons["Connect a computer"].firstMatch.waitForExistence(timeout: 5))
            }
            XCUIDevice.shared.press(.home)
            let banner = board.descendants(matching: .any).matching(NSPredicate(format: "identifier CONTAINS 'NotificationShortLookView' AND label CONTAINS 'Needs input'")).firstMatch
            XCTAssertTrue(banner.waitForExistence(timeout: 30))
            banner.tap()
            XCTAssertTrue(app.wait(for: .runningForeground, timeout: 10))
            XCTAssertTrue(app.navigationBars.buttons["BackButton"].waitForExistence(timeout: 5), "No bar after a notification (\(before))")
            keep(app, "Notification, \(before)")
        }
    }

    @MainActor
    private func keep(_ app: XCUIApplication, _ name: String) {
        let attachment = XCTAttachment(screenshot: app.screenshot())
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
    }
}
