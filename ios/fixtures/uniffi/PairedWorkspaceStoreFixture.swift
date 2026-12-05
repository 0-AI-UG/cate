import CryptoKit
import Foundation

private enum FixtureFailure: Error {
    case assertion(String)
    case injectedWrite
}

private final class MemorySecretStore: DeviceIdentitySecretStore, @unchecked Sendable {
    private let lock = NSLock()
    private var records: [String: Data] = [:]
    private var writesBeforeFailure: Int?
    private var competingRecords: [String: Data] = [:]

    func accounts() throws -> [String] {
        lock.withLock { Array(records.keys) }
    }

    func read(account: String) throws -> Data? {
        lock.withLock { records[account] }
    }

    func write(_ data: Data, account: String) throws {
        try lock.withLock {
            try checkWrite()
            records[account] = data
        }
    }

    func insert(_ data: Data, account: String) throws -> Bool {
        try lock.withLock {
            records.merge(competingRecords) { current, _ in current }
            competingRecords.removeAll()
            guard records[account] == nil else { return false }
            try checkWrite()
            records[account] = data
            return true
        }
    }

    private func checkWrite() throws {
        if let remaining = writesBeforeFailure {
            if remaining == 0 {
                writesBeforeFailure = nil
                throw FixtureFailure.injectedWrite
            }
            writesBeforeFailure = remaining - 1
        }
    }

    func publishOnNextInsert(from owner: MemorySecretStore) {
        let published = owner.lock.withLock { owner.records }
        lock.withLock { competingRecords = published }
    }

    func remove(account: String) throws -> Bool {
        lock.withLock { records.removeValue(forKey: account) != nil }
    }

    func refuseOneWrite(afterSuccessfulWrites count: Int = 0) {
        lock.withLock { writesBeforeFailure = count }
    }

    func onlyAccount() -> String? {
        lock.withLock { records.count == 1 ? records.keys.first : nil }
    }
}

private actor HeldEnrollmentExchange {
    private var request: (code: String, key: Data)?
    private var started: CheckedContinuation<(code: String, key: Data), Never>?
    private var reply: CheckedContinuation<PairedWorkspaceRecord, Never>?

    func redeem(_ code: String, key: Data) async throws -> PairedWorkspaceRecord {
        guard request == nil else { throw FixtureFailure.assertion("unexpected concurrent redemption") }
        return await withCheckedContinuation { continuation in
            let received = (code: code, key: key)
            request = received
            reply = continuation
            started?.resume(returning: received)
            started = nil
        }
    }

    func waitForRequest() async -> (code: String, key: Data) {
        if let request { return request }
        return await withCheckedContinuation { started = $0 }
    }

    func acknowledge(_ record: PairedWorkspaceRecord) throws {
        guard let reply else { throw FixtureFailure.assertion("missing held exchange") }
        self.reply = nil
        reply.resume(returning: record)
    }
}

@main
private struct PairedWorkspaceStoreFixture {
    private struct IdentityMarker: Codable {
        let publicPin: Data
        let keyDigest: Data
        let state: String
        let generatedKey: Data?
    }

    static func main() async throws {
        try await verifyPairings()
        try await verifyWorkspaceChoices()
        try await verifyDeviceIdentity()
        try await verifyDeviceBootstrap()
        try await verifyDirectEnrollment()
        print("Swift injected paired workspace and device identity persistence fixture passed")
    }

    private static func verifyWorkspaceChoices() async throws {
        let memory = MemorySecretStore()
        let store = PairedWorkspaceStore(secureStore: memory)
        let oldScope = Data(repeating: 21, count: 32)
        let newScope = Data(repeating: 22, count: 32)
        let device = publicPin(4)
        func record(_ scope: Data, device: Data) throws -> PairedWorkspaceRecord {
            try PairedWorkspaceRecord(scope: scope, runtimePin: publicPin(3), devicePin: device,
                                      endpoint: "127.0.0.1:23456")
        }
        let old = try await store.save(record(oldScope, device: device))
        let new = try await store.save(record(newScope, device: device))
        try await store.save(record(Data(repeating: 23, count: 32), device: publicPin(5)))
        try memory.write(oldScope, account: "selected-direct-workspace-v1")
        try memory.write(Data([0xff]), account: "direct-pairing-v1.invalid")
        let reopened = PairedWorkspaceStore(secureStore: memory)
        let restored = try await reopened.savedPairings(devicePin: device)
        try check(restored == [old, new], "list only the exact saved pairings for this device after reopening")

        let choices = try await reopened.workspaceChoices(devicePin: device, legacyScope: oldScope)
        try check(choices[0].remoteHost == 1, "preserve the legacy history route")
        try check(choices[1].remoteHost != 0 && choices[1].remoteHost != 1, "assign a distinct Direct history route")
        let reversed = try DirectWorkspaceChoice.bind(Array(restored.reversed()), legacyScope: oldScope)
        try check(reversed == Array(choices.reversed()), "route identity is independent of catalog ordering")

        let refreshed = try await reopened.save(new.record)
        let refreshedChoices = try await reopened.workspaceChoices(devicePin: device, legacyScope: oldScope)
        try check(refreshedChoices.map(\.pairing) == [old, refreshed] && refreshed != new,
                  "replace the chooser publication on refresh")
        try check(refreshedChoices[1].remoteHost == choices[1].remoteHost, "refresh keeps its history route")

        let collision = try await reopened.save(record(newScope.prefix(8) + Data(repeating: 24, count: 24), device: device))
        do {
            _ = try DirectWorkspaceChoice.bind([refreshed, collision], legacyScope: oldScope)
            throw FixtureFailure.assertion("allowed two pairings to share a history route")
        } catch PairedWorkspaceStoreError.conflictingHistorySlot {}
    }

    private static func verifyPairings() async throws {
        let memory = MemorySecretStore()
        let store = PairedWorkspaceStore(secureStore: memory)
        let scope = Data(repeating: 1, count: 32)
        let otherScope = Data(repeating: 2, count: 32)
        let runtime = publicPin(3)
        let device = publicPin(4)
        let foreign = publicPin(5)
        let rival = publicPin(6)
        let initial = try PairedWorkspaceRecord(
            scope: scope, runtimePin: runtime, devicePin: device, endpoint: "127.0.0.1:23456"
        )
        let refreshed = try PairedWorkspaceRecord(
            scope: scope, runtimePin: runtime, devicePin: device, endpoint: "[::1]:23457"
        )
        try check(try await store.load(scope: scope, devicePin: device) == nil, "empty pairing namespace")

        for endpoint in ["localhost:9", "0.0.0.0:9", "[::]:9", "127.0.0.1:0",
                         "127.0.0.1:65536", "127.0.0.1:1x", "[::1:9", "127.0.0.1\0:9"] {
            do {
                _ = try PairedWorkspaceRecord(scope: scope, runtimePin: runtime, devicePin: device, endpoint: endpoint)
                throw FixtureFailure.assertion("accepted invalid Direct endpoint")
            } catch PairedWorkspaceStoreError.invalidPairing {}
        }
        let initialSaved = try await store.save(initial)
        guard let account = memory.onlyAccount(), let initialBytes = try memory.read(account: account) else {
            throw FixtureFailure.assertion("write exactly one scoped pairing item")
        }
        let reopened = PairedWorkspaceStore(secureStore: memory)
        try check(try await reopened.load(scope: scope, devicePin: device) == initial, "restore pairing across owners")
        try check(try await reopened.loadSavedPairing(scope: scope, devicePin: device) == initialSaved,
                  "restore the same pairing publication across owners")
        try check(try await reopened.load(scope: otherScope, devicePin: device) == nil, "keep scopes distinct")
        do {
            _ = try await reopened.load(scope: scope, devicePin: foreign)
            throw FixtureFailure.assertion("restored another device's pairing")
        } catch PairedWorkspaceStoreError.wrongBinding {}
        do {
            _ = try await reopened.loadSavedPairing(scope: scope, devicePin: foreign)
            throw FixtureFailure.assertion("issued a saved pairing for another device")
        } catch PairedWorkspaceStoreError.wrongBinding {}

        let replacementPin = try PairedWorkspaceRecord(
            scope: scope, runtimePin: rival, devicePin: device, endpoint: "127.0.0.1:23458"
        )
        do {
            try await reopened.save(replacementPin)
            throw FixtureFailure.assertion("overwrote the runtime pin")
        } catch PairedWorkspaceStoreError.conflictingRuntimePin {}
        try check(try memory.read(account: account) == initialBytes, "conflict preserves the saved bytes")

        memory.refuseOneWrite()
        do {
            try await reopened.save(refreshed)
            throw FixtureFailure.assertion("failed endpoint write reported success")
        } catch FixtureFailure.injectedWrite {}
        try check(try await reopened.load(scope: scope, devicePin: device) == initial, "failed refresh preserves pairing")
        let refreshedSaved = try await reopened.save(refreshed)
        try check(try await reopened.load(scope: scope, devicePin: device) == refreshed, "refresh only matching endpoint")
        try check(!(try await reopened.forget(initialSaved)), "a delayed forget preserves the refreshed endpoint")
        guard let refreshedBytes = try memory.read(account: account) else {
            throw FixtureFailure.assertion("missing refreshed pairing")
        }

        try memory.write(Data("broken pairing".utf8), account: account)
        do {
            try await reopened.save(refreshed)
            throw FixtureFailure.assertion("silently overwrote corrupt pairing")
        } catch PairedWorkspaceStoreError.invalidStoredPairing {}
        let other = try PairedWorkspaceRecord(
            scope: otherScope, runtimePin: runtime, devicePin: device, endpoint: "127.0.0.1:23459"
        )
        try await reopened.save(other)
        let redirected = try JSONSerialization.data(withJSONObject: [
            "format": 1,
            "record": try JSONSerialization.jsonObject(with: JSONEncoder().encode(other)),
        ])
        try memory.write(redirected, account: account)
        do {
            _ = try await reopened.load(scope: scope, devicePin: device)
            throw FixtureFailure.assertion("accepted redirected scope")
        } catch PairedWorkspaceStoreError.wrongBinding {}
        try memory.write(refreshedBytes, account: account)

        let history = Data([0, 0xaa, 0xff, 10])
        try await reopened.saveHistory(history)
        let later = PairedWorkspaceStore(secureStore: memory)
        try check(try await later.loadHistory() == history, "preserve opaque history bytes")
        try check(try await later.forget(refreshedSaved), "forget exact saved pairing across owners")
        try check(!(try await later.forget(refreshedSaved)), "forget is idempotent")
        try check(try await later.load(scope: scope, devicePin: device) == nil, "forget prevents a local reconnect")
        let pairedAgain = try await later.save(refreshed)
        try check(!(try await later.forget(refreshedSaved)), "a delayed forget preserves an identical re-pair")
        try check(try await later.loadSavedPairing(scope: scope, devicePin: device) == pairedAgain,
                  "preserve the new publication with the same scope, pins and endpoint")
        try check(try await later.forget(pairedAgain), "forget the explicit re-pair selection")

        let legacy = try JSONSerialization.data(withJSONObject: [
            "format": 1,
            "record": try JSONSerialization.jsonObject(with: JSONEncoder().encode(initial)),
        ])
        try memory.write(legacy, account: account)
        guard let legacySaved = try await later.loadSavedPairing(scope: scope, devicePin: device) else {
            throw FixtureFailure.assertion("missing format-1 pairing")
        }
        try check(legacySaved.record == initial, "read a format-1 pairing")
        let republished = try await later.save(initial)
        try check(!(try await later.forget(legacySaved)), "legacy selection cannot remove its replacement")
        try check(try await later.forget(republished), "remove the republished pairing")
        try memory.write(legacy, account: account)
        guard let legacySelection = try await later.loadSavedPairing(scope: scope, devicePin: device) else {
            throw FixtureFailure.assertion("missing format-1 pairing selected for forget")
        }
        try check(try await later.forget(legacySelection), "allow explicit forget for a format-1 pairing")
        try check(try await later.load(scope: otherScope, devicePin: device) == other, "preserve a different pairing")
        try check(try await later.loadHistory() == history, "forget preserves the separate checkpoint")
    }

    private static func verifyDeviceIdentity() async throws {
        let memory = MemorySecretStore()
        let marker = "device-ed25519-pin-v1"
        let key = "device-ed25519-pkcs8-v1"
        let privateKey = privateKeyFixture(1)
        let differentKey = privateKeyFixture(2)
        let anotherEncoding = privateKey + Data([0])
        let pin = publicPin(10)
        let differentPin = publicPin(11)
        let derive: @Sendable (Data) throws -> Data = { data in
            if data == privateKey || data == anotherEncoding { return pin }
            if data == differentKey { return differentPin }
            throw FixtureFailure.assertion("invalid synthetic PKCS#8")
        }
        let identity = DeviceIdentityStore(secureStore: memory, derivePublicPin: derive)
        try check(try await identity.load() == nil, "report an unused identity namespace")
        try await rejectIdentity(.incompleteIdentity) { _ = try await identity.load(expectedPublicPin: pin) }
        try await rejectIdentity(.invalidExpectedPin) { _ = try await identity.load(expectedPublicPin: Data()) }
        try await rejectIdentity(.invalidPrivateKey) { _ = try await identity.provision(privateKey: Data([1])) }
        try check(try memory.read(account: marker) == nil, "invalid key leaves provisioning available")

        let provisioned = try await identity.provision(privateKey: privateKey)
        try check(provisioned.privateKey == privateKey && provisioned.publicPin == pin, "return the exact established identity")
        guard let savedMarker = try memory.read(account: marker) else {
            throw FixtureFailure.assertion("persist the immutable pin marker")
        }
        let saved = try JSONDecoder().decode(IdentityMarker.self, from: savedMarker)
        try check(saved.publicPin == pin && saved.keyDigest == Data(SHA256.hash(data: privateKey))
                  && saved.state == "established" && saved.generatedKey == nil, "mark the exact key established")
        try check(try memory.read(account: key) == privateKey, "persist exact PKCS#8 bytes")
        let reopened = DeviceIdentityStore(secureStore: memory, derivePublicPin: derive)
        try check(try await reopened.load(expectedPublicPin: pin) == provisioned, "restore exact identity across owners")
        try check(try await reopened.provision(privateKey: privateKey) == provisioned, "allow exact reprovisioning without replacement")
        try await rejectIdentity(.unexpectedPublicPin) { _ = try await reopened.load(expectedPublicPin: differentPin) }
        try await rejectIdentity(.differentProvisionedIdentity) {
            _ = try await reopened.provision(privateKey: differentKey)
        }
        try check(try await reopened.load() == provisioned, "conflicting provision leaves the previous key and pin")

        try memory.write(differentKey, account: key)
        try await rejectIdentity(.unexpectedPublicPin) { _ = try await reopened.load() }
        try await rejectIdentity(.unexpectedPublicPin) { _ = try await reopened.provision(privateKey: privateKey) }
        try memory.write(anotherEncoding, account: key)
        try await rejectIdentity(.corruptIdentity) { _ = try await reopened.load() }
        try memory.write(Data([0]), account: key)
        try await rejectIdentity(.corruptIdentity) { _ = try await reopened.load() }
        try memory.write(privateKey, account: key)
        try memory.write(Data([0]), account: marker)
        try await rejectIdentity(.corruptIdentity) { _ = try await reopened.load() }
        try memory.write(savedMarker, account: marker)
        _ = try memory.remove(account: key)
        try await rejectIdentity(.incompleteIdentity) { _ = try await reopened.load() }
        try await rejectIdentity(.incompleteIdentity) { _ = try await reopened.provision(privateKey: privateKey) }
        _ = try memory.remove(account: marker)
        try memory.write(privateKey, account: key)
        try await rejectIdentity(.incompleteIdentity) { _ = try await reopened.load() }

        let interrupted = MemorySecretStore()
        interrupted.refuseOneWrite(afterSuccessfulWrites: 1)
        let creating = DeviceIdentityStore(secureStore: interrupted, derivePublicPin: derive)
        do {
            _ = try await creating.provision(privateKey: privateKey)
            throw FixtureFailure.assertion("incomplete provisioning returned an identity")
        } catch FixtureFailure.injectedWrite {}
        guard let interruptedMarker = try interrupted.read(account: marker) else {
            throw FixtureFailure.assertion("creation interruption retains a marker")
        }
        let prepared = try JSONDecoder().decode(IdentityMarker.self, from: interruptedMarker)
        try check(prepared.publicPin == pin && prepared.keyDigest == Data(SHA256.hash(data: privateKey))
                  && prepared.state == "prepared" && prepared.generatedKey == nil,
                  "prepare binds the original pin and exact key digest")
        try check(try interrupted.read(account: key) == nil, "failed key publication leaves no established private key")
        let recovered = DeviceIdentityStore(secureStore: interrupted, derivePublicPin: derive)
        try await rejectIdentity(.incompleteIdentity) { _ = try await recovered.load() }
        try await rejectIdentity(.incompleteIdentity) { _ = try await recovered.loadOrCreate() }
        try await rejectIdentity(.unexpectedPublicPin) { _ = try await recovered.provision(privateKey: differentKey) }
        try await rejectIdentity(.differentProvisionedIdentity) { _ = try await recovered.provision(privateKey: anotherEncoding) }
        try check(try interrupted.read(account: marker) == interruptedMarker, "different retries preserve the marker")
        try check(try await recovered.provision(privateKey: privateKey) == provisioned, "exact key explicitly completes provisioning")
        try check(try await recovered.load() == provisioned, "completed retry establishes the identity")

        let staged = MemorySecretStore()
        staged.refuseOneWrite(afterSuccessfulWrites: 2)
        let stagedIdentity = DeviceIdentityStore(secureStore: staged, derivePublicPin: derive)
        do {
            _ = try await stagedIdentity.provision(privateKey: privateKey)
            throw FixtureFailure.assertion("uncommitted marker returned an identity")
        } catch FixtureFailure.injectedWrite {}
        try await rejectIdentity(.incompleteIdentity) { _ = try await stagedIdentity.load() }
        try check(try staged.read(account: key) == privateKey, "interrupted commit retains the staged key")
        try check(try await stagedIdentity.provision(privateKey: privateKey) == provisioned, "retry commits the same staged key")
    }

    private static func verifyDeviceBootstrap() async throws {
        // RFC 8032's first test vector fixes both the seed and the derived public key.
        let seed = Data([0x9d, 0x61, 0xb1, 0x9d, 0xef, 0xfd, 0x5a, 0x60, 0xba, 0x84, 0x4a, 0xf4, 0x92, 0xec,
                         0x2c, 0xc4, 0x44, 0x49, 0xc5, 0x69, 0x7b, 0x32, 0x69, 0x19, 0x70, 0x3b, 0xac, 0x03,
                         0x1c, 0xae, 0x7f, 0x60])
        let publicKey = Data([0xd7, 0x5a, 0x98, 0x01, 0x82, 0xb1, 0x0a, 0xb7, 0xd5, 0x4b, 0xfe, 0xd3, 0xc9,
                              0x64, 0x07, 0x3a, 0x0e, 0xe1, 0x72, 0xf3, 0xda, 0xa6, 0x23, 0x25, 0xaf, 0x02,
                              0x1a, 0x68, 0xf7, 0x07, 0x51, 0x1a])
        let keyPrefix = Data(privateKeyFixture(0).prefix(16))
        let pinPrefix = Data(publicPin(0).prefix(12))
        let derive: @Sendable (Data) throws -> Data = { key in
            guard key.count == 48, key.starts(with: keyPrefix) else {
                throw FixtureFailure.assertion("expected RFC 8410 PKCS#8")
            }
            let keyPair = try Curve25519.Signing.PrivateKey(rawRepresentation: key.suffix(32))
            return pinPrefix + keyPair.publicKey.rawRepresentation
        }
        let fill: @Sendable (UnsafeMutableRawBufferPointer) throws -> Void = { destination in
            try check(destination.count == 32, "draw exactly one Ed25519 seed")
            seed.withUnsafeBytes { destination.copyMemory(from: $0) }
        }
        let noDraw: @Sendable (UnsafeMutableRawBufferPointer) throws -> Void = { _ in
            throw FixtureFailure.assertion("drew new entropy for an existing identity")
        }

        let first = MemorySecretStore()
        let owner = DeviceIdentityStore(secureStore: first, fillRandom: fill, derivePublicPin: derive)
        let identity = try await owner.loadOrCreate()
        try check(identity.privateKey == keyPrefix + seed, "store the canonical seed-only key")
        try check(identity.publicPin == pinPrefix + publicKey, "derive the canonical pin for the known seed")
        let reopened = DeviceIdentityStore(secureStore: first, fillRandom: noDraw, derivePublicPin: derive)
        try check(try await reopened.loadOrCreate() == identity, "reopen the first installation without generating")

        let raced = MemorySecretStore()
        raced.publishOnNextInsert(from: first)
        let racingOwner = DeviceIdentityStore(secureStore: raced, fillRandom: { $0.initializeMemory(as: UInt8.self, repeating: 2) },
                                              derivePublicPin: derive)
        try check(try await racingOwner.loadOrCreate() == identity, "keep a concurrently established identity")
        try check(try await racingOwner.load() == identity, "loser leaves the winner's exact key and marker")

        let unavailable = MemorySecretStore()
        let failedEntropy = DeviceIdentityStore(secureStore: unavailable, fillRandom: { _ in
            throw DeviceIdentityStoreError.unavailableRandomness
        }, derivePublicPin: derive)
        try await rejectIdentity(.unavailableRandomness) { _ = try await failedEntropy.loadOrCreate() }
        try check(try await failedEntropy.load() == nil, "entropy failure leaves an uninitialized namespace")
        let fresh = DeviceIdentityStore(secureStore: unavailable, derivePublicPin: derive)
        let randomIdentity = try await fresh.loadOrCreate()
        try check(try await fresh.load(expectedPublicPin: randomIdentity.publicPin) == randomIdentity,
                  "system randomness generates a restorable identity")

        let keyAccount = "device-ed25519-pkcs8-v1"
        let markerAccount = "device-ed25519-pin-v1"
        let interrupted = MemorySecretStore()
        interrupted.refuseOneWrite(afterSuccessfulWrites: 1)
        let pending = DeviceIdentityStore(secureStore: interrupted, fillRandom: fill, derivePublicPin: derive)
        do {
            _ = try await pending.loadOrCreate()
            throw FixtureFailure.assertion("incomplete creation returned an identity")
        } catch FixtureFailure.injectedWrite {}
        let interruptedRestart = DeviceIdentityStore(secureStore: interrupted, fillRandom: noDraw, derivePublicPin: derive)
        try await rejectIdentity(.incompleteIdentity) { _ = try await interruptedRestart.load() }
        try check(try interrupted.read(account: keyAccount) == nil, "failure happened before inserting the key")
        guard let interruptedMarker = try interrupted.read(account: markerAccount) else {
            throw FixtureFailure.assertion("missing prepared marker after failed key insert")
        }
        let prepared = try JSONDecoder().decode(IdentityMarker.self, from: interruptedMarker)
        try check(prepared.generatedKey == identity.privateKey, "preserve the originally generated key in the marker")
        let corrupt = IdentityMarker(publicPin: prepared.publicPin, keyDigest: prepared.keyDigest,
                                     state: prepared.state, generatedKey: privateKeyFixture(2))
        let corruptMarker = try JSONEncoder().encode(corrupt)
        try interrupted.write(corruptMarker, account: markerAccount)
        try await rejectIdentity(.corruptIdentity) { _ = try await interruptedRestart.loadOrCreate() }
        try check(try interrupted.read(account: markerAccount) == corruptMarker, "preserve the corrupt marker for recovery")
        try interrupted.write(interruptedMarker, account: markerAccount)
        try check(try await interruptedRestart.loadOrCreate() == identity, "retry with the original key and no entropy")
        guard let establishedMarker = try interrupted.read(account: markerAccount) else {
            throw FixtureFailure.assertion("missing marker after completing setup")
        }
        let established = try JSONDecoder().decode(IdentityMarker.self, from: establishedMarker)
        try check(established.state == "established" && established.generatedKey == nil,
                  "remove the temporary key from the marker after publication")

        let staged = MemorySecretStore()
        staged.refuseOneWrite(afterSuccessfulWrites: 2)
        let stagedOwner = DeviceIdentityStore(secureStore: staged, fillRandom: fill, derivePublicPin: derive)
        do {
            _ = try await stagedOwner.loadOrCreate()
            throw FixtureFailure.assertion("unfinished marker publication returned an identity")
        } catch FixtureFailure.injectedWrite {}
        let stagedRestart = DeviceIdentityStore(secureStore: staged, fillRandom: noDraw, derivePublicPin: derive)
        try await rejectIdentity(.incompleteIdentity) { _ = try await stagedRestart.load() }
        guard let preparedMarker = try staged.read(account: markerAccount) else {
            throw FixtureFailure.assertion("missing prepared marker for the staged key")
        }
        try staged.write(privateKeyFixture(2), account: keyAccount)
        try await rejectIdentity(.unexpectedPublicPin) { _ = try await stagedRestart.loadOrCreate() }
        try check(try staged.read(account: markerAccount) == preparedMarker, "mismatched staged key preserves the marker")
        try staged.write(identity.privateKey, account: keyAccount)
        try check(try await stagedRestart.loadOrCreate() == identity, "finish publication with the exact staged key")

        _ = try first.remove(account: keyAccount)
        try await rejectIdentity(.incompleteIdentity) { _ = try await reopened.loadOrCreate() }
        try first.write(Data([0]), account: markerAccount)
        try await rejectIdentity(.corruptIdentity) { _ = try await reopened.loadOrCreate() }
    }

    private static func verifyDirectEnrollment() async throws {
        let memory = MemorySecretStore()
        let key = privateKeyFixture(20)
        let device = publicPin(21)
        let runtime = publicPin(22)
        let scope = Data(repeating: 23, count: 32)
        let code = "test-confirmed-invitation"
        let identities = DeviceIdentityStore(secureStore: memory) { candidate in
            try check(candidate == key, "derive the pin for the enrolled device key")
            return device
        }
        _ = try await identities.provision(privateKey: key)
        let pairings = PairedWorkspaceStore(secureStore: memory)
        let binding = try PairedWorkspaceRecord(
            scope: scope, runtimePin: runtime, devicePin: device, endpoint: "127.0.0.1:23456"
        )
        let refreshed = try PairedWorkspaceRecord(
            scope: scope, runtimePin: runtime, devicePin: device, endpoint: "127.0.0.1:23457"
        )
        let anotherRuntime = try PairedWorkspaceRecord(
            scope: scope, runtimePin: publicPin(24), devicePin: device, endpoint: binding.endpoint
        )
        let anotherDevice = try PairedWorkspaceRecord(
            scope: scope, runtimePin: runtime, devicePin: publicPin(25), endpoint: binding.endpoint
        )

        let initialExchange = HeldEnrollmentExchange()
        let initial = DirectEnrollmentOwner(identities: identities, pairings: pairings, inspect: { _, _ in binding }) {
            try await initialExchange.redeem($0, key: $1)
        }
        let enrollment = Task { try await initial.enroll(confirmedCode: code) }
        let request = await initialExchange.waitForRequest()
        try check(request.code == code && request.key == key, "redeem the exact confirmed code with the matching key")
        try check(try await pairings.load(scope: scope, devicePin: device) == nil, "advance only on acknowledgment")
        try await rejectEnrollment(.alreadyEnrolling) { _ = try await initial.enroll(confirmedCode: code) }
        try await initialExchange.acknowledge(binding)
        let saved = try await enrollment.value
        try check(saved.record == binding, "return the acknowledged pairing")
        try check(try await pairings.loadSavedPairing(scope: scope, devicePin: device) == saved,
                  "return the exact persisted pairing")

        let noNetwork: @Sendable (String, Data) async throws -> PairedWorkspaceRecord = { _, _ in
            throw FixtureFailure.assertion("invalid invitation reached redemption")
        }
        let conflicting = DirectEnrollmentOwner(
            identities: identities, pairings: pairings, inspect: { _, _ in anotherRuntime }, redeem: noNetwork
        )
        do {
            _ = try await conflicting.enroll(confirmedCode: code)
            throw FixtureFailure.assertion("joined a different runtime")
        } catch PairedWorkspaceStoreError.conflictingRuntimePin {}
        let foreign = DirectEnrollmentOwner(
            identities: identities, pairings: pairings, inspect: { _, _ in anotherDevice }, redeem: noNetwork
        )
        try await rejectIdentity(.unexpectedPublicPin) { _ = try await foreign.enroll(confirmedCode: code) }

        let mismatch = DirectEnrollmentOwner(identities: identities, pairings: pairings, inspect: { _, _ in refreshed }) {
            _, _ in binding
        }
        try await rejectEnrollment(.unexpectedAcknowledgment) { _ = try await mismatch.enroll(confirmedCode: code) }
        try check(try await pairings.loadSavedPairing(scope: scope, devicePin: device) == saved,
                  "refused pin and acknowledgment preserve the saved pairing")

        let staleExchange = HeldEnrollmentExchange()
        let refresh = DirectEnrollmentOwner(identities: identities, pairings: pairings, inspect: { _, _ in refreshed }) {
            try await staleExchange.redeem($0, key: $1)
        }
        let stale = Task { try await refresh.enroll(confirmedCode: code) }
        _ = await staleExchange.waitForRequest()
        try check(try await pairings.forget(saved), "forget the selected pairing during refresh")
        try await staleExchange.acknowledge(refreshed)
        try await rejectEnrollment(.pairingChanged) { _ = try await stale.value }
        try check(try await pairings.load(scope: scope, devicePin: device) == nil, "late acknowledgment cannot revive a forget")

        let cancelledExchange = HeldEnrollmentExchange()
        let pending = DirectEnrollmentOwner(identities: identities, pairings: pairings, inspect: { _, _ in refreshed }) {
            try await cancelledExchange.redeem($0, key: $1)
        }
        let cancelled = Task { try await pending.enroll(confirmedCode: code) }
        _ = await cancelledExchange.waitForRequest()
        cancelled.cancel()
        try await rejectEnrollment(.alreadyEnrolling) { _ = try await pending.enroll(confirmedCode: code) }
        try await cancelledExchange.acknowledge(refreshed)
        do {
            _ = try await cancelled.value
            throw FixtureFailure.assertion("cancelled enrollment returned a pairing")
        } catch is CancellationError {}
        try check(try await pairings.load(scope: scope, devicePin: device) == nil, "cancelled acknowledgment cannot persist")

        let retry = DirectEnrollmentOwner(identities: identities, pairings: pairings, inspect: { _, _ in refreshed }) {
            _, _ in refreshed
        }
        memory.refuseOneWrite()
        do {
            _ = try await retry.enroll(confirmedCode: code)
            throw FixtureFailure.assertion("failed write returned an acknowledged pairing")
        } catch FixtureFailure.injectedWrite {}
        try check(try await pairings.load(scope: scope, devicePin: device) == nil, "failed write leaves pairing absent")
        let retried = try await retry.enroll(confirmedCode: "test-fresh-invitation")
        try check(retried.record == refreshed, "a fresh enrollment succeeds after an interrupted save")
    }

    private static func rejectEnrollment(
        _ expected: DirectEnrollmentError,
        _ operation: () async throws -> Void
    ) async throws {
        do {
            try await operation()
        } catch let actual as DirectEnrollmentError where actual == expected {
            return
        }
        throw FixtureFailure.assertion("enrollment accepted unexpectedly")
    }

    private static func rejectIdentity(
        _ expected: DeviceIdentityStoreError,
        _ operation: () async throws -> Void
    ) async throws {
        do {
            try await operation()
        } catch let actual as DeviceIdentityStoreError where actual == expected {
            return
        }
        throw FixtureFailure.assertion("identity operation accepted unexpectedly")
    }

    private static func privateKeyFixture(_ value: UInt8) -> Data {
        Data([0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20])
            + Data(repeating: value, count: 32)
    }

    private static func publicPin(_ value: UInt8) -> Data {
        Data([0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00])
            + Data(repeating: value, count: 32)
    }

    private static func check(_ condition: Bool, _ description: String) throws {
        if !condition { throw FixtureFailure.assertion(description) }
    }
}
