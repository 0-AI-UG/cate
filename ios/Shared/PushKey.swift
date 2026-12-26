// Shared by the app and its notification service extension: the key this
// device's pushes are sealed with, and opening one. The runtime seals each
// push with ChaCha20-Poly1305 under this key (crates/cate-transport/src/push.rs),
// so Cate Connect and the platform push service carry only ciphertext.

import CryptoKit
import Foundation
import Security
import UserNotifications

/// One notification event as the runtime sealed it (`PushMessage`).
struct PushMessage: Codable, Equatable, Sendable {
    struct Workspace: Codable, Equatable, Sendable {
        let id: String
        let name: String
    }

    let machineId: String
    let workspace: Workspace
    let kind: String
    let panelId: String?
    let title: String
    let body: String
}

/// How the device shows a notification event: its category's actions.
enum NotificationCategory {
    /// An agent waits for the person's next prompt.
    static let input = "agent.input"
    /// Anything else: opening it shows the workspace.
    static let notice = "cate.notice"

    static func of(kind: String, panelId: String?) -> String {
        kind == "agent.needsInput" && panelId != nil ? input : notice
    }
}

/// The device push key in Keychain. Readable after first unlock, since pushes
/// arrive while the device is locked. The service is injected so fixtures use
/// an isolated namespace.
struct PushKeyStore: Sendable {
    enum Failure: Error, Equatable {
        case invalidService
        case securityStatus(OSStatus)
    }

    static let productionService = "com.0ai.cate.ios.push"
    private static let account = "key"

    let service: String
    let accessGroup: String?

    init(service: String, accessGroup: String? = nil) throws {
        guard !service.isEmpty else { throw Failure.invalidService }
        self.init(checked: service, accessGroup: accessGroup)
    }

    private init(checked service: String, accessGroup: String?) {
        self.service = service
        self.accessGroup = accessGroup
    }

    /// The store the signed app and its extension share through the Keychain
    /// group named in Info.plist. An unsigned build has no team prefix and
    /// keeps the key in its own Keychain.
    static func production(bundle: Bundle = .main) -> PushKeyStore {
        let group = (bundle.object(forInfoDictionaryKey: "CateSharedKeychainGroup") as? String)
            .flatMap { $0.range(of: "^[A-Z0-9]{10}\\.", options: .regularExpression) != nil ? $0 : nil }
        return PushKeyStore(checked: productionService, accessGroup: group)
    }

    private var query: [String: Any] {
        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: Self.account,
        ]
        if let accessGroup { query[kSecAttrAccessGroup as String] = accessGroup }
        return query
    }

    /// The key, or nil before the app made one.
    func load() throws -> SymmetricKey? {
        var search = query
        search[kSecReturnData as String] = true
        search[kSecMatchLimit as String] = kSecMatchLimitOne
        var item: CFTypeRef?
        let status = SecItemCopyMatching(search as CFDictionary, &item)
        if status == errSecItemNotFound { return nil }
        guard status == errSecSuccess else { throw Failure.securityStatus(status) }
        guard let data = item as? Data, data.count == 32 else { return nil }
        return SymmetricKey(data: data)
    }

    /// The key, made and stored on first use.
    func loadOrCreate() throws -> SymmetricKey {
        if let key = try load() { return key }
        let key = SymmetricKey(size: .bits256)
        var record = query
        record[kSecValueData as String] = key.withUnsafeBytes { Data($0) }
        record[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        let status = SecItemAdd(record as CFDictionary, nil)
        if status == errSecDuplicateItem, let existing = try load() { return existing }
        guard status == errSecSuccess else { throw Failure.securityStatus(status) }
        return key
    }

    func remove() throws {
        let status = SecItemDelete(query as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else {
            throw Failure.securityStatus(status)
        }
    }
}

enum SealedPush {
    /// The payload key the sealed text travels under.
    static let payloadKey = "s"

    /// Opens a sealed push: base64 of nonce, ciphertext and tag.
    static func open(_ sealed: String, with key: SymmetricKey) -> PushMessage? {
        guard let combined = Data(base64Encoded: sealed),
              let box = try? ChaChaPoly.SealedBox(combined: combined),
              let plain = try? ChaChaPoly.open(box, using: key) else { return nil }
        return try? JSONDecoder().decode(PushMessage.self, from: plain)
    }

    /// Replaces the generic alert with the opened message. Content that cannot
    /// be opened keeps the generic alert and loses only the sealed text.
    static func present(_ content: UNMutableNotificationContent, keys: PushKeyStore) {
        var info = content.userInfo
        guard let sealed = info.removeValue(forKey: payloadKey) as? String else { return }
        content.userInfo = info
        guard let key = try? keys.load(), let message = open(sealed, with: key) else { return }
        content.title = message.title
        content.subtitle = message.workspace.name
        content.body = message.body
        content.categoryIdentifier = NotificationCategory.of(kind: message.kind, panelId: message.panelId)
        content.threadIdentifier = message.workspace.id
        info["runtimeId"] = message.workspace.id
        info["machineId"] = message.machineId
        info["kind"] = message.kind
        if let panelId = message.panelId { info["panelId"] = panelId }
        content.userInfo = info
    }
}
