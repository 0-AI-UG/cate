import CryptoKit
import Synchronization
import UIKit
import UserNotifications
import WebKit

@main
final class DirectAppFixture: UIResponder, UIApplicationDelegate {
    func application(_ application: UIApplication,
                     configurationForConnecting session: UISceneSession,
                     options: UIScene.ConnectionOptions) -> UISceneConfiguration {
        let configuration = UISceneConfiguration(name: nil, sessionRole: session.role)
        configuration.delegateClass = DirectAppScene.self
        return configuration
    }
}

private final class DirectAppScene: UIResponder, UIWindowSceneDelegate {
    var window: UIWindow?

    private struct ForegroundExercise {
        let controller: DirectWorkspaceController
        let background: () throws -> Void
        let activate: () throws -> Void
    }

    private var foregroundExercise: ForegroundExercise?

    private final class FixtureNavigationController: UINavigationController {
        @discardableResult
        override func popViewController(animated: Bool) -> UIViewController? {
            // Match the fixture's nonanimated pushes so it can verify the
            // actual destination without relying on the Simulator animator.
            super.popViewController(animated: false)
        }
    }

    private final class NavigationAppearance: NSObject, UINavigationControllerDelegate {
        private(set) weak var shown: UIViewController?

        func navigationController(_ navigation: UINavigationController,
                                  didShow controller: UIViewController, animated: Bool) {
            shown = controller
        }

        func showsWelcome(_ welcome: DirectWelcomeController, in navigation: UINavigationController,
                          on window: UIWindow) -> Bool {
            shown === welcome && window.isKeyWindow && !window.isHidden
                && window.rootViewController === navigation && navigation.viewControllers.count == 1
                && navigation.topViewController === welcome && navigation.visibleViewController === welcome
                && welcome.viewIfLoaded?.window === window && welcome.viewIfLoaded?.isHidden == false
        }
    }

    private final class ConnectionWitness: Sendable {
        private let count = Mutex(0)

        var attempts: Int { count.withLock { $0 } }

        func recordAttempt() { count.withLock { $0 += 1 } }
    }

    func sceneWillResignActive(_ scene: UIScene) {
        foregroundExercise?.controller.sceneWillResignActive()
    }

    func sceneDidEnterBackground(_ scene: UIScene) {
        guard let exercise = foregroundExercise else { return }
        exercise.controller.sceneDidEnterBackground()
        do { try exercise.background() } catch {
            try? report("UIKit Direct background callback failed: \(error)")
        }
    }

    func sceneDidBecomeActive(_ scene: UIScene) {
        guard let exercise = foregroundExercise else { return }
        do {
            try exercise.activate()
            exercise.controller.sceneDidBecomeActive()
        } catch {
            try? report("UIKit Direct activation callback failed: \(error)")
        }
    }

    private struct Configuration: Decodable, Sendable {
        let devicePin: [UInt8]
        let invitation: String
        let worktrees: Bool?

        enum CodingKeys: String, CodingKey {
            case invitation, worktrees
            case devicePin = "device_pin"
        }
    }

    private struct FixtureContext: Codable {
        let record: PairedWorkspaceRecord

        var scope: Data { record.scope }
        var devicePin: Data { record.devicePin }

        static let account = "fixture-workspace-context"
    }

    private struct DeviceReservation: Decodable {
        let publicPin: Data
        let state: String
        let generatedKey: Data?

        static let markerAccount = "device-ed25519-pin-v1"
        static let keyAccount = "device-ed25519-pkcs8-v1"
    }

    private struct InterruptKeyPublication: DeviceIdentitySecretStore {
        struct Interrupted: Error {}

        let keychain: KeychainPairedWorkspaceStore

        func accounts() throws -> [String] { try keychain.accounts() }
        func read(account: String) throws -> Data? { try keychain.read(account: account) }
        func write(_ data: Data, account: String) throws { try keychain.write(data, account: account) }
        func remove(account: String) throws -> Bool { try keychain.remove(account: account) }

        func insert(_ data: Data, account: String) throws -> Bool {
            if account == DeviceReservation.keyAccount { throw Interrupted() }
            return try keychain.insert(data, account: account)
        }
    }

    private final class InterruptHistoryWrite: PairedWorkspaceSecretStore {
        struct Interrupted: Error {}

        private let keychain: KeychainPairedWorkspaceStore
        private let state = Mutex((interrupt: false, completed: 0))

        init(keychain: KeychainPairedWorkspaceStore) {
            self.keychain = keychain
        }

        var completedCheckpoints: Int { state.withLock { $0.completed } }

        func interruptNextCheckpoint() {
            state.withLock { $0.interrupt = true }
        }

        func accounts() throws -> [String] { try keychain.accounts() }
        func read(account: String) throws -> Data? { try keychain.read(account: account) }
        func remove(account: String) throws -> Bool { try keychain.remove(account: account) }

        func write(_ data: Data, account: String) throws {
            let checkpoint = account == "workspace-history-v1"
            if checkpoint && state.withLock({ state in
                let interrupt = state.interrupt
                state.interrupt = false
                return interrupt
            }) {
                throw Interrupted()
            }
            try keychain.write(data, account: account)
            if checkpoint { state.withLock { $0.completed += 1 } }
        }
    }

    private final class PauseFolderLookup: Sendable {
        private enum State { case idle, armed, waiting }
        private struct TimedOut: Error {}
        private let state = Mutex(State.idle)
        private let resumed = DispatchSemaphore(value: 0)

        var isWaiting: Bool { state.withLock { $0 == .waiting } }

        func arm() { state.withLock { $0 = .armed } }

        func pauseIfArmed() throws {
            let shouldPause = state.withLock { state in
                guard state == .armed else { return false }
                state = .waiting
                return true
            }
            if shouldPause && resumed.wait(timeout: .now() + .seconds(15)) == .timedOut {
                throw TimedOut()
            }
        }

        func resume() {
            let wasWaiting = state.withLock { state in
                let wasWaiting = state == .waiting
                state = .idle
                return wasWaiting
            }
            if wasWaiting { resumed.signal() }
        }
    }

    func scene(_ scene: UIScene, willConnectTo session: UISceneSession,
               options: UIScene.ConnectionOptions) {
        guard let scene = scene as? UIWindowScene else { return }
        Task { @MainActor in
            do {
                try await report(exercise(scene))
            } catch {
                try? report("UIKit Direct app fixture failed: \(error)")
            }
        }
    }

    private func exercise(_ windowScene: UIWindowScene) async throws -> String {
        let arguments = Array(CommandLine.arguments.dropFirst())
        let prefix = "dev.cate.mobile-direct-fixture."
        guard Self.isSimulator, arguments.count >= 3,
              arguments[arguments.count - 2] == "--fixture-keychain",
              let service = arguments.last, service.hasPrefix(prefix),
              UUID(uuidString: String(service.dropFirst(prefix.count))) != nil else {
            throw FixtureFailure.requirement("expected an isolated simulator Keychain namespace")
        }
        let input = Array(arguments.dropLast(2))
        let restoring = input == ["--restore-direct"]
        let secrets = try KeychainPairedWorkspaceStore(service: service)
        let identities = DeviceIdentityStore(secureStore: secrets) {
            try devicePublicPin(deviceKey: $0)
        }
        if input == ["--push-key"] || input == ["--push-deliver"] {
            return try await exercisePush(keys: PushKeyStore(service: "\(service).push"),
                                          creating: input == ["--push-key"])
        }
        if input == ["--interrupt-device-setup"] {
            let interrupted = DeviceIdentityStore(secureStore: InterruptKeyPublication(keychain: secrets)) {
                try devicePublicPin(deviceKey: $0)
            }
            do {
                _ = try await interrupted.loadOrCreate()
                throw FixtureFailure.requirement("device key insertion did not stop")
            } catch is InterruptKeyPublication.Interrupted {
                let reservation = try Self.deviceReservation(secrets)
                guard reservation.state == "prepared", let generatedKey = reservation.generatedKey,
                      try devicePublicPin(deviceKey: generatedKey) == reservation.publicPin,
                      try secrets.read(account: DeviceReservation.keyAccount) == nil else {
                    throw FixtureFailure.requirement("persist the exact prepared identity before key insertion")
                }
                try reservation.publicPin.write(to: cacheFile("direct-app-reserved-device.spki"), options: .atomic)
                return "UIKit preserved the prepared device identity in simulator Keychain"
            }
        }
        if input == ["--recover-device-setup"] {
            let expectedPin = try Data(contentsOf: cacheFile("direct-app-reserved-device.spki"))
            let identity = try await identities.loadOrCreate()
            let marker = try Self.deviceReservation(secrets)
            guard identity.publicPin == expectedPin, marker.publicPin == expectedPin,
                  marker.state == "established", marker.generatedKey == nil,
                  try secrets.read(account: DeviceReservation.keyAccount) == identity.privateKey else {
                throw FixtureFailure.requirement("establish the exact reserved identity and clear its provisional key")
            }
            try identity.publicPin.write(to: cacheFile("direct-app-device.spki"), options: .atomic)
            return "UIKit recovered the exact prepared device identity after app relaunch"
        }
        let checkpointStore = InterruptHistoryWrite(keychain: secrets)
        let store = PairedWorkspaceStore(secureStore: checkpointStore)
        let connections = ConnectionWitness()
        let folderLookup = PauseFolderLookup()
        defer { folderLookup.resume() }
        let window = UIWindow(windowScene: windowScene)
        self.window = window
        let owner = DirectEnrollmentOwner(
            identities: identities,
            pairings: store,
            inspect: { try Self.record(inspectDirectInvitation(code: $0)) },
            redeem: { code, privateKey in
                try await Task.detached {
                    try Self.record(redeemDirectInvitation(code: code, deviceKey: privateKey))
                }.value
            }
        )
        let composition = try await DirectAppComposition.restore(
            identities: identities, pairings: store, enrollment: owner,
            resolveFolder: { record, privateKey in
                let folder = try workspaceFolder(
                    address: record.endpoint, runtimePin: record.runtimePin, deviceKey: privateKey
                )
                try folderLookup.pauseIfArmed()
                return folder
            }
        ) { record, privateKey in
            connections.recordAttempt()
            return try DirectWorkspacePeer.connect(
                address: record.endpoint, runtimePin: record.runtimePin, deviceKey: privateKey
            )
        }
        let navigation = composition.navigation
        let scene: UInt64 = 1
        try require(navigation.sceneSnapshot(scene: scene) == nil, "history does not restore a live scene")
        let mounted = try composition.openScene(scene)
        let old = try composition.openScene(2)
        try require(composition.closeScene(old), "close the exact scene")
        let replacement = try composition.openScene(2)
        try require(!composition.closeScene(old), "a stale scene cannot close its replacement")
        try require(navigation.sceneSnapshot(scene: 2) != nil, "keep the replacement scene")
        try require(composition.closeScene(replacement), "close the replacement by its exact handle")
        let context: FixtureContext
        var worktreeMode = false
        if restoring {
            guard let saved = try secrets.read(account: FixtureContext.account) else {
                throw FixtureFailure.requirement("restore saved pairing context")
            }
            context = try JSONDecoder().decode(FixtureContext.self, from: saved)
            guard let savedIdentity = try await identities.load(expectedPublicPin: context.devicePin),
                  try await store.load(scope: context.scope, devicePin: savedIdentity.publicPin) != nil else {
                throw FixtureFailure.requirement("restore the exact device identity and runtime pin")
            }
        } else if input.count == 2, input[0] == "--direct-config" {
            let data = try Data(contentsOf: URL(fileURLWithPath: input[1]))
            let config = try JSONDecoder().decode(Configuration.self, from: data)
            worktreeMode = config.worktrees == true
            guard let generated = try await identities.load(expectedPublicPin: Data(config.devicePin)) else {
                throw FixtureFailure.requirement("load the exact device named by the fixture invitation")
            }
            let invite = try Self.record(inspectDirectInvitation(code: config.invitation))
            let previous = try await store.load(scope: invite.scope, devicePin: invite.devicePin)
            try require(previous == nil, "no local pairing before confirmation")
            let paired = try await confirmPairing(
                code: config.invitation, expected: invite, store: store,
                composition: composition, scene: mounted, window: window
            )
            try require(paired.record == invite && paired.record.devicePin == generated.publicPin,
                        "publish the exact confirmed binding")
            context = FixtureContext(record: paired.record)
        } else {
            throw FixtureFailure.requirement("expected a private Direct configuration")
        }
        if !restoring {
            try await verifyWelcomeWorkspaceOrdering(record: context.record, service: service, window: window)
        }
        let choices = try await store.workspaceChoices(devicePin: context.devicePin, legacyScope: nil)
        guard choices.count == 1, let choice = choices.first, choice.pairing.record == context.record,
              try await store.loadSavedPairing(scope: context.scope, devicePin: context.devicePin) == choice.pairing
        else {
            throw FixtureFailure.requirement("choose the exact saved enrollment from simulator Keychain")
        }
        let welcome = DirectWelcomeController()
        let workspaceNavigation = FixtureNavigationController(rootViewController: welcome)
        let appearance = NavigationAppearance()
        workspaceNavigation.delegate = appearance
        let clipboardName = UIPasteboard.Name(rawValue: "dev.cate.fixture.terminal.\(UUID())")
        guard let terminalClipboard = UIPasteboard(name: clipboardName, create: true) else {
            throw FixtureFailure.requirement("create a private terminal pasteboard")
        }
        defer { UIPasteboard.remove(withName: clipboardName) }
        let deadline = ContinuousClock.now.advanced(by: .seconds(35))
        let openOperation = DirectWelcomeOperation()
        let savedRow = "welcome-open-workspace-\(choice.remoteHost)"
        var currentScene = mounted
        var folder = try navigation.sceneSnapshot(scene: scene)?.recent.first { $0.remoteHost == choice.remoteHost }?.folder
        var lookupTask: Task<Void, Never>?
        var opened: Result<(controller: DirectWorkspaceController, location: WorkspaceLocation), Error>?

        func showChooser(_ welcome: DirectWelcomeController) {
            welcome.show(.ready(workspaces: [.init(choice: choice, folder: folder)], message: "Choose a paired workspace."))
        }
        welcome.openWorkspace = { [weak welcome, weak workspaceNavigation] selected in
            let scene = currentScene
            if let task = openOperation.start(cancellable: true, {
                do {
                    let workspace = try await composition.workspaceController(
                        for: scene, scope: selected.pairing.record.scope,
                        remoteHost: selected.remoteHost, expectedPairing: selected.pairing,
                        writeTerminalOutput: { terminalClipboard.string = $0 }, pathMonitor: nil
                    )
                    try Task.checkCancellation()
                    workspaceNavigation?.pushViewController(workspace.controller, animated: false)
                    opened = .success(workspace)
                } catch {
                    if !Task.isCancelled { opened = .failure(error) }
                }
            }) {
                lookupTask = task
                welcome?.show(.waiting("Finding the workspace…", cancellable: true))
            }
        }
        welcome.cancelWorkspaceLookup = { [weak welcome] in
            guard openOperation.cancelLookup(), let welcome else { return }
            showChooser(welcome)
        }
        showChooser(welcome)
        window.rootViewController = workspaceNavigation
        window.makeKeyAndVisible()

        func openFromWelcome() async throws -> (controller: DirectWorkspaceController, location: WorkspaceLocation) {
            opened = nil
            try await press(savedRow, in: welcome.view, until: deadline)
            try await wait(until: deadline, "open from the saved workspace row") { opened != nil }
            guard let workspace = try opened?.get() else {
                throw FixtureFailure.requirement("display a workspace from the selected pairing")
            }
            return workspace
        }

        if !restoring {
            folderLookup.arm()
            try await press(savedRow, in: welcome.view, until: deadline)
            try await wait(until: deadline, "hold the authenticated workspace folder response") {
                folderLookup.isWaiting || opened != nil
            }
            if case .failure(let error)? = opened {
                throw FixtureFailure.requirement("hold the authenticated workspace folder response: \(error)")
            }
            guard let canceled = lookupTask else { throw FixtureFailure.requirement("own the suspended lookup") }
            try await press("welcome-cancel-lookup", in: welcome.view, until: deadline)
            let status = find("welcome-status", in: welcome.view) as? UILabel
            try require(folderLookup.isWaiting && !openOperation.isRunning && canceled.isCancelled
                        && workspaceNavigation.visibleViewController === welcome
                        && find(savedRow, in: welcome.view) != nil
                        && find("welcome-cancel-lookup", in: welcome.view)?.isHidden == true
                        && status?.text == "Choose a paired workspace.",
                        "restore the saved chooser immediately while the lookup is still blocked")
            let unchanged = try await store.loadSavedPairing(scope: context.scope, devicePin: context.devicePin)
            try require(unchanged == choice.pairing, "cancel leaves the exact Keychain pairing available")

            folderLookup.resume()
            await canceled.value
            let snapshot = try navigation.sceneSnapshot(scene: scene)
            let history = try await store.loadHistory()
            try require(opened == nil && workspaceNavigation.viewControllers.count == 1
                        && snapshot?.opening == nil && snapshot?.selected == nil && snapshot?.recent.isEmpty == true
                        && history == nil,
                        "discard the late folder response without navigation, selection, or history")
        }

        let (controller, location) = try await openFromWelcome()
        folder = location.folder
        if restoring {
            try require(navigation.sceneSnapshot(scene: scene)?.recent == [location], "restore one recent workspace")
            try require(navigation.sceneSnapshot(scene: scene)?.sidebar == [location], "restore the listed workspace")
        }
        let initialView = controller.view!
        if restoring {
            try await waitStatus("untrusted", in: initialView, until: deadline)
            try require(navigation.sceneSnapshot(scene: scene)?.selected == location, "open from saved pairing")
            try require(navigation.sceneSnapshot(scene: scene)?.recent == [location], "relaunch keeps one history entry")
            try await forgetFromWelcome(
                composition: composition, saved: choice.pairing, store: store, checkpointStore: checkpointStore,
                location: location,
                activeScene: mounted, activeView: initialView, window: window, deadline: deadline
            )
            return "UIKit restored the pairing after relaunch and forgot the exact current pairing from Welcome"
        }
        func reopenFromWelcome(after action: String) async throws -> UIView {
            do {
                try await wait(until: deadline, "return to Welcome after \(action)") {
                    appearance.showsWelcome(welcome, in: workspaceNavigation, on: window)
                }
            } catch FixtureFailure.requirement(let requirement) {
                let transition = workspaceNavigation.transitionCoordinator.map {
                    "animated=\($0.isAnimated), interactive=\($0.isInteractive), cancelled=\($0.isCancelled)"
                } ?? "none"
                throw FixtureFailure.requirement(
                    "\(requirement) [window root=\(window.rootViewController === workspaceNavigation), "
                        + "window key=\(window.isKeyWindow), stack count=\(workspaceNavigation.viewControllers.count), "
                        + "Welcome top=\(workspaceNavigation.topViewController === welcome), "
                        + "Welcome visible=\(workspaceNavigation.visibleViewController === welcome), "
                        + "Welcome didShow=\(appearance.shown === welcome), transition=\(transition)]"
                )
            }
            try require(composition.closeScene(currentScene), "retire the old scene presentation after returning to Welcome")
            currentScene = try composition.openScene(scene)
            showChooser(welcome)
            let reopened = try await openFromWelcome()
            return reopened.controller.view
        }

        try await waitStatus("awaiting-trust", in: initialView, until: deadline)
        try require(navigation.sceneSnapshot(scene: scene)?.opening == location,
                    "reserve the exact workspace on first appearance while waiting for trust")
        try require(navigation.sceneSnapshot(scene: scene)?.recent.isEmpty == true, "wait for trust before history")
        try await press("direct-cancel", in: initialView, until: deadline)
        try await waitStatus("idle", in: initialView, until: deadline)
        let canceled = try navigation.sceneSnapshot(scene: scene)
        try require(canceled?.opening == nil && canceled?.selected == nil && canceled?.recent.isEmpty == true,
                    "cancel the exact pending open without adding history")
        let canceledHistory = try await store.loadHistory()
        try require(canceledHistory == nil, "avoid a durable history write when canceling first trust")

        let view = try await reopenFromWelcome(after: "Cancel")
        guard let networkController = try opened?.get().controller else {
            throw FixtureFailure.requirement("retain the workspace for the network change check")
        }
        try await waitStatus("awaiting-trust", in: view, until: deadline)
        try require(find("direct-empty-panels", in: view)?.isHidden == true
                    && find("direct-panel-list", in: view)?.isHidden == true
                    && find("direct-workspace-warnings", in: view)?.isHidden == true
                    && find("direct-collaborators", in: view)?.isHidden == true,
                    "withhold the panel list, warnings, and collaborators until the workspace open commits")
        try await press("direct-decline", in: view, until: deadline)
        try await waitStatus("untrusted", in: view, until: deadline)
        try await waitForWorkspaceWarning(in: view, expected: !worktreeMode, until: deadline)
        try require(find("direct-empty-panels", in: view)?.isHidden == false,
                    "show the empty panel list for the confirmed empty workspace")
        try require(navigation.sceneSnapshot(scene: scene)?.selected == location, "select the admitted workspace")
        guard let checkpoint = try await store.loadHistory() else {
            throw FixtureFailure.requirement("checkpoint the admitted workspace before any scene lifecycle callback")
        }
        let restored = try SceneNavigation.fromHistory(checkpoint: checkpoint)
        try require(restored.sceneSnapshot(scene: scene) == nil, "restore history without recreating the open scene")
        try require(restored.openScene(scene: scene, preferred: nil), "open a scene from the history checkpoint")
        let restoredScene = try restored.sceneSnapshot(scene: scene)
        try require(restoredScene?.recent == [location], "persist the recent workspace on open")
        try require(restoredScene?.sidebar == [location], "persist the sidebar workspace on open")
        try require(restoredScene?.opening == nil, "restore history without recreating a workspace open")

        try await Task.sleep(for: .milliseconds(1250))
        try require(find("direct-status", in: view)?.accessibilityValue == "untrusted",
                    "keep the selected workspace connected through a quiet read")
        let fixturePanelID = "fixture-mobile-panel"
        func showsFixturePanel() -> Bool {
            guard find("direct-panel-list", in: view)?.isHidden == false,
                  let cell = find("direct-panel-\(fixturePanelID)", in: view) as? UITableViewCell,
                  let content = cell.contentConfiguration as? UIListContentConfiguration else { return false }
            return content.text == "Fixture mobile panel" && content.secondaryText == "Terminal"
                && cell.accessibilityLabel == "Fixture mobile panel, Terminal"
        }
        try Data().write(to: cacheFile("direct-app-panel-add"), options: .atomic)
        try await wait(until: deadline, "display the panel added by the second admitted client") { showsFixturePanel() }
        try await waitForCollaborator(in: view, phase: "initial panel publication", until: deadline)
        try require(find("direct-empty-panels", in: view)?.isHidden == true,
                    "replace empty state with the confirmed panel")
        try Data().write(to: cacheFile("direct-app-revoke"), options: .atomic)
        try await waitStatus("disconnected", in: view, until: deadline)
        try require(find("direct-workspace-warnings", in: view)?.isHidden == true
                    && find("direct-collaborators", in: view)?.isHidden == true,
                    "clear the workspace warning and collaborator list when the attachment closes")
        try require(navigation.sceneSnapshot(scene: scene)?.selected == location,
                    "retain the selected workspace when its connection closes")
        try Data().write(to: cacheFile("direct-app-reapprove"), options: .atomic)
        let reapproved = try cacheFile("direct-app-reapproved")
        try await wait(until: deadline, "waiting for Direct reapproval") {
            FileManager.default.fileExists(atPath: reapproved.path)
        }
        try require(showsFixturePanel(), "retain the last confirmed panel list after the old attachment retires")
        let attemptsBeforeNetworkChange = connections.attempts
        networkController.observeNetworkPath(.unavailable)
        networkController.observeNetworkPath(.unavailable)
        try await Task.sleep(for: .milliseconds(350))
        try require(connections.attempts == attemptsBeforeNetworkChange
                    && find("direct-status", in: view)?.accessibilityValue == "disconnected",
                    "an unavailable path cannot reconnect or mark a workspace live")
        let recoveredRoute = DirectNetworkPath.satisfied(interfaces: ["fixture-wifi"], ipv4: true, ipv6: false)
        networkController.observeNetworkPath(recoveredRoute)
        networkController.observeNetworkPath(recoveredRoute)
        try await waitStatus("untrusted", in: view, until: deadline)
        try require(connections.attempts == attemptsBeforeNetworkChange + 1,
                    "a materially changed satisfied path reconnects once through the authenticated peer")
        try await press("direct-reconnect", in: view, until: deadline)
        try await waitStatus("reconnecting", in: view, until: deadline)
        try await waitStatus("untrusted", in: view, until: deadline)
        try await waitForWorkspaceWarning(in: view, expected: !worktreeMode, until: deadline)
        try await waitForCollaborator(in: view, phase: "manual reconnect", until: deadline)
        try await wait(until: deadline, "show the empty panel list after the admitted removal catches up") {
            self.find("direct-empty-panels", in: view)?.isHidden == false
                && self.find("direct-panel-list", in: view)?.isHidden == true
        }
        try require(navigation.sceneSnapshot(scene: scene)?.recent == [location], "reconnect without duplicating history")

        guard let identity = try await identities.load(expectedPublicPin: context.devicePin) else {
            throw FixtureFailure.requirement("load the device identity for the competing scene")
        }
        try await closeWhileAnotherSceneConnects(
            composition: composition, location: location, window: window, activeView: view,
            record: context.record, deviceKey: identity.privateKey, deadline: deadline
        )
        try require(navigation.sceneSnapshot(scene: scene)?.selected == nil, "close the selected workspace")
        try require(navigation.sceneSnapshot(scene: scene)?.recent == [location], "retain recent history on close")

        let previousCheckpoint = try await store.loadHistory()
        let completedCheckpoints = checkpointStore.completedCheckpoints
        checkpointStore.interruptNextCheckpoint()
        let reopenedView = try await reopenFromWelcome(after: "Close Workspace")
        try await waitStatus("untrusted", in: reopenedView, until: deadline)
        try require(navigation.sceneSnapshot(scene: scene)?.selected == location, "reopen with the previous trust decision")
        let status = find("direct-status", in: reopenedView) as? UILabel
        let checkpointAfterFailure = try await store.loadHistory()
        try require(status?.text?.contains("Couldn’t save workspace history.") == true,
                    "show the checkpoint failure while the workspace stays open")
        try require(checkpointAfterFailure == previousCheckpoint && checkpointStore.completedCheckpoints == completedCheckpoints,
                    "preserve the last durable history when the checkpoint fails")
        try await press("direct-retry-history", in: reopenedView, until: deadline)
        try await wait(until: deadline, "hide the history retry after saving") {
            self.find("direct-retry-history", in: reopenedView)?.isHidden == true
        }
        try require(checkpointStore.completedCheckpoints == completedCheckpoints + 1,
                    "retry the checkpoint in simulator Keychain")
        try require(status?.accessibilityValue == "untrusted" && status?.text == "Workspace open without trust",
                    "clear the save warning without reconnecting the workspace")
        try require(navigation.sceneSnapshot(scene: scene)?.selected == location, "keep the exact selected workspace")
        guard let reopened = try opened?.get() else {
            throw FixtureFailure.requirement("keep the reopened workspace controller for network and scene activation")
        }
        try require(find("direct-power-status", in: reopenedView)?.isHidden == true,
                    "hide keep-awake before workspace trust")
        if ProcessInfo.processInfo.environment["CATE_MOBILE_TEST_BROWSER_ENTRYPOINT"] == "1" {
            return try await verifyBrowserEntrypoint(in: reopenedView)
        }
        try await verifyTerminalViewport(
            controller: reopened.controller, clipboard: terminalClipboard,
            connections: connections, worktreeMode: worktreeMode
        )
        try await verifyTerminalConversation(in: reopenedView)
        if let scrollMode = ProcessInfo.processInfo.environment["CATE_MOBILE_TEST_CHAT_SCROLLING"],
           !scrollMode.isEmpty {
            return "CHAT_SCROLLING \(scrollMode)"
        }
        try await verifyTerminalResume(in: reopenedView)
        try await verifyPanelViewers(controller: reopened.controller)
        try await verifyForegroundReconnect(
            controller: reopened.controller, composition: composition, scene: currentScene,
            saved: choice.pairing, store: store, checkpointStore: checkpointStore,
            connections: connections, location: location, worktreeMode: worktreeMode
        )
        try secrets.write(JSONEncoder().encode(context), account: FixtureContext.account)
        let worktreeResult = worktreeMode ? " filtered panels by an admitted Git worktree and retired stale worktree selections," : ""
        return "UIKit restored Direct, set and canceled a runtime keep-awake request,\(worktreeResult) created, followed, edited and removed the confirmed shared terminal relation, preserved the displayed Terminal and its draft when following again, verified terminal input including Tab, Escape, and navigation keys, panned wide PTY rows, canceled Find, continued an exited command in a shell, paged a Kiro conversation, queued, edited and withdrew exact prompts, requested the exact interrupt and sent the next queued prompt, resumed the authenticated Codex terminal, reconnected after a scoped network change, reconnected on scene activation without reviving a retired scene, registered a fixture push target with the runtime, read an Editor file read only, and opened agent edit Review"
    }

    /// A synthetic APNs target in an isolated Keychain service. The runtime
    /// stores the registration; nothing is delivered through Apple.
    @MainActor
    private final class FixturePushTokens: PushTokenSource {
        let state: PushTokenState
        init(key: String) {
            state = .ready(target: "apns:sandbox:" + String(repeating: "c4", count: 32), key: key)
        }
        func request() {}
    }

    private func verifyPanelViewers(controller: DirectWorkspaceController) async throws {
        let deadline = ContinuousClock.now.advanced(by: .seconds(25))
        let view = controller.view!
        let keys = try PushKeyStore(service: "dev.cate.mobile-fixture.push-registration")
        defer { try? keys.remove() }
        let key = try keys.loadOrCreate().withUnsafeBytes { Data($0) }.base64EncodedString()
        controller.pushTokens = FixturePushTokens(key: key)
        try await wait(until: deadline, "register the fixture push target and show Cate Connect off") {
            self.find("direct-notification-status", in: view)?.accessibilityValue
                == "apple=ready runtime=registered connect=off"
        }

        try Data().write(to: cacheFile("direct-app-panel-viewers"), options: .atomic)
        let ready = try cacheFile("direct-app-panel-viewers-ready")
        try await wait(until: deadline, "show the Editor and Review panels the runtime added in a trusted workspace") {
            FileManager.default.fileExists(atPath: ready.path)
                && self.find("direct-status", in: view)?.accessibilityValue == "trusted"
                && self.find("direct-panel-fixture-mobile-editor", in: view) is UITableViewCell
                && self.find("direct-panel-fixture-mobile-review", in: view) is UITableViewCell
        }
        func openPanel(_ panel: String, until shown: @escaping (UIView) -> Bool, _ requirement: String) async throws {
            guard let row = find("direct-panel-\(panel)", in: view) as? UITableViewCell else {
                throw FixtureFailure.requirement("find the \(panel) row")
            }
            try require(row.accessibilityActivate(), "open \(panel) from the panel list")
            try await wait(until: deadline, requirement) {
                guard let presented = controller.presentedViewController?.view else { return false }
                return shown(presented)
            }
            guard let presented = controller.presentedViewController,
                  let presentation = presented.presentationController else {
                throw FixtureFailure.requirement("present \(panel) over the workspace")
            }
            controller.dismiss(animated: false)
            controller.presentationControllerDidDismiss(presentation)
        }
        try await openPanel("fixture-mobile-editor", until: { presented in
            (self.find("direct-file-status", in: presented)?.accessibilityValue == "text")
                && (self.find("direct-file-text", in: presented) as? UITextView)?.text
                    == "# Mobile notes\nRead only on the phone.\n"
                && (self.find("direct-file-text", in: presented) as? UITextView)?.isEditable == false
        }, "read the Editor panel's exact file read only")
        try await openPanel("fixture-mobile-review", until: { presented in
            let status = self.find("direct-review-status", in: presented) as? UILabel
            return status?.accessibilityValue == "ready" && status?.text == "No agent edits recorded yet."
        }, "open Review with the runtime's empty edit history")
        try require(find("direct-panel-fixture-mobile-review", in: view) is UITableViewCell, "keep the Review row")
        try Data().write(to: cacheFile("direct-app-panel-viewers-done"), options: .atomic)
        let removed = try cacheFile("direct-app-panel-viewers-removed")
        let visiblePanels = {
            (self.find("direct-panel-list", in: view) as? UITableView)?.visibleCells
                .compactMap(\.accessibilityIdentifier).joined(separator: ",") ?? "none"
        }
        do {
            try await wait(until: deadline, "remove the Editor and Review panels again") {
                FileManager.default.fileExists(atPath: removed.path)
                    && self.find("direct-status", in: view)?.accessibilityValue == "untrusted"
                    && (self.find("direct-panel-list", in: view) as? UITableView).map { list in
                        !list.visibleCells.contains { cell in
                            ["direct-panel-fixture-mobile-editor", "direct-panel-fixture-mobile-review"]
                                .contains(cell.accessibilityIdentifier ?? "")
                        }
                    } == true
            }
        } catch {
            throw FixtureFailure.requirement("remove the Editor and Review panels again [removed=\(FileManager.default.fileExists(atPath: removed.path)), "
                + "status=\(find("direct-status", in: view)?.accessibilityValue ?? "none"), rows=\(visiblePanels())]")
        }
        controller.pushTokens = nil
    }

    private func verifyBrowserEntrypoint(in view: UIView) async throws -> String {
        let deadline = ContinuousClock.now.advanced(by: .seconds(18))
        try Data().write(to: cacheFile("direct-app-terminal-start"), options: .atomic)
        try await waitStatus("trusted", in: view, until: deadline)
        let browserID = "direct-panel-fixture-mobile-browser"
        let terminalID = "direct-panel-fixture-mobile-terminal"
        try await wait(until: deadline, "mount the live Terminal and Browser rows") {
            self.find(browserID, in: view) is UITableViewCell && self.find(terminalID, in: view) is UITableViewCell
        }
        guard let browser = find(browserID, in: view) as? UITableViewCell,
              let terminal = find(terminalID, in: view) as? UITableViewCell,
              let content = browser.contentConfiguration as? UIListContentConfiguration,
              let window = view.window else {
            throw FixtureFailure.requirement("mount fixture panels in the native UIKit window")
        }
        try require(content.text == "Fixture mobile Browser" && content.secondaryText == "Browser",
                    "show the admitted Browser panel by its exact title and kind")
        try require(terminal.accessibilityTraits.contains(.button) && terminal.accessoryType == .disclosureIndicator,
                    "retain activation on the native Terminal control")

        func containsWebView(_ item: UIView) -> Bool {
            item is WKWebView || item.subviews.contains(where: containsWebView)
        }
        try require(!containsWebView(window), "start with no Browser view open")
        let activated = browser.accessibilityActivate()
        if activated {
            try await wait(until: deadline, "mount the activated Browser in its window") {
                containsWebView(window)
            }
        }
        let evidence = ["admittedBrowserRow": true, "terminalCanOpen": true,
                        "browserCanOpen": activated, "mountedWebView": containsWebView(window)]
        let bytes = try JSONSerialization.data(withJSONObject: evidence, options: [.sortedKeys])
        return "BROWSER_ENTRYPOINT " + String(decoding: bytes, as: UTF8.self)
    }

    private func waitForWorkspaceWarning(in view: UIView, expected: Bool, until deadline: ContinuousClock.Instant) async throws {
        try await wait(until: deadline, expected ? "display the retained document quarantine warning" : "keep the healthy workspace warning hidden") {
            guard let warning = self.find("direct-workspace-warnings", in: view) as? UILabel else { return false }
            if !expected { return warning.isHidden }
            return !warning.isHidden && warning.text == "Cate preserved the unreadable workspace document for recovery."
        }
    }

    private func waitForCollaborator(
        in view: UIView, phase: String, until deadline: ContinuousClock.Instant
    ) async throws {
        let requirement = "display the other admitted client exactly once after \(phase)"
        do {
            try await wait(until: deadline, requirement) {
                guard let list = self.find("direct-collaborators", in: view) as? UILabel else { return false }
                return !list.isHidden && list.text == "Collaborators\nWorkspace fixture"
            }
        } catch FixtureFailure.requirement {
            let list = find("direct-collaborators", in: view) as? UILabel
            let status = find("direct-status", in: view)?.accessibilityValue ?? "none"
            throw FixtureFailure.requirement(
                "\(requirement) [connection=\(status), list hidden=\(list?.isHidden ?? true), "
                    + "list=\(String(reflecting: list?.text ?? ""))]"
            )
        }
    }

    private func verifyForegroundReconnect(
        controller: DirectWorkspaceController, composition: DirectAppComposition, scene: DirectAppComposition.Scene,
        saved: SavedWorkspacePairing, store: PairedWorkspaceStore, checkpointStore: InterruptHistoryWrite,
        connections: ConnectionWitness, location: WorkspaceLocation, worktreeMode: Bool
    ) async throws {
        let deadline = ContinuousClock.now.advanced(by: .seconds(27))
        let view = controller.view!
        let panel = "direct-panel-fixture-mobile-foreground"
        let previousHistory = try await store.loadHistory()
        let previousWrites = checkpointStore.completedCheckpoints
        let previousConnections = connections.attempts
        let active = try cacheFile("direct-app-foreground-active")
        let retiredActive = try cacheFile("direct-app-foreground-retired-active")
        defer { foregroundExercise = nil }
        foregroundExercise = ForegroundExercise(controller: controller, background: {
            try Data().write(to: self.cacheFile("direct-app-foreground-backgrounded"), options: .atomic)
        }, activate: {
            try self.require(self.find("direct-empty-panels", in: view)?.isHidden == false
                             && self.find(panel, in: view) == nil,
                             "preserve the last confirmed panel list until the replacement attachment catches up")
            try Data().write(to: active, options: .atomic)
        })
        try Data().write(to: cacheFile("direct-app-foreground-ready"), options: .atomic)
        try await wait(until: deadline, "reconnect automatically after a real scene activation") {
            FileManager.default.fileExists(atPath: active.path)
                && self.find(panel, in: view) is UITableViewCell
                && self.find("direct-status", in: view)?.accessibilityValue == "untrusted"
        }
        try await waitForWorkspaceWarning(in: view, expected: !worktreeMode, until: deadline)
        try await waitForCollaborator(in: view, phase: "foreground reconnect", until: deadline)
        let snapshot = try composition.navigation.sceneSnapshot(scene: scene.id)
        let pairingAfter = try await store.loadSavedPairing(scope: saved.record.scope, devicePin: saved.record.devicePin)
        let historyAfter = try await store.loadHistory()
        try require(snapshot?.selected == location && snapshot?.opening == nil
                    && snapshot?.recent == [location] && snapshot?.sidebar == [location],
                    "foreground reconnect preserves scene selection and one history entry")
        try require(pairingAfter == saved && historyAfter == previousHistory && checkpointStore.completedCheckpoints == previousWrites,
                    "reuse the exact Keychain pairing and avoid a new history checkpoint on reconnect")
        let resumedConnections = connections.attempts
        try require(resumedConnections == previousConnections + 1,
                    "the active scene reconnects once [before=\(previousConnections), after=\(resumedConnections)]")

        foregroundExercise = ForegroundExercise(controller: controller, background: {
            try self.require(composition.closeScene(scene), "retire the exact scene while it is backgrounded")
            try Data().write(to: self.cacheFile("direct-app-foreground-retired-backgrounded"), options: .atomic)
        }, activate: {
            try Data().write(to: retiredActive, options: .atomic)
        })
        try Data().write(to: cacheFile("direct-app-foreground-retired-ready"), options: .atomic)
        try await wait(until: deadline, "deliver a real scene activation after retiring the workspace") {
            FileManager.default.fileExists(atPath: retiredActive.path)
        }
        controller.observeNetworkPath(.unavailable)
        controller.observeNetworkPath(.satisfied(interfaces: ["fixture-retired"], ipv4: false, ipv6: true))
        try await Task.sleep(for: .milliseconds(1250))
        let sceneAbsent = try composition.navigation.sceneSnapshot(scene: scene.id) == nil
        let status = find("direct-status", in: view) as? UILabel
        let retired = status?.accessibilityValue == "idle"
            && status?.text == "This workspace is no longer available. Return to Welcome."
        let panels = find("direct-panel-list", in: view) as? UITableView
        let panelRows = panels.map { controller.tableView($0, numberOfRowsInSection: 0) }
        let panelsHidden = panels?.isHidden == true
        let powerHidden = find("direct-power-status", in: view)?.isHidden == true
        let warningsHidden = find("direct-workspace-warnings", in: view)?.isHidden == true
        let collaboratorsHidden = find("direct-collaborators", in: view)?.isHidden == true
        let writesAfter = checkpointStore.completedCheckpoints
        let connectionsAfter = connections.attempts
        try require(sceneAbsent && retired && panelsHidden && panelRows == 0 && powerHidden && warningsHidden && collaboratorsHidden
                    && writesAfter == previousWrites && connectionsAfter == resumedConnections,
                    "an activation cannot reopen the retired workspace scene [scene absent=\(sceneAbsent), "
                    + "phase=\(status?.accessibilityValue ?? "none"), retired status=\(retired), "
                    + "panel list hidden=\(panelsHidden), rows=\(panelRows ?? -1), keep-awake hidden=\(powerHidden), "
                    + "workspace warnings hidden=\(warningsHidden), "
                    + "collaborators hidden=\(collaboratorsHidden), "
                    + "history writes=\(previousWrites)/\(writesAfter), connections=\(resumedConnections)/\(connectionsAfter)]")
    }

    private func verifyWorkspacePower(in view: UIView) async throws {
        let deadline = ContinuousClock.now.advanced(by: .seconds(12))
        func statusHasPrefix(_ prefix: String) -> Bool {
            guard let status = find("direct-power-status", in: view) as? UILabel,
                  !status.isHidden else { return false }
            return status.text?.hasPrefix(prefix) == true && status.text?.contains("Updating") == false
        }
        try await wait(until: deadline, "show confirmed manual keep-awake status") {
            statusHasPrefix("Manual keep-awake is off.")
        }
        try await press("direct-keep-awake", in: view, until: deadline)
        try await wait(until: deadline, "show the runtime-confirmed timed deadline") {
            statusHasPrefix("Keeping the runtime machine awake until ")
        }
        let timed = try cacheFile("direct-app-power-timed-checked")
        try Data().write(to: cacheFile("direct-app-power-timed-check"), options: .atomic)
        try await wait(until: deadline, "observe the exact timed request from the second client") {
            FileManager.default.fileExists(atPath: timed.path)
        }
        try await press("direct-keep-awake-off", in: view, until: deadline)
        try await wait(until: deadline, "show manual keep-awake off after cancellation") {
            statusHasPrefix("Manual keep-awake is off.")
                && self.find("direct-keep-awake-off", in: view)?.isHidden == true
        }
        let off = try cacheFile("direct-app-power-off-checked")
        try Data().write(to: cacheFile("direct-app-power-off-check"), options: .atomic)
        try await wait(until: deadline, "observe the exact cancellation from the second client") {
            FileManager.default.fileExists(atPath: off.path)
        }
    }

    private func terminalRelation(
        in view: UIView, id: String? = nil, kind: String = "Context", label: String = "Fixture context λ",
        until deadline: ContinuousClock.Instant
    ) async throws -> UITableViewCell {
        var observed: UITableViewCell?
        try await wait(until: deadline, "show the exact directed relation, kind and shared label") {
            guard let table = self.find("direct-relations", in: view) as? UITableView, !table.isHidden else {
                return false
            }
            observed = table.visibleCells.first { cell in
                guard let content = cell.contentConfiguration as? UIListContentConfiguration else { return false }
                return (id == nil || cell.accessibilityIdentifier == id)
                    && content.text == "fixture-mobile-primary → fixture-mobile-terminal"
                    && content.secondaryText == "\(kind) · \(label)"
                    && cell.accessibilityTraits.contains(.button)
            }
            return observed != nil
        }
        guard let cell = observed else {
            throw FixtureFailure.requirement("find the exact directed relation cell")
        }
        return cell
    }

    private func selectRelationEndpoints(in view: UIView, from: String, to: String) throws {
        for (side, panel) in [("from", from), ("to", to)] {
            guard let picker = find("direct-relation-\(side)", in: view) as? UIPickerView,
                  let row = (0..<picker.numberOfRows(inComponent: 0)).first(where: {
                      picker.delegate?.pickerView?(picker, titleForRow: $0, forComponent: 0) == panel
                  })
            else { throw FixtureFailure.requirement("find relation endpoint \(panel) in the \(side) picker") }
            picker.selectRow(row, inComponent: 0, animated: false)
        }
    }

    private func relationAction(_ name: String, on cell: UITableViewCell) throws -> () -> Bool {
        guard let action = cell.accessibilityCustomActions?.first(where: { $0.name == name }),
              let handler = action.actionHandler else {
            throw FixtureFailure.requirement("find the accessible \(name) action")
        }
        return { handler(action) }
    }

    private func relationEditor(in view: UIView) throws -> (UISegmentedControl, UITextField, UIButton) {
        guard let kind = find("direct-relation-edit-kind", in: view) as? UISegmentedControl,
              let label = find("direct-relation-edit-label", in: view) as? UITextField,
              let save = find("direct-relation-edit-save", in: view) as? UIButton else {
            throw FixtureFailure.requirement("find the native relation editor")
        }
        return (kind, label, save)
    }

    private func verifyWorktreeSelection(
        in view: UIView, panelID: String, retiringRelation: UITableViewCell, until deadline: ContinuousClock.Instant
    )
        async throws -> (UITableView, UITableViewCell) {
        let primaryID = "direct-panel-fixture-mobile-primary"
        let worktreePath = IndexPath(row: 1, section: 0)
        let allPanelsPath = IndexPath(row: 0, section: 0)
        guard let worktrees = find("direct-worktree-list", in: view) as? UITableView else {
            throw FixtureFailure.requirement("find the native Worktrees list")
        }
        try await wait(until: deadline, "show the admitted Ready worktree and bound and primary panels") {
            guard !worktrees.isHidden, let row = worktrees.cellForRow(at: worktreePath),
                  let content = row.contentConfiguration as? UIListContentConfiguration,
                  let panel = self.find(panelID, in: view) as? UITableViewCell,
                  let panelContent = panel.contentConfiguration as? UIListContentConfiguration else { return false }
            return content.text == "fixture-mobile-worktree" && content.secondaryText?.hasPrefix("Ready · ") == true
                && row.accessibilityIdentifier?.hasPrefix("direct-worktree-managed-") == true
                && panelContent.secondaryText == "Terminal · fixture-mobile-worktree"
                && self.find(primaryID, in: view) is UITableViewCell
        }
        guard let worktreeCell = worktrees.cellForRow(at: worktreePath) else {
            throw FixtureFailure.requirement("find the exact Worktree selection control")
        }
        try require(worktreeCell.accessibilityActivate(), "select the observed shared worktree")
        try await wait(until: deadline, "scope the panel list to the exact worktree binding") {
            worktrees.cellForRow(at: worktreePath)?.accessibilityTraits.contains(.selected) == true
                && self.find(panelID, in: view) is UITableViewCell && self.find(primaryID, in: view) == nil
        }
        guard let allPanels = worktrees.cellForRow(at: allPanelsPath) else {
            throw FixtureFailure.requirement("find the All Panels selection control")
        }
        try require(allPanels.accessibilityActivate(), "restore all panels from the same worktree attachment")
        try await wait(until: deadline, "show the unrelated primary panel after clearing the filter") {
            self.find(panelID, in: view) is UITableViewCell && self.find(primaryID, in: view) is UITableViewCell
        }
        guard let oldAttachmentRow = worktrees.cellForRow(at: worktreePath) else {
            throw FixtureFailure.requirement("keep the same worktree available")
        }
        try require(oldAttachmentRow.accessibilityActivate(), "select the worktree before replacing the attachment")
        try await press("direct-reconnect", in: view, until: deadline)
        try require(worktrees.isHidden && !oldAttachmentRow.accessibilityActivate(),
                    "hide the retired worktree rows and refuse their actions during reconnect")
        try require(find("direct-relations", in: view)?.isHidden == true && !retiringRelation.accessibilityActivate(),
                    "hide and refuse relation rows from the retired attachment")
        try await waitStatus("trusted", in: view, until: deadline)
        try await wait(until: deadline, "load the same worktree through the new attachment with the filter cleared") {
            !worktrees.isHidden && worktrees.cellForRow(at: worktreePath) != nil
                && self.find(panelID, in: view) is UITableViewCell && self.find(primaryID, in: view) is UITableViewCell
        }
        guard let scopedWorktree = worktrees.cellForRow(at: worktreePath) else {
            throw FixtureFailure.requirement("capture the worktree on the replacement attachment")
        }
        try require(scopedWorktree.accessibilityActivate(), "keep the linked panel list scoped during terminal testing")
        return (worktrees, scopedWorktree)
    }

    private func verifyTerminalViewport(
        controller: DirectWorkspaceController, clipboard: UIPasteboard, connections: ConnectionWitness, worktreeMode: Bool
    ) async throws {
        let view = controller.view!
        let deadline = ContinuousClock.now.advanced(by: .seconds(36))
        let sentinel = "Private terminal pasteboard sentinel"
        clipboard.string = sentinel
        try Data().write(to: cacheFile("direct-app-terminal-start"), options: .atomic)
        try await waitStatus("trusted", in: view, until: deadline)
        try await verifyWorkspacePower(in: view)
        let panelID = "direct-panel-fixture-mobile-terminal"
        try await press("direct-relation-add", in: view, until: deadline)
        let (creationKind, creationLabel, create) = try relationEditor(in: view)
        create.sendActions(for: .touchUpInside)
        let status = find("direct-relation-edit-status", in: view) as? UILabel
        try require(status?.text == "Choose two different panels.", "require explicit relation endpoints")
        try selectRelationEndpoints(in: view, from: "fixture-mobile-primary", to: "fixture-mobile-terminal")
        creationKind.selectedSegmentIndex = 1
        creationLabel.text = "Fixture context λ"
        create.sendActions(for: .touchUpInside)
        let created = try await terminalRelation(in: view, until: deadline)
        guard let relationID = created.accessibilityIdentifier else {
            throw FixtureFailure.requirement("the newly created relation has an identity")
        }
        try Data().write(to: cacheFile("direct-app-relation-create-check"), options: .atomic)
        let createdCheck = try cacheFile("direct-app-relation-create-checked")
        try await wait(until: deadline, "confirm the exact new relation on the second client") {
            FileManager.default.fileExists(atPath: createdCheck.path)
        }
        try await press("direct-relation-add", in: view, until: deadline)
        try selectRelationEndpoints(in: view, from: "fixture-mobile-primary", to: "fixture-mobile-terminal")
        let (_, duplicateLabel, duplicateCreate) = try relationEditor(in: view)
        duplicateLabel.text = "Duplicate edge"
        duplicateCreate.sendActions(for: .touchUpInside)
        try require(status?.text == "Couldn’t create the relation.", "refuse a duplicate ordered pair")
        try await press("direct-relation-edit-cancel", in: view, until: deadline)
        let retiringRelation = try await terminalRelation(in: view, id: relationID, until: deadline)
        let retiredRemoval = try relationAction("Remove Relation", on: retiringRelation)
        let retiredEdit = try relationAction("Edit Relation", on: retiringRelation)
        try require(retiredEdit(), "open an edit before replacing the attachment")
        let (_, retiringLabel, retiredSave) = try relationEditor(in: view)
        retiringLabel.text = "Stale reconnect label"
        let worktreeSelection: (UITableView, UITableViewCell)?
        if worktreeMode {
            worktreeSelection = try await verifyWorktreeSelection(
                in: view, panelID: panelID, retiringRelation: retiringRelation, until: deadline
            )
        } else {
            worktreeSelection = nil
            try await press("direct-reconnect", in: view, until: deadline)
            try require(find("direct-relations", in: view)?.isHidden == true && !retiringRelation.accessibilityActivate(),
                        "hide and refuse relation rows from the retired attachment")
            try await waitStatus("trusted", in: view, until: deadline)
        }
        try require(!retiredRemoval(), "refuse relation removal from the retired attachment")
        try require(!retiredEdit() && find("direct-relation-edit-save", in: view) == nil,
                    "retire the open relation editor and refuse its old row action")
        retiredSave.sendActions(for: .touchUpInside)
        let liveRelation = try await terminalRelation(in: view, id: relationID, until: deadline)
        let staleRemoval = try relationAction("Remove Relation", on: liveRelation)
        let staleEdit = try relationAction("Edit Relation", on: liveRelation)
        try await wait(until: deadline, "show the newly launched Terminal panel") {
            self.find(panelID, in: view) is UITableViewCell
        }
        guard let viewport = find("direct-terminal-viewport", in: view) as? UITextView,
              let history = find("direct-terminal-history-controls", in: view),
              let historyStatus = find("direct-terminal-status", in: view) as? UILabel,
              let older = find("direct-terminal-older", in: view) as? UIButton,
              let newer = find("direct-terminal-newer", in: view) as? UIButton,
              let live = find("direct-terminal-live", in: view) as? UIButton,
              let copy = find("direct-terminal-copy", in: view) as? UIButton,
              let inputControls = find("direct-terminal-input-controls", in: view),
              let input = find("direct-terminal-text", in: view) as? UITextField,
              let send = find("direct-terminal-send-text", in: view) as? UIButton,
              let enter = find("direct-terminal-enter", in: view) as? UIButton,
              let tab = find("direct-terminal-tab", in: view) as? UIButton,
              let escape = find("direct-terminal-escape", in: view) as? UIButton,
              let paste = find("direct-terminal-paste", in: view) as? UIPasteControl,
              let keys = find("direct-terminal-keys", in: view) as? UIButton,
              let keypad = find("direct-terminal-keypad", in: view),
              let home = find("direct-terminal-key-home", in: view) as? UIButton
        else { throw FixtureFailure.requirement("find the Terminal panel and its viewport") }
        try require(viewport.isHidden && history.isHidden && copy.isHidden && inputControls.isHidden,
                    "wait for explicit Terminal selection")
        try require(liveRelation.accessibilityActivate(), "follow the relation to its visible Terminal target")
        try await wait(until: deadline, "show live PTY output from the directed relation target") {
            !viewport.isHidden && viewport.text.contains("MOBILE-FIRST")
        }
        input.text = "Unsent relation-navigation draft"
        try require(liveRelation.accessibilityActivate(), "follow the relation to the already displayed Terminal")
        try require(!viewport.isHidden && viewport.text.contains("MOBILE-FIRST")
                    && input.text == "Unsent relation-navigation draft",
                    "preserve the current Terminal output and unsent draft when following the relation again")
        try await press("direct-terminal-close", in: view, until: deadline)
        try require(staleEdit(), "edit a relation while the peer still sees its original record")
        let (staleKind, staleLabel, staleSave) = try relationEditor(in: view)
        try require(staleKind.titleForSegment(at: staleKind.selectedSegmentIndex) == "Context"
                    && staleLabel.text == "Fixture context λ", "prefill the exact displayed relation")
        staleLabel.text = "Stale peer label"
        try Data().write(to: cacheFile("direct-app-relation-relabel"), options: .atomic)
        let updatedRelation = try await terminalRelation(
            in: view, id: relationID, label: "Updated context λ", until: deadline
        )
        staleSave.sendActions(for: .touchUpInside)
        try require(status?.isHidden == false && status?.text?.contains("Reopen the relation") == true,
                    "refuse saving a captured edit on a peer-updated relation")
        try require(!staleEdit(), "refuse reopening a relation edit from a peer-replaced row")
        try require(!staleRemoval(), "refuse removal of a relation replaced by the other client")
        let edit = try relationAction("Edit Relation", on: updatedRelation)
        try require(edit(), "open a fresh editor from the current confirmed relation")
        let (kind, label, save) = try relationEditor(in: view)
        try require(kind.titleForSegment(at: kind.selectedSegmentIndex) == "Context"
                    && label.text == "Updated context λ", "prefill the peer's confirmed edit")
        kind.selectedSegmentIndex = 2
        try require(kind.titleForSegment(at: kind.selectedSegmentIndex) == "Verify", "select the Verify kind")
        label.text = "Updated on iOS 🐈"
        retiredSave.sendActions(for: .touchUpInside)
        staleSave.sendActions(for: .touchUpInside)
        try require(find("direct-relation-edit-save", in: view) === save,
                    "discard saves from retired forms while a new editor is open")
        save.sendActions(for: .touchUpInside)
        let editedRelation = try await terminalRelation(
            in: view, id: relationID, kind: "Verify", label: "Updated on iOS 🐈", until: deadline
        )
        try Data().write(to: cacheFile("direct-app-relation-edit-check"), options: .atomic)
        let editChecked = try cacheFile("direct-app-relation-edit-checked")
        try await wait(until: deadline, "confirm the exact relation edit and both endpoints on the second client") {
            FileManager.default.fileExists(atPath: editChecked.path)
        }
        let remove = try relationAction("Remove Relation", on: editedRelation)
        try require(remove(), "submit removal from the current confirmed relation")
        try await wait(until: deadline, "retire the removed relation while its Terminal stays available") {
            self.find("direct-relations", in: view)?.isHidden == true
                && self.find(panelID, in: view) is UITableViewCell && viewport.isHidden
        }
        try Data().write(to: cacheFile("direct-app-relation-removal-check"), options: .atomic)
        let checked = try cacheFile("direct-app-relation-removal-checked")
        try await wait(until: deadline, "confirm on the second client that removal left both endpoints") {
            FileManager.default.fileExists(atPath: checked.path)
        }
        try require(!editedRelation.accessibilityActivate() && !remove() && viewport.isHidden,
                    "refuse removed relation navigation even though its destination still exists")
        guard let panel = find(panelID, in: view) as? UITableViewCell else {
            throw FixtureFailure.requirement("find the Terminal after the relation retires")
        }
        try require(panel.accessibilityActivate(), "select the still-committed Terminal directly")
        try await wait(until: deadline, "show the first live PTY output") {
            !viewport.isHidden && viewport.text.contains("MOBILE-FIRST")
        }
        try require(!viewport.text.contains("MOBILE-SECOND"), "observe the first update before releasing the second")
        try require(!viewport.isEditable && !viewport.isSelectable, "show read-only terminal output")
        let originalFont = viewport.font
        let wideFont = UIFont.monospacedSystemFont(ofSize: 24, weight: .regular)
        viewport.font = wideFont
        viewport.textStorage.addAttribute(.font, value: wideFont, range: NSRange(location: 0, length: viewport.textStorage.length))
        viewport.setNeedsLayout()
        view.layoutIfNeeded()
        viewport.layoutIfNeeded()
        let tail = (viewport.text as NSString).range(of: "END")
        try require(tail.location != NSNotFound, "retain the trailing columns of the first PTY row")
        let glyphs = viewport.layoutManager.glyphRange(forCharacterRange: tail, actualCharacterRange: nil)
        let glyphRect = viewport.layoutManager.boundingRect(forGlyphRange: glyphs, in: viewport.textContainer)
        let trailing = glyphRect.offsetBy(dx: viewport.textContainerInset.left, dy: viewport.textContainerInset.top)
        try require(trailing.maxX > viewport.bounds.maxX && viewport.contentSize.width >= trailing.maxX,
                    "lay out the entire unwrapped PTY row beyond the phone viewport, glyph \(trailing), bounds \(viewport.bounds), content \(viewport.contentSize), container \(viewport.textContainer.size)")
        let right = viewport.contentSize.width - viewport.bounds.width
        viewport.setContentOffset(CGPoint(x: right, y: viewport.contentOffset.y), animated: false)
        viewport.layoutIfNeeded()
        try require(viewport.bounds.minX <= trailing.minX && viewport.bounds.maxX >= trailing.maxX,
                    "pan to the trailing columns of the real PTY row, glyph \(trailing), bounds \(viewport.bounds)")
        try Data().write(to: cacheFile("direct-app-terminal-next"), options: .atomic)
        try await wait(until: deadline, "show ordered live PTY outputs in the selected Terminal") {
            guard !viewport.isHidden,
                  let first = viewport.text.range(of: "MOBILE-FIRST"),
                  let second = viewport.text.range(of: "MOBILE-SECOND")
            else { return false }
            return first.lowerBound < second.lowerBound
        }
        viewport.layoutIfNeeded()
        try require(abs(viewport.contentOffset.x - right) < 1, "keep the horizontal offset after the next PTY frame, expected \(right), observed \(viewport.contentOffset.x)")
        viewport.font = originalFont
        try Data().write(to: cacheFile("direct-app-terminal-fill-history"), options: .atomic)
        try await wait(until: deadline, "move the first output above the live six-row viewport") {
            viewport.text.contains("MOBILE-ROW-6") && !viewport.text.contains("MOBILE-FIRST")
                && !viewport.text.contains("MOBILE-SECOND") && input.isEnabled
        }
        viewport.layoutIfNeeded()
        try require(viewport.contentOffset.x == 0, "return to the leading edge when the live PTY rows fit")
        try require(!history.isHidden && !newer.isEnabled && !live.isEnabled,
                    "show terminal history controls at the live viewport")
        try require(keypad.isHidden, "start with the terminal keypad collapsed")
        try await press("direct-terminal-keys", in: view, until: deadline)
        try require(!keypad.isHidden, "display the native keypad on demand")
        let stalePaste = NSItemProvider(object: "stale terminal paste" as NSString)
        try await wait(until: deadline, "enable Older and accept a live native paste provider") {
            older.isEnabled && paste.target?.canPaste?([stalePaste]) == true
        }
        paste.target?.paste?(itemProviders: [stalePaste])
        try require(paste.target?.canPaste?([stalePaste]) == false, "track the pending native paste provider")
        older.sendActions(for: .touchUpInside)
        try await wait(until: deadline, "display the validated older viewport") {
            viewport.text.contains("MOBILE-FIRST") && !viewport.text.contains("MOBILE-ROW-6")
                && historyStatus.text == "Terminal history"
        }
        try require(!input.isEnabled && !send.isEnabled && !enter.isEnabled && !tab.isEnabled && !escape.isEnabled
                    && !keys.isEnabled && keypad.isHidden && !paste.isEnabled
                    && newer.isEnabled && live.isEnabled,
                    "disable terminal input while history is displayed")
        try require(paste.target?.canPaste?([stalePaste]) == false, "refuse a native paste provider while in history")
        paste.target?.paste?(itemProviders: [stalePaste])
        try require(clipboard.string == sentinel && !viewport.text.contains("HIDDEN-MARKER")
                    && !viewport.text.contains("界"),
                    "keep the pasteboard unchanged before Copy and conceal hidden terminal text")
        try await press("direct-terminal-copy", in: view, until: deadline)
        let firstRow = "  MOBILE-FIRST\tTAIL" + String(repeating: " ", count: 17) + "END"
        let expectedCopy = [
            firstRow, "MOBILE-SECOND [x]", "MOBILE-ROW-1", "MOBILE-ROW-2", "MOBILE-ROW-3", "MOBILE-ROW-4",
        ].joined(separator: "\n")
        try await wait(until: deadline, "deliver the visible history to the private pasteboard") {
            clipboard.string != sentinel
        }
        try require(clipboard.string == expectedCopy,
                    "copy exactly the six visible rows with their tab, spaces, and concealed cells redacted")
        input.text = "blocked draft"
        input.sendActions(for: .editingChanged)
        send.sendActions(for: .touchUpInside)
        enter.sendActions(for: .touchUpInside)
        tab.sendActions(for: .touchUpInside)
        escape.sendActions(for: .touchUpInside)
        home.sendActions(for: .touchUpInside)
        try require(input.text == "blocked draft", "hold the local draft while history is displayed")
        try await press("direct-terminal-live", in: view, until: deadline)
        try await wait(until: deadline, "restore live output and enable native terminal input") {
            viewport.text.contains("MOBILE-ROW-6") && !viewport.text.contains("MOBILE-FIRST")
                && !inputControls.isHidden && input.isEnabled && !newer.isEnabled && !live.isEnabled
        }
        try require(keypad.isHidden, "keep the keypad collapsed after returning to live output")
        home.sendActions(for: .touchUpInside)
        try await verifyTerminalFind(in: view, viewport: viewport, input: input, until: deadline)
        let previousConnections = connections.attempts
        let displayedOutput = viewport.text
        controller.observeNetworkPath(.satisfied(interfaces: ["fixture-wifi"], ipv4: true, ipv6: false))
        let changedRoute = DirectNetworkPath.satisfied(interfaces: ["fixture-cellular"], ipv4: false, ipv6: true)
        controller.observeNetworkPath(changedRoute)
        controller.observeNetworkPath(changedRoute)
        try await Task.sleep(for: .milliseconds(350))
        try require(!viewport.isHidden && viewport.text == displayedOutput && input.isEnabled
                    && connections.attempts == previousConnections,
                    "a changed path preserves a live terminal and its authenticated connection")
        input.text = ""
        try require(input.becomeFirstResponder(), "focus the native terminal text field")
        guard let hardwareTab = input.keyCommands?.first(where: {
                  $0.input == "\t" && $0.modifierFlags.isEmpty && $0.wantsPriorityOverSystemBehavior
              }),
              let hardwareEscape = input.keyCommands?.first(where: {
                  $0.input == UIKeyCommand.inputEscape && $0.modifierFlags.isEmpty && $0.wantsPriorityOverSystemBehavior
              }), let tabAction = hardwareTab.action, let escapeAction = hardwareEscape.action
        else { throw FixtureFailure.requirement("offer Tab and Escape in the focused terminal input") }
        let hardwareKeys = [(tabAction, hardwareTab), (escapeAction, hardwareEscape)]
        try await press("direct-terminal-keys", in: view, until: deadline)
        input.setMarkedText("未確定", selectedRange: NSRange(location: 3, length: 0))
        input.sendActions(for: .editingChanged)
        try require(input.markedTextRange != nil && !send.isEnabled && !tab.isEnabled && !escape.isEnabled
                    && !keys.isEnabled && keypad.isHidden,
                    "hold marked IME text in the native field")
        send.sendActions(for: .touchUpInside)
        tab.sendActions(for: .touchUpInside)
        escape.sendActions(for: .touchUpInside)
        home.sendActions(for: .touchUpInside)
        try require(input.keyCommands?.contains(where: { $0.action == tabAction || $0.action == escapeAction }) != true,
                    "let the system handle Tab and Escape during composition")
        for (action, command) in hardwareKeys {
            UIApplication.shared.sendAction(action, to: input, from: command, for: nil)
        }
        try require(input.markedTextRange != nil, "preserve the uncommitted composition")
        input.unmarkText()
        input.text = ""
        let exact = "  café λ \\  "
        input.insertText(exact)
        input.sendActions(for: .editingChanged)
        try require(input.text?.utf8.elementsEqual(exact.utf8) == true,
                    "keep exact UTF-8 and significant spaces in the native field")
        try await press("direct-terminal-send-text", in: view, until: deadline)
        guard let inputStatus = find("direct-terminal-input-status", in: view) as? UILabel else {
            throw FixtureFailure.requirement("find the native terminal input status")
        }
        try require(input.text?.isEmpty == true,
                    "enqueue committed text [status=\(inputStatus.text ?? "none")]")
        let exactMarker = "MOBILE-TEXT-EXACT"
        let failureMarkers = ["MOBILE-TEXT-MISMATCH", "MOBILE-INPUT-EARLY"]
        do {
            try await wait(until: deadline, "deliver exactly the committed text to the PTY") {
                viewport.text.contains(exactMarker)
                    || failureMarkers.contains(where: viewport.text.contains)
                    || inputStatus.text != nil
            }
        } catch FixtureFailure.requirement {
            throw FixtureFailure.requirement(
                "wait for committed text PTY receipt [terminal=\(historyStatus.text ?? "none"), "
                    + "input enabled=\(input.isEnabled), status=\(inputStatus.text ?? "none")]"
            )
        }
        try require(viewport.text.contains(exactMarker),
                    "deliver exactly the committed text to the PTY "
                        + "[rejected=\(failureMarkers.first(where: viewport.text.contains) ?? "none"), "
                        + "status=\(inputStatus.text ?? "none")]")
        try require(input.text?.isEmpty == true && !viewport.text.contains("MOBILE-ENTER-EXACT"),
                    "clear accepted text and wait for explicit Enter")
        try await press("direct-terminal-enter", in: view, until: deadline)
        try await wait(until: deadline, "deliver the Enter key as an exact carriage return to the PTY") {
            viewport.text.contains("MOBILE-ENTER-EXACT") && viewport.text.contains("MOBILE-PASTE-READY")
        }
        let pasteText = "  café\r\nλ\n界\rend\t \u{001B}"
        let provider = NSItemProvider(object: pasteText as NSString)
        try require(paste.target?.canPaste?([provider]) == true, "accept private text through the live native paste target")
        paste.target?.paste?(itemProviders: [provider])
        try await wait(until: deadline, "deliver one bracketed UTF-8 paste with normalized line endings to the PTY") {
            viewport.text.contains("MOBILE-PASTE-EXACT")
        }
        try require(input.text?.isEmpty == true, "deliver paste directly without changing the input draft")
        input.insertText("retire this draft")
        for (action, command) in hardwareKeys {
            try require(UIApplication.shared.sendAction(action, to: nil, from: command, for: nil),
                        "route the hardware key command through UIKit to the focused terminal input")
        }
        try require(input.text == "retire this draft", "keep the draft after hardware Tab and Escape")
        try await press("direct-terminal-keys", in: view, until: deadline)
        try require(!keypad.isHidden, "reopen the keypad after marked text clears")
        let navigation = ["home", "end", "page-up", "page-down", "delete"]
        for key in navigation { try await press("direct-terminal-key-\(key)", in: view, until: deadline) }
        try await wait(until: deadline, "deliver legacy terminal keys and confirm application cursor mode") {
            viewport.text.contains("MOBILE-APP-CURSOR-READY")
        }
        try await press("direct-terminal-key-home", in: view, until: deadline)
        try await press("direct-terminal-key-end", in: view, until: deadline)
        try await wait(until: deadline, "deliver application Home and End and confirm Kitty keyboard mode") {
            viewport.text.contains("MOBILE-KITTY-READY")
        }
        try await press("direct-terminal-tab", in: view, until: deadline)
        try await press("direct-terminal-escape", in: view, until: deadline)
        for key in navigation { try await press("direct-terminal-key-\(key)", in: view, until: deadline) }
        try await wait(until: deadline, "deliver exact Kitty key presses and releases to the PTY") {
            viewport.text.contains("MOBILE-KITTY-EXACT")
        }
        guard let continueShell = find("direct-terminal-continue-shell", in: view) as? UIButton
        else { throw FixtureFailure.requirement("find the private terminal continuation control") }
        try require(continueShell.isHidden && !continueShell.isEnabled, "hide continuation on a running command")
        try Data().write(to: cacheFile("direct-app-terminal-exit-command"), options: .atomic)
        let continuationDeadline = ContinuousClock.now.advanced(by: .seconds(15))
        try await wait(until: continuationDeadline, "enable continuation for the exact displayed command exit") {
            historyStatus.text == "Terminal exited" && viewport.text.contains("MOBILE-KITTY-EXACT")
                && !input.isEnabled && !continueShell.isHidden && continueShell.isEnabled
        }
        let finalText = viewport.text
        continueShell.sendActions(for: .touchUpInside)
        try require(historyStatus.text == "Starting shell…" && !continueShell.isEnabled && viewport.text == finalText,
                    "keep the final command frame while exactly one shell request is pending")
        continueShell.sendActions(for: .touchUpInside)
        try await wait(until: continuationDeadline, "show fresh shell output and preserve the final command frame") {
            viewport.text.contains("MOBILE-SHELL-READY") && viewport.text.contains("MOBILE-KITTY-EXACT")
                && input.isEnabled && continueShell.isHidden
        }
        input.text = "continued input"
        input.sendActions(for: .editingChanged)
        try await press("direct-terminal-send-text", in: view, until: continuationDeadline)
        try await press("direct-terminal-enter", in: view, until: continuationDeadline)
        try await wait(until: continuationDeadline, "deliver text and Enter to the fresh shell") {
            viewport.text.contains("MOBILE-SHELL-INPUT")
        }
        input.insertText("retire this draft")
        try require(input.text == "retire this draft", "stage a local draft before removing the Terminal")
        try Data().write(to: cacheFile("direct-app-terminal-remove"), options: .atomic)
        try await wait(until: continuationDeadline, "retire the selected Terminal when its panel is removed") {
            self.find("direct-empty-panels", in: view)?.isHidden == false
                && viewport.isHidden && viewport.text.isEmpty
                && history.isHidden
                && self.find("direct-terminal-find", in: view)?.isHidden == true
                && self.find("direct-terminal-find-controls", in: view)?.isHidden == true
                && copy.isHidden && !copy.isEnabled
                && !paste.isEnabled && paste.target?.canPaste?([provider]) == false
                && inputControls.isHidden && input.text?.isEmpty == true && !input.isFirstResponder
                && input.keyCommands?.contains(where: { $0.action == tabAction || $0.action == escapeAction }) != true
                && keypad.isHidden
                && self.find("direct-terminal-close", in: view)?.isHidden == true
        }
        if let (worktrees, scopedWorktree) = worktreeSelection {
            try await wait(until: continuationDeadline, "retire the filter when the managed worktree is archived") {
                worktrees.isHidden && worktrees.numberOfRows(inSection: 0) == 0
            }
            try require(!scopedWorktree.accessibilityActivate(), "refuse the retired worktree cell after archiving")
        }
        try require((find("direct-status", in: view) as? UILabel)?.accessibilityValue == "trusted",
                    "retire the removed Terminal while the workspace is still trusted")
        copy.sendActions(for: .touchUpInside)
        try require(clipboard.string == expectedCopy, "leave the pasteboard unchanged after retiring the view")
    }

    private func verifyTerminalConversation(in view: UIView) async throws {
        let deadline = ContinuousClock.now.advanced(by: .seconds(34))
        let panelID = "direct-panel-fixture-mobile-conversation"
        let ready = try cacheFile("direct-app-conversation-ready")
        try Data().write(to: cacheFile("direct-app-conversation-start"), options: .atomic)
        try await wait(until: deadline, "display the confirmed Kiro Terminal panel before launching its PTY") {
            self.find(panelID, in: view) is UITableViewCell
        }
        guard let panel = find(panelID, in: view) as? UITableViewCell,
              let terminal = find("direct-terminal-viewport", in: view) as? UITextView,
              let terminalStatus = find("direct-terminal-status", in: view) as? UILabel,
              let textEntry = find("direct-terminal-text", in: view) as? UITextField,
              let input = find("direct-terminal-input-controls", in: view),
              let openConversation = find("direct-conversation-open", in: view) as? UIButton,
              let controls = find("direct-conversation-controls", in: view),
              let title = find("direct-conversation-title", in: view) as? UILabel,
              let status = find("direct-conversation-status", in: view) as? UILabel,
              let messages = find("direct-conversation-messages", in: view) as? UITableView,
              let latest = find("direct-conversation-latest", in: view) as? UIButton,
              let prompt = find("direct-conversation-prompt-text", in: view) as? UITextView,
              let promptStatus = find("direct-conversation-prompt-status", in: view) as? UILabel,
              let queuePrompt = find("direct-conversation-prompt-submit", in: view) as? UIButton,
              let queue = find("direct-conversation-queue", in: view) as? UIStackView
        else { throw FixtureFailure.requirement("find the Kiro terminal and conversation controls") }
        try require(controls.isHidden && panel.accessibilityActivate(), "open the exact Kiro Terminal first")
        func waitingForLaunch() -> Bool {
            !terminal.isHidden && terminal.text.isEmpty
                && terminalStatus.text == "Waiting for terminal output…"
                && !textEntry.isEnabled && !openConversation.isEnabled
                && !FileManager.default.fileExists(atPath: ready.path)
        }
        try await wait(until: deadline, "show the selected idle terminal as loading with input disabled", condition: waitingForLaunch)
        // Give the Direct pump one idle read interval to receive the idle catalog before launch.
        try await Task.sleep(for: .milliseconds(1200))
        try require(waitingForLaunch(),
                    "keep the same terminal view loading after idle discovery [status=\(terminalStatus.text ?? "missing")]")
        try Data().write(to: cacheFile("direct-app-conversation-launch"), options: .atomic)
        try await wait(until: deadline, "confirm the launched Kiro hook and its real transcript") {
            FileManager.default.fileExists(atPath: ready.path)
        }
        func waitForKiroTerminal(_ requirement: String) async throws {
            do {
                try await wait(until: deadline, requirement) {
                    !terminal.isHidden && terminal.text.contains("MOBILE-KIRO-READY")
                }
            } catch {
                let text = terminal.text ?? ""
                let markers = ["running 1 test", "MOBILE-KIRO-READY", "panicked", "Permission denied"]
                    .filter { text.contains($0) }
                let status = (find("direct-terminal-status", in: view) as? UILabel)?.text ?? "missing"
                throw FixtureFailure.requirement(
                    "\(requirement) [visible=\(!terminal.isHidden), bytes=\(text.utf8.count), known PTY markers=\(markers), status=\(status)]"
                )
            }
        }
        try await waitForKiroTerminal("observe the authenticated Kiro hook in the terminal")
        try await wait(until: deadline, "enable live input and Conversation on the original selection") {
            textEntry.isEnabled && openConversation.isEnabled
        }

        let scrollMode = ProcessInfo.processInfo.environment["CATE_MOBILE_TEST_CHAT_SCROLLING"]
        let isChatScrollingProbe = scrollMode == "keyboard" || scrollMode == "incoming"
        func waitForRecentConversation(_ requirement: String) async throws {
            do {
                try await wait(until: deadline, requirement) {
                    let loaded = messages.numberOfRows(inSection: 0)
                    return !controls.isHidden && title.text == "Mobile Kiro conversation"
                        && (isChatScrollingProbe ? loaded > 0 : loaded == 32)
                }
            } catch {
                let safeTitle = title.text.map { value in
                    ["Mobile Kiro conversation", "Kiro", "Conversation"].contains(value)
                        ? value : "<unexpected title, \(value.utf8.count) bytes>"
                } ?? "missing"
                throw FixtureFailure.requirement(
                    "\(requirement) [visible=\(!controls.isHidden), title=\(safeTitle), status=\(status.text ?? "none"), rows=\(messages.numberOfRows(inSection: 0))]"
                )
            }
        }
        try await press("direct-conversation-open", in: view, until: deadline)
        try await waitForRecentConversation("display the real conversation title and latest page")
        try require(terminal.isHidden && terminal.text.isEmpty && input.isHidden,
                    "suspend the terminal presentation while Conversation is open")
        view.layoutIfNeeded()
        func cellLabel(_ row: Int) -> String? {
            messages.cellForRow(at: IndexPath(row: row, section: 0))?.accessibilityLabel
        }
        func showsLatestMessage() -> Bool {
            view.layoutIfNeeded()
            let last = messages.numberOfRows(inSection: 0) - 1
            return last >= 0 && messages.indexPathsForVisibleRows?.contains(IndexPath(row: last, section: 0)) == true
                && cellLabel(last) == "Assistant, Fixture reply 18" && latest.isHidden
        }
        try await wait(until: deadline, "open the conversation at its exact latest message", condition: showsLatestMessage)
        let scrolling = ChatScrollingFixture(view: view, messages: messages)
        switch scrollMode {
        case "keyboard":
            try await scrolling.verifyKeyboard(prompt)
            return
        case "incoming":
            try await scrolling.verifyIncoming(
                loadEarlier: {
                    let pageDeadline = ContinuousClock.now.advanced(by: .seconds(6))
                    try await self.press("direct-conversation-older", in: view, until: pageDeadline)
                },
                append: { chunk in
                    try Data().write(to: self.cacheFile("direct-app-conversation-append-\(chunk)"), options: .atomic)
                }
            )
            return
        default: break
        }
        messages.scrollToRow(at: IndexPath(row: 0, section: 0), at: .top, animated: false)
        messages.layoutIfNeeded()
        try require(cellLabel(0) == "User, Fixture prompt 03" && cellLabel(1) == "Assistant, Fixture reply 03",
                    "show the recent user and assistant messages without preloading the older page")

        let initialAnchor = IndexPath(row: 8, section: 0)
        messages.scrollToRow(at: initialAnchor, at: .top, animated: false)
        messages.layoutIfNeeded()
        messages.setContentOffset(CGPoint(x: 0, y: messages.rectForRow(at: initialAnchor).minY + 12), animated: false)
        messages.layoutIfNeeded()
        guard let anchor = messages.indexPathsForVisibleRows?.min(by: { $0.row < $1.row }),
              let anchoredLabel = cellLabel(anchor.row)
        else { throw FixtureFailure.requirement("position an exact visible conversation anchor") }
        let inset = messages.contentOffset.y - messages.rectForRow(at: anchor).minY
        try require(anchor == initialAnchor && inset > 1, "set a partial-row scroll anchor")
        try await press("direct-conversation-older", in: view, until: deadline)
        try await wait(until: deadline, "prepend the four retained messages on explicit Load Older") {
            messages.numberOfRows(inSection: 0) == 36
        }
        messages.layoutIfNeeded()
        let updatedAnchor = IndexPath(row: anchor.row + 4, section: 0)
        let updatedInset = messages.contentOffset.y - messages.rectForRow(at: updatedAnchor).minY
        try require(messages.indexPathsForVisibleRows?.min(by: { $0.row < $1.row }) == updatedAnchor
                    && cellLabel(updatedAnchor.row) == anchoredLabel && abs(updatedInset - inset) < 1,
                    "preserve the same visible message and partial-row offset after pagination")
        try await press("direct-conversation-latest", in: view, until: deadline)
        try await wait(until: deadline, "jump to the exact latest message and hide the action", condition: showsLatestMessage)
        messages.scrollToRow(at: IndexPath(row: 0, section: 0), at: .top, animated: false)
        messages.layoutIfNeeded()
        try require(cellLabel(0) == "User, Fixture prompt 01" && cellLabel(1) == "Assistant, Fixture reply 01",
                    "display the retained user and assistant messages")

        prompt.text = "Retire this unsubmitted draft"
        prompt.delegate?.textViewDidChange?(prompt)
        try await press("direct-conversation-close", in: view, until: deadline)
        try await wait(until: deadline, "retire Conversation and restore a fresh terminal view") {
            controls.isHidden && title.text == nil && messages.numberOfRows(inSection: 0) == 0
                && latest.isHidden && prompt.text.isEmpty
        }
        try await waitForKiroTerminal("restore freshly discovered Kiro terminal output")
        try await press("direct-conversation-open", in: view, until: deadline)
        try await waitForRecentConversation("open a fresh Conversation without its retired page")
        try await wait(until: deadline, "reopen at the latest message", condition: showsLatestMessage)
        try require(prompt.text.isEmpty && prompt.isEditable, "start the reopened Conversation with a fresh prompt draft")
        func queuedRow(_ text: String) -> UIView? {
            queue.arrangedSubviews.first { row in
                let body = (find("direct-conversation-queue-item-text", in: row) as? UILabel)?.text ?? ""
                let state = (find("direct-conversation-queue-item-status", in: row) as? UILabel)?.text
                return body.utf8.elementsEqual(text.utf8) && state == "Queued"
            }
        }
        func enqueue(_ exactPrompt: String) async throws {
            prompt.text = exactPrompt
            prompt.delegate?.textViewDidChange?(prompt)
            do {
                try await wait(until: deadline, "enable Queue Prompt for the displayed conversation generation") {
                    queuePrompt.isEnabled
                }
            } catch {
                let text = prompt.text ?? ""
                let exactBytes = text.utf8.elementsEqual(exactPrompt.utf8)
                let refresh = find("direct-conversation-prompt-refresh", in: view)
                throw FixtureFailure.requirement(
                    "enable Queue Prompt [status=\(promptStatus.text ?? "none"), editable=\(prompt.isEditable), utf8Bytes=\(text.utf8.count), exactBytes=\(exactBytes), composerVisible=\(!controls.isHidden && !prompt.isHidden), markedText=\(prompt.markedTextRange != nil), refreshVisible=\(refresh?.isHidden == false)]"
                )
            }
            queuePrompt.sendActions(for: .touchUpInside)
            try require(prompt.text.utf8.elementsEqual(exactPrompt.utf8) && !queuePrompt.isEnabled
                        && promptStatus.text == "Queueing prompt…",
                        "preserve the exact draft until the runtime acknowledges its enqueue")
            do {
                try await wait(until: deadline, "show the acknowledged prompt row and clear its draft") {
                    prompt.text.isEmpty && promptStatus.text == "Prompt queued." && queuedRow(exactPrompt) != nil
                }
            } catch {
                throw FixtureFailure.requirement(
                    "confirm the exact enqueue [status=\(promptStatus.text ?? "none"), draft retained=\(!prompt.text.isEmpty), rows=\(queue.arrangedSubviews.count)]"
                )
            }
        }
        let firstPrompt = "  Mobile café λ\nQueued follow-up\twith spaces  "
        let siblingPrompt = "Keep this sibling prompt ✓"
        try await enqueue(firstPrompt)
        try await enqueue(siblingPrompt)
        try require(!queue.isHidden && queue.arrangedSubviews.count == 2 && queuedRow(firstPrompt) != nil,
                    "show both independently acknowledged prompt rows")

        let checked = try cacheFile("direct-app-conversation-queue-checked")
        try Data().write(to: cacheFile("direct-app-conversation-queue-check"), options: .atomic)
        try await wait(until: deadline, "verify the exact original prompt queue through a separate admitted runtime connection") {
            FileManager.default.fileExists(atPath: checked.path)
        }
        let unsent = "Keep this separate, unsent composer draft"
        prompt.text = unsent
        prompt.delegate?.textViewDidChange?(prompt)
        guard let originalRow = queuedRow(firstPrompt),
              let edit = find("direct-conversation-queue-edit", in: originalRow) as? UIButton,
              let editText = find("direct-conversation-queue-edit-text", in: view) as? UITextView,
              let saveEdit = find("direct-conversation-queue-edit-save", in: view) as? UIButton,
              let cancelEdit = find("direct-conversation-queue-edit-cancel", in: view) as? UIButton
        else { throw FixtureFailure.requirement("find the multiline edit controls for the exact first queued prompt") }
        try await wait(until: deadline, "enable editing for the observed queued prompt") { edit.isEnabled }
        edit.sendActions(for: .touchUpInside)
        try require(editText.text.utf8.elementsEqual(firstPrompt.utf8) && prompt.text == unsent,
                    "load the original text into an independent edit draft")
        editText.text = "Discard this attempted edit"
        editText.delegate?.textViewDidChange?(editText)
        cancelEdit.sendActions(for: .touchUpInside)
        try require(editText.text.isEmpty && queuedRow(firstPrompt) === originalRow && prompt.text == unsent,
                    "cancel the draft without changing either confirmed row or the composer")
        edit.sendActions(for: .touchUpInside)
        let editedPrompt = "  Revised café λ\nEdited follow-up\twith spaces  "
        editText.text = editedPrompt
        editText.delegate?.textViewDidChange?(editText)
        try require(saveEdit.isEnabled, "enable Save Edit for the exact observed item")
        saveEdit.sendActions(for: .touchUpInside)
        try require(promptStatus.text == "Saving prompt edit…" && !saveEdit.isEnabled
                    && queuedRow(firstPrompt) === originalRow && prompt.text == unsent,
                    "retain the confirmed row and separate draft until the edit is acknowledged")
        try await wait(until: deadline, "confirm the exact multiline edit while preserving both queue positions") {
            promptStatus.text == "Prompt edited." && editText.text.isEmpty && queuedRow(firstPrompt) == nil
                && queue.arrangedSubviews.count == 2 && queuedRow(editedPrompt) != nil
                && queuedRow(siblingPrompt) != nil && prompt.text == unsent
        }
        let editChecked = try cacheFile("direct-app-conversation-edit-checked")
        try Data().write(to: cacheFile("direct-app-conversation-edit-check"), options: .atomic)
        try await wait(until: deadline, "verify the exact edited runtime queue through a separate connection") {
            FileManager.default.fileExists(atPath: editChecked.path)
        }
        guard let editedRow = queuedRow(editedPrompt),
              let withdraw = find("direct-conversation-queue-withdraw", in: editedRow) as? UIButton
        else { throw FixtureFailure.requirement("find Withdraw on the exact edited queued prompt") }
        try await wait(until: deadline, "enable withdrawal for the observed queued prompt") { withdraw.isEnabled }
        withdraw.sendActions(for: .touchUpInside)
        try require(promptStatus.text == "Withdrawing prompt…" && !withdraw.isEnabled
                    && queuedRow(editedPrompt) === editedRow && prompt.text == unsent,
                    "retain the row and the independent draft until withdrawal is acknowledged")
        try await wait(until: deadline, "confirm the exact withdrawal and preserve its sibling and the independent draft") {
            promptStatus.text == "Prompt withdrawn." && queuedRow(editedPrompt) == nil
                && queue.arrangedSubviews.count == 1 && queuedRow(siblingPrompt) != nil && prompt.text == unsent
        }
        let withdrawChecked = try cacheFile("direct-app-conversation-withdraw-checked")
        try Data().write(to: cacheFile("direct-app-conversation-withdraw-check"), options: .atomic)
        try await wait(until: deadline, "verify the exact runtime queue after withdrawal through a separate connection") {
            FileManager.default.fileExists(atPath: withdrawChecked.path)
        }
        guard let interrupt = find("direct-conversation-interrupt", in: view) as? UIButton,
              let interruptStatus = find("direct-conversation-interrupt-status", in: view) as? UILabel
        else { throw FixtureFailure.requirement("find the native Interrupt controls") }
        try await wait(until: deadline, "enable Interrupt for the active Kiro terminal") {
            !interrupt.isHidden && interrupt.isEnabled
        }
        interrupt.sendActions(for: .touchUpInside)
        try require(!interrupt.isEnabled && interruptStatus.text == "Requesting interrupt…" && prompt.text == unsent,
                    "show one pending interrupt while preserving the composer draft")
        interrupt.sendActions(for: .touchUpInside)
        try await wait(until: deadline, "show the acknowledged Kiro interrupt while preserving the composer draft") {
            interruptStatus.text == "Interrupt requested." && prompt.text == unsent
        }
        // Ctrl-C ends the Kiro turn, so the runtime types the queued sibling next.
        let interruptChecked = try cacheFile("direct-app-conversation-interrupt-checked")
        try Data().write(to: cacheFile("direct-app-conversation-interrupt-check"), options: .atomic)
        try await wait(until: deadline, "verify one Ctrl-C and then the queued sibling reached the authenticated Kiro PTY") {
            FileManager.default.fileExists(atPath: interruptChecked.path)
        }
        try await wait(until: deadline, "retire the sibling row once the next Kiro turn takes it") {
            queue.arrangedSubviews.isEmpty && prompt.text == unsent
        }
        try Data().write(to: cacheFile("direct-app-conversation-remove"), options: .atomic)
        func cleared() -> [String] {
            [
                ("empty panels", self.find("direct-empty-panels", in: view)?.isHidden == false),
                ("controls", controls.isHidden), ("title", title.text == nil),
                ("messages", messages.numberOfRows(inSection: 0) == 0),
                ("interrupt", interrupt.isHidden && interruptStatus.text == nil),
                ("prompt", prompt.text.isEmpty && promptStatus.text == nil && queue.arrangedSubviews.isEmpty),
                ("terminal", terminal.isHidden && terminal.text.isEmpty && input.isHidden),
            ].filter { !$0.1 }.map(\.0)
        }
        do {
            try await wait(until: deadline, "clear the conversation when its selected terminal is removed") {
                cleared().isEmpty
            }
        } catch {
            throw FixtureFailure.requirement(
                "clear the conversation when its selected terminal is removed; still shown: \(cleared())")
        }
        try await waitStatus("trusted", in: view, until: deadline)
    }

    private func verifyTerminalResume(in view: UIView) async throws {
        let deadline = ContinuousClock.now.advanced(by: .seconds(27))
        let panelID = "direct-panel-fixture-mobile-resume"
        try Data().write(to: cacheFile("direct-app-resume-start"), options: .atomic)
        try await wait(until: deadline, "display the exact Codex Terminal panel") {
            self.find(panelID, in: view) is UITableViewCell
        }
        guard let panel = find(panelID, in: view) as? UITableViewCell,
              let viewport = find("direct-terminal-viewport", in: view) as? UITextView,
              let input = find("direct-terminal-text", in: view) as? UITextField,
              let status = find("direct-terminal-status", in: view) as? UILabel,
              let resume = find("direct-terminal-resume-agent", in: view) as? UIButton
        else { throw FixtureFailure.requirement("find the private Codex terminal and Resume Agent controls") }
        try require(panel.accessibilityActivate(), "select the exact Codex panel")
        do {
            try await wait(until: deadline, "observe the original live Codex PTY") {
                !viewport.isHidden && viewport.text.contains("CATEAGENTBEFORE") && input.isEnabled
            }
        } catch {
            throw FixtureFailure.requirement("observe the original live Codex PTY [status=\(status.text ?? "none"), "
                + "old output=\(viewport.text.contains("CATEAGENTBEFORE")), "
                + "input=\(input.isEnabled)]")
        }
        try require(resume.isHidden && !resume.isEnabled, "keep Resume Agent unavailable while Codex is live")
        try Data().write(to: cacheFile("direct-app-resume-exit"), options: .atomic)
        do {
            try await wait(until: deadline, "verify the exited PTY and enable its scoped Resume Agent") {
                status.text == "Terminal exited" && viewport.text.contains("CATEAGENTBEFORE")
                    && !input.isEnabled && !resume.isHidden && resume.isEnabled
            }
        } catch {
            throw FixtureFailure.requirement("enable the exited Codex resume [status=\(status.text ?? "none"), "
                + "old output=\(viewport.text.contains("CATEAGENTBEFORE")), "
                + "input=\(input.isEnabled), resume=\(!resume.isHidden && resume.isEnabled)]")
        }
        let endedText = viewport.text
        resume.sendActions(for: .touchUpInside)
        try require(status.text == "Resuming agent…" && !resume.isEnabled && viewport.text == endedText,
                    "keep the exact final screen while one Resume Agent request is pending")
        resume.sendActions(for: .touchUpInside)
        do {
            try await wait(until: deadline, "show the continued screen with live Codex output") {
                viewport.text.contains("CATEAGENTRESUMED") && viewport.text.contains("CATEAGENTBEFORE")
                    && input.isEnabled && resume.isHidden
            }
        } catch {
            throw FixtureFailure.requirement("show the continued Codex screen [status=\(status.text ?? "none"), "
                + "old output=\(viewport.text.contains("CATEAGENTBEFORE")), "
                + "new output=\(viewport.text.contains("CATEAGENTRESUMED")), "
                + "input=\(input.isEnabled), resume hidden=\(resume.isHidden)]")
        }
        input.text = "MOBILE RESUME INPUT"
        input.sendActions(for: .editingChanged)
        try await press("direct-terminal-send-text", in: view, until: deadline)
        try await press("direct-terminal-enter", in: view, until: deadline)
        try await wait(until: deadline, "verify that the resumed PTY read the exact new input") {
            viewport.text.contains("CATEAGENTRESUMEDINPUT")
        }
        let checked = try cacheFile("direct-app-resume-checked")
        try Data().write(to: cacheFile("direct-app-resume-check"), options: .atomic)
        try await wait(until: deadline, "verify the exact resume arguments and retire the resumed terminal") {
            FileManager.default.fileExists(atPath: checked.path)
                && viewport.isHidden && viewport.text.isEmpty && !input.isEnabled && resume.isHidden
        }
        try Data().write(to: cacheFile("direct-app-terminal-reset"), options: .atomic)
        try await waitStatus("untrusted", in: view, until: deadline)
    }

    private func verifyTerminalFind(
        in view: UIView, viewport: UITextView, input: UITextField, until deadline: ContinuousClock.Instant
    ) async throws {
        let retainedMatch = "MOBILE-SECOND [x]"
        let liveMatch = "MOBILE-ROW-6 [x]"
        func attributedMatches() -> [NSRange] {
            let storage = viewport.textStorage
            var matches: [NSRange] = []
            storage.enumerateAttribute(.backgroundColor, in: NSRange(location: 0, length: storage.length)) {
                color, range, _ in
                if color is UIColor { matches.append(range) }
            }
            return matches
        }
        func showsExactHighlight() -> Bool {
            let literal = (viewport.text as NSString).range(of: "[x]")
            return literal.location != NSNotFound && attributedMatches() == [literal]
        }
        try require(viewport.text.contains(liveMatch) && !viewport.text.contains(retainedMatch),
                    "start Find from the live viewport without the older match")
        try await press("direct-terminal-find", in: view, until: deadline)
        guard let controls = find("direct-terminal-find-controls", in: view),
              let query = find("direct-terminal-find-query", in: view) as? UITextField,
              let next = find("direct-terminal-find-next", in: view) as? UIButton,
              let cancelSearch = find("direct-terminal-find-cancel", in: view) as? UIButton,
              let status = find("direct-terminal-find-status", in: view) as? UILabel
        else { throw FixtureFailure.requirement("show native Terminal Find controls") }
        try require(!controls.isHidden && query.isFirstResponder, "focus the terminal search field")
        query.insertText("[x]")
        query.sendActions(for: .editingChanged)
        let beforeCancel = viewport.text
        try require(next.isEnabled && cancelSearch.isHidden, "offer Cancel Search only while a search is pending")
        next.sendActions(for: .touchUpInside)
        try require(status.text == "Searching terminal…" && !cancelSearch.isHidden && cancelSearch.isEnabled,
                    "enable Cancel Search for the current in-progress literal query")
        cancelSearch.sendActions(for: .touchUpInside)
        try await Task.sleep(for: .milliseconds(150))
        try require(!controls.isHidden && query.text == "[x]" && cancelSearch.isHidden && next.isEnabled
                    && status.text == nil && viewport.text == beforeCancel && attributedMatches().isEmpty && input.isEnabled,
                    "cancel Find without navigating, clearing the query, or displaying a late highlight")
        try await press("direct-terminal-find-next", in: view, until: deadline)
        try await wait(until: deadline, "find the literal text in retained PTY history") {
            status.text == "Match found" && viewport.text.contains(retainedMatch)
                && !viewport.text.contains(liveMatch) && !input.isEnabled
        }
        try require(showsExactHighlight(), "attribute exactly the retained match cells in the native viewport")
        try await press("direct-terminal-find-previous", in: view, until: deadline)
        try await wait(until: deadline, "wrap backwards from the oldest to the live literal match") {
            status.text == "Match found (wrapped)" && viewport.text.contains(liveMatch)
                && !viewport.text.contains(retainedMatch)
        }
        try require(showsExactHighlight(), "move the native highlight to the wrapped live match")
        try await press("direct-terminal-find-previous", in: view, until: deadline)
        try await wait(until: deadline, "skip the bare x decoy and return to the retained literal match") {
            status.text == "Match found" && viewport.text.contains(retainedMatch)
                && !viewport.text.contains(liveMatch) && !input.isEnabled
        }
        try require(showsExactHighlight(), "restore the highlight at the retained match")
        query.text = "[changed]"
        query.sendActions(for: .editingChanged)
        try require(viewport.text.contains(retainedMatch) && attributedMatches().isEmpty,
                    "clear the native highlight when the query changes on the same viewport")
        query.text = "[x]"
        query.sendActions(for: .editingChanged)
        try await press("direct-terminal-find-next", in: view, until: deadline)
        let remainingAtSubmission = ContinuousClock.now.duration(to: deadline)
        do {
            try await wait(until: deadline, "highlight a new match on the same confirmed viewport") {
                status.text == "Match found" && viewport.text.contains(retainedMatch) && showsExactHighlight()
            }
        } catch {
            let workspacePhase = find("direct-status", in: view)?.accessibilityValue ?? "none"
            throw FixtureFailure.requirement("highlight a new match on the same confirmed viewport "
                + "[phase=\(workspacePhase), Find status=\(status.text ?? "none"), "
                + "retained match=\(viewport.text.contains(retainedMatch)), live match=\(viewport.text.contains(liveMatch)), "
                + "exact highlight=\(showsExactHighlight()), highlighted ranges=\(attributedMatches().count), "
                + "remaining at submission=\(remainingAtSubmission)]")
        }
        try await press("direct-terminal-find-close", in: view, until: deadline)
        try require(attributedMatches().isEmpty, "clear the native highlight as soon as Find closes")
        try await wait(until: deadline, "close Find and restore the confirmed live input view") {
            controls.isHidden && query.text?.isEmpty == true && !query.isFirstResponder
                && viewport.text.contains(liveMatch) && !viewport.text.contains(retainedMatch) && input.isEnabled
        }
    }

    private func verifyWelcomeWorkspaceOrdering(record: PairedWorkspaceRecord, service: String, window: UIWindow) async throws {
        let secrets = try KeychainPairedWorkspaceStore(service: service + ".chooser-order")
        let store = PairedWorkspaceStore(secureStore: secrets)
        for byte in UInt8(21)...UInt8(24) {
            let saved = try PairedWorkspaceRecord(
                scope: Data(repeating: byte, count: 32), runtimePin: record.runtimePin,
                devicePin: record.devicePin, endpoint: record.endpoint
            )
            try await store.save(saved)
        }
        let choices = try await store.workspaceChoices(devicePin: record.devicePin, legacyScope: nil)
        try require(choices.count == 4, "load the four isolated saved workspace rows")

        let history = SceneNavigation()
        let first = WorkspaceLocation(folder: "/fixture/old-name", remoteHost: choices[0].remoteHost)
        let second = WorkspaceLocation(folder: "/fixture/second", remoteHost: choices[1].remoteHost)
        let closed = WorkspaceLocation(folder: "/fixture/closed", remoteHost: choices[2].remoteHost)
        let renamed = WorkspaceLocation(folder: "/fixture/new-name", remoteHost: choices[0].remoteHost)
        try require(history.openScene(scene: 1, preferred: nil), "stage a workspace history checkpoint")
        for location in [first, second, closed, renamed, second] {
            guard let open = try history.beginWorkspaceOpen(scene: 1, workspace: location) else {
                throw FixtureFailure.requirement("stage the visit in isolated navigation")
            }
            try require(history.finishWorkspaceOpen(open: open), "record the isolated visit")
        }
        try require(history.closeWorkspace(workspace: closed), "retain a closed workspace only in recents")
        let checkpoint = try history.historyCheckpoint()
        try await store.saveHistory(checkpoint)
        guard let storedHistory = try await store.loadHistory() else {
            throw FixtureFailure.requirement("load the independent ordering checkpoint")
        }
        let restored = try SceneNavigation.fromHistory(checkpoint: storedHistory)
        try require(restored.openScene(scene: 1, preferred: nil), "open the restored ordering scene")
        guard let snapshot = try restored.sceneSnapshot(scene: 1) else {
            throw FixtureFailure.requirement("load sidebar and recent order for the chooser")
        }
        let rows = DirectWelcomeController.WorkspaceRow.recentFirst(
            choices: choices, recent: snapshot.recent, sidebar: snapshot.sidebar
        )
        let welcome = DirectWelcomeController()
        let previousRoot = window.rootViewController
        defer { window.rootViewController = previousRoot }
        var selected: DirectWorkspaceChoice?
        welcome.openWorkspace = { selected = $0 }
        welcome.show(.ready(workspaces: rows, message: "Choose a paired workspace."))
        window.rootViewController = UINavigationController(rootViewController: welcome)
        let view = welcome.view!
        guard let order = find("welcome-workspace-order", in: view) as? UISegmentedControl,
              let list = find("welcome-workspace-list", in: view) as? UIStackView else {
            throw FixtureFailure.requirement("show the native workspace order controls")
        }
        let identifiers = choices.map { "welcome-open-workspace-\($0.remoteHost)" }
        func visibleRows() -> [String] {
            list.arrangedSubviews.compactMap { ($0 as? UIStackView)?.arrangedSubviews.first?.accessibilityIdentifier }
        }
        try require(!order.isHidden && order.selectedSegmentIndex == 0
                    && visibleRows() == [identifiers[1], identifiers[0], identifiers[2], identifiers[3]],
                    "default to persisted recent order with one row per pairing")
        let renamedButton = find(identifiers[0], in: view) as? UIButton
        try require(renamedButton?.configuration?.title == "new-name", "display the most recent folder for an exact route")
        order.selectedSegmentIndex = 1
        order.sendActions(for: .valueChanged)
        try require(visibleRows() == identifiers, "show persisted sidebar order followed by closed and never-opened pairings")
        let deadline = ContinuousClock.now.advanced(by: .seconds(10))
        try await press(identifiers[2], in: view, until: deadline)
        try require(selected == choices[2], "choose the exact closed workspace publication in saved order")
        welcome.show(.waiting("Loading saved workspaces…"))
        welcome.show(.ready(workspaces: rows, message: "Choose a paired workspace."))
        try require(order.selectedSegmentIndex == 1 && visibleRows() == identifiers,
                    "keep the sort when this Welcome scene refreshes")
        let newWelcome = DirectWelcomeController()
        newWelcome.show(.ready(workspaces: rows, message: "Choose a paired workspace."))
        let newOrder = find("welcome-workspace-order", in: newWelcome.view) as? UISegmentedControl
        try require(newOrder?.selectedSegmentIndex == 0, "start each Welcome scene in recent order")
        order.selectedSegmentIndex = 0
        order.sendActions(for: .valueChanged)
        try require(visibleRows() == [identifiers[1], identifiers[0], identifiers[2], identifiers[3]],
                    "switch back to the original recently opened order")
        let unchangedHistory = try await store.loadHistory()
        try require(restored.historyCheckpoint() == checkpoint && unchangedHistory == checkpoint,
                    "change presentation order without rewriting workspace history")
        for choice in choices {
            let removed = try await store.forget(choice.pairing)
            try require(removed, "clean up the isolated ordering pairing")
        }
        try require(secrets.remove(account: "workspace-history-v1"), "clean up the isolated ordering history")
    }

    private func forgetFromWelcome(
        composition: DirectAppComposition, saved: SavedWorkspacePairing, store: PairedWorkspaceStore,
        checkpointStore: InterruptHistoryWrite,
        location: WorkspaceLocation, activeScene: DirectAppComposition.Scene, activeView: UIView,
        window: UIWindow, deadline: ContinuousClock.Instant
    ) async throws {
        guard let host = location.remoteHost else { throw FixtureFailure.requirement("expected a Direct location") }
        var other = try composition.openScene(2)
        let welcome = DirectWelcomeController()
        let workspaceNavigation = FixtureNavigationController(rootViewController: welcome)
        let appearance = NavigationAppearance()
        workspaceNavigation.delegate = appearance
        let record = saved.record
        let forget = "welcome-forget-workspace-\(host)"
        var calls = 0
        var result: Result<DirectAppComposition.ForgetResult, Error>?
        var listed: Result<[DirectWorkspaceChoice], Error>?
        welcome.refreshWorkspaces = { [weak welcome] in
            welcome?.show(.waiting("Loading saved workspaces…"))
            Task { @MainActor in
                do {
                    let choices = try await store.workspaceChoices(devicePin: record.devicePin, legacyScope: nil)
                    let rows = choices.map { DirectWelcomeController.WorkspaceRow(choice: $0, folder: location.folder) }
                    welcome?.show(.ready(workspaces: rows, message: "Choose a paired workspace."))
                    listed = .success(choices)
                } catch { listed = .failure(error) }
            }
        }
        welcome.forgetWorkspace = { choice in
            calls += 1
            let scene = other
            Task { @MainActor in
                do { result = .success(try await composition.forgetWorkspace(choice, from: scene)) }
                catch { result = .failure(error) }
            }
        }
        welcome.show(.ready(workspaces: [], message: "Choose a paired workspace."))
        let view = welcome.view!
        let previousRoot = window.rootViewController
        defer {
            window.rootViewController = previousRoot
            _ = try? composition.closeScene(other)
        }
        window.rootViewController = workspaceNavigation
        try await press("welcome-refresh-workspaces", in: view, until: deadline)
        try await wait(until: deadline, "refresh the empty chooser from simulator Keychain") { listed != nil }
        try require(try listed?.get() == [.init(pairing: saved, remoteHost: host)], "show the existing saved pairing")
        try await press(forget, in: view, until: deadline)
        try await press("welcome-cancel-forget", in: view, until: deadline)
        try require(calls == 0, "cancel without removing a saved pairing")

        let stale = try await composition.workspaceController(
            for: other, scope: record.scope, remoteHost: host, expectedPairing: saved
        )
        try require(stale.location == location, "resolve the folder with the original publication")
        try await press(forget, in: view, until: deadline)
        let refreshed = try await store.save(saved.record)
        try await press("welcome-confirm-forget", in: view, until: deadline)
        try await wait(until: deadline, "finish the stale Forget action") { result != nil }
        try require(try result?.get() == .unchanged, "an older row cannot forget a refreshed pairing")
        let stillSaved = try await store.loadSavedPairing(scope: record.scope, devicePin: record.devicePin)
        try require(stillSaved == refreshed, "keep the refreshed simulator Keychain publication")
        try require(composition.navigation.sceneSnapshot(scene: activeScene.id)?.selected == location,
                    "keep the other scene open after a stale Forget action")

        guard let beforeOpen = try composition.navigation.sceneSnapshot(scene: other.id) else {
            throw FixtureFailure.requirement("capture the restored scene before the stale open")
        }
        try require(beforeOpen.selected == location && beforeOpen.opening == nil,
                    "start with the selection reconciled from restored history")
        let historyBeforeOpen = try await store.loadHistory()
        let checkpointWrites = checkpointStore.completedCheckpoints
        workspaceNavigation.pushViewController(stale.controller, animated: false)
        let staleView = stale.controller.view!
        try await waitStatus("pairing-changed", in: staleView, until: deadline)
        let openButton = find("direct-open", in: staleView) as? UIButton
        let reconnectButton = find("direct-reconnect", in: staleView) as? UIButton
        try require(openButton?.isHidden == true && reconnectButton?.isHidden == true,
                    "offer recovery instead of reopening with the stale pairing")
        guard let afterOpen = try composition.navigation.sceneSnapshot(scene: other.id) else {
            throw FixtureFailure.requirement("keep the restored scene after rejecting the stale open")
        }
        let historyAfterOpen = try await store.loadHistory()
        try require(afterOpen.opening == nil && afterOpen.selected == beforeOpen.selected,
                    "discard the pending open and preserve the restored selection")
        try require(afterOpen.recent == beforeOpen.recent && afterOpen.sidebar == beforeOpen.sidebar,
                    "preserve restored recents and sidebar order")
        try require(historyBeforeOpen == historyAfterOpen && checkpointStore.completedCheckpoints == checkpointWrites,
                    "skip Keychain checkpoint publication for the stale pairing")
        try await press("direct-saved-workspaces", in: staleView, until: deadline)
        try await wait(until: deadline, "return to saved workspaces to recover the changed pairing") {
            appearance.showsWelcome(welcome, in: workspaceNavigation, on: window)
        }
        try require(composition.closeScene(other), "retire the stale workspace presentation")
        other = try composition.openScene(2)

        result = nil
        listed = nil
        try await press("welcome-refresh-workspaces", in: view, until: deadline)
        try await wait(until: deadline, "refresh the stale workspace row") { listed != nil }
        try require(try listed?.get() == [.init(pairing: refreshed, remoteHost: host)], "show the exact refreshed publication")
        var reopened: Result<DirectWorkspaceController, Error>?
        let refreshedScene = other
        welcome.openWorkspace = { [weak workspaceNavigation] selected in
            Task { @MainActor in
                do {
                    let workspace = try await composition.workspaceController(
                        for: refreshedScene, scope: selected.pairing.record.scope,
                        remoteHost: selected.remoteHost, expectedPairing: selected.pairing
                    )
                    workspaceNavigation?.pushViewController(workspace.controller, animated: false)
                    reopened = .success(workspace.controller)
                } catch { reopened = .failure(error) }
            }
        }
        try await press("welcome-open-workspace-\(host)", in: view, until: deadline)
        try await wait(until: deadline, "open the refreshed row") { reopened != nil }
        guard let reopenedController = try reopened?.get() else {
            throw FixtureFailure.requirement("display the current saved workspace")
        }
        try await waitStatus("untrusted", in: reopenedController.view, until: deadline)
        try require(composition.navigation.sceneSnapshot(scene: other.id)?.selected == location,
                    "open normally using the refreshed pairing from Welcome")
        try require(checkpointStore.completedCheckpoints == checkpointWrites + 1,
                    "checkpoint the workspace opened with the refreshed pairing")
        welcome.openWorkspace = nil
        workspaceNavigation.popViewController(animated: false)
        try require(composition.closeScene(other), "retire the refreshed presentation when returning to Welcome")
        other = try composition.openScene(2)
        try await press(forget, in: view, until: deadline)
        try await press("welcome-confirm-forget", in: view, until: deadline)
        try await wait(until: deadline, "finish the current Forget action") { result != nil }
        try require(try result?.get() == .removed, "remove the confirmed pairing and checkpoint history")
        let remaining = try await store.savedPairings(devicePin: record.devicePin)
        try require(remaining.isEmpty, "forget the pairing in simulator Keychain")
        listed = nil
        try await press("welcome-refresh-workspaces", in: view, until: deadline)
        try await wait(until: deadline, "refresh the chooser after removing the pairing") { listed != nil }
        try require(try listed?.get().isEmpty == true && find(forget, in: view) == nil,
                    "remove the forgotten workspace from the chooser")
        try await waitStatus("idle", in: activeView, until: deadline)
        let open = find("direct-open", in: activeView) as? UIButton
        try require(open?.isHidden == true, "retire the workspace controller in the other scene")
        let snapshot = try composition.navigation.sceneSnapshot(scene: activeScene.id)
        try require(snapshot?.selected == nil && snapshot?.recent.isEmpty == true && snapshot?.sidebar.isEmpty == true,
                    "remove the forgotten workspace from selection, recents, and sidebar")
        guard let history = try await store.loadHistory() else {
            throw FixtureFailure.requirement("read the persisted history after Forget")
        }
        let restored = try SceneNavigation.fromHistory(checkpoint: history)
        try require(restored.openScene(scene: 1, preferred: nil), "reopen navigation after forgetting")
        try require(restored.sceneSnapshot(scene: 1)?.recent.isEmpty == true,
                    "forget the workspace in restored history")
    }

    private func closeWhileAnotherSceneConnects(
        composition: DirectAppComposition, location: WorkspaceLocation, window: UIWindow,
        activeView: UIView, record: PairedWorkspaceRecord, deviceKey: Data,
        deadline: ContinuousClock.Instant
    ) async throws {
        guard let windowScene = window.windowScene,
              let activeNavigation = window.rootViewController as? UINavigationController else {
            throw FixtureFailure.requirement("open a separate UIKit window for the competing scene")
        }
        let other = try composition.openScene(2)
        let (gate, release) = AsyncStream<Void>.makeStream()
        let otherWindow = UIWindow(windowScene: windowScene)
        let controller = DirectWorkspaceController(
            navigation: composition.navigation, scene: other.id, location: location,
            checkpointHistory: { try await composition.checkpointHistory() }
        ) {
            for await _ in gate { break }
            return try await Task.detached {
                try DirectWorkspacePeer.connect(
                    address: record.endpoint, runtimePin: record.runtimePin, deviceKey: deviceKey
                )
            }.value
        }
        defer {
            controller.retireScene()
            release.finish()
            otherWindow.isHidden = true
            if !window.isKeyWindow { window.makeKey() }
            _ = try? composition.closeScene(other)
        }
        otherWindow.rootViewController = UINavigationController(rootViewController: controller)
        otherWindow.makeKeyAndVisible()
        let otherView = controller.view!
        try await waitStatus("opening", in: otherView, until: deadline)
        try require(composition.navigation.sceneSnapshot(scene: other.id)?.opening == location,
                    "reserve the competing scene open before transport completes")

        otherWindow.isHidden = true
        window.makeKey()
        try await wait(until: deadline, "activate the original window with its workspace still attached") {
            window.isKeyWindow && !window.isHidden && window.rootViewController === activeNavigation
                && activeView.window === window && !activeView.isHidden
                && activeNavigation.topViewController?.viewIfLoaded === activeView
                && activeNavigation.visibleViewController?.viewIfLoaded === activeView
        }
        try await press("direct-close", in: activeView, until: deadline)
        try await waitStatus("idle", in: activeView, until: deadline)
        try require(composition.navigation.sceneSnapshot(scene: other.id)?.opening == nil,
                    "withdraw the competing scene open when the workspace closes")
        release.finish()
        try await waitStatus("failed", in: otherView, until: deadline)
        try require(composition.navigation.sceneSnapshot(scene: other.id)?.selected == nil,
                    "a late transport cannot restore the closed workspace")
    }

    private static func deviceReservation(_ secrets: KeychainPairedWorkspaceStore) throws -> DeviceReservation {
        guard let marker = try secrets.read(account: DeviceReservation.markerAccount) else {
            throw FixtureFailure.requirement("load the simulator Keychain device marker")
        }
        return try JSONDecoder().decode(DeviceReservation.self, from: marker)
    }

    private nonisolated static func record(_ pairing: DirectPairingBinding) throws -> PairedWorkspaceRecord {
        try PairedWorkspaceRecord(
            scope: Data(pairing.scope), runtimePin: Data(pairing.runtimePin),
            devicePin: Data(pairing.devicePin), endpoint: pairing.endpoint
        )
    }

    private func confirmPairing(
        code: String, expected: PairedWorkspaceRecord, store: PairedWorkspaceStore,
        composition: DirectAppComposition, scene: DirectAppComposition.Scene, window: UIWindow
    ) async throws -> SavedWorkspacePairing {
        var paired: SavedWorkspacePairing?
        let controller = try composition.enrollmentController(for: scene) { paired = $0 }
        window.rootViewController = UINavigationController(rootViewController: controller)
        window.makeKeyAndVisible()
        let view = controller.view!
        guard let entry = find("direct-invitation", in: view) as? UITextField,
              let paste = find("direct-paste-invitation", in: view) as? UIPasteControl,
              let confirm = find("direct-confirm-pairing", in: view) as? UIButton
        else { throw FixtureFailure.requirement("show the native Direct invitation controls") }
        try require(!confirm.isEnabled && entry.isSecureTextEntry, "require explicit invitation entry")
        let deadline = ContinuousClock.now.advanced(by: .seconds(15))
        let provider = NSItemProvider(object: code as NSString)
        try require(paste.target === controller && controller.canPaste([provider]), "accept text from the native paste control")
        paste.target?.paste?(itemProviders: [provider])
        try await wait(until: deadline, "fill the secure invitation from an isolated paste provider") {
            entry.text == code && confirm.isEnabled
        }
        let beforeConfirm = try await store.loadSavedPairing(scope: expected.scope, devicePin: expected.devicePin)
        try require(paired == nil && beforeConfirm == nil, "pasting alone cannot save a pairing")
        try await press("direct-confirm-pairing", in: view, until: deadline)
        try await wait(until: deadline, "save the confirmed invitation") { paired != nil }
        guard let paired else { throw FixtureFailure.requirement("return the saved pairing") }
        return paired
    }

    private static var isSimulator: Bool {
#if targetEnvironment(simulator)
        true
#else
        false
#endif
    }

    private func waitStatus(_ value: String, in view: UIView, until deadline: ContinuousClock.Instant) async throws {
        try await wait(until: deadline, "waiting for \(value)") {
            self.find("direct-status", in: view)?.accessibilityValue == value
        }
    }

    private func press(_ identifier: String, in view: UIView, until deadline: ContinuousClock.Instant) async throws {
        var target: UIButton?
        try await wait(until: deadline, "waiting for \(identifier)") {
            guard let button = self.find(identifier, in: view) as? UIButton,
                  !button.isHidden, button.isEnabled else { return false }
            target = button
            return true
        }
        target?.sendActions(for: .touchUpInside)
    }

    private func wait(until deadline: ContinuousClock.Instant, _ error: String,
                      condition: () -> Bool) async throws {
        while !condition() {
            guard ContinuousClock.now < deadline else { throw FixtureFailure.requirement(error) }
            try await Task.sleep(for: .milliseconds(40))
        }
    }

    private func find(_ identifier: String, in view: UIView) -> UIView? {
        if view.accessibilityIdentifier == identifier { return view }
        for child in view.subviews {
            if let match = find(identifier, in: child) { return match }
        }
        return nil
    }

    /// The local push stand-in: the runner seals events for the key this
    /// device created, through the runtime push service, and hands the app
    /// the APNs payloads. The real extension class opens each one.
    private func exercisePush(keys: PushKeyStore, creating: Bool) async throws -> String {
        if creating {
            try require(try keys.load() == nil, "start without a device push key")
            let key = try keys.loadOrCreate().withUnsafeBytes { Data($0) }
            try require(try keys.load()?.withUnsafeBytes({ Data($0) }) == key, "keep the device push key in Keychain")
            try Data(key.base64EncodedString().utf8)
                .write(to: cacheFile("direct-app-push-key.b64"), options: .atomic)
            return "UIKit created the device push key in simulator Keychain"
        }
        func deliver(_ name: String) async throws -> UNNotificationContent {
            let payload = try Data(contentsOf: cacheFile(name))
            guard let info = try JSONSerialization.jsonObject(with: payload) as? [AnyHashable: Any],
                  let aps = info["aps"] as? [String: Any], aps["mutable-content"] as? Int == 1,
                  let alert = aps["alert"] as? [String: String] else {
                throw FixtureFailure.requirement("read the mutable APNs payload \(name)")
            }
            let content = UNMutableNotificationContent()
            content.title = alert["title"] ?? ""
            content.body = alert["body"] ?? ""
            content.userInfo = info
            let request = UNNotificationRequest(identifier: name, content: content, trigger: nil)
            let service = NotificationService()
            service.keys = keys
            return await withCheckedContinuation { continuation in
                service.didReceive(request) { continuation.resume(returning: $0) }
            }
        }
        let agent = try await deliver("direct-app-push-agent.apns")
        try require(agent.title == "Claude Code needs input" && agent.subtitle == "cate-push-fixture"
                    && agent.body == "Claude Code is waiting for your response."
                    && agent.categoryIdentifier == NotificationCategory.input
                    && agent.threadIdentifier == agent.userInfo["runtimeId"] as? String
                    && agent.userInfo["panelId"] as? String == "fixture-agent"
                    && agent.userInfo[SealedPush.payloadKey] == nil,
                    "open the sealed agent push with the device key")
        let notice = try await deliver("direct-app-push-notice.apns")
        try require(notice.title == "Build done" && notice.body == "All green"
                    && notice.categoryIdentifier == NotificationCategory.notice
                    && notice.userInfo["panelId"] == nil,
                    "open the sealed panel-less notice")
        let foreign = try await deliver("direct-app-push-foreign.apns")
        try require(foreign.title == "Cate" && foreign.body == "New activity" && foreign.subtitle.isEmpty
                    && foreign.userInfo[SealedPush.payloadKey] == nil && foreign.userInfo["kind"] == nil,
                    "keep the generic alert for a push sealed for another device")
        try keys.remove()
        let withoutKey = try await deliver("direct-app-push-agent.apns")
        try require(withoutKey.title == "Cate" && withoutKey.userInfo[SealedPush.payloadKey] == nil,
                    "keep the generic alert once the device key is gone")
        return "UIKit opened sealed agent and notice pushes in the notification service extension "
            + "and kept the generic alert for another device's key and a removed key"
    }

    private func require(_ condition: @autoclosure () throws -> Bool, _ requirement: String) throws {
        guard try condition() else { throw FixtureFailure.requirement(requirement) }
    }

    private func cacheFile(_ name: String) throws -> URL {
        let directory = try FileManager.default.url(for: .cachesDirectory, in: .userDomainMask,
                                                   appropriateFor: nil, create: true)
        return directory.appendingPathComponent(name)
    }

    private func report(_ result: String) throws {
        try Data("\(result)\n".utf8).write(to: cacheFile("direct-app-result.txt"), options: .atomic)
    }
}

private enum FixtureFailure: Error {
    case requirement(String)
}
