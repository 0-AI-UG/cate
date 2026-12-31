// Run: swiftc ios/Shared/PushKey.swift ios/Tests/PushMessageTests.swift -o /tmp/cate-push-tests && /tmp/cate-push-tests
import CryptoKit
import Foundation

@main
enum PushMessageTests {
    /// Sealed by `sealPushMessage` (src/runtime/push/contract/seal.ts) under
    /// 32 bytes of 7, for the workspace `w1` of one computer.
    static let sealed = "AQEBAQEBAQEBAQEBB2jsdvONSKNGwNjPSGtAhC8mhD6jmhuARMWrI5xZsdph5RQUqKMp3EqXA8fjhkaHAonEEejPOjy1z1LryPkb0CyiksYyv3tEZ0Qvlvetq51o3kFW2SDTAjxwqnnoW4nCNHGC1lLjIRTeJ7iLA+7cMQGznkCmAZg8QVPxYThiSOq7bcPxQrrrBGtb3XQB2RDRzYNIm/f2OucRXTj83Js99nBF13u9/Tiwx7U/FADpJoxppQi5vKo1"

    static func main() {
        let key = SymmetricKey(data: Data(repeating: 7, count: 32))
        let message = PushKey.open(sealed, with: key)!
        precondition(message.machineId == "aaaaaaaaaaaaaaaa")
        precondition(message.workspace.id == "w1" && message.workspace.name == "app")
        precondition(message.panelId == "p1" && message.title == "Claude Code needs input" && message.body == "Which branch?")
        precondition(message.askId == nil)
        precondition(NotificationCategory.of(kind: message.kind, panelId: message.panelId, askId: message.askId) == NotificationCategory.input)
        // A question offers Reply only with the id a reply answers it by.
        precondition(NotificationCategory.of(kind: "agent.question", panelId: "p1", askId: "q1") == NotificationCategory.input)
        precondition(NotificationCategory.of(kind: "agent.question", panelId: "p1", askId: nil) == NotificationCategory.notice)
        precondition(NotificationCategory.of(kind: "agent.needsPermission", panelId: "p1", askId: nil) == NotificationCategory.notice)
        // A sent message takes no reply.
        precondition(NotificationCategory.of(kind: NotificationKind.message, panelId: "p1", askId: nil) == NotificationCategory.notice)

        // One event shows once, whether the app or the push is first.
        var banners = ShownBanners()
        let now = Date()
        func shows(_ body: String, pushed: Bool, after: TimeInterval = 0) -> Bool {
            banners.show(identifier: "m.w.p1", kind: "agent.needsInput", panelId: "p1", title: "T", body: body, pushed: pushed, now: now.addingTimeInterval(after))
        }
        precondition(shows("a", pushed: false))
        precondition(!shows("a", pushed: true))
        precondition(shows("b", pushed: true))
        precondition(!shows("b", pushed: false))
        // The same words later are another event, and so are other words.
        precondition(shows("b", pushed: false))
        precondition(shows("c", pushed: true))
        precondition(shows("b", pushed: true, after: 200))
        // Two messages of the same words are two, also from no panel.
        func sent(_ id: String, pushed: Bool) -> Bool {
            banners.show(identifier: "m.w.msg.\(id)", kind: NotificationKind.message, panelId: nil, title: "T", body: "Done", pushed: pushed, now: now)
        }
        precondition(sent("1", pushed: false))
        precondition(sent("2", pushed: true))
        precondition(!sent("1", pushed: true))
        precondition(!sent("2", pushed: false))
        precondition(PushKey.open(sealed, with: SymmetricKey(size: .bits256)) == nil)
        print("Push message tests passed")
    }
}
