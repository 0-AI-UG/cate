import Foundation

enum DirectEnrollmentError: Error, Equatable {
    case alreadyEnrolling
    case missingDeviceIdentity
    case unexpectedAcknowledgment
    case pairingChanged
}

/// Redeems a confirmed Direct invitation through the authenticated bridge.
actor DirectEnrollmentOwner {
    private let identities: DeviceIdentityStore
    private let pairings: PairedWorkspaceStore
    private let inspect: @Sendable (String, Data) throws -> PairedWorkspaceRecord
    private let redeem: @Sendable (String, Data) async throws -> PairedWorkspaceRecord
    private var enrolling = false

    init(
        identities: DeviceIdentityStore,
        pairings: PairedWorkspaceStore,
        inspect: @escaping @Sendable (String, Data) throws -> PairedWorkspaceRecord,
        redeem: @escaping @Sendable (String, Data) async throws -> PairedWorkspaceRecord
    ) {
        self.identities = identities
        self.pairings = pairings
        self.inspect = inspect
        self.redeem = redeem
    }

    func enroll(confirmedCode: String) async throws -> SavedWorkspacePairing {
        guard !enrolling else { throw DirectEnrollmentError.alreadyEnrolling }
        try Task.checkCancellation()
        enrolling = true
        defer { enrolling = false }

        // An invitation names no device: the host binds this device's key.
        guard let identity = try await identities.load() else {
            throw DirectEnrollmentError.missingDeviceIdentity
        }
        let candidate = try inspect(confirmedCode, identity.publicPin)
        guard candidate.devicePin == identity.publicPin else { throw DeviceIdentityStoreError.unexpectedPublicPin }
        let previous = try await pairings.loadSavedPairing(scope: candidate.scope, devicePin: identity.publicPin)
        if let previous, previous.record.runtimePin != candidate.runtimePin {
            throw PairedWorkspaceStoreError.conflictingRuntimePin
        }
        try Task.checkCancellation()
        let acknowledgment = try await redeem(confirmedCode, identity.privateKey)
        try Task.checkCancellation()
        guard acknowledgment == candidate else { throw DirectEnrollmentError.unexpectedAcknowledgment }
        return try await pairings.saveAcknowledgedEnrollment(acknowledgment, replacing: previous)
    }
}

private extension PairedWorkspaceStore {
    func saveAcknowledgedEnrollment(
        _ record: PairedWorkspaceRecord, replacing previous: SavedWorkspacePairing?
    ) throws -> SavedWorkspacePairing {
        let current = try loadSavedPairing(scope: record.scope, devicePin: record.devicePin)
        guard current == previous else { throw DirectEnrollmentError.pairingChanged }
        try Task.checkCancellation()
        return try save(record)
    }
}
