// A followed agent chat (`agents.watch`): its items as the core lays them out
// (`chatTimeline.ts`), the agent's state, the prompts the runtime keeps on
// their way (queued until the agent can take one, failed when not taken),
// and the turn in progress. Each item is its own object under an
// id that stays while the chat grows: a reply that grows changes that one
// item's text, so only its row redraws, and the prompt sent from here is the
// same row once the conversation shows it. Events are decoded off the main
// thread, in order. What was last shown is kept (`ChatCache`), so a chat
// opened again shows at once and the runtime's answer updates it in place.
// A long chat comes as its latest items; earlier ones on request (`more`).

import SwiftUI

@MainActor
@Observable
final class AgentConversation {
    @MainActor
    @Observable
    final class Item: Identifiable {
        enum Kind: String {
            case prompt, reply, steps, subagents
        }

        let id: String
        let kind: Kind
        fileprivate(set) var text: String
        /// The text's Markdown blocks, split once per text.
        var blocks: [String] {
            if split?.text != text { split = (text, MarkdownBlocks.split(text)) }
            return split?.blocks ?? []
        }
        @ObservationIgnored private var split: (text: String, blocks: [String])?
        /// A prompt the conversation shows (false: on its way).
        fileprivate(set) var sent: Bool
        fileprivate(set) var steps: [AgentStep]
        fileprivate(set) var ghost: Bool
        fileprivate(set) var files: [String]
        fileprivate(set) var subagents: [Subagent]
        /// Came in while the chat was on screen.
        let live: Bool

        fileprivate init?(_ data: ChatItemData, live: Bool) {
            guard let kind = Kind(rawValue: data.kind) else { return nil }
            id = data.id
            self.kind = kind
            text = data.text ?? ""
            sent = data.sent ?? true
            steps = data.steps ?? []
            ghost = data.ghost ?? false
            files = data.files ?? []
            subagents = data.subagents ?? []
            self.live = live
        }

        fileprivate func update(_ data: ChatItemData) {
            if let next = data.text, next != text { text = next }
            if let next = data.sent, next != sent { sent = next }
            if let next = data.steps, next != steps { steps = next }
            if let next = data.ghost, next != ghost { ghost = next }
            if (data.files ?? []) != files { files = data.files ?? [] }
            if let next = data.subagents, next != subagents { subagents = next }
        }

        fileprivate var data: ChatItemData {
            ChatItemData(kind: kind.rawValue, id: id, text: text, sent: sent, steps: steps, ghost: ghost,
                         files: files.isEmpty ? nil : files, subagents: subagents.isEmpty ? nil : subagents)
        }
    }

    private(set) var items: [Item] = []
    private(set) var generation = 0
    /// The items are the latest ones; earlier ones come on request (`more`).
    private(set) var earlier = false
    /// The agent's state; nil while the panel hosts no agent.
    private(set) var status: String?
    private(set) var canReceivePrompt = false
    private(set) var queued: [OutgoingPrompt] = []
    private(set) var failed: [OutgoingPrompt] = []
    /// The turn in progress; nil between turns.
    private(set) var turn: ChatTurn?
    /// What happens at this moment; nil when nothing does.
    private(set) var now: ChatNow?
    /// What the agent asks, to answer here.
    private(set) var ask: ChatAsk?
    /// The runtime's conversation came in (what shows before may be cached).
    private(set) var loaded = false
    @ObservationIgnored let viewId = UUID().uuidString
    /// The agent's panel.
    @ObservationIgnored let panelId: String
    /// The chat of an agent the panel's agent started; nil for its own.
    @ObservationIgnored let subagentId: String?
    @ObservationIgnored private var cacheKey = ""
    @ObservationIgnored private var followedAt = Date()
    @ObservationIgnored private var hasHistory = false

    private static let decoding = DispatchQueue(label: "cate.chat.decode", qos: .userInitiated)

    #if DEBUG
    @ObservationIgnored var loadFixturePage: (() -> Void)?
    #endif

    init(panelId: String, subagentId: String? = nil) {
        self.panelId = panelId
        self.subagentId = subagentId
    }

    var working: Bool { status == "running" }

    /// Asks for the page before the items.
    func more(_ core: CoreHost) {
        guard earlier else { return }
        #if DEBUG
        if let loadFixturePage { loadFixturePage(); return }
        #endif
        core.moreAgent(viewId)
    }

    /// Follows the panel's conversation until cancelled.
    func run(_ core: CoreHost, workspaceId: String, pending: String?) async {
        followedAt = Date()
        cacheKey = [workspaceId, panelId, subagentId].compactMap(\.self).joined(separator: "-")
        if items.isEmpty, let cached = ChatCache.load(cacheKey) {
            items = cached.compactMap { Item($0.kept, live: false) }
        }
        if let pending, items.isEmpty, let item = Item(ChatItemData(kind: "prompt", id: "m0", text: pending, sent: false, steps: nil, ghost: nil), live: true) {
            items = [item]
        }
        core.watchAgent(viewId, workspaceId: workspaceId, panelId: panelId, subagentId: subagentId, pending: pending) { [weak self] data in
            Self.decoding.async {
                guard let event = try? JSONDecoder().decode(ChatEvent.self, from: data), event.kind == "chat" else { return }
                DispatchQueue.main.async {
                    MainActor.assumeIsolated { self?.apply(event) }
                }
            }
        }
        while !Task.isCancelled {
            try? await Task.sleep(for: .seconds(3_600))
        }
        core.unwatchAgent(viewId)
    }

    private func apply(_ event: ChatEvent) {
        if event.loaded, event.generation != generation {
            generation = event.generation
            items = []
            hasHistory = false
            followedAt = Date()
        }
        // What the conversation has when it comes in was there already, even
        // where the cache had not caught up; only what comes after is new.
        let live = hasHistory
        if event.items.contains(where: { $0.kind == "reply" || ($0.kind == "prompt" && $0.sent == true) }) {
            hasHistory = true
        }
        if event.loaded, !loaded { loaded = true }
        if status != event.status { status = event.status }
        if canReceivePrompt != event.canReceivePrompt { canReceivePrompt = event.canReceivePrompt }
        if queued != event.queued { queued = event.queued }
        if failed != event.failed { failed = event.failed }
        if turn != event.turn { turn = event.turn }
        if now != event.now { now = event.now }
        if ask != event.ask { ask = event.ask }
        if earlier != event.earlier { earlier = event.earlier }
        // While it is not read, the items are the prompt on its way at most:
        // what is cached stays.
        if !event.loaded, event.items.isEmpty { return }
        let from = min(event.from, items.count)
        var old: [String: Item] = [:]
        for item in items[from...] { old[item.id] = item }
        // Earlier items, added above what shows, were there all along.
        let above = from == 0 ? event.items.firstIndex { $0.id == items.first?.id } ?? 0 : 0
        let tail = event.items.enumerated().compactMap { index, data -> Item? in
            if let item = old[data.id], item.kind.rawValue == data.kind {
                item.update(data)
                return item
            }
            // A delayed session identity may deliver its entire old history
            // after an empty snapshot. Arrival time alone does not make it new.
            let arrivedLive = ChatArrival.isLive(createdAt: data.createdAt, followedAt: followedAt, hasHistory: live)
            return Item(data, live: arrivedLive && index >= above)
        }
        if items[from...].map(\.id) != tail.map(\.id) || zip(items[from...], tail).contains(where: { $0 !== $1 }) {
            items = Array(items[..<from]) + tail
        }
        if event.loaded, !cacheKey.isEmpty { ChatCache.save(cacheKey, items.map(\.data)) }
    }

    #if DEBUG
    func showFixtureAsk(_ ask: ChatAsk?) { self.ask = ask }

    func appendFixtureReply(chunk: Int) {
        guard let last = items.last, last.kind == .reply else { return }
        last.text += "\n\n" + String(repeating: "Incoming text grows the final reply while the reader chooses where to scroll. ", count: 8)
            + "\n\nStream chunk \(chunk)."
    }

    func showFixturePage(start: Int) {
        var rows = (start..<40).map { index in
            let number = index + 1
            let text: String
            if index.isMultiple(of: 2) {
                text = "Message \(number): explain the next change."
            } else {
                let paragraphs = (0..<(index % 5 + 2)).map { part in
                    "Paragraph \(part + 1) of message \(number). " + String(repeating: "This is a longer reply used to check stable scrolling across page boundaries. ", count: 3)
                }
                text = "## Message \(number)\n\n" + paragraphs.joined(separator: "\n\n") + "\n\nEnd of message \(number)."
            }
            return ChatItemData(kind: index.isMultiple(of: 2) ? "prompt" : "reply", id: "m\(index)", text: text, sent: true, steps: nil, ghost: nil)
        }
        if ProcessInfo.processInfo.arguments.contains("--chat-perf") {
            rows = (start..<40).map { index in
                if index.isMultiple(of: 2) { return ChatItemData(kind: "prompt", id: "m\(index)", text: "Message \(index): explain the next change.", sent: true, steps: nil, ghost: nil) }
                let code = (0..<14).map { "    let value\($0) = compute(input: \($0), scale: 2) // step \($0)" }.joined(separator: "\n")
                let text = "## Result \(index)\n\nThe **layout** now reads `insets` once, see [the file](a.swift).\n\n- First point with `code`\n- Second point, a bit longer so that it wraps over two lines on a phone\n\n```swift\nfunc run() {\n\(code)\n}\n```\n\n| Step | Before | After |\n|---|---|---|\n| Open | 505 ms | 110 ms |\n| Scroll | 12 | 0 |\n\nDone, message \(index)."
                return ChatItemData(kind: "reply", id: "m\(index)", text: text, sent: nil, steps: nil, ghost: nil)
            }
        }
        // Images and subagents, for looking at: launch with --chat-media-fixture too.
        if ProcessInfo.processInfo.arguments.contains("--chat-media-fixture") {
            rows += [
                ChatItemData(kind: "prompt", id: "m40", text: "What is wrong in these?", sent: true, steps: nil, ghost: nil, files: ["fixture:photo", "fixture:display"]),
                ChatItemData(kind: "subagents", id: "a41", text: nil, sent: nil, steps: nil, ghost: nil, subagents: [
                    Subagent(id: "one", title: "Find the layout bug", kind: "Explore", finished: true),
                    Subagent(id: "two", title: "Check the other screens", kind: "general-purpose", finished: false, doing: "Bash · npm run build:mobile"),
                ]),
                ChatItemData(kind: "steps", id: "s41", text: nil, sent: nil, steps: [AgentStep(tool: "Read", subject: "shot.png", file: "fixture:photo", at: "")], ghost: false),
                ChatItemData(kind: "steps", id: "s42", text: nil, sent: nil, steps: (1...12).map {
                    AgentStep(id: "\($0)", tool: "Bash", subject: "npm run check-\($0)", at: "2026-01-01T00:00:00Z", state: $0 == 3 ? "failed" : "done",
                              description: "Check part \($0)", detail: "npm run check-\($0)\nnpm run lint", output: "All good", endedAt: "2026-01-01T00:01:12Z")
                } + [AgentStep(id: "edit", tool: "Edit", subject: "src/header.css", at: "2026-01-01T00:02:00Z", state: "done",
                               edits: [FileEdit(path: "src/header.css", additions: 2, deletions: 1, diff: "@@ -4,3 +4,4 @@\n .header {\n-  position: absolute;\n+  position: sticky;\n+  top: 0;\n }")], endedAt: "2026-01-01T00:02:01Z"),
                     AgentStep(id: "run", tool: "Bash", subject: "npm run dev", at: ISO8601DateFormatter().string(from: .now), state: "running", background: true, description: "Start the dev server")], ghost: false),
                ChatItemData(kind: "reply", id: "m41", text: "The header overlaps the list.", sent: nil, steps: nil, ghost: nil, files: ["fixture:plan.md", "fixture:page.html"]),
            ]
        }
        apply(ChatEvent(kind: "chat", generation: 0, from: 0, earlier: start > 0, loaded: true, status: "waitingForInput", canReceivePrompt: true, queued: [], failed: [], turn: nil,
                         now: ProcessInfo.processInfo.arguments.contains("--chat-media-fixture") ? ChatNow(kind: "background", text: "1 agent and 1 command running in background", since: ISO8601DateFormatter().string(from: .now)) : nil, items: rows))
    }
    #endif
}

private extension ChatItemData {
    /// As a kept chat shows it: what ran then may have ended since, so nothing
    /// is said to run until the runtime says so.
    var kept: ChatItemData {
        ChatItemData(kind: kind, id: id, text: text, sent: sent, steps: steps?.map { step in
            var step = step
            if step.running { step.state = nil }
            return step
        }, ghost: ghost, createdAt: createdAt, files: files, subagents: subagents?.map { subagent in
            var subagent = subagent
            if subagent.finished == false { subagent.finished = nil }
            subagent.doing = nil
            return subagent
        })
    }
}

/// The chats last shown, by workspace and panel: in memory, and on disk for
/// the next launch. Saved a moment after the last change.
@MainActor
enum ChatCache {
    private static var memory: [String: [ChatItemData]] = [:]
    private static var saving: [String: Task<Void, Never>] = [:]
    /// Match the core's initial page, including the steps before each message.
    private static func latestPage(_ items: [ChatItemData]) -> [ChatItemData] {
        let messages = items.indices.filter { items[$0].kind == "prompt" || items[$0].kind == "reply" }
        guard messages.count > 10 else { return items }
        var first = messages[messages.count - 10]
        while first > 0, items[first - 1].kind == "steps" || items[first - 1].kind == "subagents" { first -= 1 }
        return Array(items[first...])
    }

    private static func file(_ key: String) -> URL? {
        guard let caches = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask).first else { return nil }
        let safe = key.map { $0.isLetter || $0.isNumber || $0 == "-" ? $0 : "_" }
        return caches.appending(path: "chats", directoryHint: .isDirectory).appending(path: String(safe) + ".json")
    }

    static func load(_ key: String) -> [ChatItemData]? {
        if let items = memory[key] { return items }
        guard let url = file(key), let data = try? Data(contentsOf: url),
              let items = try? JSONDecoder().decode([ChatItemData].self, from: data) else { return nil }
        let page = latestPage(items)
        memory[key] = page
        return page
    }

    static func save(_ key: String, _ items: [ChatItemData]) {
        // A prompt on its way is not kept: it may not go through.
        let items = latestPage(items.filter { $0.sent != false })
        memory[key] = items
        saving[key]?.cancel()
        saving[key] = Task {
            try? await Task.sleep(for: .seconds(1))
            guard !Task.isCancelled, let url = file(key) else { return }
            await Task.detached(priority: .utility) {
                guard let data = try? JSONEncoder().encode(items) else { return }
                try? FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
                try? data.write(to: url, options: .atomic)
            }.value
        }
    }
}
