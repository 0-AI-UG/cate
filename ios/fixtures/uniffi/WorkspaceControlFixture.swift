import Foundation

struct WorkspaceControlFixture {
    private struct DirectConfiguration: Decodable {
        let endpoint: String
        let runtimePin: [UInt8]
        let deviceKey: [UInt8]
        let workspace: String

        enum CodingKeys: String, CodingKey {
            case endpoint, workspace
            case runtimePin = "runtime_pin"
            case deviceKey = "device_key"
        }

        func connect() throws -> DirectWorkspacePeer {
            try DirectWorkspacePeer.connect(
                address: endpoint, runtimePin: Data(runtimePin), deviceKey: Data(deviceKey)
            )
        }
    }

    static func run() throws {
        try scripted()
        let arguments = Array(CommandLine.arguments.dropFirst())
        let path: String?
        if arguments.isEmpty {
            path = ProcessInfo.processInfo.environment["CATE_MOBILE_SWIFT_DIRECT_CONFIG"]
        } else {
            try require(arguments.count == 2 && arguments[0] == "--direct-config", "expected --direct-config and its private input file")
            path = arguments[1]
        }
        if let path {
            let input = try Data(contentsOf: URL(fileURLWithPath: path))
            try direct(JSONDecoder().decode(DirectConfiguration.self, from: input))
        }
    }

    private static func scripted() throws {
        let navigation = SceneNavigation()
        let peer = ScriptedWorkspacePeer()
        let location = WorkspaceLocation(folder: "/workspace-control-fixture", remoteHost: 4)
        try require(navigation.openScene(scene: 1, preferred: nil), "open lifecycle scene")

        let premature = try navigation.beginWorkspaceSync(
            scene: 1, workspace: location, client: "swift-premature"
        )!
        try require(!premature.finish(), "incomplete synchronization cannot commit")
        try require(navigation.sceneSnapshot(scene: 1)?.opening == nil, "failed initial sync clears opening")
        try require(navigation.sceneSnapshot(scene: 1)?.recent.isEmpty == true, "incomplete sync creates no history")

        let cancelled = try navigation.beginWorkspaceSync(
            scene: 1, workspace: location, client: "swift-cancelled"
        )!
        let delayed = try peer.replies(workspace: cancelled, attachment: cancelled.attachment()!)
        try require(cancelled.cancel(), "cancel the exact pending open")
        try require(!cancelled.cancel() && cancelled.snapshot() == nil, "retire the cancelled control")
        for reply in delayed {
            try require(!reply.deliver(workspace: cancelled), "reject a reply after cancellation")
        }
        try require(navigation.sceneSnapshot(scene: 1)?.opening == nil, "clear cancelled opening")

        let workspace = try navigation.beginWorkspaceSync(
            scene: 1, workspace: location, client: "swift-document"
        )!
        let attachment = workspace.attachment()!
        let initial = try peer.replies(workspace: workspace, attachment: attachment)
        try require(initial.count == 2, "initial document and trust requests cross the binding")
        let document = initial.first { $0.kind() == .document }!
        let trust = initial.first { $0.kind() == .trust }!
        try require(trust.deliver(workspace: workspace), "deliver trust first")
        try require(workspace.snapshot()?.trust == .awaitingDecision, "record observed trust")
        try require(workspace.snapshot()?.canChooseInitialTrust == false, "wait for the matching document")
        do {
            _ = try workspace.decideTrust(attachment: attachment, trusted: false)
            throw FixtureFailure.assertion("decision accepted before the document")
        } catch is WorkspaceControlError {}
        try require(document.deliver(workspace: workspace), "deliver document")
        try require(workspace.snapshot()?.canChooseInitialTrust == true, "offer trust for the current attachment")
        try require(workspace.snapshot()?.ready == false, "document alone cannot finish an open")
        try require(workspace.confirmedPanels(attachment: attachment, after: nil) == nil,
                    "withhold panels before resolving initial trust")

        try require(navigation.openScene(scene: 2, preferred: nil), "open a second scene")
        let foreign = try navigation.beginWorkspaceSync(
            scene: 2, workspace: location, client: "swift-foreign"
        )!
        try require(!document.deliver(workspace: foreign), "reject a reply belonging to another owner")
        try require(!foreign.decideTrust(attachment: attachment, trusted: true), "reject a foreign trust receipt")
        try require(navigation.closeScene(scene: 2), "retire second scene")

        try require(workspace.decideTrust(attachment: attachment, trusted: false), "submit explicit decline")
        try require(workspace.snapshot()?.trust == .changing, "observe a pending trust decision")
        try require(navigation.sceneSnapshot(scene: 1)?.selected == nil, "pending decline keeps the selection unset")
        let declined = try peer.replies(workspace: workspace, attachment: attachment)
        try require(declined.count == 1 && declined[0].kind() == .trust, "observe the trust response")
        try require(declined[0].deliver(workspace: workspace), "acknowledge explicit decline")
        try require(workspace.snapshot()?.trust == .untrusted, "decline produces an untrusted scene")
        try require(workspace.finish(), "commit only after matched initial document and trust")
        try require(!workspace.finish(), "reject duplicate completion")
        try require(!workspace.cancel(), "cancel leaves a committed session in place")
        try require(navigation.sceneSnapshot(scene: 1)?.recent == [location], "commit one history row")
        guard let initialPanels = workspace.confirmedPanels(attachment: attachment, after: nil) else {
            throw FixtureFailure.assertion("read the confirmed panel projection")
        }
        try require(initialPanels.rows.isEmpty && initialPanels.version.sequence == 0,
                    "distinguish a confirmed empty document from a missing projection")
        try require(workspace.confirmedPanels(attachment: attachment, after: initialPanels.version) == nil,
                    "avoid republishing the same confirmed document version")

        try require(workspace.decideTrust(attachment: attachment, trusted: true), "start a second trust choice")
        try require(workspace.connectionLost(attachment: attachment), "disconnect exact attachment")
        try require(workspace.snapshot()?.document == .disconnected, "lost link retires the current document")
        try require(navigation.sceneSnapshot(scene: 1)?.selected == location, "preserve the selected workspace")
        let resumed = try workspace.reattach()!
        try require(!declined[0].deliver(workspace: workspace), "drop the retired generation's reply")
        try require(!workspace.decideTrust(attachment: attachment, trusted: true), "reject the retired generation's choice")
        let reconnect = try peer.replies(workspace: workspace, attachment: resumed)
        try require(reconnect.count == 2, "request retained document and fresh trust snapshot")
        for reply in reconnect {
            try require(reply.deliver(workspace: workspace), "apply current reconnect reply")
        }
        try require(workspace.snapshot()?.ready == true, "resume the synchronized selection")
        try require(workspace.snapshot()?.confirmedSequence == 0, "retain the confirmed document revision")
        try require(workspace.confirmedPanels(attachment: attachment, after: nil) == nil,
                    "reject the retired attachment after the replacement becomes ready")
        try require(workspace.confirmedPanels(attachment: resumed, after: nil)?.version == initialPanels.version,
                    "read the same confirmed projection from the current attachment")
        try require(workspace.snapshot()?.trust == .untrusted, "retire the disconnected trust choice")
        try require(navigation.closeScene(scene: 1), "close document lifecycle scene")
        try require(navigation.openScene(scene: 1, preferred: location), "reuse the scene identifier")
        try require(workspace.snapshot() == nil && workspace.attachment() == nil, "reused scene fences old control")
        try require(workspace.confirmedPanels(attachment: resumed, after: nil) == nil,
                    "reused scene cannot publish panels from the closed workspace")
        print("Swift document, trust, and confirmed panel attachment fixture passed")
    }

    private static func direct(_ configuration: DirectConfiguration) throws {
        let navigation = SceneNavigation()
        let location = WorkspaceLocation(folder: configuration.workspace, remoteHost: 4)
        try require(navigation.openScene(scene: 1, preferred: nil), "open Direct scene")
        let first = try configuration.connect()
        let workspace = try navigation.beginWorkspaceSync(
            scene: 1, workspace: location, client: "swift-direct"
        )!
        let initial = workspace.attachment()!
        try require(first.advance(workspace: workspace, attachment: initial), "fetch Direct document and trust")
        try require(workspace.snapshot()?.canChooseInitialTrust == true, "prompt after admitted Direct initialization")
        try require(navigation.sceneSnapshot(scene: 1)?.recent.isEmpty == true, "withhold initial history")
        try require(workspace.decideTrust(attachment: initial, trusted: false), "send Direct decline")
        try require(first.advance(workspace: workspace, attachment: initial), "observe Direct decline acknowledgment")
        try require(workspace.snapshot()?.trust == .untrusted, "record real runtime's untrusted decision")
        try require(workspace.finish(), "commit Direct workspace after matched trust")
        let sequence = workspace.snapshot()?.confirmedSequence
        try require(sequence != nil, "record the authoritative document revision")

        first.close()
        try require(workspace.connectionLost(attachment: initial), "retire Direct attachment")
        let replacement = try configuration.connect()
        let next = try workspace.reattach()!
        try require(!first.advance(workspace: workspace, attachment: next), "old transport cannot pump replacement")
        try require(!workspace.connectionLost(attachment: initial), "old close cannot retire replacement")
        try require(replacement.advance(workspace: workspace, attachment: next), "resume Direct document and trust")
        try require(workspace.snapshot()?.ready == true, "restored Direct scene is ready")
        try require(workspace.snapshot()?.confirmedSequence == sequence, "resume the confirmed revision")
        try require(workspace.snapshot()?.trust == .untrusted, "reconnect preserves server trust")
        try require(navigation.sceneSnapshot(scene: 1)?.recent == [location], "keep one Direct history row")
        try require(navigation.closeScene(scene: 1), "close Direct scene")
        try require(!replacement.advance(workspace: workspace, attachment: next), "closed scene fences Direct callbacks")
        replacement.close()
#if targetEnvironment(simulator)
        print("iOS Simulator authenticated Direct document and trust fixture passed")
#else
        print("Swift authenticated Direct document and trust fixture passed")
#endif
    }
}
