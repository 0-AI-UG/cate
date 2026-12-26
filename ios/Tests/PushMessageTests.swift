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
        precondition(NotificationCategory.of(kind: message.kind, panelId: message.panelId) == NotificationCategory.input)
        precondition(PushKey.open(sealed, with: SymmetricKey(size: .bits256)) == nil)
        print("Push message tests passed")
    }
}
