import XCTest

final class ChatScrollingUITests: XCTestCase {
    @MainActor
    func testIncomingTextDuringDragDoesNotShiftTheReader() throws {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["--chat-scroll-fixture"]
        app.launch()
        XCTAssertTrue(app.staticTexts["End of message 40."].waitForExistence(timeout: 15))
        app.swipeDown()
        app.swipeDown()
        // Track text that remains onscreen after this upward drag. A label
        // at the top may legitimately leave the collection's visible cells.
        let candidate = try XCTUnwrap(app.staticTexts.matching(NSPredicate(format: "label BEGINSWITH 'Paragraph '")).allElementsBoundByIndex.first {
            $0.isHittable && $0.frame.minY >= app.frame.height * 0.45
        })
        let reader = app.staticTexts.matching(NSPredicate(format: "label == %@", candidate.label)).firstMatch
        let before = reader.frame.minY
        app.buttons["Stream burst"].tap()
        let from = app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.65))
        let to = app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.35))
        from.press(forDuration: 0.1, thenDragTo: to, withVelocity: .slow, thenHoldForDuration: 0.5)
        XCTAssertEqual(reader.frame.minY - before, to.screenPoint.y - from.screenPoint.y, accuracy: 20,
                       "Incoming chunks changed the drag distance")
        let settled = reader.frame.minY
        RunLoop.current.run(until: Date().addingTimeInterval(1))
        XCTAssertEqual(reader.frame.minY, settled, accuracy: 1, "Queued chunks moved the reader after the gesture")
    }

    @MainActor
    func testEveryStepHasARowThatOpensInPlace() {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["--chat-scroll-fixture", "--chat-media-fixture"]
        app.launch()
        XCTAssertTrue(app.staticTexts["The header overlaps the list."].waitForExistence(timeout: 15))
        XCTAssertTrue(app.buttons.matching(NSPredicate(format: "label CONTAINS 'Start the dev server' AND value == 'running'")).firstMatch.exists)
        XCTAssertTrue(app.staticTexts["1 agent and 1 command running in background"].waitForExistence(timeout: 5))
        let step = app.buttons.matching(NSPredicate(format: "label CONTAINS 'Check part 11'")).firstMatch
        for _ in 0..<5 where !step.isHittable { app.swipeDown(velocity: .slow) }
        XCTAssertTrue(app.buttons.matching(NSPredicate(format: "label CONTAINS 'Check part 10'")).firstMatch.exists)
        XCTAssertFalse(app.buttons.matching(NSPredicate(format: "label CONTAINS '14 steps'")).firstMatch.exists)
        let attachment = XCTAttachment(screenshot: app.screenshot())
        attachment.lifetime = .keepAlways
        add(attachment)
        let row = step.frame.minY
        // It opens to its whole command and what came of it.
        step.tap()
        XCTAssertTrue(app.staticTexts["npm run check-11\nnpm run lint"].waitForExistence(timeout: 5))
        XCTAssertEqual(step.frame.minY, row, accuracy: 1, "Opening the step moved its row")
        step.tap()
        XCTAssertTrue(app.staticTexts["npm run check-11\nnpm run lint"].waitForNonExistence(timeout: 5))
        XCTAssertEqual(step.frame.minY, row, accuracy: 1, "Closing the step moved its row")
    }

    /// An edit opens to its lines.
    @MainActor
    func testAnEditShowsTheLinesItChanged() {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["--chat-scroll-fixture", "--chat-media-fixture"]
        app.launch()
        let edit = app.buttons.matching(NSPredicate(format: "label CONTAINS 'src/header.css' AND label CONTAINS '2 lines added, 1 lines removed'")).firstMatch
        XCTAssertTrue(edit.waitForExistence(timeout: 15))
        for _ in 0..<3 where !edit.isHittable { app.swipeDown(velocity: .slow) }
        XCTAssertFalse(app.staticTexts["+  top: 0;"].exists)
        edit.tap()
        XCTAssertTrue(app.staticTexts["+  top: 0;"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.staticTexts["-  position: absolute;"].exists)
    }

    @MainActor
    func testTappingAnImageShowsItLargeOverTheChat() {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["--chat-scroll-fixture", "--chat-media-fixture"]
        app.launch()
        let preview = app.buttons["Image"].firstMatch
        XCTAssertTrue(app.staticTexts["The header overlaps the list."].waitForExistence(timeout: 15))
        // Above the steps, so not drawn yet.
        for _ in 0..<8 where !(preview.exists && preview.isHittable) { app.swipeDown() }
        XCTAssertTrue(preview.isHittable)
        preview.tap()
        let large = app.images["chat-image"]
        XCTAssertTrue(large.waitForExistence(timeout: 5))
        XCTAssertEqual(large.frame.width, app.frame.width, accuracy: 1)
        XCTAssertTrue(app.buttons["Open on canvas"].isHittable)
        let attachment = XCTAttachment(screenshot: app.screenshot())
        attachment.lifetime = .keepAlways
        add(attachment)
        app.buttons["Close"].tap()
        XCTAssertTrue(large.waitForNonExistence(timeout: 5))
        XCTAssertTrue(preview.isHittable, "The chat did not stay where it was")
        // A drag down closes it too.
        preview.tap()
        XCTAssertTrue(large.waitForExistence(timeout: 5))
        large.swipeDown()
        XCTAssertTrue(large.waitForNonExistence(timeout: 5))
    }

    @MainActor
    func testAPermissionIsAnsweredInTheChatWithTheWholeCommandInView() {
        let app = XCUIApplication()
        app.launchArguments = ["--chat-scroll-fixture", "--chat-ask-fixture"]
        app.launch()
        let result = app.staticTexts["scroll-position-result"]
        for (button, said) in [("Allow", #"Answered {"kind":"allow"}"#), ("Deny", #"Answered {"kind":"deny"}"#), ("Always allow", #"Answered {"always":true,"kind":"allow"}"#)] {
            app.buttons["Ask permission"].tap()
            let request = app.staticTexts["ask-request"]
            XCTAssertTrue(request.waitForExistence(timeout: 10))
            XCTAssertTrue(request.label.hasSuffix("npm run build"))
            XCTAssertEqual(app.staticTexts["ask-always"].label, "Commands that start with git push, in this project")
            XCTAssertTrue(app.buttons[button].isHittable)
            app.buttons[button].tap()
            XCTAssertTrue(request.waitForNonExistence(timeout: 5))
            XCTAssertEqual(result.label, said)
        }
    }

    @MainActor
    func testAPlanIsStartedOrChangedInTheChat() {
        let app = XCUIApplication()
        app.launchArguments = ["--chat-scroll-fixture", "--chat-ask-fixture"]
        app.launch()
        let result = app.staticTexts["scroll-position-result"]
        app.buttons["Ask plan"].tap()
        XCTAssertTrue(app.buttons["Start"].waitForExistence(timeout: 10))
        XCTAssertFalse(app.buttons["Change plan"].isEnabled)
        app.buttons["Start"].tap()
        XCTAssertTrue(app.buttons["Start"].waitForNonExistence(timeout: 5))
        XCTAssertEqual(result.label, #"Answered {"kind":"allow"}"#)
        app.buttons["Ask plan"].tap()
        let change = app.descendants(matching: .any).matching(NSPredicate(format: "placeholderValue == 'What to change'")).firstMatch
        XCTAssertTrue(change.waitForExistence(timeout: 5))
        change.tap()
        change.typeText("Green")
        XCTAssertFalse(app.buttons["Start"].isEnabled)
        app.buttons["Change plan"].tap()
        XCTAssertTrue(change.waitForNonExistence(timeout: 5))
        XCTAssertEqual(result.label, #"Answered {"kind":"revise","text":"Green"}"#)
    }

    @MainActor
    func testQuestionsAreAnsweredTogetherInTheChat() {
        let app = XCUIApplication()
        app.launchArguments = ["--chat-scroll-fixture", "--chat-ask-fixture"]
        app.launch()
        // A narrow phone has no room for it beside the others.
        XCTAssertTrue(app.buttons["Ask permission"].waitForExistence(timeout: 15))
        if !app.buttons["Ask questions"].exists { app.buttons["More"].tap() }
        app.buttons["Ask questions"].tap()
        let send = app.buttons["Answer"]
        XCTAssertTrue(send.waitForExistence(timeout: 10))
        app.buttons["Red"].tap()
        XCTAssertFalse(send.isEnabled)
        app.buttons["Bath"].tap()
        app.buttons["Hall"].tap()
        XCTAssertTrue(send.isEnabled)
        // Own words take the place of the one option.
        let own = app.descendants(matching: .any).matching(NSPredicate(format: "placeholderValue == 'Something else'")).firstMatch
        own.tap()
        own.typeText("Sky")
        XCTAssertFalse(app.buttons["Red"].isSelected)
        send.tap()
        XCTAssertTrue(send.waitForNonExistence(timeout: 5))
        XCTAssertEqual(app.staticTexts["scroll-position-result"].label, #"Answered {"answers":[["Sky"],["Hall","Bath"]],"kind":"answers"}"#)
    }

    @MainActor
    func testKeyboardKeepsNewestMessageVisible() {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["--chat-scroll-fixture"]
        app.launch()
        let end = app.staticTexts["End of message 40."]
        XCTAssertTrue(end.waitForExistence(timeout: 15))
        app.textFields["Mock reply"].tap()
        XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 5))
        expectation(for: NSPredicate(format: "hittable == true"), evaluatedWith: end)
        waitForExpectations(timeout: 5)
    }

    @MainActor
    func testIncomingTextFollowsBottomAndPreservesOlderReadingPosition() throws {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["--chat-scroll-fixture"]
        app.launch()
        XCTAssertTrue(app.staticTexts["End of message 40."].waitForExistence(timeout: 15))
        for chunk in 1...3 {
            app.buttons["Append reply"].tap()
            let marker = app.staticTexts["Stream chunk \(chunk)."]
            expectation(for: NSPredicate(format: "hittable == true"), evaluatedWith: marker)
            waitForExpectations(timeout: 10)
        }
        app.swipeDown()
        app.swipeDown()
        let candidate = try XCTUnwrap(app.staticTexts.matching(NSPredicate(format: "label BEGINSWITH 'Paragraph ' OR label BEGINSWITH 'Incoming text'")).allElementsBoundByIndex.first { $0.isHittable })
        let reader = app.staticTexts.matching(NSPredicate(format: "label == %@", candidate.label)).firstMatch
        let before = reader.frame.minY
        app.buttons["Append reply"].tap()
        RunLoop.current.run(until: Date().addingTimeInterval(1))
        XCTAssertEqual(reader.frame.minY, before, accuracy: 1, "Incoming text pulled the reader away from an older message")
    }

    @MainActor
    func testPaginationPreservesVisibleMessage() throws {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["--chat-scroll-fixture"]
        app.launch()
        let end = app.staticTexts["End of message 40."]
        XCTAssertTrue(end.waitForExistence(timeout: 15))
        XCTAssertTrue(end.isHittable, "History must open at the newest message")

        let button = app.buttons["Load earlier messages"]
        let result = app.staticTexts["scroll-position-result"]
        for count in [20, 30, 40] {
            for _ in 0..<35 {
                if button.exists && button.isHittable && button.frame.midY > app.navigationBars.firstMatch.frame.maxY + 8 { break }
                app.swipeDown()
            }
            XCTAssertTrue(button.isHittable)
            button.tap()
            let complete = NSPredicate(format: "label BEGINSWITH %@ AND NOT (label BEGINSWITH 'Loading')", "\(count) messages")
            expectation(for: complete, evaluatedWith: result)
            waitForExpectations(timeout: 10)
            XCTAssertFalse(result.label.contains("FAIL"), result.label)
            let deltaText = try XCTUnwrap(result.label.components(separatedBy: "Δy ").last)
            let delta = try XCTUnwrap(Double(deltaText.replacingOccurrences(of: " pt", with: "")))
            XCTAssertLessThanOrEqual(abs(delta), 1, result.label)
            let attachment = XCTAttachment(screenshot: app.screenshot())
            attachment.name = "After loading \(count) messages"
            attachment.lifetime = .keepAlways
            add(attachment)

            // Cross the newly inserted boundary in both directions. Settling
            // must not move a visible message after the gesture has ended.
            for direction in [true, false, true, false] {
                let seam = app.staticTexts["Message \(51 - count): explain the next change."]
                let seamBefore = seam.frame.minY
                let from = app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: direction ? 0.4 : 0.65))
                let to = app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: direction ? 0.65 : 0.4))
                from.press(forDuration: 0.1, thenDragTo: to, withVelocity: .slow, thenHoldForDuration: 0.5)
                // Allow the pan recognition threshold, but reject a layout
                // jump in addition to the actual finger movement.
                XCTAssertEqual(seam.frame.minY - seamBefore, to.screenPoint.y - from.screenPoint.y, accuracy: 20,
                               "The page boundary moved farther than the drag")
                let visible = app.staticTexts.matching(NSPredicate(format: "label BEGINSWITH 'Paragraph '")).allElementsBoundByIndex.first { $0.isHittable }
                if let visible {
                    let tracked = app.staticTexts.matching(NSPredicate(format: "label == %@", visible.label)).firstMatch
                    let before = tracked.frame.minY
                    RunLoop.current.run(until: Date().addingTimeInterval(0.5))
                    XCTAssertEqual(tracked.frame.minY, before, accuracy: 1, "A settled row moved at the page boundary")
                }
            }
        }
    }
}
