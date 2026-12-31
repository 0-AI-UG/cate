// Shared by the app and its notification extension: the key this device's
// pushes are sealed with, and opening one. The runtime seals each push with
// ChaCha20-Poly1305 under this key (src/runtime/push/contract/seal.ts), so
// Cate Connect and Apple only ever carry ciphertext.

import CryptoKit
import Foundation
import Security

/// What a push carries (`PushMessage`): one notification event.
struct PushMessage: Codable {
    /// The workspace it is about: its id on the computer, and its name.
    struct Workspace: Codable {
        let id: String
        let name: String
    }
    /// The computer that sent it.
    let machineId: String
    let workspace: Workspace
    let kind: String
    let panelId: String?
    let title: String
    let body: String
    /// On a question a typed reply answers: its id.
    let askId: String?
}

/// The event kinds this app treats apart from the rest.
enum NotificationKind {
    /// A message somebody sent with `cate notify`.
    static let message = "message.sent"
}

/// How this app shows a notification event: its category's actions.
enum NotificationCategory {
    /// An agent waits for the person's next prompt, or asks a question a
    /// typed reply answers: Reply.
    static let input = "agent.input"
    /// Anything else: opening it shows the agent.
    static let notice = "cate.notice"

    static func of(kind: String, panelId: String?, askId: String?) -> String {
        let replies = kind == "agent.needsInput" || (kind == "agent.question" && askId != nil)
        return replies && panelId != nil ? input : notice
    }
}

/// The banners just shown, so an event that comes both from the running app
/// and as a push shows once, whichever is first.
struct ShownBanners {
    private var local: [String: Date] = [:]
    private var pushed: [String: Date] = [:]
    /// How long after one the other counts as the same event.
    private static let window: TimeInterval = 120

    /// Whether this one is to show; if so it is noted. `identifier` names what
    /// the event is about, the same for both; only a warning about no panel
    /// has two, and then the words alone tell.
    mutating func show(identifier: String, kind: String, panelId: String?, title: String, body: String, pushed isPush: Bool, now: Date = Date()) -> Bool {
        let named = panelId != nil || kind == NotificationKind.message
        let key = [named ? identifier : "", title, body].joined(separator: "\u{0}")
        let since = now.addingTimeInterval(-Self.window)
        local = local.filter { $0.value > since }
        pushed = pushed.filter { $0.value > since }
        if isPush {
            if local.removeValue(forKey: key) != nil { return false }
            pushed[key] = now
        } else {
            if pushed.removeValue(forKey: key) != nil { return false }
            local[key] = now
        }
        return true
    }
}

enum PushKey {
    private static let service = "com.0ai.cate.beta.ios.push"
    private static let account = "key"

    /// The Keychain group the app and the extension share, from Info.plist
    /// (`$(AppIdentifierPrefix)$(CATE_BUNDLE_ID).shared`); nil in an unsigned
    /// build, which has no team prefix.
    private static var group: String? {
        guard let value = Bundle.main.object(forInfoDictionaryKey: "CateSharedKeychainGroup") as? String,
              value.range(of: "^[A-Z0-9]{10}\\.", options: .regularExpression) != nil else { return nil }
        return value
    }

    private static func query(group: String?) -> [String: Any] {
        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
        ]
        if let group { query[kSecAttrAccessGroup as String] = group }
        return query
    }

    /// The key, or nil before the app made one.
    static func load() -> SymmetricKey? {
        for candidate in [group, nil] {
            var query = query(group: candidate)
            query[kSecReturnData as String] = true
            query[kSecMatchLimit as String] = kSecMatchLimitOne
            var item: CFTypeRef?
            if SecItemCopyMatching(query as CFDictionary, &item) == errSecSuccess, let data = item as? Data, data.count == 32 {
                return SymmetricKey(data: data)
            }
            if group == nil { break }
        }
        return nil
    }

    /// The key, made and stored on first use. Readable after first unlock,
    /// since pushes arrive while the phone is locked.
    static func loadOrCreate() -> SymmetricKey {
        if let key = load() { return key }
        let key = SymmetricKey(size: .bits256)
        let data = key.withUnsafeBytes { Data($0) }
        for candidate in [group, nil] {
            var add = query(group: candidate)
            add[kSecValueData as String] = data
            add[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
            if SecItemAdd(add as CFDictionary, nil) == errSecSuccess { break }
            if group == nil { break }
        }
        return key
    }

    /// Opens a sealed push (base64 of nonce, ciphertext and tag).
    static func open(_ sealed: String, with key: SymmetricKey) -> PushMessage? {
        guard let combined = Data(base64Encoded: sealed),
              let box = try? ChaChaPoly.SealedBox(combined: combined),
              let plain = try? ChaChaPoly.open(box, using: key) else { return nil }
        return try? JSONDecoder().decode(PushMessage.self, from: plain)
    }
}
