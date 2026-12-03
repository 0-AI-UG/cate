import Foundation
import Security

struct KeychainPairedWorkspaceStore: DeviceIdentitySecretStore {
    enum Failure: Error, Equatable {
        case invalidService
        case unexpectedData
        case securityStatus(OSStatus)
    }

    private let service: String

    init(service: String) throws {
        guard !service.isEmpty else { throw Failure.invalidService }
        self.service = service
    }

    func accounts() throws -> [String] {
        var search = serviceQuery
        search[kSecReturnAttributes as String] = true
        search[kSecMatchLimit as String] = kSecMatchLimitAll
        var result: CFTypeRef?
        let status = SecItemCopyMatching(search as CFDictionary, &result)
        if status == errSecItemNotFound { return [] }
        guard status == errSecSuccess else { throw Failure.securityStatus(status) }
        guard let records = result as? [[String: Any]] else { throw Failure.unexpectedData }
        return try records.map { record in
            guard let account = record[kSecAttrAccount as String] as? String else { throw Failure.unexpectedData }
            return account
        }
    }

    func read(account: String) throws -> Data? {
        var search = query(account)
        search[kSecReturnData as String] = true
        search[kSecMatchLimit as String] = kSecMatchLimitOne
        var result: CFTypeRef?
        let status = SecItemCopyMatching(search as CFDictionary, &result)
        if status == errSecItemNotFound { return nil }
        guard status == errSecSuccess else { throw Failure.securityStatus(status) }
        guard let data = result as? Data else { throw Failure.unexpectedData }
        return data
    }

    func write(_ data: Data, account: String) throws {
        let search = query(account)
        let changes: [String: Any] = [
            kSecValueData as String: data,
            kSecAttrAccessible as String: kSecAttrAccessibleWhenUnlockedThisDeviceOnly,
        ]
        let status = SecItemUpdate(search as CFDictionary, changes as CFDictionary)
        if status == errSecItemNotFound {
            guard try insert(data, account: account) else { throw Failure.securityStatus(errSecDuplicateItem) }
        } else if status != errSecSuccess {
            throw Failure.securityStatus(status)
        }
    }

    func insert(_ data: Data, account: String) throws -> Bool {
        var record = query(account)
        record[kSecValueData as String] = data
        record[kSecAttrAccessible as String] = kSecAttrAccessibleWhenUnlockedThisDeviceOnly
        let status = SecItemAdd(record as CFDictionary, nil)
        if status == errSecDuplicateItem { return false }
        guard status == errSecSuccess else { throw Failure.securityStatus(status) }
        return true
    }

    func remove(account: String) throws -> Bool {
        let status = SecItemDelete(query(account) as CFDictionary)
        if status == errSecItemNotFound { return false }
        guard status == errSecSuccess else { throw Failure.securityStatus(status) }
        return true
    }

    private func query(_ account: String) -> [String: Any] {
        var query = serviceQuery
        query[kSecAttrAccount as String] = account
        return query
    }

    private var serviceQuery: [String: Any] {
        [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrSynchronizable as String: false,
            kSecUseDataProtectionKeychain as String: true,
        ]
    }
}
