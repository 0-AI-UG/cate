import CryptoKit
import Foundation
import Security

protocol DeviceIdentitySecretStore: PairedWorkspaceSecretStore {
    /// Returns false if the account is already present and preserves its bytes.
    func insert(_ data: Data, account: String) throws -> Bool
}

struct StoredDeviceIdentity: Equatable, Sendable {
    let privateKey: Data
    let publicPin: Data
}

enum DeviceIdentityStoreError: Error, Equatable {
    case invalidPrivateKey
    case invalidExpectedPin
    case incompleteIdentity
    case corruptIdentity
    case unexpectedPublicPin
    case differentProvisionedIdentity
    case unavailableRandomness
}

/// Owns the device key and its durable pin marker in a single namespace.
actor DeviceIdentityStore {
    private struct Marker: Codable {
        enum State: String, Codable { case prepared, established }

        let publicPin: Data
        let keyDigest: Data
        let state: State
        let generatedKey: Data?
    }

    private let markerAccount = "device-ed25519-pin-v1"
    private let keyAccount = "device-ed25519-pkcs8-v1"
    private let secureStore: any DeviceIdentitySecretStore
    private let derivePublicPin: @Sendable (Data) throws -> Data
    private let fillRandom: @Sendable (UnsafeMutableRawBufferPointer) throws -> Void

    init(
        secureStore: any DeviceIdentitySecretStore,
        fillRandom: @escaping @Sendable (UnsafeMutableRawBufferPointer) throws -> Void = { bytes in
            try DeviceIdentityStore.systemRandom(bytes)
        },
        derivePublicPin: @escaping @Sendable (Data) throws -> Data
    ) {
        self.secureStore = secureStore
        self.derivePublicPin = derivePublicPin
        self.fillRandom = fillRandom
    }

    func load(expectedPublicPin: Data? = nil) throws -> StoredDeviceIdentity? {
        if let expectedPublicPin, !isCanonicalEd25519PublicPin(expectedPublicPin) {
            throw DeviceIdentityStoreError.invalidExpectedPin
        }
        let marker = try readMarker()
        let key = try secureStore.read(account: keyAccount)
        if marker == nil && key == nil && expectedPublicPin == nil { return nil }
        guard let marker, marker.state == .established, let key else {
            throw DeviceIdentityStoreError.incompleteIdentity
        }
        return try validatedIdentity(key, marker: marker, expectedPublicPin: expectedPublicPin)
    }

    private func validatedIdentity(
        _ key: Data, marker: Marker, expectedPublicPin: Data? = nil
    ) throws -> StoredDeviceIdentity {
        let derived = try validatedPin(for: key, invalid: .corruptIdentity)
        guard derived == marker.publicPin, expectedPublicPin == nil || expectedPublicPin == derived else {
            throw DeviceIdentityStoreError.unexpectedPublicPin
        }
        guard marker.keyDigest == Data(SHA256.hash(data: key)) else {
            throw DeviceIdentityStoreError.corruptIdentity
        }
        return StoredDeviceIdentity(privateKey: key, publicPin: derived)
    }

    func loadOrCreate() throws -> StoredDeviceIdentity {
        if let marker = try readMarker(), marker.state == .prepared {
            guard let staged = try secureStore.read(account: keyAccount) ?? marker.generatedKey else {
                throw DeviceIdentityStoreError.incompleteIdentity
            }
            _ = try validatedIdentity(staged, marker: marker)
            return try establish(staged, marker: marker)
        }
        if let existing = try load() { return existing }

        // RFC 8410 PKCS#8 PrivateKeyInfo containing one 32-byte Ed25519 seed.
        let prefix: [UInt8] = [0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70,
                               0x04, 0x22, 0x04, 0x20]
        var key = Data(prefix) + Data(count: 32)
        try key.withUnsafeMutableBytes { bytes in
            try fillRandom(UnsafeMutableRawBufferPointer(rebasing: bytes[prefix.count...]))
        }
        // Reserve the exact generated secret in the same insert as its marker.
        // A failure before key publication can then retry without new entropy.
        let marker = try preparedMarker(for: key, generated: true)
        if try insertMarker(marker) {
            return try establish(key, marker: marker)
        }
        // Another owner reserved this namespace. Observe its completed identity if available.
        guard let existing = try load() else { throw DeviceIdentityStoreError.incompleteIdentity }
        return existing
    }

    func provision(privateKey: Data) throws -> StoredDeviceIdentity {
        if let marker = try readMarker(), marker.state == .prepared {
            guard try validatedPin(for: privateKey, invalid: .invalidPrivateKey) == marker.publicPin else {
                throw DeviceIdentityStoreError.unexpectedPublicPin
            }
            guard marker.keyDigest == Data(SHA256.hash(data: privateKey)) else {
                throw DeviceIdentityStoreError.differentProvisionedIdentity
            }
            return try establish(privateKey, marker: marker)
        }
        let established = try load()
        if established == nil {
            let marker = try preparedMarker(for: privateKey)
            if try insertMarker(marker) {
                return try establish(privateKey, marker: marker)
            }
        }
        guard let existing = try established ?? load() else {
            throw DeviceIdentityStoreError.incompleteIdentity
        }
        guard existing.privateKey == privateKey else {
            throw DeviceIdentityStoreError.differentProvisionedIdentity
        }
        return existing
    }

    private static func systemRandom(_ bytes: UnsafeMutableRawBufferPointer) throws {
        guard let destination = bytes.baseAddress,
              SecRandomCopyBytes(kSecRandomDefault, bytes.count, destination) == errSecSuccess
        else { throw DeviceIdentityStoreError.unavailableRandomness }
    }

    private func establish(_ privateKey: Data, marker: Marker) throws -> StoredDeviceIdentity {
        let pin = marker.publicPin
        let digest = marker.keyDigest

        if try secureStore.insert(privateKey, account: keyAccount) == false {
            guard try secureStore.read(account: keyAccount) == privateKey else {
                throw DeviceIdentityStoreError.corruptIdentity
            }
        }
        try writeMarker(Marker(publicPin: pin, keyDigest: digest, state: .established, generatedKey: nil))
        guard let saved = try load(expectedPublicPin: pin) else {
            throw DeviceIdentityStoreError.incompleteIdentity
        }
        guard saved.privateKey == privateKey else { throw DeviceIdentityStoreError.corruptIdentity }
        return saved
    }

    private func preparedMarker(for key: Data, generated: Bool = false) throws -> Marker {
        let pin = try validatedPin(for: key, invalid: .invalidPrivateKey)
        return Marker(publicPin: pin, keyDigest: Data(SHA256.hash(data: key)), state: .prepared,
                      generatedKey: generated ? key : nil)
    }

    private func insertMarker(_ marker: Marker) throws -> Bool {
        try secureStore.insert(JSONEncoder().encode(marker), account: markerAccount)
    }

    private func readMarker() throws -> Marker? {
        guard let data = try secureStore.read(account: markerAccount) else { return nil }
        guard let marker = try? JSONDecoder().decode(Marker.self, from: data),
              isCanonicalEd25519PublicPin(marker.publicPin),
              marker.keyDigest.count == SHA256.Digest.byteCount
        else { throw DeviceIdentityStoreError.corruptIdentity }
        if let generatedKey = marker.generatedKey {
            guard marker.state == .prepared,
                  (try? validatedIdentity(generatedKey, marker: marker)) != nil
            else { throw DeviceIdentityStoreError.corruptIdentity }
        }
        return marker
    }

    private func writeMarker(_ marker: Marker) throws {
        try secureStore.write(JSONEncoder().encode(marker), account: markerAccount)
    }

    private func validatedPin(for key: Data, invalid: DeviceIdentityStoreError) throws -> Data {
        guard (1...256).contains(key.count),
              let pin = try? derivePublicPin(key),
              isCanonicalEd25519PublicPin(pin)
        else { throw invalid }
        return pin
    }
}
