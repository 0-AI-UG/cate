// The client core: the portable TypeScript client running headless in a
// hidden web view. The app reads its state (pushed on every change, decoded
// off the main thread and taken part by part: `workspaces`, each observed on
// its own) and asks it to act (`call`, the core API in
// src/shells/mobile/contract.ts). The computers and their workspaces are
// remembered, so they show while the core starts.

import CryptoKit
import Foundation
import Observation
import WebKit

@MainActor
@Observable
final class CoreHost {
    /// This client's id, as browser sessions name it.
    private(set) var clientId = ""
    /// The computers this phone is connected with; remembered ones,
    /// connecting, until the core's first state.
    private(set) var computers: [Computer]
    /// The workspaces of every computer, open or not.
    private(set) var workspaces: [Workspace]
    /// A workspace that must be trusted before it runs anything.
    private(set) var trustPrompt: TrustPrompt?
    /// Where a tapped web link opens (`ask`, `cate`, `external`).
    private(set) var linkOpenTarget = "ask"
    /// A tapped web link waiting for where it opens.
    private(set) var linkPrompt: LinkPrompt?
    private(set) var spotRequest: SpotRequest?
    /// The threads of every connected workspace that match `search`.
    private(set) var threads: [AgentThread] = []
    /// One warning for every agent that reports no status; nil when none.
    private(set) var unreportedAgents: UnreportedAgents?
    /// The home's search, matched in the core (`setSearch`).
    private(set) var search = SearchState()
    /// The active theme, remembered between launches; nil only before the
    /// core's first state on a first launch. Views read it as `Palette`.
    private(set) var theme: CoreTheme?
    /// The context modes a panel can take, with their names
    /// (`CONTEXT_MODE_LABELS`).
    private(set) var contextModes: [ContextMode] = []
    private(set) var confirmation: Confirmation?
    @ObservationIgnored private var confirmationReply: CheckedContinuation<Bool, Never>?
    private(set) var ready = false
    /// Set when the core could not start; the app shows it instead.
    private(set) var failure: String?

    @ObservationIgnored let webView: WKWebView
    @ObservationIgnored private var readyWaiters: [CheckedContinuation<Void, Never>] = []
    /// The open terminal views by their `terminalId`.
    @ObservationIgnored private var terminals: [String: (TerminalEvent) -> Void] = [:]
    /// Keystrokes reach the core in the order they were typed.
    @ObservationIgnored private var input: Task<Void, Never>?
    /// The open panel and buffer views by their `viewId`: each gets its events
    /// as JSON.
    @ObservationIgnored private var views: [String: (Data) -> Void] = [:]
    /// The open loopback streams by their `streamId`.
    @ObservationIgnored private var streams: [String: (StreamEvent) -> Void] = [:]
    /// Calls that must reach the core in order (edits of one buffer, writes to
    /// one stream), by key.
    @ObservationIgnored private var queues: [String: Task<Void, Never>] = [:]
    /// What the open views asked the core for, in order: a core that starts
    /// again is asked for it again (`restart`).
    @ObservationIgnored private var standing: [(key: String, method: String, params: [String: Any])] = []
    @ObservationIgnored private let process = CoreProcess()
    /// Each workspace's web data store (cookies and storage per workspace).
    @ObservationIgnored private var dataStores: [String: WKWebsiteDataStore] = [:]
    /// Loopback routing for the web views (LoopbackPorts).
    @ObservationIgnored let loopback = LoopbackPorts()
    /// Shows the notifications the core hands over (Notifier).
    @ObservationIgnored var notifications: ((CoreNotification) -> Void)?
    /// Removes a shown notification by id: its agent works again.
    @ObservationIgnored var withdrawNotification: ((String) -> Void)?
    /// The last state pushed, and the order pushes came in: a decode that
    /// finishes after a later one is dropped.
    @ObservationIgnored private var lastState = CoreState()
    @ObservationIgnored private var pushed = 0
    @ObservationIgnored private var taken = 0

    private static let rememberedKey = "computers.remembered"
    private static let themeKey = "theme.remembered"

    func confirm(_ request: Confirmation) async -> Bool {
        guard confirmationReply == nil else { return false }
        return await withCheckedContinuation { reply in
            confirmationReply = reply
            confirmation = request
        }
    }

    func answerConfirmation(_ confirmed: Bool) {
        let reply = confirmationReply
        confirmationReply = nil
        confirmation = nil
        reply?.resume(returning: confirmed)
    }

    init() {
        let remembered = (UserDefaults.standard.data(forKey: Self.rememberedKey))
            .flatMap { try? JSONDecoder().decode(RememberedList.self, from: $0) } ?? RememberedList()
        computers = remembered.computers
        workspaces = remembered.workspaceStates.map { Workspace($0) }
        theme = UserDefaults.standard.data(forKey: Self.themeKey).flatMap { try? JSONDecoder().decode(CoreTheme.self, from: $0) }
        let config = WKWebViewConfiguration()
        config.setURLSchemeHandler(AppSchemeHandler(), forURLScheme: AppSchemeHandler.scheme)
        webView = WKWebView(frame: CGRect(x: 0, y: 0, width: 1, height: 1), configuration: config)
        #if DEBUG
        webView.isInspectable = true
        #endif
        let bridge = ShellBridge(host: self)
        config.userContentController.addScriptMessageHandler(bridge, contentWorld: .page, name: ShellBridge.name)
        process.ended = { [weak self] in self?.restart() }
        webView.navigationDelegate = process
        webView.load(URLRequest(url: AppSchemeHandler.entry))
        loopback.core = self
    }

    // MARK: From the core

    func coreReady() {
        ready = true
        for waiter in readyWaiters { waiter.resume() }
        readyWaiters.removeAll()
        guard restarting else { return }
        restarting = false
        let again = standing
        Task { for item in again where standing.contains(where: { $0.key == item.key }) { await call(item.method, item.params) } }
    }

    @ObservationIgnored private var restarting = false

    /// iOS ended the core's process (it was short of memory while the app was
    /// away): without a new one every open chat and terminal stands still.
    private func restart() {
        ready = false
        restarting = true
        let ended = streams
        streams = [:]
        for events in ended.values { events(.end) }
        webView.load(URLRequest(url: AppSchemeHandler.entry))
    }

    /// Asks for what stays asked for until `forget(asked:)`; `key` begins with
    /// its view's id.
    func ask(_ key: String, _ method: String, _ params: [String: Any]) {
        if let index = standing.firstIndex(where: { $0.key == key }) { standing[index].params = params } else { standing.append((key, method, params)) }
        // Before the core is there again, it is asked with the rest.
        if !restarting { Task { await call(method, params) } }
    }

    private func forget(asked viewId: String) { standing.removeAll { $0.key.hasPrefix(viewId) } }

    func coreState(json: String) {
        pushed += 1
        let order = pushed
        Task.detached(priority: .userInitiated) {
            let next = Result { try JSONDecoder().decode(CoreState.self, from: Data(json.utf8)) }
            await self.take(next, order: order)
        }
    }

    private func take(_ next: Result<CoreState, Error>, order: Int) {
        guard order > taken else { return }
        taken = order
        let state: CoreState
        switch next {
        case .success(let decoded): state = decoded
        case .failure(let error):
            failure = "Unreadable core state: \(error)"
            return
        }
        guard state != lastState else { return }
        lastState = state
        if clientId != state.clientId { clientId = state.clientId }
        if trustPrompt != state.trustPrompt { trustPrompt = state.trustPrompt }
        if linkOpenTarget != state.linkOpenTarget { linkOpenTarget = state.linkOpenTarget }
        if linkPrompt != state.linkPrompt { linkPrompt = state.linkPrompt }
        if spotRequest != state.spotRequest { spotRequest = state.spotRequest }
        if computers != state.machines { computers = state.machines }
        if threads != state.threads { threads = state.threads }
        if unreportedAgents != state.unreportedAgents { unreportedAgents = state.unreportedAgents }
        if search != state.search { search = state.search }
        if contextModes != state.contextModes { contextModes = state.contextModes }
        if let next = state.theme, theme != next {
            theme = next
            if let data = try? JSONEncoder().encode(next) { UserDefaults.standard.set(data, forKey: Self.themeKey) }
        }
        let known = Dictionary(workspaces.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let next = state.workspaces.map { item in
            guard let workspace = known[item.id] else { return Workspace(item) }
            workspace.update(item)
            return workspace
        }
        if next.map(\.id) != workspaces.map(\.id) { workspaces = next }
        loopback.keep(connected: Set(state.workspaces.filter { $0.connection.kind == .connected }.map(\.id)))
        remember(RememberedList(state))
    }

    @ObservationIgnored private var remembered: RememberedList?

    private func remember(_ list: RememberedList) {
        guard list != remembered else { return }
        remembered = list
        if let data = try? JSONEncoder().encode(list) { UserDefaults.standard.set(data, forKey: Self.rememberedKey) }
    }

    func coreFailed(_ message: String) {
        failure = message
    }

    func terminalEvent(_ terminalId: String, _ event: TerminalEvent) {
        terminals[terminalId]?(event)
    }

    func notification(json: String) {
        guard let notification = try? JSONDecoder().decode(CoreNotification.self, from: Data(json.utf8)) else { return }
        notifications?(notification)
    }

    func viewEvent(_ viewId: String, json: String) {
        views[viewId]?(Data(json.utf8))
    }

    func streamEvent(_ streamId: String, _ event: StreamEvent) {
        streams[streamId]?(event)
        if case .end = event { streams[streamId] = nil }
    }

    // MARK: To the core

    private func whenReady() async {
        if ready { return }
        await withCheckedContinuation { readyWaiters.append($0) }
    }

    func call<Result: Decodable>(_ method: String, _ params: [String: Any], as _: Result.Type) async throws -> Result {
        await whenReady()
        let paramsJson = String(decoding: try JSONSerialization.data(withJSONObject: params), as: UTF8.self)
        let value: Any?
        do {
            value = try await webView.callAsyncJavaScript(
                "return await window.cateCore.call(method, params)",
                arguments: ["method": method, "params": paramsJson],
                contentWorld: .page
            )
        } catch {
            throw CoreFailure(error)
        }
        guard let text = value as? String else { throw CoreError.badReply(method) }
        return try JSONDecoder().decode(Result.self, from: Data(text.utf8))
    }

    func call(_ method: String, _ params: [String: Any]) async {
        do {
            _ = try await call(method, params, as: Optional<Bool>.self)
        } catch {
            print("core call \(method) failed: \(error)")
        }
    }

    // MARK: Computers

    /// Connects this phone to a computer and all its workspaces.
    func pair(_ input: String) async -> ActionResult { await action("machines.pair", ["input": input]) }
    /// What to ask before forgetting it, in the core's words.
    func forgetWarning(computer: String) async -> WorkspaceWarning? {
        try? await call("machines.forgetWarning", ["machine": computer], as: WorkspaceWarning.self)
    }
    /// Removes the computer and all its workspaces from this phone, with what
    /// their web pages and chats stored here.
    func forget(computer: String) async {
        struct Forgotten: Decodable { let workspaceIds: [String] }
        guard let forgotten = try? await call("machines.forget", ["machine": computer], as: Forgotten.self) else { return }
        for id in forgotten.workspaceIds {
            await webDataStore(id).removeData(ofTypes: WKWebsiteDataStore.allWebsiteDataTypes(), modifiedSince: .distantPast)
            dataStores[id] = nil
            ChatFileStore.shared.remove(workspaceId: id)
        }
    }
    func retry(computer: String) async { await call("machines.retry", ["machine": computer]) }
    /// Tries every computer that is not connected again.
    func retryAll() async { await call("machines.retryAll", [:]) }
    /// Updates the computer to this app's version; resolves once it answers
    /// again.
    func update(computer: String) async -> ActionResult { await action("machines.update", ["machine": computer]) }

    func folders(computer: String, path: String) async throws -> FolderListing {
        try await call("machines.folders", ["machine": computer, "path": path], as: FolderListing.self)
    }

    /// Makes a folder of the computer a workspace there.
    func addFolder(computer: String, root: String) async -> AddFolderResult {
        do {
            return try await call("machines.addFolder", ["machine": computer, "root": root], as: AddFolderResult.self)
        } catch {
            return AddFolderResult(ok: false, workspaceId: nil, message: error.localizedDescription)
        }
    }

    func computer(_ id: String?) -> Computer? {
        computers.first { $0.id == id }
    }

    // MARK: Workspaces

    /// Opens it on this phone, and on its computer when it is not open there.
    func open(_ workspaceId: String) async { await call("workspaces.open", ["workspaceId": workspaceId]) }
    /// Closes it on its computer for everyone, so a folder it overlaps can be
    /// added.
    func stop(_ workspaceId: String) async -> ActionResult { await action("workspaces.stop", ["workspaceId": workspaceId]) }
    /// Renames it for everyone.
    func rename(_ workspaceId: String, to name: String) async -> ActionResult { await action("workspaces.rename", ["workspaceId": workspaceId, "name": name]) }
    func removeWarning(_ workspaceId: String) async -> WorkspaceWarning? {
        try? await call("workspaces.removeWarning", ["workspaceId": workspaceId], as: WorkspaceWarning.self)
    }
    /// Takes it off its computer's list, for everyone.
    func remove(_ workspaceId: String) async -> ActionResult { await action("workspaces.remove", ["workspaceId": workspaceId]) }
    func retry(_ workspaceId: String) async { await call("workspaces.retry", ["workspaceId": workspaceId]) }

    func workspace(_ id: String) -> Workspace? {
        workspaces.first { $0.id == id }
    }

    // MARK: Terminals

    /// Shows a terminal panel in a view: `events` gets the PTY's grid,
    /// screen and output until `closeTerminal`.
    func openTerminal(_ terminalId: String, workspaceId: String, panelId: String, events: @escaping (TerminalEvent) -> Void) {
        terminals[terminalId] = events
        ask(terminalId, "terminal.open", ["terminalId": terminalId, "workspaceId": workspaceId, "panelId": panelId])
    }

    /// Sizes the PTY to `cols` x `rows`, the grid the view holds.

    func terminalInput(_ terminalId: String, _ data: String) {
        input = Task { [previous = input] in
            await previous?.value
            await call("terminal.input", ["terminalId": terminalId, "data": data])
        }
    }

    /// A link tapped in the terminal: the core opens it where it belongs.
    func fitTerminal(_ terminalId: String, cols: Int, rows: Int) {
        ask(terminalId + ".fit", "terminal.fit", ["terminalId": terminalId, "cols": cols, "rows": rows])
    }

    func showTerminal(_ terminalId: String, shown: Bool) {
        ask(terminalId + ".show", "terminal.show", ["terminalId": terminalId, "shown": shown])
    }

    func takeTerminal(_ terminalId: String) {
        Task { await call("terminal.take", ["terminalId": terminalId]) }
    }

    func openTerminalLink(_ terminalId: String, uri: String) {
        Task { await call("terminal.openLink", ["terminalId": terminalId, "uri": uri]) }
    }

    /// A link tapped in rendered markdown, opened from `panelId`; a relative
    /// one names a file relative to the markdown file `filePath`.
    func openMarkdownLink(_ href: String, workspaceId: String, panelId: String?, filePath: String? = nil, show: @escaping (PanelRoute) -> Void) {
        var params: [String: Any] = ["workspaceId": workspaceId, "href": href]
        if let panelId { params["panelId"] = panelId }
        if let filePath { params["filePath"] = filePath }
        Task {
            if case let opened?? = try? await call("links.open", params, as: String?.self) { show(PanelRoute(workspaceId: workspaceId, panelId: opened)) }
        }
    }

    /// The answer to `linkPrompt`: `cate`, `external` or `cancel`.
    func answerLinkPrompt(_ choice: String) {
        Task { await call("links.answer", ["choice": choice]) }
    }

    /// The answer to `spotRequest`: a spot, or nil to open nothing.
    func answerSpot(_ id: String, _ spot: Spot?) {
        let object = spot.flatMap { try? JSONSerialization.jsonObject(with: JSONEncoder().encode($0)) }
        Task { await call("canvas.answerSpot", ["id": id, "spot": object ?? NSNull()]) }
    }

    func setLinkOpenTarget(_ target: String) {
        Task { await call("links.setTarget", ["target": target]) }
    }

    // MARK: Home

    /// The app's appearance (the system's light or dark): the theme
    /// follows it while the theme setting is `system`.
    func setAppearance(dark: Bool) {
        ask("app.appearance", "app.setAppearance", ["dark": dark])
    }

    /// The home's search: the core filters `threads` and picks
    /// `search.workspaceIds`. The app never matches text itself.
    func setSearch(_ query: String) {
        enqueue("search") { [weak self] in await self?.call("search.set", ["query": query]) }
    }

    func closeTerminal(_ terminalId: String) {
        terminals[terminalId] = nil
        forget(asked: terminalId)
        Task { await call("terminal.close", ["terminalId": terminalId]) }
    }
}

extension CoreHost {
    // MARK: Panel views

    /// Opens a view of a panel with `method` (`panel.open`, `browser.open`):
    /// `events` gets its snapshots and events as JSON until
    /// `closeView`.
    func openView(_ method: String, viewId: String, workspaceId: String, panelId: String, events: @escaping (Data) -> Void) {
        views[viewId] = events
        ask(viewId, method, ["viewId": viewId, "workspaceId": workspaceId, "panelId": panelId])
    }

    func closeView(_ viewId: String) {
        views[viewId] = nil
        forget(asked: viewId)
        Task { await call("panel.close", ["viewId": viewId]) }
    }

    /// Runs one op on the view's session.
    func panelOp<Result: Decodable>(_ viewId: String, _ op: [String: Any], as _: Result.Type = AnyJSON.self) async -> OpReply<Result> {
        do {
            return try await call("panel.op", ["viewId": viewId, "op": op], as: OpReply<Result>.self)
        } catch {
            return OpReply(ok: false, result: nil, message: error.localizedDescription, code: nil)
        }
    }

    /// Closes a panel (a canvas takes the panels on it).
    func removePanel(_ workspaceId: String, panelId: String) async {
        await call("panel.remove", ["workspaceId": workspaceId, "panelId": panelId])
    }

    // MARK: Agent chats

    /// Follows a panel's agent conversation: `events` gets its
    /// `conversation` events until `unwatchAgent`. `pending` is a first
    /// prompt on its way.
    func watchAgent(_ viewId: String, workspaceId: String, panelId: String, subagentId: String? = nil, pending: String?, events: @escaping (Data) -> Void) {
        views[viewId] = events
        var params: [String: Any] = ["viewId": viewId, "workspaceId": workspaceId, "panelId": panelId]
        if let subagentId { params["subagentId"] = subagentId }
        if let pending { params["pending"] = pending }
        ask(viewId, "agents.watch", params)
    }

    func unwatchAgent(_ viewId: String) {
        views[viewId] = nil
        forget(asked: viewId)
        Task { await call("agents.unwatch", ["viewId": viewId]) }
    }

    /// Earlier items for the chat `viewId` follows: a `chat` event from 0.
    func moreAgent(_ viewId: String) {
        Task { await call("agents.more", ["viewId": viewId]) }
    }

    // MARK: Buffers

    func openBuffer(_ viewId: String, workspaceId: String, path: String, events: @escaping (Data) -> Void) {
        views[viewId] = events
        ask(viewId, "buffer.open", ["viewId": viewId, "workspaceId": workspaceId, "path": path])
    }

    /// Replaces `length` UTF-16 units at `from`; `done` gets the buffer's
    /// version after the edit. Edits reach the core in the order they were
    /// made.
    func editBuffer(_ viewId: String, from: Int, length: Int, text: String, done: @escaping (Int?) -> Void) {
        enqueue(viewId) { [weak self] in
            struct Reply: Decodable { let version: Int }
            let reply = try? await self?.call("buffer.edit", ["viewId": viewId, "from": from, "length": length, "text": text], as: Reply.self)
            done(reply?.version)
        }
    }

    /// The buffer's whole text and version, after the edits sent before.
    func bufferText(_ viewId: String, done: @escaping (BufferText?) -> Void) {
        enqueue(viewId) { [weak self] in
            done(try? await self?.call("buffer.text", ["viewId": viewId], as: BufferText.self))
        }
    }

    func closeBuffer(_ viewId: String) {
        views[viewId] = nil
        forget(asked: viewId)
        enqueue(viewId) { [weak self] in await self?.call("buffer.close", ["viewId": viewId]) }
    }

    private func enqueue(_ key: String, _ work: @escaping @MainActor () async -> Void) {
        let previous = queues[key]
        let task = Task { @MainActor in
            await previous?.value
            await work()
        }
        queues[key] = task
        Task { @MainActor [weak self] in
            await task.value
            if self?.queues[key] == task { self?.queues[key] = nil }
        }
    }

    // MARK: Loopback routing

    /// The web data store of a workspace's browser and preview pages:
    /// its own, persistent, like the desktop's partition per workspace.
    func webDataStore(_ workspaceId: String) -> WKWebsiteDataStore {
        if let store = dataStores[workspaceId] { return store }
        let store = WKWebsiteDataStore(forIdentifier: Self.storeId(workspaceId))
        dataStores[workspaceId] = store
        return store
    }

    private static func storeId(_ workspaceId: String) -> UUID {
        if let id = UUID(uuidString: workspaceId) { return id }
        let digest = Array(SHA256.hash(data: Data(workspaceId.utf8)))
        return UUID(uuid: (digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7],
                           digest[8], digest[9], digest[10], digest[11], digest[12], digest[13], digest[14], digest[15]))
    }

    /// Before a workspace page loads `url`: when its host is loopback, this
    /// phone's loopback forwards its port to the runtime's machine.
    func routeLoopback(_ workspaceId: String, _ url: URL?) async {
        guard let url, url.scheme == "http" || url.scheme == "https" else { return }
        guard let port = try? await call("loopback.port", ["url": url.absoluteString], as: Int?.self) else { return }
        await loopback.forward(port, to: workspaceId)
    }

    /// A stream to `port` on the runtime's machine for one forwarded
    /// connection; `events` gets its bytes and end.
    func openStream(_ streamId: String, workspaceId: String, port: Int, events: @escaping (StreamEvent) -> Void) async throws {
        streams[streamId] = events
        do {
            _ = try await call("stream.open", ["streamId": streamId, "workspaceId": workspaceId, "port": port], as: Optional<Bool>.self)
        } catch {
            streams[streamId] = nil
            throw error
        }
    }

    func writeStream(_ streamId: String, _ data: Data) {
        let encoded = data.base64EncodedString()
        enqueue("stream:" + streamId) { [weak self] in await self?.call("stream.write", ["streamId": streamId, "data": encoded]) }
    }

    func closeStream(_ streamId: String) {
        streams[streamId] = nil
        enqueue("stream:" + streamId) { [weak self] in await self?.call("stream.close", ["streamId": streamId]) }
    }

    // MARK: Actions

    /// Runs an action of the core API that answers ok or what went wrong.
    func action(_ method: String, _ params: [String: Any]) async -> ActionResult {
        do {
            return try await call(method, params, as: ActionResult.self)
        } catch {
            return ActionResult(ok: false, message: error.localizedDescription)
        }
    }

    /// The workspace a push names, by its computer's network id and its id
    /// there; nil when this phone does not know it.
    func pushedWorkspace(machineId: String, workspace: String) async -> String? {
        (try? await call("workspaces.pushed", ["machineId": machineId, "workspace": workspace], as: String?.self)) ?? nil
    }

    /// Opens the workspace and waits up to `timeout` for it to connect (a
    /// notification's action can arrive before the app reconnected).
    func connected(_ workspaceId: String, timeout: Duration = .seconds(10)) async -> Bool {
        await whenReady()
        await open(workspaceId)
        let deadline = ContinuousClock.now + timeout
        while ContinuousClock.now < deadline {
            if workspace(workspaceId)?.connection.kind == .connected { return true }
            try? await Task.sleep(for: .milliseconds(200))
        }
        return false
    }

    // MARK: Lists

    func panelChoices(_ method: String, _ params: [String: Any]) async -> [PanelChoice] {
        (try? await call(method, params, as: [PanelChoice].self)) ?? []
    }
}

/// Says when the web view that runs the core lost its process.
private final class CoreProcess: NSObject, WKNavigationDelegate {
    var ended: (() -> Void)?
    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) { ended?() }
}

enum StreamEvent {
    case data(Data)
    case end
}

enum CoreError: LocalizedError {
    case badReply(String)
    var errorDescription: String? {
        switch self {
        case .badReply(let method): "The core gave no answer to \(method)."
        }
    }
}

/// A question the core asks before a destructive action (`app.confirm`).
struct Confirmation: Equatable {
    let title: String
    let message: String
    /// The destructive button's label.
    let confirmLabel: String
}
