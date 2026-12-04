import OSLog
import UIKit

private enum MobileAppError: Error {
    case unavailableApp
    case invalidSelection
}

private struct MobileDirectPorts: Sendable {
    let derivePin: @Sendable (Data) throws -> Data
    let deviceCode: @Sendable (Data) throws -> String
    let inspect: @Sendable (String) throws -> PairedWorkspaceRecord
    let redeem: @Sendable (String, Data) throws -> PairedWorkspaceRecord
    let resolveFolder: @Sendable (PairedWorkspaceRecord, Data) throws -> String
    let connect: @Sendable (PairedWorkspaceRecord, Data) throws -> DirectWorkspacePeer

    static var native: Self {
        Self(
            derivePin: { try devicePublicPin(deviceKey: $0) },
            deviceCode: { try publicDirectDeviceCode(publicPin: $0) },
            inspect: { try record(inspectDirectInvitation(code: $0)) },
            redeem: { try record(redeemDirectInvitation(code: $0, deviceKey: $1)) },
            resolveFolder: {
                try workspaceFolder(address: $0.endpoint, runtimePin: $0.runtimePin, deviceKey: $1)
            },
            connect: {
                try DirectWorkspacePeer.connect(address: $0.endpoint, runtimePin: $0.runtimePin, deviceKey: $1)
            }
        )
    }

    private static func record(_ binding: DirectPairingBinding) throws -> PairedWorkspaceRecord {
        try PairedWorkspaceRecord(
            scope: Data(binding.scope), runtimePin: Data(binding.runtimePin),
            devicePin: Data(binding.devicePin), endpoint: binding.endpoint
        )
    }
}

@MainActor
private final class MobileAppSession {
    let composition: DirectAppComposition
    let deviceCode: String
    private let pairings: PairedWorkspaceStore
    private let devicePin: Data
    private let legacyScope: Data?
    private var choices: [DirectWorkspaceChoice]
    private var nextScene: UInt64 = 1

    private init(composition: DirectAppComposition, deviceCode: String, pairings: PairedWorkspaceStore,
                 devicePin: Data, legacyScope: Data?, choices: [DirectWorkspaceChoice]) {
        self.composition = composition
        self.deviceCode = deviceCode
        self.pairings = pairings
        self.devicePin = devicePin
        self.legacyScope = legacyScope
        self.choices = choices
    }

    static func restore(secrets: any DeviceIdentitySecretStore, ports: MobileDirectPorts) async throws -> Self {
        let identities = DeviceIdentityStore(secureStore: secrets, derivePublicPin: ports.derivePin)
        let pairings = PairedWorkspaceStore(secureStore: secrets)
        let identity = try await identities.loadOrCreate()
        let (deviceCode, legacyScope) = try await Task.detached { [pin = identity.publicPin] in
            let legacy = try secrets.read(account: "selected-direct-workspace-v1")
            guard legacy == nil || legacy?.count == 32 else { throw MobileAppError.invalidSelection }
            return (try ports.deviceCode(pin), legacy)
        }.value
        let choices = try await pairings.workspaceChoices(devicePin: identity.publicPin, legacyScope: legacyScope)
        let enrollment = DirectEnrollmentOwner(identities: identities, pairings: pairings, inspect: ports.inspect) {
            code, key in try await Task.detached { try ports.redeem(code, key) }.value
        }
        let composition = try await DirectAppComposition.restore(
            identities: identities, pairings: pairings, enrollment: enrollment,
            resolveFolder: ports.resolveFolder, connect: ports.connect
        )
        return Self(composition: composition, deviceCode: deviceCode, pairings: pairings,
                    devicePin: identity.publicPin, legacyScope: legacyScope, choices: choices)
    }

    func openScene() throws -> DirectAppComposition.Scene {
        guard nextScene < UInt64.max else { throw MobileAppError.unavailableApp }
        let scene = try composition.openScene(nextScene)
        nextScene += 1
        return scene
    }

    func refreshPairings() async throws {
        let choices = try await pairings.workspaceChoices(devicePin: devicePin, legacyScope: legacyScope)
        try Task.checkCancellation()
        self.choices = choices
    }

    func workspaceRows(scene: DirectAppComposition.Scene) -> [DirectWelcomeController.WorkspaceRow] {
        let snapshot = try? composition.navigation.sceneSnapshot(scene: scene.id)
        return DirectWelcomeController.WorkspaceRow.recentFirst(
            choices: choices, recent: snapshot?.recent ?? [], sidebar: snapshot?.sidebar ?? []
        )
    }
}

@main
@MainActor
final class CateMobileAppDelegate: UIResponder, UIApplicationDelegate {
    private var startup: Task<MobileAppSession, Error>?
    /// This device's APNs registration, shared by every open workspace.
    let pushTokens = APNsPushTokens(keys: .production())

    func application(
        _ application: UIApplication, didFinishLaunchingWithOptions options: [UIApplication.LaunchOptionsKey: Any]?
    ) -> Bool {
        pushTokens.resume()
        return true
    }

    func application(_ application: UIApplication, didRegisterForRemoteNotificationsWithDeviceToken deviceToken: Data) {
        pushTokens.registered(deviceToken: deviceToken)
    }

    func application(_ application: UIApplication, didFailToRegisterForRemoteNotificationsWithError error: any Error) {
        pushTokens.failed(error)
    }

    func application(
        _ application: UIApplication, configurationForConnecting session: UISceneSession,
        options: UIScene.ConnectionOptions
    ) -> UISceneConfiguration {
        let configuration = UISceneConfiguration(name: nil, sessionRole: session.role)
        configuration.delegateClass = CateMobileSceneDelegate.self
        return configuration
    }

    fileprivate func session() async throws -> MobileAppSession {
        if let startup { return try await startup.value }
        guard let bundle = Bundle.main.bundleIdentifier else { throw MobileAppError.unavailableApp }
        let secrets = try KeychainPairedWorkspaceStore(service: bundle + ".direct")
        let task = Task { try await MobileAppSession.restore(secrets: secrets, ports: .native) }
        startup = task
        do {
            return try await task.value
        } catch {
            startup = nil
            throw error
        }
    }
}

@MainActor
final class CateMobileSceneDelegate: UIResponder, UIWindowSceneDelegate, UINavigationControllerDelegate {
    var window: UIWindow?

    private var mounted: (app: MobileAppSession, scene: DirectAppComposition.Scene)?
    private var welcome: DirectWelcomeController?
    private var navigation: UINavigationController?
    private let operation = DirectWelcomeOperation()
    private var generation = UUID()
    private var childShown = false

    func scene(_ scene: UIScene, willConnectTo session: UISceneSession, options: UIScene.ConnectionOptions) {
        guard let windowScene = scene as? UIWindowScene else { return }
        let welcome = DirectWelcomeController()
        welcome.copyDeviceCode = { [weak self] in self?.copyDeviceCode() }
        welcome.pairWorkspace = { [weak self] in self?.showPairing() }
        welcome.openWorkspace = { [weak self] choice in self?.openWorkspace(choice) }
        welcome.forgetWorkspace = { [weak self] choice in self?.forgetWorkspace(choice) }
        welcome.refreshWorkspaces = { [weak self] in self?.refreshSavedWorkspaces() }
        welcome.cancelWorkspaceLookup = { [weak self] in self?.cancelWorkspaceLookup() }
        welcome.retry = { [weak self] in self?.prepare() }

        let navigation = UINavigationController(rootViewController: welcome)
        navigation.delegate = self
        let window = UIWindow(windowScene: windowScene)
        window.rootViewController = navigation
        self.welcome = welcome
        self.navigation = navigation
        self.window = window
        window.makeKeyAndVisible()
        prepare()
    }

    func sceneWillResignActive(_ scene: UIScene) {
        (navigation?.topViewController as? DirectWorkspaceController)?.sceneWillResignActive()
        checkpointHistory()
    }

    func sceneDidEnterBackground(_ scene: UIScene) {
        (navigation?.topViewController as? DirectWorkspaceController)?.sceneDidEnterBackground()
    }

    func sceneDidBecomeActive(_ scene: UIScene) {
        (navigation?.topViewController as? DirectWorkspaceController)?.sceneDidBecomeActive()
    }

    func sceneDidDisconnect(_ scene: UIScene) {
        checkpointHistory()
        generation = UUID()
        operation.cancel()
        if let mounted { _ = try? mounted.app.composition.closeScene(mounted.scene) }
        mounted = nil
        childShown = false
        navigation = nil
        welcome = nil
        window = nil
    }

    func navigationController(
        _ navigationController: UINavigationController, didShow viewController: UIViewController, animated: Bool
    ) {
        guard viewController === welcome, childShown, let mounted else { return }
        childShown = false
        do {
            try mounted.app.composition.closeScene(mounted.scene)
            self.mounted = (mounted.app, try mounted.app.composition.openScene(mounted.scene.id))
            if !operation.isRunning { showReady() }
            checkpointHistory()
        } catch {
            self.mounted = nil
            welcome?.show(.unavailable("Couldn’t reopen this scene."))
        }
    }

    private func prepare() {
        perform("Preparing this device…", failure: "Couldn’t load this device’s workspace settings.") { owner in
            guard let delegate = UIApplication.shared.delegate as? CateMobileAppDelegate else {
                throw MobileAppError.unavailableApp
            }
            let app = try await delegate.session()
            try Task.checkCancellation()
            owner.mounted = (app, try app.openScene())
            owner.showReady()
            if let bundle = Bundle.main.bundleIdentifier {
                Logger(subsystem: bundle, category: "startup").notice("Direct workspace services initialized")
            }
        }
    }

    private func copyDeviceCode() {
        guard !operation.isRunning, let mounted else { return }
        UIPasteboard.general.string = mounted.app.deviceCode
        showReady(message: "Device key copied. Send it to the workspace host to request a Direct invitation.")
    }

    private func showPairing() {
        guard !operation.isRunning, let mounted, let navigation else { return }
        do {
            let controller = try mounted.app.composition.enrollmentController(for: mounted.scene) { [weak self] saved in
                self?.didEnroll(saved)
            }
            childShown = true
            navigation.pushViewController(controller, animated: true)
        } catch {
            showReady(message: "Couldn’t show pairing. Try again.")
        }
    }

    private func didEnroll(_: SavedWorkspacePairing) {
        guard let mounted else { return }
        perform("Loading saved workspaces…", failure: "Couldn’t reload saved workspaces. Use Refresh Saved Workspaces to try again.") { owner in
            try await mounted.app.refreshPairings()
            try Task.checkCancellation()
            owner.navigation?.popToRootViewController(animated: true)
            owner.showReady(message: "Workspace paired. Open it when you’re ready.")
        }
    }

    private func refreshSavedWorkspaces() {
        guard let mounted else { return }
        perform("Loading saved workspaces…", failure: "Couldn’t refresh saved workspaces. Try again.") { owner in
            try await mounted.app.refreshPairings()
            try Task.checkCancellation()
            owner.showReady()
        }
    }

    private func openWorkspace(_ choice: DirectWorkspaceChoice) {
        guard let mounted else { return }
        perform("Finding the workspace…", failure: "Couldn’t reach the saved workspace. Try again or refresh its pairing.",
                cancellable: true) {
            owner in
            let controller: DirectWorkspaceController
            do {
                (controller, _) = try await mounted.app.composition.workspaceController(
                    for: mounted.scene, scope: choice.pairing.record.scope, remoteHost: choice.remoteHost,
                    expectedPairing: choice.pairing
                )
            } catch DirectAppCompositionError.missingPairing, DirectAppCompositionError.pairingChanged {
                try await mounted.app.refreshPairings()
                throw DirectAppCompositionError.pairingChanged
            }
            try Task.checkCancellation()
            controller.pushTokens = (UIApplication.shared.delegate as? CateMobileAppDelegate)?.pushTokens
            owner.childShown = true
            owner.navigation?.pushViewController(controller, animated: true)
        }
    }

    private func cancelWorkspaceLookup() {
        guard operation.cancelLookup() else { return }
        showReady()
    }

    private func forgetWorkspace(_ choice: DirectWorkspaceChoice) {
        guard let mounted else { return }
        perform("Removing the saved workspace…", failure: "Couldn’t update saved workspaces. Try again.") { owner in
            let result = try await mounted.app.composition.forgetWorkspace(choice, from: mounted.scene)
            try await mounted.app.refreshPairings()
            try Task.checkCancellation()
            switch result {
            case .unchanged:
                owner.showReady(message: "The saved pairing changed. Choose the current workspace to forget it.")
            case .removed:
                owner.showReady(message: "Workspace removed from this device.")
            case .removedWithUnsavedHistory:
                owner.showReady(message: "Workspace removed. Couldn’t save workspace history.")
            }
        }
    }

    private func perform(
        _ progress: String, failure: String, cancellable: Bool = false,
        _ action: @escaping (CateMobileSceneDelegate) async throws -> Void
    ) {
        let generation = self.generation
        let started = operation.start(cancellable: cancellable) { [weak self] in
            guard let self else { return }
            do {
                try await action(self)
            } catch {
                guard self.generation == generation, !Task.isCancelled else { return }
                if self.mounted == nil {
                    self.welcome?.show(.unavailable(failure))
                } else {
                    self.navigation?.popToRootViewController(animated: true)
                    self.showReady(message: failure)
                }
            }
        }
        if started != nil { welcome?.show(.waiting(progress, cancellable: cancellable)) }
    }

    private func showReady(message: String? = nil) {
        guard let mounted else { return }
        let rows = mounted.app.workspaceRows(scene: mounted.scene)
        welcome?.show(.ready(
            workspaces: rows,
            message: message ?? (rows.isEmpty ? "Copy your device key and ask the host for a Direct invitation." : "Choose a paired workspace.")
        ))
    }

    private func checkpointHistory() {
        guard let app = mounted?.app else { return }
        let generation = self.generation
        Task { [weak self] in
            do {
                try await app.composition.checkpointHistory()
            } catch {
                guard let self, self.generation == generation, !self.operation.isRunning,
                      self.navigation?.topViewController === self.welcome else { return }
                self.showReady(message: "Couldn’t save workspace history.")
            }
        }
    }
}
