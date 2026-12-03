import Darwin
import Foundation

protocol PairedWorkspaceSecretStore: Sendable {
    func accounts() throws -> [String]
    func read(account: String) throws -> Data?
    func write(_ data: Data, account: String) throws
    func remove(account: String) throws -> Bool
}

func isCanonicalEd25519PublicPin(_ data: Data) -> Bool {
    let prefix: [UInt8] = [0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00]
    return data.count == 44 && data.starts(with: prefix)
}

enum PairedWorkspaceStoreError: Error, Equatable {
    case invalidPairing
    case invalidStoredPairing
    case wrongBinding
    case conflictingRuntimePin
    case conflictingHistorySlot
}

// The pairing owner supplies these values after the runtime acknowledges its grant.
struct PairedWorkspaceRecord: Codable, Equatable, Sendable {
    let scope: Data
    let runtimePin: Data
    let devicePin: Data
    let endpoint: String

    init(scope: Data, runtimePin: Data, devicePin: Data, endpoint: String) throws {
        self.scope = scope
        self.runtimePin = runtimePin
        self.devicePin = devicePin
        self.endpoint = endpoint
        guard isValid else { throw PairedWorkspaceStoreError.invalidPairing }
    }

    fileprivate var isValid: Bool {
        scope.count == 32 && isCanonicalEd25519PublicPin(runtimePin) && isCanonicalEd25519PublicPin(devicePin)
            && Self.isDirectEndpoint(endpoint)
    }

    private static func isDirectEndpoint(_ endpoint: String) -> Bool {
        guard endpoint.utf8.count <= 64, !endpoint.utf8.contains(0),
              let separator = endpoint.lastIndex(of: ":")
        else { return false }
        let literal = endpoint[..<separator]
        let port = endpoint[endpoint.index(after: separator)...]
        guard !port.isEmpty, port.utf8.allSatisfy({ (48...57).contains($0) }),
              let number = UInt16(port), number != 0
        else { return false }
        if literal.hasPrefix("[") && literal.hasSuffix("]") {
            var address = in6_addr()
            let ip = String(literal.dropFirst().dropLast())
            guard ip.withCString({ inet_pton(AF_INET6, $0, &address) }) == 1 else { return false }
            return withUnsafeBytes(of: address) { $0.contains { $0 != 0 } }
        }
        var address = in_addr()
        return String(literal).withCString { inet_pton(AF_INET, $0, &address) } == 1
            && address.s_addr != 0
    }
}

struct SavedWorkspacePairing: Equatable, Sendable {
    let record: PairedWorkspaceRecord
    fileprivate let publication: UUID?
}

/// Connects an exact saved publication to its device-local navigation identity.
struct DirectWorkspaceChoice: Equatable, Sendable {
    let pairing: SavedWorkspacePairing
    let remoteHost: UInt64

    static func bind(_ pairings: [SavedWorkspacePairing], legacyScope: Data?) throws -> [Self] {
        var used: Set<UInt64> = []
        return try pairings.map { pairing in
            let scope = pairing.record.scope
            let host: UInt64
            if scope == legacyScope {
                host = 1
            } else {
                // Direct scopes are already 256-bit digests. Reserve the old single Direct slot.
                host = scope.prefix(8).reduce(0) { ($0 << 8) | UInt64($1) }
                guard host > 1 else { throw PairedWorkspaceStoreError.conflictingHistorySlot }
            }
            guard used.insert(host).inserted else { throw PairedWorkspaceStoreError.conflictingHistorySlot }
            return Self(pairing: pairing, remoteHost: host)
        }
    }
}

/// The single device owner serializes read, validation, and publication for its namespace.
actor PairedWorkspaceStore {
    private static let pairingPrefix = "direct-pairing-v1."
    private struct StoredPairing: Codable {
        let format: UInt8
        let record: PairedWorkspaceRecord
        let publication: UUID?
    }

    private let secureStore: any PairedWorkspaceSecretStore
    private let historyAccount = "workspace-history-v1"

    init(secureStore: any PairedWorkspaceSecretStore) {
        self.secureStore = secureStore
    }

    @discardableResult
    func save(_ record: PairedWorkspaceRecord) throws -> SavedWorkspacePairing {
        guard record.isValid else { throw PairedWorkspaceStoreError.invalidPairing }
        let account = try pairingAccount(scope: record.scope, devicePin: record.devicePin)
        if let existing = try readPairing(account: account, devicePin: record.devicePin),
           existing.record.runtimePin != record.runtimePin
        {
            throw PairedWorkspaceStoreError.conflictingRuntimePin
        }
        let publication = UUID()
        let data = try JSONEncoder().encode(StoredPairing(format: 2, record: record, publication: publication))
        try secureStore.write(data, account: account)
        return SavedWorkspacePairing(record: record, publication: publication)
    }

    func load(scope: Data, devicePin: Data) throws -> PairedWorkspaceRecord? {
        try loadSavedPairing(scope: scope, devicePin: devicePin)?.record
    }

    func loadSavedPairing(scope: Data, devicePin: Data) throws -> SavedWorkspacePairing? {
        let account = try pairingAccount(scope: scope, devicePin: devicePin)
        return try readPairing(account: account, devicePin: devicePin)
    }

    func savedPairings(devicePin: Data) throws -> [SavedWorkspacePairing] {
        guard isCanonicalEd25519PublicPin(devicePin) else { throw PairedWorkspaceStoreError.invalidPairing }
        return try secureStore.accounts().filter { $0.hasPrefix(Self.pairingPrefix) }.sorted().compactMap { account in
            do {
                return try readPairing(account: account, devicePin: devicePin)
            } catch PairedWorkspaceStoreError.wrongBinding, PairedWorkspaceStoreError.invalidStoredPairing {
                // Keep healthy pairings available when another record cannot be verified.
                return nil
            }
        }
    }

    func workspaceChoices(devicePin: Data, legacyScope: Data?) throws -> [DirectWorkspaceChoice] {
        try DirectWorkspaceChoice.bind(savedPairings(devicePin: devicePin), legacyScope: legacyScope)
    }

    /// Removes only the publication selected by the caller.
    func forget(_ saved: SavedWorkspacePairing) throws -> Bool {
        let scope = saved.record.scope
        let devicePin = saved.record.devicePin
        let account = try pairingAccount(scope: scope, devicePin: devicePin)
        guard try readPairing(account: account, devicePin: devicePin) == saved else {
            return false
        }
        return try secureStore.remove(account: account)
    }

    func saveHistory(_ checkpoint: Data) throws {
        try secureStore.write(checkpoint, account: historyAccount)
    }

    func loadHistory() throws -> Data? {
        try secureStore.read(account: historyAccount)
    }

    private func pairingAccount(scope: Data, devicePin: Data) throws -> String {
        guard scope.count == 32, isCanonicalEd25519PublicPin(devicePin) else {
            throw PairedWorkspaceStoreError.invalidPairing
        }
        return Self.pairingPrefix + scope.map { String(format: "%02x", $0) }.joined()
    }

    private func readPairing(account: String, devicePin: Data) throws -> SavedWorkspacePairing? {
        guard let data = try secureStore.read(account: account) else { return nil }
        guard let stored = try? JSONDecoder().decode(StoredPairing.self, from: data),
              (stored.format == 1 && stored.publication == nil) || (stored.format == 2 && stored.publication != nil),
              stored.record.isValid
        else { throw PairedWorkspaceStoreError.invalidStoredPairing }
        guard stored.record.devicePin == devicePin,
              try pairingAccount(scope: stored.record.scope, devicePin: devicePin) == account else {
            throw PairedWorkspaceStoreError.wrongBinding
        }
        return SavedWorkspacePairing(record: stored.record, publication: stored.publication)
    }
}
