// An agent as a chat. A new chat starts empty: say what to do, pick what
// runs it in the box, send. Your message shows at once and stays where it
// is; the chat's last slot says what the agent does from then until its turn
// ended, shimmering (thinking, the step it last completed, stopping), and
// replies update in place as text arrives. The same screen then
// follows the agent; a conversation that takes a moment to load shows a
// spinner in the middle, one shown before shows at once. Each turn's steps
// show between the replies they came between. What you send while the agent
// works, or asks, interrupts it and goes next, even with this app away; what
// other agents sent it waits for its turn and shows as queued. A prompt the
// agent did not take shows as failed, as it may still be in its terminal's
// input, and holds the others until a turn starts or it is taken back. What it asks is answered here (AgentAskCard); a
// question in the agent's terminal, which the chat opens.
// The header names the workspace and worktree. The changed-line counts open
// the agent's filtered review, and Terminal opens its panel. The composer
// shows the agent's connections and context settings.
// The runtime pushes the conversation as it changes (AgentConversation);
// while the agent works the send button stops its turn.

import SwiftUI

/// A new agent chat in a workspace; from a canvas, its panel goes there.
struct NewAgentRoute: Hashable {
    let workspaceId: String
    var placement: Placement?
}

struct AgentChatView: View {
    @Environment(CoreHost.self) private var core
    @Environment(Notifier.self) private var notifier
    @Environment(\.navigate) private var navigate
    let workspaceId: String
    /// Where a new agent's panel goes; nil for the dock.
    let placement: Placement?
    /// The agent's panel; nil until a new chat's agent started.
    @State private var panelId: String?
    /// The followed conversation; nil until the chat has an agent.
    @State private var conversation: AgentConversation?
    /// A new chat's first prompt while its agent starts.
    @State private var starting: String?
    /// What is typed: kept out of this view's body, so a keystroke redraws
    /// the composer and not the conversation.
    @State private var input = ChatInput()
    @State private var sending = false
    /// When this chat started its agent: until it shows up, it is starting.
    @State private var startedAt: Date?
    @State private var startFailure: String?
    @State private var options = AgentChoiceOptions()
    @State private var attachments = ComposerAttachments()
    @AppStorage("agents.agent") private var remembered = ""
    @AppStorage("agents.worktree") private var worktree = true
    @State private var failure: OpFailure?
    @State private var reviewing: PanelRoute?
    @State private var interrupting = false
    /// The composer has the keyboard.
    @FocusState private var typing: Bool

    /// How long a started agent may take to show up before the chat stops
    /// waiting for it.
    private static let startWindow: TimeInterval = 60

    init(workspaceId: String, panelId: String?, placement: Placement? = nil) {
        self.workspaceId = workspaceId
        self.placement = placement
        _panelId = State(initialValue: panelId)
    }

    var body: some View {
        let workspace = core.workspace(workspaceId)
        let agent = panelId.flatMap { id in workspace?.agents.first { $0.panelId == id } }
        let panel = panelId.flatMap { id in workspace?.panels?.first { $0.id == id } }
        let title: String = agent?.title ?? panel?.title ?? (panelId == nil ? "New Agent" : "Agent")
        let worktree = panel?.worktreeId.flatMap { id in workspace?.worktrees.first { $0.id == id }?.label }
        let subtitle = [workspace?.name, worktree].compactMap(\.self).joined(separator: " · ")
        // The panel's agent state may end the turn before the reply arrives.
        let working = agent.map { !$0.needsYou && ($0.working || conversation?.turn != nil) } ?? false
        let connected = workspace?.connection.usable == true
        content(workspace, agent, panel)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(.theme(\.background))
            .navigationTitle(title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .principal) { ChatTitle(title: title, subtitle: subtitle, working: working) }
                toolbar(agent, panel)
            }
            .navigationDestination(item: $reviewing) { PanelView(route: $0) }
            .alert(item: $failure) { Alert(title: Text($0.message)) }
            .task { _ = await core.connected(workspaceId) }
            .task(id: connected && panelId == nil) { await loadOptions(connected) }
            .onChange(of: options.selected) { _, agentId in if let agentId { remembered = agentId } }
            .task(id: panelId) { await follow(panelId) }
            .task(id: startedAt) { await expireStart() }
            // Again on each appearance: back from another tab or screen,
            // the chat on screen is watched once more.
            .onAppear { watch(panelId) }
            .onChange(of: panelId) { _, id in watch(id) }
            .onDisappear { unwatch() }
            // A link in a reply opens where the core says, never by itself.
            .environment(\.openURL, OpenURLAction { url in
                core.openMarkdownLink(url.absoluteString, workspaceId: workspaceId, panelId: panelId) { navigate($0) }
                return .handled
            })
    }

    private func loadOptions(_ connected: Bool) async {
        guard connected, panelId == nil else { return }
        await options.load(core, workspaceId: workspaceId, remembered: remembered)
    }

    private func expireStart() async {
        guard startedAt != nil else { return }
        try? await Task.sleep(for: .seconds(Self.startWindow))
        if !Task.isCancelled { startedAt = nil }
    }

    /// The agent on screen: its notifications stay quiet.
    private func watch(_ panelId: String?) {
        notifier.viewing = panelId.map { AgentRoute(workspaceId: workspaceId, panelId: $0) }
    }

    private func unwatch() {
        if notifier.viewing?.panelId == panelId { notifier.viewing = nil }
    }

    /// Follows the agent's conversation; the runtime pushes each change.
    private func follow(_ panelId: String?) async {
        guard let panelId else { return }
        // Back from the terminal or review: the same conversation follows
        // on, so what was read stays on screen instead of starting blank.
        let followed = conversation.flatMap { $0.panelId == panelId ? $0 : nil } ?? AgentConversation(panelId: panelId)
        conversation = followed
        let first = starting
        starting = nil
        await followed.run(core, workspaceId: workspaceId, pending: first)
    }

    @ViewBuilder
    private func content(_ workspace: Workspace?, _ agent: Agent?, _ panel: Panel?) -> some View {
        let isNew = panelId == nil && starting == nil
        ConversationList(
            conversation: conversation,
            starting: conversation == nil ? starting : nil,
            tail: tail(workspace, agent, panel),
            startFailure: startFailure,
            attention: agent?.needsYou == true ? agent : nil,
            workspaceId: workspaceId,
            input: input,
            attachments: attachments
        )
        .overlay { DelayedSpinner(active: loading(workspace)) }
        .scrollDismissesKeyboard(.interactively)
        // A tap anywhere on the conversation puts the keyboard away, also
        // on its empty space and on text that can be selected.
        .contentShape(.rect)
        .simultaneousGesture(TapGesture().onEnded { if typing { typing = false } })
        .overlay {
            if isNew { NewChatPrompt(workspaceName: workspace?.name, input: input) }
        }
        // An inset, not a bar: it rises with the keyboard.
        .safeAreaInset(edge: .bottom, spacing: 0) {
            composer(workspace, agent, panel)
        }
        .onChange(of: conversation?.turn == nil) { _, ended in if ended { interrupting = false } }
    }

    /// The conversation is on its way and there is nothing to show yet.
    private func loading(_ workspace: Workspace?) -> Bool {
        guard panelId != nil, workspace?.connection.usable == true else { return false }
        guard let conversation else { return starting == nil }
        return !conversation.loaded && conversation.items.isEmpty
    }

    /// What the chat's last slot says: what the agent does while its turn
    /// runs, else why nothing more happens here.
    private func tail(_ workspace: Workspace?, _ agent: Agent?, _ panel: Panel?) -> TailContent? {
        let connected = workspace?.connection.usable == true
        // A new chat's agent starting.
        guard panelId != nil else { return sending ? .waiting("Starting") : nil }
        // Asking the person: the card under the chat says it, nothing runs.
        if connected, agent?.needsYou == true { return nil }
        if connected, let turn = conversation?.turn, alive(agent) {
            if interrupting { return .stopping }
            return conversation?.now.map(TailContent.init) ?? .waiting(turn.state == "starting" ? "Starting" : "Thinking")
        }
        if connected, sending { return .waiting("Sending") }
        // Started here and not heard from yet: it is on its way.
        if connected, startedAt != nil, conversation?.loaded != true { return .waiting("Starting") }
        let gone = note(workspace, agent, panel)
        if connected, let now = conversation?.now, conversation?.turn == nil, !now.busy || gone == nil { return TailContent(now) }
        return gone.map { .note($0) }
    }

    /// The agent can still answer: it is there, or one started here has
    /// not shown up yet.
    private func alive(_ agent: Agent?) -> Bool {
        guard let agent else { return startedAt != nil || conversation?.working == true }
        return agent.present || agent.working
    }

    /// Why nothing more happens here, when the agent is not running.
    private func note(_ workspace: Workspace?, _ agent: Agent?, _ panel: Panel?) -> String? {
        guard panelId != nil, let workspace else { return nil }
        guard workspace.connection.usable else { return workspace.connection.text }
        if workspace.panels != nil, panel == nil { return "The agent's panel was closed." }
        if agent == nil || agent?.present == false { return "The agent is not running. Open its panel to start it again." }
        return nil
    }

    @ViewBuilder
    private func composer(_ workspace: Workspace?, _ agent: Agent?, _ panel: Panel?) -> some View {
        @Bindable var input = input
        let connected = workspace?.connection.usable == true
        if panelId == nil {
            AgentComposer(
                text: $input.text,
                placeholder: "What should the agent do?",
                canSend: connected && options.ready != nil,
                sending: sending,
                workspaceId: workspaceId,
                attachments: attachments,
                options: options,
                worktree: options.canCreateWorktree ? $worktree : nil,
                send: start,
                typing: $typing
            )
        } else {
            let canSend = connected && agent?.present == true && conversation?.status != nil
            let stop: (() -> Void)? = connected && conversation?.working == true ? { interrupt() } : nil
            AgentComposer(
                text: $input.text,
                placeholder: composerHint(agent),
                canSend: canSend,
                sending: sending,
                workspaceId: workspaceId,
                searchRoot: agent?.checkout,
                attachments: attachments,
                panel: panel,
                hooks: agent?.hooks,
                send: reply,
                stop: stop,
                typing: $typing
            )
        }
    }

    private func composerHint(_ agent: Agent?) -> String {
        guard let agent else { return "Reply" }
        guard agent.present, conversation?.status != nil else { return "The agent is not running" }
        if conversation?.canReceivePrompt == true { return "Reply to \(agent.name)" }
        return agent.needsYou ? "Reply instead of answering" : "Interrupt \(agent.name)"
    }

    @ToolbarContentBuilder
    private func toolbar(_ agent: Agent?, _ panel: Panel?) -> some ToolbarContent {
        if let panelId, agent != nil || panel != nil {
            ToolbarItem(placement: .topBarTrailing) {
                let additions = agent?.changedLines?.additions ?? 0
                let deletions = agent?.changedLines?.deletions ?? 0
                Button(action: review) {
                    Text("+\(additions) −\(deletions)")
                        .font(.subheadline.weight(.semibold).monospacedDigit())
                }
                .accessibilityLabel("Review changes")
                .accessibilityValue("\(additions) lines added, \(deletions) lines removed")
            }
            ToolbarSpacer(.fixed, placement: .topBarTrailing)
            ToolbarItem(placement: .topBarTrailing) {
                NavigationLink(value: PanelRoute(workspaceId: workspaceId, panelId: panelId)) {
                    Label("Open Terminal", systemImage: "terminal")
                }
            }
        }
    }

    // MARK: Prompts

    /// Starts the agent; its panel goes where the chat was asked from.
    private func start() {
        guard let agentId = options.ready?.agentId, attachments.ready else { return }
        let prompt = input.text.trimmingCharacters(in: .whitespacesAndNewlines)
        let paths = attachments.paths
        guard !prompt.isEmpty || !paths.isEmpty else { return }
        let newWorktree = options.canCreateWorktree && worktree
        starting = prompt.isEmpty ? ComposerAttachments.onlyPrompt : prompt
        input.text = ""
        attachments.clear()
        startFailure = nil
        sending = true
        Task {
            var params: [String: Any] = [
                "workspaceId": workspaceId,
                "prompt": prompt,
                "attachments": paths,
                "agentId": agentId,
                "worktree": newWorktree,
            ]
            if let placement { params["placement"] = placement.params }
            let result = (try? await core.call("agents.start", params, as: StartedAgent.self))
                ?? StartedAgent(ok: false, panelId: nil, message: "The agent could not start.")
            sending = false
            if result.ok, let id = result.panelId {
                startedAt = .now
                panelId = id
            } else {
                starting = nil
                input.text = prompt
                attachments.restore(paths)
                startFailure = result.message ?? "The agent could not start."
            }
        }
    }

    private func reply() {
        guard let panelId, let conversation, attachments.ready else { return }
        let prompt = input.text.trimmingCharacters(in: .whitespacesAndNewlines)
        let paths = attachments.paths
        guard !prompt.isEmpty || !paths.isEmpty else { return }
        input.text = ""
        attachments.clear()
        // The runtime interrupts the agent for it and the chat shows where it
        // is; back in the box only if no agent can take it.
        sending = true
        Task {
            let result = await core.action("agents.send", [
                "workspaceId": workspaceId, "panelId": panelId, "prompt": prompt, "attachments": paths,
            ])
            sending = false
            if !result.ok {
                if input.text.isEmpty { input.text = prompt }
                attachments.restore(paths)
                failure = OpFailure(message: result.message ?? "The prompt did not go through.")
            }
        }
    }

    /// Stops the agent's turn; the agent stays at its prompt.
    private func interrupt() {
        guard let panelId, !interrupting else { return }
        interrupting = true
        Task {
            let result = await core.action("agents.interrupt", ["workspaceId": workspaceId, "panelId": panelId])
            if !result.ok {
                interrupting = false
                failure = OpFailure(message: result.message ?? "The agent did not stop.")
                return
            }
            // Until the turn ends (`content`), or the agent ignored it.
            try? await Task.sleep(for: .seconds(10))
            interrupting = false
        }
    }

    private func review() {
        guard let panelId else { return }
        Task {
            if let review = await core.reviewAgent(workspaceId, panelId: panelId) {
                reviewing = review
            } else {
                failure = OpFailure(message: "The agent's changes could not be shown.")
            }
        }
    }
}

/// What is typed in the composer.
@MainActor
@Observable
final class ChatInput {
    var text = ""
}

/// The conversation: its items (prompts, replies, each turn's steps between
/// them), what the agent does, the prompts not taken and the one queued. Its own view, so typing and
/// the keyboard redraw the composer and leave this be.
private struct ConversationList: View {
    @Environment(CoreHost.self) private var core
    let conversation: AgentConversation?
    /// A new chat's first prompt while its agent starts.
    let starting: String?
    let tail: TailContent?
    let startFailure: String?
    /// The agent when it waits for you.
    let attention: Agent?
    let workspaceId: String
    let input: ChatInput
    let attachments: ComposerAttachments
    @Environment(\.openURL) private var openURL
    @Environment(\.navigate) private var navigate
    @Environment(\.dynamicTypeSize) private var dynamicType
    @Environment(\.colorScheme) private var colorScheme
    @Environment(\.palette) private var palette
    @State private var following = true
    @State private var earlierFrom: String?
    @State private var unseen = false
    @State private var scrollRequest = 0
    /// The answer to what the agent asks: kept out of its row, which is
    /// built anew as the chat changes.
    @State private var answering = AskAnswering()
    /// Shown large over the chat.
    @State private var image: ChatImage?

    var body: some View {
        let items = conversation?.items ?? []
        GeometryReader { proxy in
            ChatCollectionList(
                rows: rows(items), firstMessageId: items.first?.id,
                ready: conversation?.loaded == true && !items.isEmpty,
                scrollRequest: scrollRequest,
                insets: proxy.safeAreaInsets,
                heightsKey: conversation.map { [workspaceId, $0.panelId, $0.subagentId ?? ""].joined(separator: "\u{0}") },
                onFollowing: { end in
                    following = end
                    if end { unseen = false }
                },
                onApplied: { first in
                    if let from = earlierFrom, first != from {
                        earlierFrom = nil
                        #if DEBUG
                        if conversation?.panelId == "scroll-fixture" {
                            Task { await ChatScrollProbe.shared.finish(count: items.count) }
                        }
                        #endif
                    }
                },
                onPositions: positionProbe
            )
            .ignoresSafeArea()
            .overlay { ChatEdgeFades(insets: proxy.safeAreaInsets) }
        }
        .id(conversation?.generation ?? 0)
        .onChange(of: conversation?.generation) { _, _ in
            following = true
            earlierFrom = nil
            unseen = false
        }
        .onChange(of: items.last?.id) { _, _ in
            if !following { unseen = true }
        }
        .onChange(of: items.last { $0.kind == .prompt && !$0.sent }?.id) { _, id in
            if id != nil { scrollRequest += 1 }
        }
        .overlay(alignment: .bottom) {
            if unseen {
                Button("New", systemImage: "arrow.down") { scrollRequest += 1 }
                    .buttonStyle(.glass)
                    .font(.footnote.weight(.semibold))
                    .padding(.bottom, 8)
            }
        }
        .fullScreenCover(item: $image) { shown in
            ChatImageViewer(shown: shown) { navigate($0) }
        }
    }

    private func rows(_ items: [AgentConversation.Item]) -> [ChatCollectionRow] {
        var rows: [ChatCollectionRow] = []
        if conversation?.earlier == true {
            rows.append(row("__history__", revision: earlierFrom != nil) {
                Button(action: loadEarlier) {
                    ZStack {
                        Text("Load earlier messages").opacity(earlierFrom == nil ? 1 : 0)
                        if earlierFrom != nil { ProgressView() }
                    }
                    .frame(maxWidth: .infinity, minHeight: 32, maxHeight: 32)
                }
                .disabled(earlierFrom != nil)
            })
        }
        for item in items {
            if item.kind == .steps, !item.ghost {
                for step in item.steps {
                    rows.append(row("step:\(step.key)", revision: step) { AgentStepRow(step: step) })
                }
                continue
            }
            let revision = MessageRevision(kind: item.kind.rawValue, text: item.text, sent: item.sent, ghost: item.ghost,
                                           files: item.files, subagents: item.subagents)
            guard item.kind == .reply else {
                rows.append(row(item.id, revision: revision) { ItemRow(item: item) })
                continue
            }
            // A reply's blocks are rows of their own: a long one comes into
            // view a paragraph at a time, not whole in one frame, and one that
            // grows changes its last row alone. The first keeps the item's id.
            for (index, block) in item.blocks.enumerated() {
                rows.append(row(index == 0 ? item.id : "\(item.id)#\(index)", revision: block) {
                    MarkdownBlock(text: block, selectable: false).equatable().contextMenu { CopyButton(item: item) }
                })
            }
            if !item.files.isEmpty {
                rows.append(row(item.blocks.isEmpty ? item.id : "\(item.id)#files", revision: item.files) {
                    ChatFiles(ids: item.files, imageSide: 220)
                })
            }
        }
        let queued = conversation?.queued ?? []
        let failed = conversation?.failed ?? []
        // Its answer is on its way: what it was asked stays until it arrived.
        let ask = answering.sending ? answering.ask : conversation?.ask
        let footerRevision = ([ask.map { "\($0.hashValue):\(answering.revision)" } ?? "",starting ?? "", String(describing: tail), startFailure ?? "",
                               attention?.panelId ?? "", attention?.attention ?? "", attention?.name ?? ""]
            + (queued + failed).map { "\($0.id):\($0.text):\($0.message ?? ""):\($0.now == true)" }).joined(separator: "\u{0}")
        rows.append(row("__tail__", revision: footerRevision) {
            VStack(alignment: .leading, spacing: 16) {
                if let starting { UserBubble(text: starting) }
                TailSlot(wanted: tail)
                ForEach(failed) { prompt in
                    FailedBubble(prompt: prompt, edit: { withdraw(prompt.id, edit: true) }, dismiss: { withdraw(prompt.id, edit: false) })
                }
                ForEach(queued) { prompt in
                    QueuedBubble(text: prompt.text, now: prompt.now == true) { withdraw(prompt.id, edit: true) }
                }
                if let startFailure {
                    Label(startFailure, systemImage: "exclamationmark.triangle")
                        .font(.callout).foregroundStyle(.theme(\.textSecondary))
                }
                if let ask {
                    AgentAskCard(ask: ask, answering: answering, answer: { send($0, to: ask) }) {
                        if let panelId = conversation?.panelId { navigate(PanelRoute(workspaceId: workspaceId, panelId: panelId)) }
                    }
                } else if let attention {
                    AttentionCard(agent: attention) {
                        navigate(PanelRoute(workspaceId: workspaceId, panelId: attention.panelId))
                    }
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        })
        return rows
    }

    private func row<Content: View>(_ id: String, revision: AnyHashable, @ViewBuilder content: () -> Content) -> ChatCollectionRow {
        ChatCollectionRow(id: id,
                          revision: RowRevision(value: revision, dynamicType: dynamicType, colorScheme: colorScheme, palette: palette),
                          content: AnyView(content().environment(core).environment(\.openURL, openURL)
                            .environment(\.navigate, navigate).environment(\.chatSource, source)
                            .environment(\.showChatImage) { image = $0 }
                            .environment(\.dynamicTypeSize, dynamicType).environment(\.colorScheme, colorScheme)
                            .environment(\.palette, palette).tint(palette.accent)))
    }

    /// Where the rows' images and subagents come from.
    private var source: ChatSource? {
        conversation.map { ChatSource(workspaceId: workspaceId, panelId: $0.panelId, subagentId: $0.subagentId) }
    }

    private var positionProbe: (([String: CGRect]) -> Void)? {
        #if DEBUG
        if conversation?.panelId == "scroll-fixture" {
            return { ChatScrollProbe.shared.frames = $0 }
        }
        #endif
        return nil
    }

    private struct MessageRevision: Hashable {
        let kind: String
        let text: String
        let sent: Bool
        let ghost: Bool
        let files: [String]
        let subagents: [Subagent]
    }

    /// What a row draws with: a change redraws it. The palette counts in
    /// equality only.
    private struct RowRevision: Hashable {
        let value: AnyHashable
        let dynamicType: DynamicTypeSize
        let colorScheme: ColorScheme
        let palette: Palette

        func hash(into hasher: inout Hasher) {
            hasher.combine(value)
            hasher.combine(dynamicType)
            hasher.combine(colorScheme)
        }
    }

    private func loadEarlier() {
        guard let conversation, conversation.earlier, earlierFrom == nil, let first = conversation.items.first else { return }
        following = false
        earlierFrom = first.id
        conversation.more(core)
    }

    /// Answers what the agent asks; the card says when it did not get there.
    private func send(_ answer: ChatAnswer, to ask: ChatAsk) {
        guard let conversation, !answering.sending else { return }
        #if DEBUG
        if conversation.panelId == "scroll-fixture" { ChatScrollProbe.shared.report = "Answered \(String(decoding: (try? JSONSerialization.data(withJSONObject: answer.params, options: .sortedKeys)) ?? Data(), as: UTF8.self))"; conversation.showFixtureAsk(nil); return }
        #endif
        answering.begin(ask)
        Task {
            let result = await core.action("agents.answer", [
                "workspaceId": workspaceId, "panelId": conversation.panelId, "askId": ask.id, "answer": answer.params,
            ])
            answering.end(result.ok ? nil : result.message ?? "The answer did not go through.")
        }
    }

    /// Takes a queued or failed prompt back from the runtime; `edit` puts it
    /// back in the box.
    private func withdraw(_ promptId: String, edit: Bool) {
        guard let conversation else { return }
        Task {
            let params = ["workspaceId": workspaceId, "panelId": conversation.panelId, "promptId": promptId]
            guard let queued = try? await core.call("agents.withdraw", params, as: QueuedPrompt?.self), edit else { return }
            let prompt = queued.prompt
            if !prompt.isEmpty { input.text = input.text.isEmpty ? prompt : "\(prompt)\n\n\(input.text)" }
            attachments.restore(queued.attachments)
        }
    }
}

/// Messages fade into the background under the header and the composer, so
/// the title stays readable and the glass still shows what scrolls behind it.
private struct ChatEdgeFades: View {
    @Environment(\.palette) private var palette
    /// What the header and the composer (with the keyboard) cover.
    let insets: EdgeInsets

    private static let reach = HeaderFade.reach
    /// The bottom fade's length; below it, behind the keyboard, is solid.
    private static let bottomRamp: CGFloat = 130

    var body: some View {
        let background = palette.background
        VStack(spacing: 0) {
            HeaderFade(color: background, height: insets.top)
            Spacer(minLength: 0)
            VStack(spacing: 0) {
                LinearGradient(colors: [background.opacity(0), background.opacity(0.96)], startPoint: .top, endPoint: .bottom)
                    .frame(height: min(Self.bottomRamp, insets.bottom + Self.reach))
                background.opacity(0.96)
            }
            .frame(height: insets.bottom + Self.reach)
        }
        .ignoresSafeArea()
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }
}

#if DEBUG
/// Keep the fixture on the exact production list, including pagination.
struct AgentChatScrollFixtureList: View {
    let conversation: AgentConversation
    let input: ChatInput
    let attachments: ComposerAttachments

    var body: some View {
        ConversationList(conversation: conversation, starting: nil, tail: conversation.now.map(TailContent.init), startFailure: nil,
                         attention: nil, workspaceId: "scroll-fixture", input: input, attachments: attachments)
    }
}
#endif

/// The chat of an agent the panel's agent started, to follow; it takes no
/// prompts of its own.
struct SubagentChatView: View {
    @Environment(CoreHost.self) private var core
    @Environment(\.navigate) private var navigate
    let route: SubagentRoute
    @State private var conversation: AgentConversation
    @State private var input = ChatInput()
    @State private var attachments = ComposerAttachments()

    init(route: SubagentRoute) {
        self.route = route
        _conversation = State(initialValue: AgentConversation(panelId: route.panelId, subagentId: route.subagent.id))
    }

    var body: some View {
        let loading = !conversation.loaded && conversation.items.isEmpty
        ConversationList(conversation: conversation, starting: nil, tail: conversation.now.map(TailContent.init), startFailure: nil,
                         attention: nil, workspaceId: route.workspaceId, input: input, attachments: attachments)
            .overlay { DelayedSpinner(active: loading) }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(.theme(\.background))
            .navigationTitle(route.subagent.title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .principal) {
                    ChatTitle(title: route.subagent.title, subtitle: route.subagent.kind ?? "Subagent", working: conversation.working)
                }
            }
            .task { await conversation.run(core, workspaceId: route.workspaceId, pending: nil) }
            .environment(\.openURL, OpenURLAction { url in
                core.openMarkdownLink(url.absoluteString, workspaceId: route.workspaceId, panelId: route.panelId) { navigate($0) }
                return .handled
            })
    }
}

/// An empty chat: what to ask, and a few prompts to start from.
private struct NewChatPrompt: View {
    let workspaceName: String?
    let input: ChatInput

    private static let suggestions: [(symbol: String, text: String)] = [
        ("checkmark.circle", "Run the tests and fix what fails"),
        ("magnifyingglass", "Explain how this project is put together"),
        ("arrow.left.arrow.right", "Review my latest changes"),
    ]

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Spacer()
            VStack(spacing: 6) {
                Text("What should we work on?")
                    .font(.title2.weight(.semibold))
                if let workspaceName {
                    Text(workspaceName).foregroundStyle(.theme(\.textSecondary))
                }
            }
            .frame(maxWidth: .infinity)
            Spacer()
            VStack(alignment: .leading, spacing: 4) {
                ForEach(Self.suggestions, id: \.text) { suggestion in
                    Button {
                        input.text = suggestion.text
                    } label: {
                        Label(suggestion.text, systemImage: suggestion.symbol)
                            .padding(.vertical, 10)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .contentShape(.rect)
                    }
                    .buttonStyle(.plain)
                }
            }
            .padding(.horizontal, 24)
            .padding(.bottom, 12)
        }
    }
}

/// The chat's title, shimmering while the agent works, over the workspace
/// and the worktree it works in.
private struct ChatTitle: View {
    let title: String
    let subtitle: String
    let working: Bool

    var body: some View {
        VStack(spacing: 1) {
            Text(title)
                .font(.headline)
                .shimmering(working)
                .foregroundStyle(.theme(\.textPrimary))
            if !subtitle.isEmpty {
                Text(subtitle)
                    .font(.caption)
                    .foregroundStyle(.theme(\.textSecondary))
            }
        }
        .lineLimit(1)
        .accessibilityElement(children: .combine)
        .accessibilityValue(working ? "Agent running" : "")
    }
}

/// What a blocked agent asks that only its terminal can answer.
private struct AttentionCard: View {
    @Environment(\.palette) private var palette
    let agent: Agent
    let open: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Label(agent.attention ?? "\(agent.name) is waiting for you.", systemImage: "hand.raised")
                .font(.callout)
                .foregroundStyle(palette.textPrimary)
            Button("Open terminal", systemImage: "terminal", action: open)
                .buttonStyle(.glassProminent)
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(palette.surface, in: .rect(cornerRadius: 16))
        .overlay { RoundedRectangle(cornerRadius: 16).strokeBorder(palette.borderStrong, lineWidth: 0.5) }
    }
}

/// An item that is one row: the person's prompts in a bubble on the right, a
/// turn's subagents, steps from before they were kept. Your own prompts
/// show at once: they were on screen already, as sent. Long press copies a
/// message.
private struct ItemRow: View {
    let item: AgentConversation.Item

    var body: some View {
        switch item.kind {
        case .prompt:
            VStack(alignment: .trailing, spacing: 6) {
                ChatFiles(ids: item.files, imageSide: 160, trailing: true)
                if !item.text.isEmpty { UserBubble(text: item.text).contextMenu { CopyButton(item: item) } }
            }
        case .reply:
            EmptyView() // Rows of its own (`ConversationList.rows`).
        case .steps:
            GhostSteps() // The others are rows of their own (`ConversationList.rows`).
        case .subagents:
            SubagentsRow(subagents: item.subagents)
        }
    }
}

/// Copies the whole message.
private struct CopyButton: View {
    let item: AgentConversation.Item

    var body: some View {
        Button("Copy", systemImage: "doc.on.doc") { UIPasteboard.general.string = item.text }
    }
}

/// A prompt that did not go yet: it can be taken back. `now`: the agent is
/// being interrupted for it; otherwise it waits for the turn to end.
private struct QueuedBubble: View {
    let text: String
    let now: Bool
    let unqueue: () -> Void

    var body: some View {
        VStack(alignment: .trailing, spacing: 4) {
            UserBubble(text: text).opacity(0.55)
            HStack(spacing: 6) {
                Image(systemName: now ? "arrow.up" : "clock")
                Text(now ? "Sending" : "Queued")
                Button("Edit", action: unqueue).buttonStyle(.borderless)
            }
            .font(.caption)
            .foregroundStyle(.theme(\.textSecondary))
        }
        .frame(maxWidth: .infinity, alignment: .trailing)
    }
}

/// A prompt the agent did not take: it may still be in its terminal's input,
/// and nothing more is typed there until a turn starts or it is taken back.
/// Edit puts it back in the box; Dismiss lets it go. Either way the text may
/// still be in the terminal, to clear there.
private struct FailedBubble: View {
    let prompt: OutgoingPrompt
    let edit: () -> Void
    let dismiss: () -> Void

    var body: some View {
        VStack(alignment: .trailing, spacing: 4) {
            UserBubble(text: prompt.text).opacity(0.55)
            Group {
                Label(prompt.message ?? "The agent did not take it.", systemImage: "exclamationmark.triangle")
                    .foregroundStyle(.theme(\.textPrimary))
                    .multilineTextAlignment(.trailing)
                Text("If you edit or dismiss it, clear it from the terminal too.")
                    .foregroundStyle(.theme(\.textSecondary))
                    .multilineTextAlignment(.trailing)
                HStack(spacing: 12) {
                    Button("Edit", action: edit)
                    Button("Dismiss", action: dismiss)
                }
                .buttonStyle(.borderless)
            }
            .font(.caption)
        }
        .frame(maxWidth: .infinity, alignment: .trailing)
    }
}

private struct UserBubble: View {
    let text: String

    var body: some View {
        HStack {
            Spacer(minLength: 48)
            Text(markdown)
                .padding(.horizontal, 14)
                .padding(.vertical, 10)
                .foregroundStyle(.theme(\.textPrimary))
                .background(.theme(\.raised), in: .rect(cornerRadius: 20))
        }
    }

    private var markdown: AttributedString {
        (try? AttributedString(markdown: text, options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace)))
            ?? AttributedString(text)
    }
}

extension CoreHost {
    /// Shows the agent's changes in a review panel filtered to its panel;
    /// the route to that review, or nil.
    func reviewAgent(_ workspaceId: String, panelId: String) async -> PanelRoute? {
        let params: [String: Any] = ["workspaceId": workspaceId, "panelId": panelId]
        guard let reviewId = try? await call("agents.review", params, as: String?.self) else { return nil }
        return PanelRoute(workspaceId: workspaceId, panelId: reviewId)
    }
}
