import Foundation
import Network

enum DirectAppCompositionError: Error, Equatable {
    case sceneAlreadyOpen
    case retiredScene
    case retiredPresentation
    case invalidDirectLocation
    case missingDeviceIdentity
    case missingPairing
    case pairingChanged
}

/// Clears only the matching Welcome operation when a task finishes.
@MainActor
final class DirectWelcomeOperation {
    private var current: (id: UUID, task: Task<Void, Never>, cancellable: Bool)?

    var isRunning: Bool { current != nil }

    func start(cancellable: Bool, _ action: @escaping @MainActor () async -> Void) -> Task<Void, Never>? {
        guard current == nil else { return nil }
        let id = UUID()
        let task = Task { [weak self] in
            guard self?.current?.id == id else { return }
            defer { if self?.current?.id == id { self?.current = nil } }
            await action()
        }
        current = (id, task, cancellable)
        return task
    }

    func cancelLookup() -> Bool {
        guard current?.cancellable == true else { return false }
        cancel()
        return true
    }

    func cancel() {
        let task = current?.task
        current = nil
        task?.cancel()
    }
}

/// Shares one device enrollment and navigation owner across the app's scenes.
@MainActor
final class DirectAppComposition {
    struct Scene: Equatable, Sendable {
        let id: UInt64
        fileprivate let incarnation: UUID
    }

    enum ForgetResult: Equatable {
        case unchanged
        case removed
        case removedWithUnsavedHistory
    }

    @MainActor
    private final class MountedScene {
        let scene: Scene
        var presentation = UUID()
        var retire: (() -> Void)?
        var workspacePairing: SavedWorkspacePairing?
        var workspaceFolder: String?

        init(scene: Scene) {
            self.scene = scene
        }

        func replacePresentation() -> UUID {
            presentation = UUID()
            let previous = retire
            retire = nil
            workspacePairing = nil
            workspaceFolder = nil
            previous?()
            return presentation
        }

        func isCurrent(_ ticket: UUID) -> Bool {
            presentation == ticket
        }
    }

    let navigation: SceneNavigation
    private let identities: DeviceIdentityStore
    private let pairings: PairedWorkspaceStore
    private let enrollment: DirectEnrollmentOwner
    private let resolveFolder: @Sendable (PairedWorkspaceRecord, Data) throws -> String
    private let connect: @Sendable (PairedWorkspaceRecord, Data) throws -> DirectWorkspacePeer
    private var scenes: [UInt64: MountedScene] = [:]

    private init(
        navigation: SceneNavigation,
        identities: DeviceIdentityStore,
        pairings: PairedWorkspaceStore,
        enrollment: DirectEnrollmentOwner,
        resolveFolder: @escaping @Sendable (PairedWorkspaceRecord, Data) throws -> String,
        connect: @escaping @Sendable (PairedWorkspaceRecord, Data) throws -> DirectWorkspacePeer
    ) {
        self.navigation = navigation
        self.identities = identities
        self.pairings = pairings
        self.enrollment = enrollment
        self.resolveFolder = resolveFolder
        self.connect = connect
    }

    static func restore(
        identities: DeviceIdentityStore,
        pairings: PairedWorkspaceStore,
        enrollment: DirectEnrollmentOwner,
        resolveFolder: @escaping @Sendable (PairedWorkspaceRecord, Data) throws -> String,
        connect: @escaping @Sendable (PairedWorkspaceRecord, Data) throws -> DirectWorkspacePeer
    ) async throws -> DirectAppComposition {
        let navigation: SceneNavigation
        if let checkpoint = try await pairings.loadHistory() {
            navigation = try SceneNavigation.fromHistory(checkpoint: checkpoint)
        } else {
            navigation = SceneNavigation()
        }
        return DirectAppComposition(
            navigation: navigation, identities: identities, pairings: pairings, enrollment: enrollment,
            resolveFolder: resolveFolder, connect: connect
        )
    }

    func openScene(_ id: UInt64) throws -> Scene {
        guard scenes[id] == nil, try navigation.openScene(scene: id, preferred: nil) else {
            throw DirectAppCompositionError.sceneAlreadyOpen
        }
        let scene = Scene(id: id, incarnation: UUID())
        scenes[id] = MountedScene(scene: scene)
        return scene
    }

    @discardableResult
    func closeScene(_ scene: Scene) throws -> Bool {
        guard let mounted = scenes[scene.id], mounted.scene == scene else { return false }
        scenes.removeValue(forKey: scene.id)
        _ = mounted.replacePresentation()
        return try navigation.closeScene(scene: scene.id)
    }

    func enrollmentController(
        for scene: Scene, didEnroll: @escaping (SavedWorkspacePairing) -> Void
    ) throws -> DirectEnrollmentController {
        let mounted = try requireScene(scene)
        let ticket = mounted.replacePresentation()
        let controller = DirectEnrollmentController(owner: enrollment) { [weak mounted] saved in
            guard mounted?.isCurrent(ticket) == true else { return }
            didEnroll(saved)
        }
        mounted.retire = { controller.retireScene() }
        return controller
    }

    /// Resolves the remote folder over the same saved binding used to open it.
    func workspaceController(
        for scene: Scene, scope: Data, remoteHost: UInt64, expectedPairing: SavedWorkspacePairing? = nil,
        writeTerminalOutput: (@MainActor (String) -> Void)? = nil,
        pathMonitor: NWPathMonitor? = NWPathMonitor()
    ) async throws -> (controller: DirectWorkspaceController, location: WorkspaceLocation) {
        try Task.checkCancellation()
        guard scope.count == 32, remoteHost != 0 else {
            throw DirectAppCompositionError.invalidDirectLocation
        }
        let mounted = try requireScene(scene)
        let ticket = mounted.replacePresentation()
        mounted.workspacePairing = expectedPairing
        guard let identity = try await identities.load() else {
            throw DirectAppCompositionError.missingDeviceIdentity
        }
        guard let saved = try await pairings.loadSavedPairing(scope: scope, devicePin: identity.publicPin) else {
            throw DirectAppCompositionError.missingPairing
        }
        guard expectedPairing == nil || expectedPairing == saved else {
            throw DirectAppCompositionError.pairingChanged
        }
        try Task.checkCancellation()
        guard mounted.isCurrent(ticket) else { throw DirectAppCompositionError.retiredPresentation }
        mounted.workspacePairing = saved
        let folder = try await Task.detached { [resolveFolder] in
            try resolveFolder(saved.record, identity.privateKey)
        }.value
        try Task.checkCancellation()
        guard try await pairings.loadSavedPairing(scope: scope, devicePin: identity.publicPin) == saved else {
            throw DirectAppCompositionError.pairingChanged
        }
        try Task.checkCancellation()
        guard mounted.isCurrent(ticket) else { throw DirectAppCompositionError.retiredPresentation }
        mounted.workspaceFolder = folder
        let location = WorkspaceLocation(folder: folder, remoteHost: remoteHost)

        let controller = DirectWorkspaceController(
            navigation: navigation, scene: scene.id, location: location,
            checkpointHistory: { [pairings, navigation] in
                try await pairings.checkpointHistory(from: navigation)
            },
            writeTerminalOutput: writeTerminalOutput, pathMonitor: pathMonitor
        ) {
            [weak mounted, identities, pairings, connect] in
            guard let identity = try await identities.load(expectedPublicPin: saved.record.devicePin) else {
                throw DirectAppCompositionError.missingDeviceIdentity
            }
            guard try await pairings.loadSavedPairing(scope: scope, devicePin: identity.publicPin) == saved else {
                throw DirectAppCompositionError.pairingChanged
            }
            try Task.checkCancellation()
            guard await mounted?.isCurrent(ticket) == true else { throw DirectAppCompositionError.retiredPresentation }
            let peer = try await Task.detached { try connect(saved.record, identity.privateKey) }.value
            do {
                guard try await pairings.loadSavedPairing(scope: scope, devicePin: identity.publicPin) == saved else {
                    throw DirectAppCompositionError.pairingChanged
                }
                try Task.checkCancellation()
                guard await mounted?.isCurrent(ticket) == true else {
                    throw DirectAppCompositionError.retiredPresentation
                }
                return peer
            } catch {
                await Task.detached { peer.close() }.value
                throw error
            }
        }
        mounted.retire = { controller.retireScene() }
        return (controller, location)
    }

    func forgetWorkspace(_ choice: DirectWorkspaceChoice, from scene: Scene) async throws -> ForgetResult {
        _ = try requireScene(scene)
        let record = choice.pairing.record
        let affected = scenes.filter { _, mounted in
            mounted.workspacePairing?.record.scope == record.scope &&
                mounted.workspacePairing?.record.devicePin == record.devicePin
        }
        // A confirmed removal also retires older open presentations of this scope.
        // A presentation created after a re-pair has a different ticket.
        let presentations = affected.mapValues(\.presentation)
        let knownFolders = affected.values.compactMap(\.workspaceFolder)
        let snapshot = try navigation.sceneSnapshot(scene: scene.id)
        let remembered = (snapshot?.recent ?? []) + (snapshot?.sidebar ?? [])
        let folders = Set(knownFolders + remembered.filter { $0.remoteHost == choice.remoteHost }.map(\.folder))
        let result = try await pairings.forgetWorkspace(
            choice, navigation: navigation, scenes: Array(scenes.keys), folders: folders
        )
        if result != .unchanged {
            for (id, mounted) in scenes {
                if mounted.workspacePairing == choice.pairing || presentations[id] == mounted.presentation {
                    _ = mounted.replacePresentation()
                }
            }
        }
        return result
    }

    func checkpointHistory() async throws {
        try await pairings.checkpointHistory(from: navigation)
    }

    private func requireScene(_ scene: Scene) throws -> MountedScene {
        guard let mounted = scenes[scene.id], mounted.scene == scene else {
            throw DirectAppCompositionError.retiredScene
        }
        return mounted
    }
}

private extension PairedWorkspaceStore {
    func forgetWorkspace(
        _ choice: DirectWorkspaceChoice, navigation: SceneNavigation, scenes: [UInt64], folders: Set<String>
    ) throws -> DirectAppComposition.ForgetResult {
        try Task.checkCancellation()
        guard try forget(choice.pairing) else { return .unchanged }
        // Keep navigation cleanup ordered with publication of subsequent pairings.
        do {
            var forgotten = folders
            for scene in scenes {
                guard let snapshot = try navigation.sceneSnapshot(scene: scene) else { continue }
                let locations = snapshot.recent + snapshot.sidebar + [snapshot.selected, snapshot.opening].compactMap { $0 }
                for location in locations where location.remoteHost == choice.remoteHost {
                    forgotten.insert(location.folder)
                }
            }
            for folder in forgotten {
                _ = try navigation.forgetWorkspace(
                    workspace: WorkspaceLocation(folder: folder, remoteHost: choice.remoteHost)
                )
            }
            try checkpointHistory(from: navigation)
            return .removed
        } catch {
            return .removedWithUnsavedHistory
        }
    }

    func checkpointHistory(from navigation: SceneNavigation) throws {
        // Capture and write on the same actor so overlapping checkpoints cannot write older captured bytes last.
        try saveHistory(navigation.historyCheckpoint())
    }
}
