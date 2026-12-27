// Run: swiftc ios/Cate/Core/CoreFailure.swift ios/Cate/App/Elapsed.swift ios/Tests/CoreFailureTests.swift -o /tmp/cate-failure-tests && /tmp/cate-failure-tests
import Foundation

@main
enum CoreFailureTests {
    static func main() {
        let thrown = { (message: String) in
            CoreFailure(NSError(domain: "WKErrorDomain", code: 4, userInfo: [
                NSLocalizedDescriptionKey: "A JavaScript exception occurred", "WKJavaScriptExceptionMessage": message,
            ])).localizedDescription
        }
        // What the core said, not that something was thrown.
        precondition(thrown("RpcError: shot.png is no longer there.") == "shot.png is no longer there.")
        precondition(thrown("Error: The computer is offline") == "The computer is offline")
        precondition(thrown("Not an error: just words") == "Not an error: just words")
        precondition(thrown("Error: ") == "A JavaScript exception occurred")
        precondition(CoreFailure(NSError(domain: "x", code: 1, userInfo: [NSLocalizedDescriptionKey: "No network"])).localizedDescription == "No network")

        let began = Date(timeIntervalSince1970: 0)
        let elapsed = { Elapsed.text(from: began, to: Date(timeIntervalSince1970: $0)) }
        precondition(elapsed(-5) == nil && elapsed(0.4) == nil)
        precondition(elapsed(4) == "4s" && elapsed(125) == "2m 05s" && elapsed(3790) == "1h 03m")
        print("Core failure tests passed")
    }
}
