import Network
import UIKit

enum DirectNetworkPath: Equatable, Sendable {
    case unavailable
    case satisfied(interfaces: [String], ipv4: Bool, ipv6: Bool)

    fileprivate init(_ path: NWPath) {
        guard path.status == .satisfied else {
            self = .unavailable
            return
        }
        let interfaces = path.availableInterfaces.filter { path.usesInterfaceType($0.type) }
        self = .satisfied(interfaces: interfaces.map(\.name).sorted(), ipv4: path.supportsIPv4, ipv6: path.supportsIPv6)
    }
}

@MainActor
private final class TerminalViewport: UITextView {
    private var horizontalOffsetOnLayout: CGFloat?

    init() {
        super.init(frame: .zero, textContainer: nil)
        // Use TextKit's glyph layout to size unwrapped rows, including tabs and wide glyphs.
        _ = layoutManager
        textContainer.widthTracksTextView = false
        textContainer.size.width = .greatestFiniteMagnitude
        textContainer.lineBreakMode = .byClipping
        contentInsetAdjustmentBehavior = .never
        isDirectionalLockEnabled = true
    }

    required init?(coder: NSCoder) { nil }

    func present(_ output: String) {
        horizontalOffsetOnLayout = output.isEmpty ? 0 : horizontalOffsetOnLayout ?? contentOffset.x
        text = output
        if output.isEmpty { contentOffset = .zero }
        setNeedsLayout()
    }

    override func layoutSubviews() {
        let previousOffset = horizontalOffsetOnLayout ?? contentOffset.x
        super.layoutSubviews()
        guard bounds.width > 0 else { return }
        // UITextView can reapply its viewport width during layout, including
        // after a font change. Measure the unwrapped rows at their full width.
        if textContainer.widthTracksTextView { textContainer.widthTracksTextView = false }
        if textContainer.size.width != .greatestFiniteMagnitude {
            textContainer.size.width = .greatestFiniteMagnitude
        }
        layoutManager.ensureLayout(for: textContainer)
        let measuredWidth = layoutManager.usedRect(for: textContainer).maxX
            + textContainerInset.left + textContainerInset.right + textContainer.lineFragmentPadding
        let width = max(bounds.width, ceil(measuredWidth))
        if contentSize.width != width { contentSize.width = width }
        let limit = width - bounds.width
        if horizontalOffsetOnLayout != nil || (!isDragging && !isDecelerating) {
            horizontalOffsetOnLayout = nil
            let offset = min(max(0, previousOffset), limit)
            if contentOffset.x != offset { contentOffset.x = offset }
        }
    }
}

/// Scene-owned Direct workspace presentation over the generated Rust bindings.
@MainActor
final class DirectWorkspaceController: UIViewController, UITableViewDataSource, UITableViewDelegate, UITextFieldDelegate, UITextViewDelegate,
    UIAdaptivePresentationControllerDelegate {
    private final class RelationEndpointPicker: UIPickerView, UIPickerViewDataSource, UIPickerViewDelegate {
        private let panels: [WorkspacePanelRow]

        init(panels: [WorkspacePanelRow], label: String, id: String) {
            self.panels = panels
            super.init(frame: .zero)
            accessibilityLabel = label
            accessibilityIdentifier = id
            dataSource = self
            delegate = self
        }

        required init?(coder: NSCoder) { nil }

        var panel: String? {
            let index = selectedRow(inComponent: 0) - 1
            return panels.indices.contains(index) ? panels[index].id : nil
        }

        func numberOfComponents(in pickerView: UIPickerView) -> Int { 1 }

        func pickerView(_ pickerView: UIPickerView, numberOfRowsInComponent component: Int) -> Int {
            panels.count + 1
        }

        func pickerView(_ pickerView: UIPickerView, titleForRow row: Int, forComponent component: Int) -> String? {
            row == 0 ? "Select panel" : panels[row - 1].id
        }
    }

    private enum Phase: String {
        case idle, opening, deciding, trusted, untrusted, reconnecting, disconnected, failed
        case awaitingTrust = "awaiting-trust"
        case pairingChanged = "pairing-changed"
    }

    private enum ConnectionFailure: Error {
        case retired, unexpectedState
    }

    private struct Link: Sendable {
        let peer: DirectWorkspacePeer
        let attachment: WorkspaceAttachment
    }

    private struct SelectedTerminal {
        let panel: String
        let view: WorkspaceTerminalView
        var version: WorkspaceTerminalFrameVersion?
        var canInput = false
        var inputError: String?
        var historyPending = false
        var canScrollOlder = false
        var canScrollNewer = false
        var canReturnLive = false
        var canCopy = false
        var copying: WorkspaceTerminalFrameVersion?
        var copyStatus: String?
        var canFind = false
        var findState: WorkspaceTerminalFindState?
        var canOpenConversation = false
        var canContinueShell = false
        var shellContinuationState: WorkspaceTerminalResumeState?
        var canResumeAgent = false
        var resumeState: WorkspaceTerminalResumeState?
        var findHighlight: WorkspaceTerminalFindHighlight?

        var isLiveViewport: Bool { version?.viewport == 0 && !historyPending }
    }

    private enum TerminalInput {
        case text
        case key(WorkspaceTerminalKey)
    }

    private final class TerminalTextField: UITextField {
        var sendKey: ((WorkspaceTerminalKey) -> Void)?

        private var canSendKey: Bool { isFirstResponder && isEnabled && markedTextRange == nil }

        override var keyCommands: [UIKeyCommand]? {
            guard canSendKey else { return super.keyCommands }
            let tab = UIKeyCommand(input: "\t", modifierFlags: [], action: #selector(sendTerminalTab))
            let escape = UIKeyCommand(input: UIKeyCommand.inputEscape, modifierFlags: [], action: #selector(sendTerminalEscape))
            tab.wantsPriorityOverSystemBehavior = true
            escape.wantsPriorityOverSystemBehavior = true
            return [tab, escape] + (super.keyCommands ?? [])
        }

        @objc private func sendTerminalTab() {
            if canSendKey { sendKey?(.tab) }
        }

        @objc private func sendTerminalEscape() {
            if canSendKey { sendKey?(.escape) }
        }
    }

    private struct TerminalPaste {
        let id: UUID
        let version: WorkspaceTerminalFrameVersion
        var progress: Progress?
    }

    private struct TerminalConversation {
        let view: WorkspaceTerminalConversationView
        var version: UInt64?
        var generation: UInt64?
        var olderMessageCount: UInt32 = 0
        var canLoadOlder = false
        var loadingOlder = false
        var failed = false
        var canInterrupt = false
        var interruptId: UInt64?
        var interruptPhase: WorkspaceTerminalConversationInterruptPhase?
    }

    private struct ConversationPromptSubmission {
        enum Action {
            case enqueue(String)
            case edit(UInt64)
            case withdraw(UInt64)
        }

        let id: UInt64
        let generation: UInt64
        let action: Action

        var enqueueing: Bool {
            if case .enqueue = action { return true }
            return false
        }
    }

    private struct ConversationPromptEdit {
        let view: WorkspaceTerminalConversationView
        let generation: UInt64
        let revision: UInt64
        let promptId: UInt64
    }

    private final class ConversationMessages: UITableView, UITableViewDataSource {
        struct Anchor {
            let row: Int
            let inset: CGFloat
        }

        private(set) var messages: [WorkspaceTerminalConversationMessage] = []
        private var scrollToLatestOnLayout = false

        var canJumpToLatest: Bool {
            !messages.isEmpty && bounds.height > 0 && contentOffset.y + bounds.height < contentSize.height - 2
        }

        init() {
            super.init(frame: .zero, style: .plain)
            accessibilityIdentifier = "direct-conversation-messages"
            allowsSelection = false
            contentInsetAdjustmentBehavior = .never
            rowHeight = UITableView.automaticDimension
            estimatedRowHeight = 60
            register(UITableViewCell.self, forCellReuseIdentifier: "ConversationMessage")
            dataSource = self
        }

        required init?(coder: NSCoder) { nil }

        override func layoutSubviews() {
            super.layoutSubviews()
            if scrollToLatestOnLayout && bounds.height > 0 { scrollToLatest() }
        }

        func scrollToLatest() {
            scrollToLatestOnLayout = !messages.isEmpty && bounds.height == 0
            guard !messages.isEmpty, bounds.height > 0 else { return }
            scrollToRow(at: IndexPath(row: messages.count - 1, section: 0), at: .bottom, animated: false)
        }

        func tableView(_ tableView: UITableView, numberOfRowsInSection section: Int) -> Int {
            messages.count
        }

        func tableView(_ tableView: UITableView, cellForRowAt indexPath: IndexPath) -> UITableViewCell {
            let cell = dequeueReusableCell(withIdentifier: "ConversationMessage", for: indexPath)
            let message = messages[indexPath.row]
            let role = message.role == .user ? "User" : "Assistant"
            var content = UIListContentConfiguration.subtitleCell()
            content.text = role
            content.secondaryText = message.truncated ? message.text + "\nMessage truncated" : message.text
            content.secondaryTextProperties.numberOfLines = 0
            cell.contentConfiguration = content
            cell.isAccessibilityElement = true
            cell.accessibilityLabel = "\(role), \(content.secondaryText ?? "")"
            return cell
        }

        func anchor() -> Anchor? {
            guard let row = indexPathsForVisibleRows?.map(\.row).min() else { return nil }
            let rect = rectForRow(at: IndexPath(row: row, section: 0))
            return Anchor(row: row, inset: contentOffset.y - rect.minY)
        }

        func restore(_ anchor: Anchor, prepended: Int = 0) {
            let row = anchor.row + prepended
            guard messages.indices.contains(row), bounds.height > 0 else { return }
            let index = IndexPath(row: row, section: 0)
            scrollToRow(at: index, at: .top, animated: false)
            layoutIfNeeded()
            let offset = max(0, min(rectForRow(at: index).minY + anchor.inset, contentSize.height - bounds.height))
            setContentOffset(CGPoint(x: 0, y: offset), animated: false)
        }

        private func sameMessage(_ a: WorkspaceTerminalConversationMessage, _ b: WorkspaceTerminalConversationMessage) -> Bool {
            a.role == b.role && a.text == b.text && a.truncated == b.truncated
        }

        func apply(_ next: [WorkspaceTerminalConversationMessage], prepended: Int, reset: Bool) {
            if !reset && messages.elementsEqual(next, by: sameMessage) { return }
            let exactPrepend = !reset && prepended > 0 && next.count == messages.count + prepended
                && messages.elementsEqual(next.dropFirst(prepended), by: sameMessage)
            let anchor = exactPrepend ? anchor() : nil
            let followLatest = reset || !canJumpToLatest
            messages = next
            UIView.performWithoutAnimation {
                if exactPrepend {
                    beginUpdates()
                    insertRows(at: (0..<prepended).map { IndexPath(row: $0, section: 0) }, with: .none)
                    endUpdates()
                } else {
                    reloadData()
                }
                layoutIfNeeded()
                if let anchor {
                    restore(anchor, prepended: prepended)
                } else if followLatest {
                    scrollToLatest()
                }
            }
        }
    }

    private final class WorkspaceRowCell: UITableViewCell {
        var activateRow: (() -> Bool)?
        var editRelation: (() -> Bool)?
        var removeRelation: (() -> Bool)?

        override func accessibilityActivate() -> Bool {
            activateRow?() ?? super.accessibilityActivate()
        }
    }

    private let navigation: SceneNavigation
    private let scene: UInt64
    private let location: WorkspaceLocation
    private let checkpointHistory: @MainActor () async throws -> Void
    private let writeTerminalOutput: @MainActor (String) -> Void
    private let connect: @Sendable () async throws -> DirectWorkspacePeer
    private var phase = Phase.idle
    private var operation = UUID()
    private var workspace: WorkspaceControl?
    private var link: Link?
    private var liveUpdates: Task<Void, Never>?
    private var liveRecoveryDeadline: ContinuousClock.Instant?
    private var sceneInBackground = false
    private var sceneIsActive = false
    private let pathMonitor: NWPathMonitor?
    private var monitoringNetwork = false
    private var networkPath: DirectNetworkPath?
    private var networkRecovery: Task<Void, Never>?
    private var hasAppeared = false
    private var committed = false
    private var retired = false
    private var historySaveFailed = false
    private var historyRetryInFlight = false
    private var power: WorkspacePowerState?
    private var panelList: WorkspacePanelList?
    private var panelAttachment: WorkspaceAttachment?
    private var selectedWorktree: String?
    private var selectedTerminal: SelectedTerminal?
    private var terminalConversation: TerminalConversation?
    private var conversationPrompt: WorkspaceTerminalConversationPromptSnapshot?
    private var conversationPromptSubmission: ConversationPromptSubmission?
    private var conversationPromptOutcome: String?
    private var renderedConversationQueue: (generation: UInt64, revision: UInt64)?
    private var conversationPromptEdit: ConversationPromptEdit?
    private var editConversationPromptButtons: [UIButton] = []
    private var withdrawConversationPromptButtons: [UIButton] = []
    private var terminalInputRejected = false
    private var terminalPaste: TerminalPaste?
    private var terminalFindOpen = false
    private var terminalKeysExpanded = false
    private var terminalFindRejected = false
    /// The device's push token, shared by every workspace. Without one this
    /// screen shows the runtime registration only.
    var pushTokens: (any PushTokenSource)?
    private var pushState: WorkspacePushState?
    private var pushRegistered: WorkspaceAttachment?
    private var agentAttention: [WorkspaceAgentAttention] = []
    private var panelViewer: (any WorkspacePanelViewer)?
    private var reportedTerminalVisibility: (view: WorkspaceTerminalView, visible: Bool)?
    private var reconnectAttempt = 0
    private var reconnectTask: Task<Void, Never>?
    /// Automatic retries after a dropped connection while the network path is up.
    private static let reconnectDelays: [Duration] = [.seconds(2), .seconds(4), .seconds(8), .seconds(16), .seconds(30)]

    private let status = UILabel()
    private let workspaceWarningStatus = UILabel()
    private let collaboratorStatus = UILabel()
    private let powerStatus = UILabel()
    private let notificationStatus = UILabel()
    private let attentionStatus = UILabel()
    private let browserNote = UILabel()
    private let worktreeTitle = UILabel()
    private let worktreeTable = UITableView(frame: .zero, style: .plain)
    private let panelTitle = UILabel()
    private let emptyPanels = UILabel()
    private let panelTable = UITableView(frame: .zero, style: .plain)
    private let relationTitle = UILabel()
    private let relationTable = UITableView(frame: .zero, style: .plain)
    private lazy var addRelationButton = button("Add Relation", id: "direct-relation-add") {
        $0.beginRelationCreate()
    }
    private let relationEditor = UIStackView()
    private let relationEditStatus = UILabel()
    private let terminalStatus = UILabel()
    private let terminalViewport = TerminalViewport()
    private lazy var terminalText: TerminalTextField = {
        let field = TerminalTextField()
        field.sendKey = { [weak self] key in self?.sendTerminalInput(.key(key)) }
        return field
    }()
    private let terminalInputStatus = UILabel()
    private let terminalCopyStatus = UILabel()
    private let terminalPasteControl = UIPasteControl(configuration: .init())
    private let terminalFindQuery = UITextField()
    private let terminalFindStatus = UILabel()
    private let conversationTitle = UILabel()
    private let conversationStatus = UILabel()
    private let conversationInterruptStatus = UILabel()
    private let conversationMessages = ConversationMessages()
    private let conversationPromptText = UITextView()
    private let conversationPromptEditText = UITextView()
    private let conversationPromptStatus = UILabel()
    private let conversationQueue = UIStackView()
    private lazy var panelHeight = panelTable.heightAnchor.constraint(equalToConstant: 0)
    private lazy var worktreeHeight = worktreeTable.heightAnchor.constraint(equalToConstant: 0)
    private lazy var relationHeight = relationTable.heightAnchor.constraint(equalToConstant: 0)
    private lazy var openButton = button("Open Workspace", id: "direct-open", prominent: true) {
        $0.beginConnection(resuming: false)
    }
    private lazy var trustButton = button("Trust Workspace", id: "direct-trust") {
        $0.chooseTrust(true)
    }
    private lazy var declineButton = button("Open Without Trust", id: "direct-decline") {
        $0.chooseTrust(false)
    }
    private lazy var cancelButton = button("Cancel", id: "direct-cancel") {
        $0.cancelOpen()
    }
    private lazy var reconnectButton = button("Reconnect", id: "direct-reconnect", prominent: true) {
        $0.reconnectAttempt = 0
        $0.beginConnection(resuming: true)
    }
    private lazy var enableNotificationsButton = button("Enable Notifications", id: "direct-notifications-enable") {
        $0.pushTokens?.request()
        $0.renderPush()
    }
    private lazy var closeButton = button("Close Workspace", id: "direct-close") {
        $0.closeWorkspace()
    }
    private lazy var retryHistoryButton = button("Retry Saving History", id: "direct-retry-history") {
        $0.retryHistory()
    }
    private lazy var keepAwakeButton = button("Keep Awake for 30 Minutes", id: "direct-keep-awake") {
        $0.changeKeepAwake(.timed(seconds: 1_800))
    }
    private lazy var turnOffKeepAwakeButton = button("Turn Off Keep Awake", id: "direct-keep-awake-off") {
        $0.changeKeepAwake(.off)
    }
    private lazy var savedWorkspacesButton = button("Back to Saved Workspaces", id: "direct-saved-workspaces", prominent: true) {
        $0.returnToWelcome()
    }
    private lazy var closeTerminalButton = button("Close Terminal", id: "direct-terminal-close") {
        $0.retireTerminal()
    }
    private lazy var continueTerminalShellButton = button("Continue in Shell", id: "direct-terminal-continue-shell") {
        $0.continueTerminalShell()
    }
    private lazy var resumeTerminalAgentButton = button("Resume Agent", id: "direct-terminal-resume-agent") {
        $0.resumeTerminalAgent()
    }
    private lazy var openConversationButton = button("Conversation", id: "direct-conversation-open") {
        $0.openTerminalConversation()
    }
    private lazy var olderConversationButton = button("Load Older", id: "direct-conversation-older") {
        $0.loadOlderTerminalConversation()
    }
    private lazy var latestConversationButton = button("Jump to Latest", id: "direct-conversation-latest", prominent: true) {
        guard $0.terminalConversation != nil, $0.conversationMessages.canJumpToLatest else { return }
        $0.conversationMessages.scrollToLatest()
        $0.renderConversationLatest()
    }
    private lazy var retryConversationButton = button("Retry", id: "direct-conversation-retry") {
        $0.retryTerminalConversation()
    }
    private lazy var closeConversationButton = button("Back to Terminal", id: "direct-conversation-close") {
        $0.closeTerminalConversation()
    }
    private lazy var interruptConversationButton = button("Interrupt", id: "direct-conversation-interrupt") {
        $0.interruptConversation()
    }
    private lazy var submitConversationPromptButton = button("Queue Prompt", id: "direct-conversation-prompt-submit") {
        $0.submitConversationPrompt()
    }
    private lazy var refreshConversationPromptButton = button("Refresh Queue", id: "direct-conversation-prompt-refresh") {
        $0.retryConversationPrompt()
    }
    private lazy var saveConversationPromptEditButton = button("Save Edit", id: "direct-conversation-queue-edit-save") {
        $0.saveConversationPromptEdit()
    }
    private lazy var cancelConversationPromptEditButton = button("Cancel Edit", id: "direct-conversation-queue-edit-cancel") {
        guard $0.conversationPromptSubmission == nil else { return }
        $0.conversationPromptOutcome = nil
        $0.clearConversationPromptEdit()
        $0.renderConversationPrompt()
    }
    private lazy var conversationPromptEditControls: UIStackView = {
        let controls = UIStackView(arrangedSubviews: [
            conversationPromptEditText, saveConversationPromptEditButton, cancelConversationPromptEditButton,
        ])
        controls.axis = .vertical
        controls.spacing = 8
        controls.isHidden = true
        return controls
    }()
    private lazy var conversationMessageViewport: UIView = {
        let viewport = UIView()
        conversationMessages.delegate = self
        conversationMessages.translatesAutoresizingMaskIntoConstraints = false
        latestConversationButton.translatesAutoresizingMaskIntoConstraints = false
        latestConversationButton.isHidden = true
        viewport.addSubview(conversationMessages)
        viewport.addSubview(latestConversationButton)
        NSLayoutConstraint.activate([
            conversationMessages.leadingAnchor.constraint(equalTo: viewport.leadingAnchor),
            conversationMessages.trailingAnchor.constraint(equalTo: viewport.trailingAnchor),
            conversationMessages.topAnchor.constraint(equalTo: viewport.topAnchor),
            conversationMessages.bottomAnchor.constraint(equalTo: viewport.bottomAnchor),
            latestConversationButton.leadingAnchor.constraint(greaterThanOrEqualTo: viewport.leadingAnchor, constant: 8),
            latestConversationButton.trailingAnchor.constraint(equalTo: viewport.trailingAnchor, constant: -8),
            latestConversationButton.bottomAnchor.constraint(equalTo: viewport.bottomAnchor, constant: -8),
        ])
        return viewport
    }()
    private lazy var conversationControls: UIStackView = {
        let controls = UIStackView(arrangedSubviews: [
            closeConversationButton, conversationTitle, olderConversationButton,
            retryConversationButton, conversationStatus, interruptConversationButton, conversationInterruptStatus,
            conversationMessageViewport, conversationQueue,
            conversationPromptEditControls, conversationPromptText,
            submitConversationPromptButton, refreshConversationPromptButton, conversationPromptStatus,
        ])
        controls.axis = .vertical
        controls.spacing = 8
        controls.accessibilityIdentifier = "direct-conversation-controls"
        return controls
    }()
    private lazy var terminalOlderButton = button("Older", id: "direct-terminal-older") {
        $0.moveTerminalHistory(.older)
    }
    private lazy var terminalNewerButton = button("Newer", id: "direct-terminal-newer") {
        $0.moveTerminalHistory(.newer)
    }
    private lazy var terminalLiveButton = button("Return Live", id: "direct-terminal-live") {
        $0.moveTerminalHistory(.live)
    }
    private lazy var terminalHistoryControls: UIStackView = {
        let controls = UIStackView(arrangedSubviews: [terminalOlderButton, terminalNewerButton, terminalLiveButton])
        controls.distribution = .fillEqually
        controls.spacing = 8
        controls.accessibilityIdentifier = "direct-terminal-history-controls"
        return controls
    }()
    private lazy var terminalCopyButton = button("Copy Visible Output", id: "direct-terminal-copy") {
        $0.copyVisibleTerminalOutput()
    }
    private lazy var terminalFindButton = button("Find", id: "direct-terminal-find") {
        $0.openTerminalFind()
    }
    private lazy var terminalFindPrevious = button("Previous", id: "direct-terminal-find-previous") {
        $0.findTerminalText(.previous)
    }
    private lazy var terminalFindNext = button("Next", id: "direct-terminal-find-next") {
        $0.findTerminalText(.next)
    }
    private lazy var terminalFindClose = button("Close Find", id: "direct-terminal-find-close") {
        $0.closeTerminalFind()
    }
    private lazy var terminalFindCancel = button("Cancel Search", id: "direct-terminal-find-cancel") {
        $0.cancelTerminalSearch()
    }
    private lazy var terminalFindControls: UIStackView = {
        let actions = UIStackView(arrangedSubviews: [terminalFindPrevious, terminalFindNext, terminalFindCancel, terminalFindClose])
        actions.distribution = .fillEqually
        actions.spacing = 8
        let controls = UIStackView(arrangedSubviews: [terminalFindQuery, actions, terminalFindStatus])
        controls.axis = .vertical
        controls.spacing = 8
        controls.accessibilityIdentifier = "direct-terminal-find-controls"
        return controls
    }()
    private lazy var sendTerminalTextButton = button("Send Text", id: "direct-terminal-send-text") {
        $0.sendTerminalInput(.text)
    }
    private lazy var terminalEnterButton = button("Enter", id: "direct-terminal-enter") {
        $0.sendTerminalInput(.key(.enter))
    }
    private lazy var terminalTabButton = button("Tab", id: "direct-terminal-tab") {
        $0.sendTerminalInput(.key(.tab))
    }
    private lazy var terminalEscapeButton = button("Escape", id: "direct-terminal-escape") {
        $0.sendTerminalInput(.key(.escape))
    }
    private lazy var terminalKeysButton = button("Keys", id: "direct-terminal-keys") {
        $0.toggleTerminalKeys()
    }
    private lazy var terminalKeypad: UIStackView = {
        let rows: [[(String, String, WorkspaceTerminalKey)]] = [
            [("Left", "left", .left), ("Up", "up", .up), ("Down", "down", .down), ("Right", "right", .right)],
            [("Home", "home", .home), ("End", "end", .end)],
            [("Page Up", "page-up", .pageUp), ("Page Down", "page-down", .pageDown)],
            [("Backspace", "backspace", .backspace), ("Delete", "delete", .delete), ("Control-C", "control-c", .controlC)],
        ]
        let keypad = UIStackView(arrangedSubviews: rows.map { row in
            let buttons = row.map { title, id, key in
                button(title, id: "direct-terminal-key-\(id)") {
                    guard $0.terminalKeysExpanded else { return }
                    $0.sendTerminalInput(.key(key))
                }
            }
            let stack = UIStackView(arrangedSubviews: buttons)
            stack.distribution = .fillEqually
            stack.spacing = 8
            return stack
        })
        keypad.axis = .vertical
        keypad.spacing = 8
        keypad.accessibilityIdentifier = "direct-terminal-keypad"
        return keypad
    }()
    private lazy var terminalInputControls: UIStackView = {
        let buttons = UIStackView(arrangedSubviews: [sendTerminalTextButton, terminalEnterButton])
        buttons.distribution = .fillEqually
        buttons.spacing = 8
        let keys = UIStackView(arrangedSubviews: [terminalTabButton, terminalEscapeButton, terminalKeysButton])
        keys.distribution = .fillEqually
        keys.spacing = 8
        let controls = UIStackView(
            arrangedSubviews: [terminalText, buttons, keys, terminalKeypad, terminalPasteControl, terminalInputStatus]
        )
        controls.axis = .vertical
        controls.spacing = 8
        controls.accessibilityIdentifier = "direct-terminal-input-controls"
        return controls
    }()

    init(
        navigation: SceneNavigation,
        scene: UInt64,
        location: WorkspaceLocation,
        checkpointHistory: @escaping @MainActor () async throws -> Void,
        writeTerminalOutput: (@MainActor (String) -> Void)? = nil,
        pathMonitor: NWPathMonitor? = NWPathMonitor(),
        connect: @escaping @Sendable () async throws -> DirectWorkspacePeer
    ) {
        self.navigation = navigation
        self.scene = scene
        self.location = location
        self.checkpointHistory = checkpointHistory
        self.writeTerminalOutput = writeTerminalOutput ?? { UIPasteboard.general.string = $0 }
        self.pathMonitor = pathMonitor
        self.connect = connect
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) { nil }

    override func viewDidLoad() {
        super.viewDidLoad()
        title = "Workspace"
        view.backgroundColor = .systemGroupedBackground

        let folder = UILabel()
        folder.text = location.folder
        folder.font = .preferredFont(forTextStyle: .title2)
        folder.adjustsFontForContentSizeCategory = true
        folder.numberOfLines = 0
        folder.accessibilityTraits.insert(.header)

        status.font = .preferredFont(forTextStyle: .body)
        status.adjustsFontForContentSizeCategory = true
        status.numberOfLines = 0
        status.accessibilityIdentifier = "direct-status"

        workspaceWarningStatus.font = .preferredFont(forTextStyle: .footnote)
        workspaceWarningStatus.adjustsFontForContentSizeCategory = true
        workspaceWarningStatus.numberOfLines = 0
        workspaceWarningStatus.isHidden = true
        workspaceWarningStatus.accessibilityIdentifier = "direct-workspace-warnings"

        collaboratorStatus.font = .preferredFont(forTextStyle: .footnote)
        collaboratorStatus.adjustsFontForContentSizeCategory = true
        collaboratorStatus.numberOfLines = 0
        collaboratorStatus.isHidden = true
        collaboratorStatus.accessibilityIdentifier = "direct-collaborators"

        powerStatus.font = .preferredFont(forTextStyle: .footnote)
        powerStatus.adjustsFontForContentSizeCategory = true
        powerStatus.numberOfLines = 0
        powerStatus.accessibilityIdentifier = "direct-power-status"
        for (label, id) in [(notificationStatus, "direct-notification-status"), (attentionStatus, "direct-agent-attention"),
                            (browserNote, "direct-browser-note")] {
            label.font = .preferredFont(forTextStyle: .footnote)
            label.adjustsFontForContentSizeCategory = true
            label.numberOfLines = 0
            label.isHidden = true
            label.accessibilityIdentifier = id
        }
        browserNote.text = "Browser pages show on the desktop. This phone lists Browser panels without loading their pages."

        worktreeTitle.text = "Worktrees"
        worktreeTitle.font = .preferredFont(forTextStyle: .headline)
        worktreeTitle.adjustsFontForContentSizeCategory = true
        worktreeTitle.accessibilityTraits.insert(.header)
        worktreeTable.dataSource = self
        worktreeTable.delegate = self
        worktreeTable.estimatedRowHeight = 56
        worktreeTable.rowHeight = UITableView.automaticDimension
        worktreeTable.register(WorkspaceRowCell.self, forCellReuseIdentifier: "Worktree")
        worktreeTable.accessibilityIdentifier = "direct-worktree-list"
        worktreeHeight.priority = .defaultHigh
        worktreeHeight.isActive = true

        panelTitle.text = "Panels"
        panelTitle.font = .preferredFont(forTextStyle: .headline)
        panelTitle.adjustsFontForContentSizeCategory = true
        panelTitle.accessibilityTraits.insert(.header)
        emptyPanels.text = "No panels in this workspace."
        emptyPanels.font = .preferredFont(forTextStyle: .body)
        emptyPanels.adjustsFontForContentSizeCategory = true
        emptyPanels.numberOfLines = 0
        emptyPanels.accessibilityIdentifier = "direct-empty-panels"
        panelTable.dataSource = self
        panelTable.delegate = self
        panelTable.estimatedRowHeight = 56
        panelTable.rowHeight = UITableView.automaticDimension
        panelTable.register(WorkspaceRowCell.self, forCellReuseIdentifier: "Panel")
        panelTable.accessibilityIdentifier = "direct-panel-list"
        panelHeight.priority = .defaultHigh
        panelHeight.isActive = true

        relationTitle.text = "Relations"
        relationTitle.font = .preferredFont(forTextStyle: .headline)
        relationTitle.adjustsFontForContentSizeCategory = true
        relationTitle.accessibilityTraits.insert(.header)
        relationTable.dataSource = self
        relationTable.delegate = self
        relationTable.estimatedRowHeight = 56
        relationTable.rowHeight = UITableView.automaticDimension
        relationTable.register(WorkspaceRowCell.self, forCellReuseIdentifier: "Relation")
        relationTable.accessibilityIdentifier = "direct-relations"
        relationHeight.priority = .defaultHigh
        relationHeight.isActive = true
        relationEditor.axis = .vertical
        relationEditor.spacing = 8
        relationEditor.isHidden = true
        relationEditStatus.accessibilityIdentifier = "direct-relation-edit-status"
        relationEditStatus.font = .preferredFont(forTextStyle: .footnote)
        relationEditStatus.adjustsFontForContentSizeCategory = true
        relationEditStatus.numberOfLines = 0
        relationEditStatus.isHidden = true

        terminalStatus.font = .preferredFont(forTextStyle: .headline)
        terminalStatus.adjustsFontForContentSizeCategory = true
        terminalStatus.numberOfLines = 0
        terminalStatus.accessibilityIdentifier = "direct-terminal-status"
        terminalViewport.font = UIFontMetrics(forTextStyle: .body).scaledFont(
            for: .monospacedSystemFont(ofSize: 15, weight: .regular)
        )
        terminalViewport.adjustsFontForContentSizeCategory = true
        terminalViewport.isEditable = false
        terminalViewport.isSelectable = false
        terminalViewport.backgroundColor = .secondarySystemGroupedBackground
        terminalViewport.isAccessibilityElement = true
        terminalViewport.accessibilityIdentifier = "direct-terminal-viewport"
        terminalViewport.accessibilityLabel = "Terminal output"
        let terminalHeight = terminalViewport.heightAnchor.constraint(equalToConstant: 220)
        terminalHeight.priority = .defaultHigh
        terminalHeight.isActive = true
        terminalText.accessibilityIdentifier = "direct-terminal-text"
        terminalText.accessibilityLabel = "Terminal text"
        terminalText.placeholder = "Terminal text"
        terminalText.borderStyle = .roundedRect
        terminalText.autocorrectionType = .no
        terminalText.autocapitalizationType = .none
        terminalText.spellCheckingType = .no
        terminalText.smartDashesType = .no
        terminalText.smartQuotesType = .no
        terminalText.smartInsertDeleteType = .no
        terminalText.returnKeyType = .send
        terminalText.delegate = self
        terminalText.heightAnchor.constraint(greaterThanOrEqualToConstant: 44).isActive = true
        terminalText.addAction(UIAction { [weak self] _ in
            self?.publishPresence(interacted: true)
            self?.renderTerminal()
        }, for: .editingChanged)
        terminalText.addAction(UIAction { [weak self] _ in
            self?.publishPresence()
        }, for: [.editingDidBegin, .editingDidEnd])
        pasteConfiguration = UIPasteConfiguration(forAccepting: NSString.self)
        terminalPasteControl.target = self
        terminalPasteControl.accessibilityIdentifier = "direct-terminal-paste"
        terminalPasteControl.accessibilityLabel = "Paste into Terminal"
        terminalPasteControl.heightAnchor.constraint(greaterThanOrEqualToConstant: 44).isActive = true
        terminalInputStatus.font = .preferredFont(forTextStyle: .footnote)
        terminalInputStatus.accessibilityIdentifier = "direct-terminal-input-status"
        terminalInputStatus.adjustsFontForContentSizeCategory = true
        terminalInputStatus.numberOfLines = 0
        terminalCopyStatus.font = .preferredFont(forTextStyle: .footnote)
        terminalCopyStatus.adjustsFontForContentSizeCategory = true
        terminalCopyStatus.numberOfLines = 0
        terminalFindQuery.accessibilityIdentifier = "direct-terminal-find-query"
        terminalFindQuery.accessibilityLabel = "Find in Terminal"
        terminalFindQuery.placeholder = "Find in Terminal"
        terminalFindQuery.borderStyle = .roundedRect
        terminalFindQuery.autocorrectionType = .no
        terminalFindQuery.autocapitalizationType = .none
        terminalFindQuery.spellCheckingType = .no
        terminalFindQuery.smartDashesType = .no
        terminalFindQuery.smartQuotesType = .no
        terminalFindQuery.smartInsertDeleteType = .no
        terminalFindQuery.returnKeyType = .search
        terminalFindQuery.delegate = self
        terminalFindQuery.heightAnchor.constraint(greaterThanOrEqualToConstant: 44).isActive = true
        terminalFindQuery.addAction(UIAction { [weak self] _ in
            self?.editTerminalFindQuery()
        }, for: .editingChanged)
        terminalFindQuery.addAction(UIAction { [weak self] _ in
            self?.renderTerminal()
        }, for: [.editingDidBegin, .editingDidEnd])
        terminalFindStatus.accessibilityIdentifier = "direct-terminal-find-status"
        terminalFindStatus.font = .preferredFont(forTextStyle: .footnote)
        terminalFindStatus.adjustsFontForContentSizeCategory = true
        terminalFindStatus.numberOfLines = 0
        conversationTitle.font = .preferredFont(forTextStyle: .headline)
        conversationTitle.adjustsFontForContentSizeCategory = true
        conversationTitle.numberOfLines = 0
        conversationTitle.accessibilityTraits.insert(.header)
        conversationTitle.accessibilityIdentifier = "direct-conversation-title"
        conversationStatus.font = .preferredFont(forTextStyle: .footnote)
        conversationStatus.adjustsFontForContentSizeCategory = true
        conversationStatus.numberOfLines = 0
        conversationStatus.accessibilityIdentifier = "direct-conversation-status"
        conversationInterruptStatus.accessibilityIdentifier = "direct-conversation-interrupt-status"
        conversationInterruptStatus.font = .preferredFont(forTextStyle: .footnote)
        conversationInterruptStatus.adjustsFontForContentSizeCategory = true
        conversationInterruptStatus.numberOfLines = 0
        let conversationHeight = conversationMessageViewport.heightAnchor.constraint(equalToConstant: 320)
        conversationHeight.priority = .defaultHigh
        conversationHeight.isActive = true
        conversationPromptText.accessibilityIdentifier = "direct-conversation-prompt-text"
        conversationPromptText.accessibilityLabel = "Prompt"
        conversationPromptEditText.accessibilityIdentifier = "direct-conversation-queue-edit-text"
        conversationPromptEditText.accessibilityLabel = "Edit queued prompt"
        for field in [conversationPromptText, conversationPromptEditText] {
            field.font = .preferredFont(forTextStyle: .body)
            field.adjustsFontForContentSizeCategory = true
            field.backgroundColor = .secondarySystemGroupedBackground
            field.layer.cornerRadius = 8
            field.smartDashesType = .no
            field.smartQuotesType = .no
            field.smartInsertDeleteType = .no
            field.delegate = self
            let height = field.heightAnchor.constraint(equalToConstant: 96)
            height.priority = .defaultHigh
            height.isActive = true
        }
        conversationPromptStatus.accessibilityIdentifier = "direct-conversation-prompt-status"
        conversationPromptStatus.font = .preferredFont(forTextStyle: .footnote)
        conversationPromptStatus.adjustsFontForContentSizeCategory = true
        conversationPromptStatus.numberOfLines = 0
        conversationQueue.axis = .vertical
        conversationQueue.spacing = 8
        conversationQueue.accessibilityIdentifier = "direct-conversation-queue"

        let content = UIStackView(arrangedSubviews: [
            folder, status, workspaceWarningStatus, collaboratorStatus, retryHistoryButton,
            openButton, trustButton, declineButton, cancelButton,
            reconnectButton, closeButton, savedWorkspacesButton,
            powerStatus, keepAwakeButton, turnOffKeepAwakeButton, notificationStatus, enableNotificationsButton,
            worktreeTitle, worktreeTable, attentionStatus,
            panelTitle, emptyPanels, panelTable, browserNote, relationTitle, relationTable, addRelationButton,
            relationEditor, relationEditStatus,
            terminalStatus, continueTerminalShellButton, resumeTerminalAgentButton, openConversationButton, terminalFindButton,
            terminalFindControls, terminalViewport,
            terminalHistoryControls, terminalCopyButton, terminalCopyStatus,
            terminalInputControls, closeTerminalButton, conversationControls,
        ])
        content.axis = .vertical
        content.spacing = 12
        content.translatesAutoresizingMaskIntoConstraints = false
        let scroll = UIScrollView()
        scroll.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(scroll)
        scroll.addSubview(content)
        NSLayoutConstraint.activate([
            scroll.topAnchor.constraint(equalTo: view.safeAreaLayoutGuide.topAnchor),
            scroll.bottomAnchor.constraint(equalTo: view.keyboardLayoutGuide.topAnchor),
            scroll.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            scroll.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            content.topAnchor.constraint(equalTo: scroll.contentLayoutGuide.topAnchor, constant: 24),
            content.bottomAnchor.constraint(equalTo: scroll.contentLayoutGuide.bottomAnchor, constant: -24),
            content.leadingAnchor.constraint(equalTo: scroll.contentLayoutGuide.leadingAnchor, constant: 24),
            content.trailingAnchor.constraint(equalTo: scroll.contentLayoutGuide.trailingAnchor, constant: -24),
            content.widthAnchor.constraint(equalTo: scroll.frameLayoutGuide.widthAnchor, constant: -48),
        ])
        render()
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        sceneIsActive = view.window?.windowScene?.activationState == .foregroundActive
        if hasAppeared {
            publishPresence()
            return
        }
        hasAppeared = true
        beginConnection(resuming: false)
    }

    func sceneWillResignActive() {
        guard !retired else { return }
        sceneIsActive = false
        publishPresence()
    }

    func sceneDidEnterBackground() {
        guard !retired else { return }
        sceneWillResignActive()
        sceneInBackground = true
        networkRecovery?.cancel()
        reconnectTask?.cancel()
        reconnectTask = nil
        reportTerminalVisibility()
        stopLiveUpdates()
    }

    func sceneDidBecomeActive() {
        guard !retired else { return }
        sceneIsActive = true
        publishPresence()
        guard sceneInBackground else { return }
        sceneInBackground = false
        reportTerminalVisibility()
        recheckLiveLink()
    }

    private func monitorNetwork() {
        guard !monitoringNetwork, let pathMonitor else { return }
        monitoringNetwork = true
        pathMonitor.pathUpdateHandler = { [weak self] path in
            let sample = DirectNetworkPath(path)
            Task { @MainActor [weak self] in self?.observeNetworkPath(sample) }
        }
        pathMonitor.start(queue: .main)
    }

    func observeNetworkPath(_ path: DirectNetworkPath) {
        guard committed, !retired, networkPath != path else { return }
        let previous = networkPath
        networkPath = path
        networkRecovery?.cancel()
        guard previous != nil, case .satisfied = path, !sceneInBackground else { return }
        let ticket = operation
        networkRecovery = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(250))
            guard !Task.isCancelled, let self, self.operation == ticket else { return }
            self.recheckLiveLink()
        }
    }

    private func recheckLiveLink() {
        guard committed, !retired, !sceneInBackground else { return }
        switch phase {
        case .disconnected:
            beginConnection(resuming: true)
        case .trusted, .untrusted:
            if liveUpdates == nil, let workspace, let link {
                observeLive(workspace, link: link, ticket: operation)
            }
            liveRecoveryDeadline = ContinuousClock.now.advanced(by: .seconds(30))
        default:
            break
        }
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        renderConversationLatest()
    }

    override func viewWillTransition(to size: CGSize, with coordinator: any UIViewControllerTransitionCoordinator) {
        super.viewWillTransition(to: size, with: coordinator)
        guard let conversation = terminalConversation, let anchor = conversationMessages.anchor() else { return }
        coordinator.animate(alongsideTransition: nil) { [weak self] _ in
            guard let self, self.terminalConversation?.view === conversation.view,
                  self.terminalConversation?.version == conversation.version else { return }
            self.conversationMessages.restore(anchor)
        }
    }

    private func button(
        _ title: String,
        id: String,
        prominent: Bool = false,
        action: @escaping (DirectWorkspaceController) -> Void
    ) -> UIButton {
        var configuration: UIButton.Configuration = prominent ? .filled() : .bordered()
        configuration.title = title
        let control = UIButton(configuration: configuration)
        control.accessibilityIdentifier = id
        control.heightAnchor.constraint(greaterThanOrEqualToConstant: 44).isActive = true
        control.addAction(UIAction { [weak self] _ in
            if let self {
                self.publishPresence(interacted: true)
                action(self)
            }
        }, for: .touchUpInside)
        return control
    }

    private func setPhase(_ phase: Phase) {
        let reviewChanged = (self.phase == .trusted) != (phase == .trusted)
        self.phase = phase
        if isViewLoaded {
            // Review reads agent edits only in a trusted workspace.
            if reviewChanged { panelTable.reloadData() }
            render()
        }
    }

    private func render() {
        status.accessibilityValue = phase.rawValue
        switch phase {
        case .idle:
            if retired {
                status.text = "This workspace is no longer available. Return to Welcome."
            } else if hasAppeared {
                status.text = "Open this workspace to connect to its runtime."
            } else {
                status.text = "Opening workspace…"
            }
        case .opening: status.text = "Opening workspace…"
        case .awaitingTrust:
            status.text = "Trust this workspace? A trusted workspace can run commands and start agents."
        case .deciding: status.text = "Saving trust decision…"
        case .trusted: status.text = "Workspace open"
        case .untrusted: status.text = "Workspace open without trust"
        case .reconnecting: status.text = "Reconnecting…"
        case .disconnected:
            if reconnectTask != nil {
                status.text = "Connection lost. Reconnecting automatically (attempt \(reconnectAttempt) of \(Self.reconnectDelays.count))…"
            } else {
                status.text = "Connection lost. Reconnect to resume this workspace."
            }
        case .failed: status.text = "Could not open the workspace. Try opening it again."
        case .pairingChanged: status.text = "The saved pairing changed or was removed. Refresh Saved Workspaces in Welcome."
        }
        let canRetryHistory = committed && historySaveFailed && phase != .pairingChanged
        if canRetryHistory {
            let message = historyRetryInFlight ? "Saving workspace history…" : "Couldn’t save workspace history."
            status.text = (status.text ?? "") + "\n" + message
        }
        retryHistoryButton.isHidden = !canRetryHistory
        retryHistoryButton.isEnabled = !historyRetryInFlight
        openButton.isHidden = !hasAppeared || retired || (phase != .idle && phase != .failed)
        trustButton.isHidden = phase != .awaitingTrust
        declineButton.isHidden = phase != .awaitingTrust
        cancelButton.isHidden = phase != .opening && phase != .awaitingTrust
        let canReconnect = phase == .trusted || phase == .untrusted || phase == .disconnected
        reconnectButton.isHidden = !canReconnect
        closeButton.isHidden = !canReconnect
        savedWorkspacesButton.isHidden = phase != .pairingChanged
        renderPower()
        renderPush()
        renderPanelList()
        renderTerminal()
    }

    private func refreshPush(_ workspace: WorkspaceControl, link: Link) {
        let state = workspace.pushState(attachment: link.attachment)
        if let state, state.known, !state.registered, !state.changing, !state.failed,
           pushRegistered !== link.attachment, case .ready(let target, let key)? = pushTokens?.state,
           workspace.registerPush(attachment: link.attachment, target: target, key: key) {
            pushRegistered = link.attachment
        }
        pushState = workspace.pushState(attachment: link.attachment)
        renderPush()
    }

    /// Apple's token, this runtime's registration and Cate Connect, which
    /// carries the pushes. Delivery itself needs a signed build and Cate
    /// Connect credentials.
    private func renderPush() {
        let open = committed && (phase == .trusted || phase == .untrusted)
        notificationStatus.isHidden = !open
        enableNotificationsButton.isHidden = true
        guard open else { return }
        var lines = ["Notifications"]
        var apple = "none"
        switch pushTokens?.state {
        case nil:
            lines.append("This build does not request push notifications.")
        case .notRequested?:
            lines.append("Notifications are off on this device.")
            enableNotificationsButton.isHidden = false
            apple = "off"
        case .requesting?:
            lines.append("Asking Apple for a push token…")
            apple = "requesting"
        case .unavailable(let reason)?:
            lines.append("Apple push is unavailable: \(reason)")
            apple = "unavailable"
        case .ready?:
            apple = "ready"
        }
        var runtime = "unknown"
        var connect = "unknown"
        if let state = pushState, state.known {
            runtime = state.changing ? "changing" : state.registered ? "registered" : "unregistered"
            if state.failed {
                runtime = "failed"
                lines.append("The runtime refused or did not answer the push registration.")
            } else if state.changing {
                lines.append("Registering this device with the runtime…")
            } else {
                lines.append(state.registered ? "This device is registered for agent notifications."
                    : "This device is not registered with the runtime.")
            }
            switch state.blocked {
            case .cateConnectOff?:
                connect = "off"
                lines.append("Cate Connect is off on the runtime, so pushes cannot reach this phone.")
            case .serviceUnavailable?:
                connect = "unavailable"
                lines.append("Cate Connect is unreachable or does not send pushes.")
            case nil:
                connect = "on"
                lines.append("Pushes go through Cate Connect.")
            }
        } else if pushState?.failed == true {
            runtime = "failed"
            lines.append("Could not read this device's push registration.")
        } else {
            lines.append("Checking this device's push registration…")
        }
        notificationStatus.text = lines.joined(separator: "\n")
        notificationStatus.accessibilityValue = "apple=\(apple) runtime=\(runtime) connect=\(connect)"
    }

    private func refreshAttention(_ workspace: WorkspaceControl, link: Link) {
        let attention = workspace.agentAttention(attachment: link.attachment)
        guard attention != agentAttention else { return }
        agentAttention = attention
        if isViewLoaded { panelTable.reloadData() }
        renderAttention()
    }

    /// Legacy mobile answered a permission in the agent's own terminal, one
    /// tap away: the waiting panels show here and open from the panel list.
    private func renderAttention() {
        let lines = agentAttention.map { attention -> String in
            let title = panelList?.rows.first { $0.id == attention.panel }.map { $0.title.isEmpty ? $0.id : $0.title }
                ?? attention.panel
            return attention.needsPermission ? "\(attention.agent) needs permission in \(title)."
                : "\(attention.agent) is waiting for your response in \(title)."
        }
        attentionStatus.text = lines.isEmpty ? nil : lines.joined(separator: "\n")
        attentionStatus.isHidden = lines.isEmpty || !committed
    }

    private func presentPanel(_ row: WorkspacePanelRow, attachment: WorkspaceAttachment?) -> Bool {
        guard committed, phase == .trusted || phase == .untrusted, let attachment, let workspace, let link,
              attachment === panelAttachment, attachment === link.attachment,
              visiblePanels.contains(row), panelViewer == nil else { return false }
        let title = row.title.isEmpty ? row.id : row.title
        let viewer: any WorkspacePanelViewer
        switch row.kind {
        case .editor: viewer = FilePanelViewController(title: title, panel: row.id)
        case .review where phase == .trusted: viewer = ReviewPanelViewController(title: title)
        default: return false
        }
        viewer.navigationItem.rightBarButtonItem = UIBarButtonItem(
            systemItem: .done, primaryAction: UIAction { [weak self] _ in self?.dismissPanelViewer() }
        )
        viewer.navigationItem.rightBarButtonItem?.accessibilityIdentifier = "direct-panel-viewer-done"
        panelViewer = viewer
        let navigation = UINavigationController(rootViewController: viewer)
        navigation.presentationController?.delegate = self
        present(navigation, animated: true)
        viewer.loadViewIfNeeded()
        viewer.refresh(workspace, attachment: link.attachment)
        reportTerminalVisibility()
        return true
    }

    private func dismissPanelViewer() {
        guard let viewer = panelViewer else { return }
        viewer.retire(workspace)
        panelViewer = nil
        if presentedViewController != nil { dismiss(animated: true) }
        reportTerminalVisibility()
    }

    /// The shown terminal is visible while the app is in the foreground and
    /// no panel covers it; the runtime may suspend a terminal no one sees.
    private func reportTerminalVisibility() {
        guard let workspace, let link, let terminal = selectedTerminal?.view else {
            reportedTerminalVisibility = nil
            return
        }
        let visible = !sceneInBackground && panelViewer == nil
        if let reported = reportedTerminalVisibility, reported.view === terminal, reported.visible == visible { return }
        if workspace.setTerminalVisible(attachment: link.attachment, view: terminal, visible: visible) {
            reportedTerminalVisibility = (terminal, visible)
        }
    }

    private func scheduleReconnect() {
        reconnectTask?.cancel()
        reconnectTask = nil
        guard committed, !retired, !sceneInBackground, phase == .disconnected,
              case .satisfied = networkPath, reconnectAttempt < Self.reconnectDelays.count else { return }
        let delay = Self.reconnectDelays[reconnectAttempt]
        reconnectAttempt += 1
        let ticket = operation
        reconnectTask = Task { [weak self] in
            try? await Task.sleep(for: delay)
            guard !Task.isCancelled, let self, self.operation == ticket else { return }
            self.reconnectTask = nil
            guard self.phase == .disconnected else { return }
            self.beginConnection(resuming: true)
        }
        render()
    }

    private func renderPower() {
        let visible = committed && phase == .trusted && power != nil
        powerStatus.isHidden = !visible
        guard visible, let power else {
            powerStatus.text = nil
            keepAwakeButton.isHidden = true
            turnOffKeepAwakeButton.isHidden = true
            return
        }
        let snapshot = power.confirmed
        let supported = snapshot?.supported == true
        var hasManualRequest = false
        var text = "Checking keep-awake status…"
        if let snapshot {
            if supported {
                switch snapshot.mode {
                case .off:
                    text = "Manual keep-awake is off."
                case .timed:
                    hasManualRequest = true
                    if let expiry = snapshot.expiresAtMs {
                        let end = Date(timeIntervalSince1970: Double(expiry) / 1_000)
                        text = "Keeping the runtime machine awake until \(end.formatted(date: .omitted, time: .shortened))."
                    } else {
                        text = "Keeping the runtime machine awake for a limited time."
                    }
                case .untilStopped:
                    hasManualRequest = true
                    text = "Keeping the runtime machine awake until the runtime stops."
                }
                if snapshot.automatic { text += "\nAutomatic keep-awake is active." }
            } else {
                text = "Keep-awake is unavailable on the runtime machine."
            }
        }
        if power.changing { text += "\nUpdating keep-awake…" }
        if power.changeFailed { text += "\nCouldn’t confirm the keep-awake change." }
        powerStatus.text = text
        keepAwakeButton.isHidden = !supported
        keepAwakeButton.isEnabled = supported && !power.changing
        turnOffKeepAwakeButton.isHidden = !supported || !hasManualRequest
        turnOffKeepAwakeButton.isEnabled = supported && !power.changing
    }

    private func refreshPower(_ workspace: WorkspaceControl, link: Link) {
        let snapshot = workspace.powerState(attachment: link.attachment)
        guard power != snapshot else { return }
        power = snapshot
        renderPower()
    }

    private func setWorkspaceWarnings(_ warnings: [WorkspaceStorageWarning]) {
        let message = warnings.map { warning in
            switch warning {
            case .documentQuarantined:
                return "Cate preserved the unreadable workspace document for recovery."
            case .documentChangedOutsideCate:
                return "The workspace document changed outside Cate."
            case .documentWriteFailed:
                return "Cate could not write the workspace document."
            case .documentSaveUnverified:
                return "Cate could not verify that the workspace document was saved."
            case .settingsQuarantined:
                return "Cate preserved the unreadable workspace settings. Cate API access stays off until the settings file is valid again."
            }
        }.joined(separator: "\n")
        let text = message.isEmpty ? nil : message
        guard workspaceWarningStatus.text != text else { return }
        workspaceWarningStatus.text = text
        workspaceWarningStatus.isHidden = text == nil
    }

    private func publishPresence(interacted: Bool = false) {
        guard committed, !retired, let workspace, let link,
              phase == .trusted || phase == .untrusted else { return }
        _ = workspace.publishPresence(
            attachment: link.attachment, foreground: sceneIsActive,
            terminalFocused: terminalText.isFirstResponder, interacted: interacted
        )
    }

    private func setCollaborators(_ collaborators: [WorkspaceCollaborator]) {
        let text = collaborators.isEmpty ? nil : (["Collaborators"] + collaborators.map { collaborator in
            collaborator.attentive ? collaborator.name : "\(collaborator.name) (away)"
        }).joined(separator: "\n")
        guard collaboratorStatus.text != text else { return }
        collaboratorStatus.text = text
        collaboratorStatus.isHidden = text == nil
    }

    private func changeKeepAwake(_ mode: WorkspaceKeepAwake) {
        guard committed, phase == .trusted, let workspace, let link, let snapshot = power?.confirmed else { return }
        _ = workspace.changeKeepAwake(
            attachment: link.attachment, epoch: snapshot.epoch, revision: snapshot.revision, mode: mode
        )
        refreshPower(workspace, link: link)
    }

    private func renderPanelList() {
        let showWorktrees = committed && !worktrees.isEmpty
        worktreeTitle.isHidden = !showWorktrees
        worktreeTable.isHidden = !showWorktrees
        worktreeTable.allowsSelection = showWorktrees && (phase == .trusted || phase == .untrusted)
        worktreeHeight.constant = CGFloat(min(worktrees.count + 1, 3)) * UIFontMetrics.default.scaledValue(for: 58)
        let showPanels = committed && panelList != nil
        let count = visiblePanels.count
        panelTitle.isHidden = !showPanels
        emptyPanels.isHidden = !showPanels || count > 0
        emptyPanels.text = selectedWorktree == nil ? "No panels in this workspace." : "No panels in this worktree."
        panelTable.isHidden = !showPanels || count == 0
        panelTable.allowsSelection = committed && (phase == .trusted || phase == .untrusted)
        panelHeight.constant = CGFloat(min(count, 4)) * UIFontMetrics.default.scaledValue(for: 58)
        browserNote.isHidden = !showPanels || !visiblePanels.contains { $0.kind == .browser }
        let showRelations = committed && !relations.isEmpty
        let canAddRelation = showPanels && panelAttachment != nil && (panelList?.rows.count ?? 0) > 1
            && (phase == .trusted || phase == .untrusted)
        relationTitle.isHidden = !showRelations && !canAddRelation
        addRelationButton.isHidden = !canAddRelation
        relationTable.isHidden = !showRelations
        relationTable.allowsSelection = showRelations && (phase == .trusted || phase == .untrusted)
        relationHeight.constant = CGFloat(min(relations.count, 3)) * UIFontMetrics.default.scaledValue(for: 58)
    }

    private var worktrees: [WorkspaceWorktreeRow] {
        panelAttachment == nil ? [] : panelList?.worktrees ?? []
    }

    private var visiblePanels: [WorkspacePanelRow] {
        let rows = panelList?.rows ?? []
        guard let selectedWorktree else { return rows }
        return rows.filter { $0.worktree == selectedWorktree }
    }

    private var relations: [WorkspaceRelationRow] {
        panelAttachment == nil ? [] : panelList?.relations ?? []
    }

    private func worktreeName(_ row: WorkspaceWorktreeRow) -> String {
        if let label = row.label, !label.isEmpty { return label }
        let windowsPath = !row.path.hasPrefix("/")
        return row.path.split { $0 == "/" || (windowsPath && $0 == "\\") }.last.map { String($0) } ?? row.id
    }

    func tableView(_ tableView: UITableView, numberOfRowsInSection section: Int) -> Int {
        if tableView === worktreeTable { return worktrees.isEmpty ? 0 : worktrees.count + 1 }
        if tableView === relationTable { return relations.count }
        return visiblePanels.count
    }

    func tableView(_ tableView: UITableView, cellForRowAt indexPath: IndexPath) -> UITableViewCell {
        if tableView === worktreeTable { return worktreeCell(at: indexPath) }
        if tableView === relationTable { return relationCell(at: indexPath) }
        let cell = tableView.dequeueReusableCell(withIdentifier: "Panel", for: indexPath) as! WorkspaceRowCell
        let row = visiblePanels[indexPath.row]
        let kind: String
        switch row.kind {
        case .terminal: kind = "Terminal"
        case .editor: kind = "Editor"
        case .browser: kind = "Browser"
        case .review: kind = "Review"
        case .canvas: kind = "Canvas"
        case .surface: kind = "Surface"
        }
        var content = cell.defaultContentConfiguration()
        content.text = row.title.isEmpty ? row.id : row.title
        let worktree = worktrees.first { $0.id == row.worktree }
        content.secondaryText = worktree.map { "\(kind) · \(worktreeName($0))" } ?? kind
        if let attention = agentAttention.first(where: { $0.panel == row.id }) {
            content.secondaryText = (content.secondaryText ?? kind)
                + (attention.needsPermission ? " · Needs permission" : " · Waiting for you")
        }
        cell.contentConfiguration = content
        cell.isAccessibilityElement = true
        cell.accessibilityIdentifier = "direct-panel-\(row.id)"
        cell.accessibilityLabel = "\(content.text ?? row.id), \(content.secondaryText ?? kind)"
        let opens = row.kind == .terminal || row.kind == .editor || (row.kind == .review && phase == .trusted)
        cell.selectionStyle = opens ? .default : .none
        cell.accessoryType = opens ? .disclosureIndicator : .none
        if row.kind == .terminal {
            cell.accessibilityTraits.insert(.button)
            cell.activateRow = { [weak self, attachment = panelAttachment] in
                self?.selectTerminal(row, attachment: attachment) ?? false
            }
        } else if opens {
            cell.accessibilityTraits.insert(.button)
            cell.activateRow = { [weak self, attachment = panelAttachment] in
                self?.presentPanel(row, attachment: attachment) ?? false
            }
        } else {
            cell.accessibilityTraits.remove(.button)
            cell.activateRow = nil
        }
        return cell
    }

    private func worktreeCell(at indexPath: IndexPath) -> WorkspaceRowCell {
        let cell = worktreeTable.dequeueReusableCell(withIdentifier: "Worktree", for: indexPath) as! WorkspaceRowCell
        let row = indexPath.row == 0 ? nil : worktrees[indexPath.row - 1]
        var content = cell.defaultContentConfiguration()
        content.text = row.map(worktreeName) ?? "All Panels"
        if let row {
            let status: String
            switch row.status {
            case .creating: status = "Creating"
            case .ready: status = "Ready"
            case .removing: status = "Removing"
            }
            let pullRequest = row.prNumber.map { " · PR #\($0)" } ?? ""
            content.secondaryText = "\(status)\(pullRequest) · \(row.path)"
        }
        let selected = selectedWorktree == row?.id
        cell.contentConfiguration = content
        cell.isAccessibilityElement = true
        cell.accessibilityIdentifier = row.map { "direct-worktree-\($0.id)" } ?? "direct-worktree-all-panels"
        cell.accessibilityLabel = [content.text, content.secondaryText].compactMap { $0 }.joined(separator: ", ")
        cell.accessibilityTraits = selected ? [.button, .selected] : [.button]
        cell.accessoryType = selected ? .checkmark : .none
        cell.activateRow = { [weak self, attachment = panelAttachment] in
            self?.selectWorktree(row, attachment: attachment) ?? false
        }
        return cell
    }

    private func relationCell(at indexPath: IndexPath) -> WorkspaceRowCell {
        let cell = relationTable.dequeueReusableCell(withIdentifier: "Relation", for: indexPath) as! WorkspaceRowCell
        let relation = relations[indexPath.row]
        let kind = Self.relationKindName(relation.kind)
        let description = relation.label.flatMap { $0.isEmpty ? nil : "\(kind) · \($0)" } ?? kind
        var content = cell.defaultContentConfiguration()
        content.text = "\(relation.fromPanel) → \(relation.toPanel)"
        content.secondaryText = description
        let canFollow = containsTerminal(relation.toPanel)
        cell.contentConfiguration = content
        cell.isAccessibilityElement = true
        cell.accessibilityIdentifier = "direct-relation-\(relation.id)"
        cell.accessibilityLabel = "\(relation.fromPanel) to \(relation.toPanel), \(description)"
        cell.accessibilityTraits = canFollow ? [.button] : [.staticText]
        cell.selectionStyle = canFollow ? .default : .none
        cell.accessoryType = canFollow ? .disclosureIndicator : .none
        cell.activateRow = canFollow ? { [weak self, attachment = panelAttachment] in
            self?.followRelation(relation, attachment: attachment) ?? false
        } : nil
        let edit: () -> Bool = { [weak self, attachment = panelAttachment, version = panelList?.version] in
            guard let self, let attachment, let version else { return false }
            return beginRelationEdit(relation, attachment: attachment, version: version)
        }
        let remove: () -> Bool = { [weak self, attachment = panelAttachment, version = panelList?.version] in
            guard let self, committed, phase == .trusted || phase == .untrusted,
                  let attachment, attachment === panelAttachment, attachment === link?.attachment,
                  let version, let workspace,
                  workspace.removeRelation(attachment: attachment, version: version, observed: relation)
            else { return false }
            publishPresence(interacted: true)
            return true
        }
        cell.editRelation = edit
        cell.removeRelation = remove
        cell.accessibilityCustomActions = [
            UIAccessibilityCustomAction(name: "Edit Relation") { _ in edit() },
            UIAccessibilityCustomAction(name: "Remove Relation") { _ in remove() },
        ]
        return cell
    }

    func tableView(_ tableView: UITableView, trailingSwipeActionsConfigurationForRowAt indexPath: IndexPath)
        -> UISwipeActionsConfiguration? {
        guard tableView === relationTable, let cell = tableView.cellForRow(at: indexPath) as? WorkspaceRowCell,
              let edit = cell.editRelation, let remove = cell.removeRelation else { return nil }
        let editAction = UIContextualAction(style: .normal, title: "Edit Relation") { _, _, completion in
            completion(edit())
        }
        let removeAction = UIContextualAction(style: .destructive, title: "Remove Relation") { _, _, completion in
            completion(remove())
        }
        let actions = UISwipeActionsConfiguration(actions: [editAction, removeAction])
        actions.performsFirstActionWithFullSwipe = false
        return actions
    }

    private static func relationKindName(_ kind: WorkspaceRelationKind) -> String {
        switch kind {
        case .use: "Use"
        case .context: "Context"
        case .verify: "Verify"
        case .trigger: "Trigger"
        }
    }

    private func beginRelationEdit(
        _ relation: WorkspaceRelationRow, attachment: WorkspaceAttachment, version: WorkspacePanelVersion
    ) -> Bool {
        guard committed, phase == .trusted || phase == .untrusted,
              attachment === panelAttachment, attachment === link?.attachment,
              version.epoch == panelList?.version.epoch, version.sequence == panelList?.version.sequence,
              relations.contains(relation) else { return false }
        showRelationEditor(relation, attachment: attachment, version: version, panels: [])
        return true
    }

    private func beginRelationCreate() {
        guard committed, phase == .trusted || phase == .untrusted,
              let attachment = panelAttachment, attachment === link?.attachment,
              let panelList, panelList.rows.count > 1 else { return }
        showRelationEditor(nil, attachment: attachment, version: panelList.version, panels: panelList.rows)
    }

    private func showRelationEditor(
        _ relation: WorkspaceRelationRow?, attachment: WorkspaceAttachment, version: WorkspacePanelVersion,
        panels: [WorkspacePanelRow]
    ) {
        clearRelationEditor()
        let editor = UIStackView()
        editor.axis = .vertical
        editor.spacing = 8
        let title = UILabel()
        title.text = relation.map { "Edit \($0.fromPanel) → \($0.toPanel)" } ?? "New Relation"
        title.font = .preferredFont(forTextStyle: .headline)
        title.adjustsFontForContentSizeCategory = true
        title.numberOfLines = 0
        title.accessibilityTraits.insert(.header)
        editor.addArrangedSubview(title)
        let from = relation == nil
            ? RelationEndpointPicker(panels: panels, label: "From panel", id: "direct-relation-from") : nil
        let to = relation == nil
            ? RelationEndpointPicker(panels: panels, label: "To panel", id: "direct-relation-to") : nil
        if let from, let to {
            for (caption, picker) in [("From panel", from), ("To panel", to)] {
                let heading = UILabel()
                heading.text = caption
                heading.font = .preferredFont(forTextStyle: .subheadline)
                heading.adjustsFontForContentSizeCategory = true
                heading.isAccessibilityElement = false
                editor.addArrangedSubview(heading)
                editor.addArrangedSubview(picker)
                picker.heightAnchor.constraint(equalToConstant: 96).isActive = true
            }
        }
        let kinds: [WorkspaceRelationKind] = [.use, .context, .verify, .trigger]
        let kind = UISegmentedControl(items: kinds.map(Self.relationKindName))
        kind.selectedSegmentIndex = kinds.firstIndex(of: relation?.kind ?? .use) ?? UISegmentedControl.noSegment
        kind.accessibilityIdentifier = "direct-relation-edit-kind"
        kind.accessibilityLabel = "Relation kind"
        let label = UITextField()
        label.text = relation?.label
        label.font = .preferredFont(forTextStyle: .body)
        label.adjustsFontForContentSizeCategory = true
        label.borderStyle = .roundedRect
        label.placeholder = "Label (optional)"
        label.accessibilityLabel = "Relation label"
        label.accessibilityIdentifier = "direct-relation-edit-label"
        let save = button(
            relation == nil ? "Create Relation" : "Save Relation", id: "direct-relation-edit-save", prominent: true
        ) { [weak editor] owner in
            guard let editor, editor.superview === owner.relationEditor,
                  let workspace = owner.workspace, attachment === owner.panelAttachment,
                  attachment === owner.link?.attachment, kinds.indices.contains(kind.selectedSegmentIndex)
            else { return }
            let selectedKind = kinds[kind.selectedSegmentIndex]
            let text = label.text ?? ""
            let accepted: Bool
            if let relation {
                accepted = workspace.editRelation(
                    attachment: attachment, version: version, observed: relation, kind: selectedKind, label: text
                )
            } else {
                guard let source = from?.panel, let destination = to?.panel, source != destination else {
                    owner.relationEditStatus.text = "Choose two different panels."
                    owner.relationEditStatus.isHidden = false
                    return
                }
                accepted = workspace.createRelation(
                    attachment: attachment, version: version,
                    proposed: WorkspaceRelationRow(
                        id: UUID().uuidString.lowercased(), fromPanel: source, toPanel: destination,
                        kind: selectedKind, label: text.isEmpty ? nil : text
                    )
                )
            }
            guard accepted else {
                let changed = version.epoch != owner.panelList?.version.epoch
                    || version.sequence != owner.panelList?.version.sequence
                owner.relationEditStatus.text = changed
                    ? (relation == nil ? "The workspace changed. Reopen the form to create a relation."
                        : "The workspace changed. Reopen the relation before editing.")
                    : (relation == nil ? "Couldn’t create the relation." : "Couldn’t save the relation.")
                owner.relationEditStatus.isHidden = false
                return
            }
            owner.clearRelationEditor()
        }
        let cancel = button("Cancel", id: "direct-relation-edit-cancel") { [weak editor] owner in
            guard let editor, editor.superview === owner.relationEditor else { return }
            owner.clearRelationEditor()
        }
        for control in [kind, label, save, cancel] as [UIView] {
            editor.addArrangedSubview(control)
        }
        relationEditor.addArrangedSubview(editor)
        relationEditor.isHidden = false
        publishPresence(interacted: true)
    }

    private func clearRelationEditor() {
        for editor in relationEditor.arrangedSubviews {
            editor.endEditing(true)
            editor.removeFromSuperview()
        }
        relationEditor.isHidden = true
        relationEditStatus.isHidden = true
        relationEditStatus.text = nil
    }

    func tableView(_ tableView: UITableView, willSelectRowAt indexPath: IndexPath) -> IndexPath? {
        if tableView === worktreeTable { return indexPath }
        if tableView === relationTable {
            return (tableView.cellForRow(at: indexPath) as? WorkspaceRowCell)?.activateRow != nil ? indexPath : nil
        }
        let rows = visiblePanels
        guard rows.indices.contains(indexPath.row),
              [.terminal, .editor].contains(rows[indexPath.row].kind)
                || (rows[indexPath.row].kind == .review && phase == .trusted) else { return nil }
        return indexPath
    }

    private func followRelation(_ relation: WorkspaceRelationRow, attachment: WorkspaceAttachment?) -> Bool {
        let displayed = selectedTerminal.flatMap { $0.panel == relation.toPanel ? $0.view : nil }
        guard committed, phase == .trusted || phase == .untrusted, let attachment, let workspace, let link,
              attachment === panelAttachment, attachment === link.attachment,
              relations.contains(relation), containsTerminal(relation.toPanel),
              let terminal = try? workspace.selectRelationTerminal(
                attachment: attachment, observed: relation, worktree: selectedWorktree, displayed: displayed
              ) else {
            return false
        }
        if displayed != nil { return true }
        retireTerminal()
        return presentTerminal(terminal, panel: relation.toPanel, workspace: workspace, link: link)
    }

    func tableView(_ tableView: UITableView, didSelectRowAt indexPath: IndexPath) {
        let cell = tableView.cellForRow(at: indexPath) as? WorkspaceRowCell
        tableView.deselectRow(at: indexPath, animated: true)
        _ = cell?.activateRow?()
    }

    func presentationControllerDidDismiss(_ presentationController: UIPresentationController) {
        panelViewer?.retire(workspace)
        panelViewer = nil
        reportTerminalVisibility()
    }

    func scrollViewDidScroll(_ scrollView: UIScrollView) {
        if scrollView === conversationMessages { renderConversationLatest() }
    }

    private func selectWorktree(_ row: WorkspaceWorktreeRow?, attachment: WorkspaceAttachment?) -> Bool {
        guard committed, phase == .trusted || phase == .untrusted, let attachment,
              attachment === panelAttachment, attachment === link?.attachment,
              row.map({ worktrees.contains($0) }) ?? true else { return false }
        guard selectedWorktree != row?.id else { return true }
        selectedWorktree = row?.id
        refreshPanelLists()
        publishPresence(interacted: true)
        return true
    }

    private func setPanelList(_ snapshot: WorkspacePanelList?, attachment: WorkspaceAttachment? = nil) {
        if panelAttachment !== attachment { clearRelationEditor() }
        let changed = panelList?.rows != snapshot?.rows || panelList?.worktrees != snapshot?.worktrees
            || panelList?.relations != snapshot?.relations
            || panelAttachment !== attachment
        let revisionChanged = panelList?.version.sequence != snapshot?.version.sequence
            || panelList?.version.epoch != snapshot?.version.epoch
        panelList = snapshot
        panelAttachment = attachment
        if let selectedWorktree, !worktrees.contains(where: { $0.id == selectedWorktree }) {
            self.selectedWorktree = nil
        }
        if changed { refreshPanelLists() }
        else if revisionChanged, isViewLoaded, !relations.isEmpty { relationTable.reloadData() }
    }

    private func refreshPanelLists() {
        if let selectedTerminal, !containsTerminal(selectedTerminal.panel) {
            retireTerminal()
        }
        if isViewLoaded {
            worktreeTable.reloadData()
            panelTable.reloadData()
            relationTable.reloadData()
            renderPanelList()
        }
    }

    private func refreshPanels(_ workspace: WorkspaceControl, link: Link) {
        let after = panelAttachment === link.attachment ? panelList?.version : nil
        if let snapshot = workspace.confirmedPanels(attachment: link.attachment, after: after) {
            setPanelList(snapshot, attachment: link.attachment)
        }
    }

    private func containsTerminal(_ panel: String) -> Bool {
        visiblePanels.contains { $0.id == panel && $0.kind == .terminal }
    }

    private func selectTerminal(_ row: WorkspacePanelRow, attachment: WorkspaceAttachment?) -> Bool {
        guard committed, phase == .trusted || phase == .untrusted, row.kind == .terminal,
              let attachment, let workspace, let link,
              attachment === panelAttachment, attachment === link.attachment,
              visiblePanels.contains(row) else { return false }
        let panel = row.id
        if selectedTerminal?.panel == panel { return true }
        retireTerminal()
        guard let terminal = try? workspace.selectTerminal(attachment: link.attachment, panel: panel) else {
            return false
        }
        return presentTerminal(terminal, panel: panel, workspace: workspace, link: link)
    }

    private func presentTerminal(
        _ terminal: WorkspaceTerminalView, panel: String, workspace: WorkspaceControl, link: Link
    ) -> Bool {
        selectedTerminal = SelectedTerminal(panel: panel, view: terminal, version: nil)
        terminalStatus.text = "Waiting for terminal output…"
        publishPresence(interacted: true)
        refreshTerminal(workspace, link: link)
        reportTerminalVisibility()
        return selectedTerminal != nil
    }

    private func refreshTerminal(_ workspace: WorkspaceControl, link: Link) {
        guard var terminal = selectedTerminal else { return }
        if terminalConversation != nil {
            refreshConversation(workspace, link: link)
            return
        }
        guard let snapshot = workspace.terminalSnapshot(
            attachment: link.attachment, view: terminal.view, after: terminal.version
        ) else {
            retireTerminal()
            return
        }
        if let frame = snapshot.frame {
            terminalViewport.present(frame.rows.joined(separator: "\n"))
            terminal.version = frame.version
        } else if !snapshot.historyPending && snapshot.state != .live && snapshot.state != .ended {
            terminalViewport.present("")
            terminal.version = nil
        }
        terminal.canInput = snapshot.canInput
        terminal.inputError = snapshot.inputError
        terminal.historyPending = snapshot.historyPending
        terminal.canScrollOlder = snapshot.canScrollOlder
        terminal.canScrollNewer = snapshot.canScrollNewer
        terminal.canReturnLive = snapshot.canReturnLive
        terminal.canCopy = snapshot.canCopy
        terminal.canFind = snapshot.canFind
        terminal.findState = snapshot.findState
        terminal.canOpenConversation = snapshot.canOpenConversation
        terminal.canContinueShell = snapshot.canContinueShell
        terminal.shellContinuationState = snapshot.shellContinuationState
        terminal.canResumeAgent = snapshot.canResumeAgent
        terminal.resumeState = snapshot.resumeState
        let highlight = snapshot.findHighlight.flatMap {
            terminalFindOpen && $0.version == terminal.version && !snapshot.historyPending ? $0 : nil
        }
        if snapshot.frame != nil || terminal.findHighlight != highlight {
            renderTerminalFindHighlight(highlight)
            terminal.findHighlight = highlight
        }
        if let observed = terminal.copying {
            if observed != terminal.version || terminal.historyPending {
                terminal.copying = nil
                terminal.copyStatus = "The terminal output changed. Copy it again."
            } else if let result = workspace.takeTerminalCopy(
                attachment: link.attachment, view: terminal.view, observed: observed
            ) {
                terminal.copying = nil
                switch result {
                case .copied(let text):
                    writeTerminalOutput(text)
                    terminal.copyStatus = "Copied visible output."
                case .unavailable:
                    terminal.copyStatus = "Could not copy the terminal output."
                }
            }
        }
        selectedTerminal = terminal
        if let shell = terminal.shellContinuationState {
            switch shell {
            case .pending: terminalStatus.text = "Starting shell…"
            case .rejected: terminalStatus.text = "The runtime could not start the shell."
            case .unknown: terminalStatus.text = "Could not confirm whether the shell started."
            }
        } else if let resume = terminal.resumeState {
            switch resume {
            case .pending: terminalStatus.text = "Resuming agent…"
            case .rejected: terminalStatus.text = "The runtime could not resume the agent."
            case .unknown: terminalStatus.text = "Could not confirm whether the agent resumed."
            }
        } else if terminal.historyPending {
            terminalStatus.text = "Changing terminal view…"
        } else {
            let historical = (terminal.version?.viewport ?? 0) > 0
            switch snapshot.state {
            case .loading: terminalStatus.text = "Waiting for terminal output…"
            case .unavailable: terminalStatus.text = "This terminal has no available output."
            case .live: terminalStatus.text = historical ? "Terminal history" : "Terminal · \(terminal.panel)"
            case .ended: terminalStatus.text = historical ? "Terminal history · Exited" : "Terminal exited"
            case .failed: terminalStatus.text = "Could not read the terminal output."
            }
        }
        renderTerminal()
    }

    private func renderTerminal() {
        let hidden = selectedTerminal == nil || terminalConversation != nil
        terminalStatus.isHidden = hidden
        let canContinue = !hidden && phase == .trusted && selectedTerminal?.canContinueShell == true
            && selectedTerminal?.shellContinuationState != .pending
        continueTerminalShellButton.configuration?.title = selectedTerminal?.shellContinuationState == .unknown
            ? "Retry Shell Continuation" : "Continue in Shell"
        continueTerminalShellButton.isEnabled = canContinue
        continueTerminalShellButton.isHidden = hidden || (!canContinue && selectedTerminal?.shellContinuationState != .pending)
        let canResume = !hidden && phase == .trusted && selectedTerminal?.canResumeAgent == true
            && selectedTerminal?.resumeState != .pending
        resumeTerminalAgentButton.isEnabled = canResume
        resumeTerminalAgentButton.isHidden = hidden || (!canResume && selectedTerminal?.resumeState != .pending)
        openConversationButton.isHidden = hidden || phase != .trusted
        openConversationButton.isEnabled = !hidden && selectedTerminal?.canOpenConversation == true
        terminalViewport.isHidden = hidden
        terminalHistoryControls.isHidden = hidden
        terminalCopyButton.isHidden = hidden
        terminalInputControls.isHidden = hidden
        closeTerminalButton.isHidden = hidden
        let canMoveHistory = selectedTerminal?.historyPending == false
        terminalOlderButton.isEnabled = canMoveHistory && selectedTerminal?.canScrollOlder == true
        terminalNewerButton.isEnabled = canMoveHistory && selectedTerminal?.canScrollNewer == true
        terminalLiveButton.isEnabled = canMoveHistory && selectedTerminal?.canReturnLive == true
        terminalCopyButton.isEnabled = canMoveHistory
            && selectedTerminal?.canCopy == true && selectedTerminal?.copying == nil
        terminalCopyStatus.text = selectedTerminal?.copying != nil
            ? "Copying visible output…" : selectedTerminal?.copyStatus
        terminalCopyStatus.isHidden = terminalCopyStatus.text == nil
        renderTerminalFind()
        let canInput = !hidden && phase == .trusted
            && selectedTerminal?.isLiveViewport == true && selectedTerminal?.canInput == true
        if !canInput && terminalText.isFirstResponder { terminalText.resignFirstResponder() }
        if terminalText.isEnabled != canInput { terminalText.isEnabled = canInput }
        let committedText = terminalText.markedTextRange == nil
        if let pending = terminalPaste,
           !canPasteToTerminal || selectedTerminal?.version != pending.version {
            cancelTerminalPaste()
        }
        terminalPasteControl.isEnabled = canPasteToTerminal && terminalPaste == nil
        sendTerminalTextButton.isEnabled = canInput && committedText && !(terminalText.text ?? "").isEmpty
        terminalEnterButton.isEnabled = canInput && committedText
        terminalTabButton.isEnabled = canInput && committedText
        terminalEscapeButton.isEnabled = canInput && committedText
        terminalKeysButton.isEnabled = canInput && committedText
        if !terminalKeysButton.isEnabled { terminalKeysExpanded = false }
        terminalKeysButton.accessibilityValue = terminalKeysExpanded ? "Expanded" : "Collapsed"
        terminalKeypad.isHidden = !terminalKeysExpanded
        terminalInputStatus.text = selectedTerminal?.inputError
            ?? (terminalInputRejected ? "The terminal did not accept the input. Try again." : nil)
        terminalInputStatus.isHidden = terminalInputStatus.text == nil
        conversationControls.isHidden = terminalConversation == nil
        renderConversationLatest()
        olderConversationButton.isHidden = terminalConversation?.canLoadOlder != true
            && terminalConversation?.loadingOlder != true
        olderConversationButton.isEnabled = terminalConversation?.canLoadOlder == true
            && terminalConversation?.loadingOlder != true
        retryConversationButton.isHidden = terminalConversation?.failed != true
        let interruptPending = terminalConversation?.interruptPhase == .pending
        let canInterrupt = phase == .trusted && terminalConversation?.canInterrupt == true && !interruptPending
        interruptConversationButton.isEnabled = canInterrupt
        interruptConversationButton.isHidden = !canInterrupt && !interruptPending
        switch terminalConversation?.interruptPhase {
        case .pending: conversationInterruptStatus.text = "Requesting interrupt…"
        case .accepted: conversationInterruptStatus.text = "Interrupt requested."
        case .rejected: conversationInterruptStatus.text = "Could not request the interrupt."
        case .unknown: conversationInterruptStatus.text = "Could not confirm whether the interrupt was requested."
        case nil: conversationInterruptStatus.text = nil
        }
        conversationInterruptStatus.isHidden = conversationInterruptStatus.text == nil
        renderConversationPrompt()
    }

    private func renderConversationLatest() {
        latestConversationButton.isHidden = terminalConversation == nil || !conversationMessages.canJumpToLatest
    }

    private func continueTerminalShell() {
        guard phase == .trusted, terminalConversation == nil, var terminal = selectedTerminal,
              terminal.canContinueShell, terminal.shellContinuationState != .pending,
              terminal.isLiveViewport, let observed = terminal.version, let workspace, let link else { return }
        if workspace.continueTerminalShell(attachment: link.attachment, view: terminal.view, observed: observed) {
            terminal.shellContinuationState = .pending
            terminalStatus.text = "Starting shell…"
        } else {
            terminal.shellContinuationState = .rejected
            terminalStatus.text = "Could not request a shell."
        }
        selectedTerminal = terminal
        renderTerminal()
    }

    private func resumeTerminalAgent() {
        guard phase == .trusted, terminalConversation == nil, var terminal = selectedTerminal,
              terminal.canResumeAgent, terminal.resumeState != .pending,
              let observed = terminal.version, let workspace, let link else { return }
        if workspace.resumeTerminalAgent(attachment: link.attachment, view: terminal.view, observed: observed) {
            terminal.resumeState = .pending
            terminalStatus.text = "Resuming agent…"
        } else {
            terminal.resumeState = .rejected
            terminalStatus.text = "Could not request agent resume."
        }
        selectedTerminal = terminal
        renderTerminal()
    }

    private func openTerminalConversation() {
        guard terminalConversation == nil, phase == .trusted,
              let terminal = selectedTerminal, terminal.canOpenConversation, let workspace, let link,
              let conversation = workspace.openTerminalConversation(attachment: link.attachment, view: terminal.view)
        else { return }
        cancelTerminalPaste()
        resetTerminalFind()
        selectedTerminal?.version = nil
        selectedTerminal?.copying = nil
        selectedTerminal?.copyStatus = nil
        terminalViewport.present("")
        terminalConversation = TerminalConversation(view: conversation)
        conversationTitle.text = "Conversation"
        conversationStatus.text = "Loading conversation…"
        renderTerminal()
        refreshConversation(workspace, link: link)
    }

    private func refreshConversation(_ workspace: WorkspaceControl, link: Link) {
        guard var conversation = terminalConversation else { return }
        guard let snapshot = workspace.terminalConversationSnapshot(
            attachment: link.attachment, conversation: conversation.view, after: conversation.version
        ) else {
            retireTerminal()
            return
        }
        if conversation.generation != nil && conversation.generation != snapshot.generation {
            clearConversationPrompt()
            conversation.interruptId = nil
            conversation.interruptPhase = nil
        }
        if let messages = snapshot.messages {
            let generationChanged = conversation.generation != snapshot.generation
            let prepended = generationChanged ? 0 : max(0, Int(snapshot.olderMessageCount) - Int(conversation.olderMessageCount))
            conversationMessages.apply(messages, prepended: prepended, reset: generationChanged)
        }
        conversation.version = snapshot.version
        conversation.generation = snapshot.generation
        conversation.olderMessageCount = snapshot.olderMessageCount
        conversation.canLoadOlder = snapshot.canLoadOlder
        conversation.loadingOlder = snapshot.loadingOlder
        conversation.failed = snapshot.state == .failed
        conversation.canInterrupt = snapshot.canInterrupt
        if let interrupt = snapshot.interrupt, interrupt.id == conversation.interruptId {
            conversation.interruptPhase = interrupt.phase
        }
        terminalConversation = conversation
        conversationTitle.text = snapshot.title ?? "Conversation"
        switch snapshot.state {
        case .loading: conversationStatus.text = "Loading conversation…"
        case .ready:
            if snapshot.loadingOlder {
                conversationStatus.text = "Loading older messages…"
            } else if snapshot.historyLimitReached {
                conversationStatus.text = "Conversation history display limit reached."
            } else {
                conversationStatus.text = conversationMessages.messages.isEmpty ? "No conversation messages yet." : nil
            }
        case .unavailable: conversationStatus.text = "No agent conversation is available for this terminal."
        case .failed: conversationStatus.text = "Could not load the conversation."
        }
        conversationStatus.isHidden = conversationStatus.text == nil
        refreshConversationPrompt(workspace, link: link, conversation: conversation)
        renderTerminal()
    }

    private func interruptConversation() {
        guard phase == .trusted, var conversation = terminalConversation, conversation.canInterrupt,
              conversation.interruptPhase != .pending, let generation = conversation.generation,
              let version = conversation.version, let workspace, let link else { return }
        conversation.interruptId = workspace.interruptTerminalConversation(
            attachment: link.attachment, conversation: conversation.view,
            observedGeneration: generation, observedVersion: version
        )
        conversation.interruptPhase = conversation.interruptId == nil ? .rejected : .pending
        terminalConversation = conversation
        renderTerminal()
    }

    private func refreshConversationPrompt(
        _ workspace: WorkspaceControl, link: Link, conversation: TerminalConversation
    ) {
        conversationPrompt = workspace.terminalConversationPromptSnapshot(
            attachment: link.attachment, conversation: conversation.view
        )
        guard let pending = conversationPromptSubmission, pending.generation == conversation.generation,
              let prompt = conversationPrompt, prompt.generation == pending.generation,
              let receipt = prompt.submission, receipt.id == pending.id else { return }
        switch receipt.phase {
        case .pending:
            return
        case .accepted(let promptId):
            switch pending.action {
            case .enqueue(let text):
                if (conversationPromptText.text ?? "").utf8.elementsEqual(text.utf8) {
                    conversationPromptText.text = ""
                }
                conversationPromptOutcome = "Prompt queued."
            case .edit(let expected):
                if promptId == expected { clearConversationPromptEdit() }
                conversationPromptOutcome = promptId == expected
                    ? "Prompt edited." : "Could not confirm whether the prompt was edited."
            case .withdraw(let expected):
                conversationPromptOutcome = promptId == expected
                    ? "Prompt withdrawn." : "Could not confirm whether the prompt was withdrawn."
            }
        case .rejected:
            switch pending.action {
            case .enqueue: conversationPromptOutcome = "The runtime rejected the prompt."
            case .edit: conversationPromptOutcome = "The runtime rejected the edit."
            case .withdraw: conversationPromptOutcome = "The runtime rejected the withdrawal."
            }
        case .unknown:
            switch pending.action {
            case .enqueue: conversationPromptOutcome = "Could not confirm whether the prompt was queued."
            case .edit: conversationPromptOutcome = "Could not confirm whether the prompt was edited."
            case .withdraw: conversationPromptOutcome = "Could not confirm whether the prompt was withdrawn."
            }
        }
        conversationPromptSubmission = nil
    }

    private func submitConversationPrompt() {
        guard phase == .trusted, conversationPromptSubmission == nil, conversationPromptEdit == nil,
              let conversation = terminalConversation, let generation = conversation.generation,
              let prompt = conversationPrompt, prompt.canSubmit, prompt.generation == generation,
              let revision = prompt.queueRevision, let workspace, let link,
              conversationPromptText.markedTextRange == nil,
              let text = conversationPromptText.text,
              !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return }
        conversationPromptOutcome = nil
        if let id = workspace.submitTerminalConversationPrompt(
            attachment: link.attachment, conversation: conversation.view,
            observedGeneration: generation, observedRevision: revision, text: text
        ) {
            conversationPromptSubmission = ConversationPromptSubmission(id: id, generation: generation, action: .enqueue(text))
            conversationPromptText.resignFirstResponder()
        } else {
            conversationPromptOutcome = "Could not queue the prompt."
        }
        renderConversationPrompt()
    }

    private func withdrawConversationPrompt(
        view: WorkspaceTerminalConversationView, generation: UInt64, revision: UInt64, promptId: UInt64
    ) {
        guard phase == .trusted, conversationPromptSubmission == nil, conversationPromptEdit == nil,
              let conversation = terminalConversation, conversation.view === view, conversation.generation == generation,
              let prompt = conversationPrompt, prompt.canWithdraw, prompt.generation == generation,
              prompt.queueRevision == revision, let workspace, let link else { return }
        conversationPromptOutcome = nil
        if let id = workspace.withdrawTerminalConversationPrompt(
            attachment: link.attachment, conversation: view,
            observedGeneration: generation, observedRevision: revision, promptId: promptId
        ) {
            conversationPromptSubmission = ConversationPromptSubmission(id: id, generation: generation, action: .withdraw(promptId))
        } else {
            conversationPromptOutcome = "Could not withdraw the prompt."
        }
        renderConversationPrompt()
    }

    private func beginConversationPromptEdit(_ edit: ConversationPromptEdit) {
        guard phase == .trusted, conversationPromptSubmission == nil, conversationPromptEdit == nil,
              terminalConversation?.view === edit.view, terminalConversation?.generation == edit.generation,
              let prompt = conversationPrompt, prompt.canEdit, prompt.generation == edit.generation,
              prompt.queueRevision == edit.revision,
              let item = prompt.prompts.first(where: { $0.id == edit.promptId && $0.state == .queued })
        else { return }
        conversationPromptOutcome = nil
        conversationPromptEdit = edit
        conversationPromptEditText.text = item.text
        renderConversationPrompt()
    }

    private func canSaveConversationPromptEdit(_ edit: ConversationPromptEdit) -> Bool {
        phase == .trusted && conversationPromptSubmission == nil
            && terminalConversation?.view === edit.view && terminalConversation?.generation == edit.generation
            && conversationPrompt?.canEdit == true && conversationPrompt?.generation == edit.generation
            && conversationPrompt?.queueRevision == edit.revision
            && conversationPromptEditText.markedTextRange == nil
            && !(conversationPromptEditText.text ?? "").trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    private func saveConversationPromptEdit() {
        guard let edit = conversationPromptEdit, canSaveConversationPromptEdit(edit),
              let workspace, let link, let text = conversationPromptEditText.text else { return }
        conversationPromptOutcome = nil
        if let id = workspace.editTerminalConversationPrompt(
            attachment: link.attachment, conversation: edit.view, observedGeneration: edit.generation,
            observedRevision: edit.revision, promptId: edit.promptId, text: text
        ) {
            conversationPromptSubmission = ConversationPromptSubmission(
                id: id, generation: edit.generation, action: .edit(edit.promptId)
            )
            conversationPromptEditText.resignFirstResponder()
        } else {
            conversationPromptOutcome = "Could not edit the prompt."
        }
        renderConversationPrompt()
    }

    private func clearConversationPromptEdit() {
        conversationPromptEdit = nil
        conversationPromptEditText.resignFirstResponder()
        conversationPromptEditText.text = ""
    }

    private func clearConversationQueue() {
        for row in conversationQueue.arrangedSubviews { row.removeFromSuperview() }
        renderedConversationQueue = nil
        editConversationPromptButtons = []
        withdrawConversationPromptButtons = []
    }

    private func renderConversationQueue() {
        let snapshot = conversationPrompt
        if let conversation = terminalConversation, let generation = snapshot?.generation,
           conversation.generation == generation, let revision = snapshot?.queueRevision,
           let prompts = snapshot?.prompts,
           renderedConversationQueue?.generation != generation || renderedConversationQueue?.revision != revision {
            clearConversationQueue()
            renderedConversationQueue = (generation, revision)
            let view = conversation.view
            for item in prompts {
                let body = UILabel()
                body.accessibilityIdentifier = "direct-conversation-queue-item-text"
                body.text = item.text
                body.font = .preferredFont(forTextStyle: .body)
                body.adjustsFontForContentSizeCategory = true
                body.numberOfLines = 0
                let status = UILabel()
                status.accessibilityIdentifier = "direct-conversation-queue-item-status"
                switch item.state {
                case .queued: status.text = "Queued"
                case .sending: status.text = "Sending"
                case .awaitingConsumption: status.text = "Awaiting confirmation"
                case .failed: status.text = "Failed"
                }
                status.font = .preferredFont(forTextStyle: .footnote)
                status.adjustsFontForContentSizeCategory = true
                let row = UIStackView(arrangedSubviews: [status, body])
                row.axis = .vertical
                row.spacing = 4
                row.accessibilityIdentifier = "direct-conversation-queue-item-\(item.id)"
                if item.state == .queued {
                    let edit = ConversationPromptEdit(
                        view: view, generation: generation, revision: revision, promptId: item.id
                    )
                    let editButton = button("Edit", id: "direct-conversation-queue-edit") {
                        $0.beginConversationPromptEdit(edit)
                    }
                    row.addArrangedSubview(editButton)
                    editConversationPromptButtons.append(editButton)
                }
                if item.state == .queued || item.state == .failed {
                    let id = item.id
                    let withdraw = button("Withdraw", id: "direct-conversation-queue-withdraw") {
                        $0.withdrawConversationPrompt(view: view, generation: generation, revision: revision, promptId: id)
                    }
                    row.addArrangedSubview(withdraw)
                    withdrawConversationPromptButtons.append(withdraw)
                }
                conversationQueue.addArrangedSubview(row)
            }
        }
        let canChange = phase == .trusted && conversationPromptSubmission == nil && conversationPromptEdit == nil
            && snapshot?.queueRevision == renderedConversationQueue?.revision
        for button in editConversationPromptButtons { button.isEnabled = canChange && snapshot?.canEdit == true }
        for button in withdrawConversationPromptButtons { button.isEnabled = canChange && snapshot?.canWithdraw == true }
        conversationQueue.isHidden = conversationQueue.arrangedSubviews.isEmpty
    }

    private func retryConversationPrompt() {
        guard let conversation = terminalConversation, conversationPrompt?.canRefresh == true,
              let workspace, let link else { return }
        _ = workspace.refreshTerminalConversationPrompt(attachment: link.attachment, conversation: conversation.view)
        refreshConversation(workspace, link: link)
    }

    private func clearConversationPrompt() {
        conversationPrompt = nil
        conversationPromptSubmission = nil
        conversationPromptOutcome = nil
        clearConversationPromptEdit()
        clearConversationQueue()
        conversationPromptText.resignFirstResponder()
        conversationPromptText.text = ""
    }

    private func renderConversationPrompt() {
        let pending = conversationPromptSubmission != nil
        let editable = phase == .trusted && terminalConversation?.generation != nil
            && conversationPromptSubmission?.enqueueing != true
        if conversationPromptText.isEditable != editable { conversationPromptText.isEditable = editable }
        conversationPromptEditControls.isHidden = conversationPromptEdit == nil
        let editEditable = editable && !pending
        if conversationPromptEditText.isEditable != editEditable { conversationPromptEditText.isEditable = editEditable }
        cancelConversationPromptEditButton.isEnabled = !pending
        saveConversationPromptEditButton.isEnabled = conversationPromptEdit.map(canSaveConversationPromptEdit) ?? false
        let text = conversationPromptText.text ?? ""
        submitConversationPromptButton.isEnabled = editable && !pending && conversationPrompt?.canSubmit == true
            && conversationPromptEdit == nil
            && conversationPromptText.markedTextRange == nil
            && !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        refreshConversationPromptButton.isHidden = conversationPrompt?.canRefresh != true
        if let submission = conversationPromptSubmission {
            switch submission.action {
            case .enqueue: conversationPromptStatus.text = "Queueing prompt…"
            case .edit: conversationPromptStatus.text = "Saving prompt edit…"
            case .withdraw: conversationPromptStatus.text = "Withdrawing prompt…"
            }
        } else if let outcome = conversationPromptOutcome {
            conversationPromptStatus.text = outcome
        } else if let edit = conversationPromptEdit, conversationPrompt?.queueRevision != edit.revision {
            conversationPromptStatus.text = "The queue changed. Cancel and reopen the prompt to edit its current text."
        } else {
            switch conversationPrompt?.state {
            case .loading: conversationPromptStatus.text = "Loading prompt queue…"
            case .full: conversationPromptStatus.text = "Prompt queue is full."
            case .unavailable: conversationPromptStatus.text = "Prompt queue is unavailable."
            case .failed: conversationPromptStatus.text = "Could not load the prompt queue."
            case .ready, nil: conversationPromptStatus.text = nil
            }
        }
        conversationPromptStatus.isHidden = conversationPromptStatus.text == nil
        renderConversationQueue()
    }

    func textViewDidChange(_ textView: UITextView) {
        guard textView === conversationPromptText || textView === conversationPromptEditText else { return }
        if conversationPromptSubmission == nil {
            conversationPromptOutcome = nil
            renderConversationPrompt()
        }
    }

    private func loadOlderTerminalConversation() {
        guard let conversation = terminalConversation, conversation.canLoadOlder, !conversation.loadingOlder,
              let version = conversation.version, let workspace, let link else { return }
        _ = workspace.loadOlderTerminalConversation(
            attachment: link.attachment, conversation: conversation.view, observed: version
        )
        refreshConversation(workspace, link: link)
    }

    private func retryTerminalConversation() {
        guard let conversation = terminalConversation, conversation.failed, let workspace, let link else { return }
        _ = workspace.retryTerminalConversation(attachment: link.attachment, conversation: conversation.view)
        refreshConversation(workspace, link: link)
    }

    private func clearTerminalConversation() {
        terminalConversation = nil
        clearConversationPrompt()
        conversationMessages.apply([], prepended: 0, reset: true)
        conversationTitle.text = nil
        conversationStatus.text = nil
    }

    private func closeTerminalConversation() {
        guard let conversation = terminalConversation, let workspace, let link else { return }
        _ = workspace.closeTerminalConversation(attachment: link.attachment, conversation: conversation.view)
        clearTerminalConversation()
        refreshTerminal(workspace, link: link)
    }

    private var canPasteToTerminal: Bool {
        terminalConversation == nil && phase == .trusted
            && selectedTerminal?.isLiveViewport == true && selectedTerminal?.canInput == true
            && terminalText.markedTextRange == nil
            && !terminalFindQuery.isFirstResponder
            && viewIfLoaded?.window?.isKeyWindow == true
            && (navigationController?.visibleViewController ?? self) === self
    }

    override func canPaste(_ itemProviders: [NSItemProvider]) -> Bool {
        canPasteToTerminal && terminalPaste == nil && itemProviders.count == 1
            && itemProviders[0].canLoadObject(ofClass: NSString.self)
    }

    override func paste(itemProviders: [NSItemProvider]) {
        guard canPaste(itemProviders), let provider = itemProviders.first,
              let terminal = selectedTerminal, let version = terminal.version,
              let workspace, let link else { return }
        let terminalView = terminal.view
        let id = UUID()
        terminalPaste = TerminalPaste(id: id, version: version)
        terminalPaste?.progress = provider.loadObject(ofClass: NSString.self) { [weak self] item, _ in
            let text = item as? String
            Task { @MainActor in
                guard let self, self.terminalPaste?.id == id else { return }
                self.terminalPaste = nil
                guard self.canPasteToTerminal, self.workspace === workspace,
                      self.link?.attachment === link.attachment,
                      self.selectedTerminal?.view === terminalView,
                      self.selectedTerminal?.version == version else {
                    self.renderTerminal()
                    return
                }
                if let text {
                    self.terminalInputRejected = !workspace.sendTerminalPaste(
                        attachment: link.attachment, view: terminalView, observed: version, text: text
                    )
                } else {
                    self.terminalInputRejected = true
                }
                self.refreshTerminal(workspace, link: link)
            }
        }
        renderTerminal()
    }

    private func cancelTerminalPaste() {
        let previous = terminalPaste
        terminalPaste = nil
        previous?.progress?.cancel()
    }

    private func openTerminalFind() {
        guard terminalConversation == nil, selectedTerminal?.canFind == true else { return }
        terminalFindOpen = true
        cancelTerminalPaste()
        renderTerminal()
        terminalFindQuery.becomeFirstResponder()
    }

    private func resetTerminalFind() {
        terminalFindOpen = false
        terminalFindRejected = false
        terminalFindQuery.resignFirstResponder()
        terminalFindQuery.text = ""
    }

    private func closeTerminalFind() {
        guard terminalFindOpen, let terminal = selectedTerminal, let workspace, let link else { return }
        _ = workspace.clearTerminalFind(attachment: link.attachment, view: terminal.view, returnToLive: true)
        resetTerminalFind()
        refreshTerminal(workspace, link: link)
    }

    private func editTerminalFindQuery() {
        guard terminalFindOpen, let terminal = selectedTerminal, let workspace, let link else { return }
        terminalFindRejected = false
        _ = workspace.clearTerminalFind(attachment: link.attachment, view: terminal.view, returnToLive: false)
        refreshTerminal(workspace, link: link)
    }

    private func cancelTerminalSearch() {
        guard terminalFindOpen, let terminal = selectedTerminal, case .searching = terminal.findState,
              let version = terminal.version, let query = terminalFindQuery.text,
              let workspace, let link else { return }
        _ = workspace.cancelTerminalFind(attachment: link.attachment, view: terminal.view, observed: version, query: query)
        refreshTerminal(workspace, link: link)
    }

    private func findTerminalText(_ direction: WorkspaceTerminalFindDirection) {
        guard terminalFindOpen, let terminal = selectedTerminal, terminal.canFind,
              let version = terminal.version, let workspace, let link,
              terminalFindQuery.markedTextRange == nil,
              let query = terminalFindQuery.text, !query.isEmpty else { return }
        terminalFindRejected = !workspace.findTerminalText(
            attachment: link.attachment, view: terminal.view, observed: version, query: query, direction: direction
        )
        if !terminalFindRejected { terminalFindQuery.resignFirstResponder() }
        refreshTerminal(workspace, link: link)
    }

    private func renderTerminalFind() {
        let canFind = selectedTerminal?.canFind == true
        terminalFindButton.isHidden = selectedTerminal == nil || terminalConversation != nil || terminalFindOpen
        terminalFindButton.isEnabled = canFind
        terminalFindControls.isHidden = !terminalFindOpen
        let searching: Bool
        if case .searching = selectedTerminal?.findState { searching = terminalFindOpen } else { searching = false }
        terminalFindPrevious.isHidden = searching
        terminalFindNext.isHidden = searching
        terminalFindCancel.isHidden = !searching
        terminalFindCancel.isEnabled = searching
        let hasQuery = !(terminalFindQuery.text ?? "").isEmpty && terminalFindQuery.markedTextRange == nil
        terminalFindPrevious.isEnabled = canFind && hasQuery
        terminalFindNext.isEnabled = canFind && hasQuery
        if terminalFindRejected {
            terminalFindStatus.text = "Could not search the terminal output."
        } else {
            switch selectedTerminal?.findState {
            case .searching: terminalFindStatus.text = "Searching terminal…"
            case .revealing: terminalFindStatus.text = "Showing match…"
            case .found(let wrapped): terminalFindStatus.text = wrapped ? "Match found (wrapped)" : "Match found"
            case .noMatches: terminalFindStatus.text = "No matches"
            case .unavailable: terminalFindStatus.text = "Could not search the terminal output."
            case .outputChanged: terminalFindStatus.text = "Terminal output changed. Search again."
            case nil: terminalFindStatus.text = nil
            }
        }
        terminalFindStatus.isHidden = terminalFindStatus.text == nil
    }

    private func renderTerminalFindHighlight(_ highlight: WorkspaceTerminalFindHighlight?) {
        let storage = terminalViewport.textStorage
        storage.beginEditing()
        storage.removeAttribute(.backgroundColor, range: NSRange(location: 0, length: storage.length))
        if let highlight {
            let color = UIColor.systemYellow.withAlphaComponent(0.45)
            for range in highlight.ranges {
                let location = Int(range.location)
                let length = Int(range.length)
                guard length > 0, location <= storage.length, length <= storage.length - location else { continue }
                storage.addAttribute(.backgroundColor, value: color, range: NSRange(location: location, length: length))
            }
        }
        storage.endEditing()
    }

    private func moveTerminalHistory(_ action: WorkspaceTerminalHistoryAction) {
        guard terminalConversation == nil, let terminal = selectedTerminal, !terminal.historyPending,
              let version = terminal.version, let workspace, let link else { return }
        switch action {
        case .older: guard terminal.canScrollOlder else { return }
        case .newer: guard terminal.canScrollNewer else { return }
        case .live: guard terminal.canReturnLive else { return }
        }
        if workspace.moveTerminalHistory(
            attachment: link.attachment, view: terminal.view, observed: version, action: action
        ) {
            selectedTerminal?.copying = nil
            selectedTerminal?.copyStatus = nil
            cancelTerminalPaste()
        }
        refreshTerminal(workspace, link: link)
    }

    private func copyVisibleTerminalOutput() {
        guard terminalConversation == nil, var terminal = selectedTerminal, terminal.canCopy, terminal.copying == nil,
              !terminal.historyPending, let version = terminal.version, let workspace, let link else { return }
        if workspace.beginTerminalCopy(attachment: link.attachment, view: terminal.view, observed: version) {
            terminal.copying = version
            terminal.copyStatus = nil
        } else {
            terminal.copyStatus = "Could not copy the terminal output."
        }
        selectedTerminal = terminal
        refreshTerminal(workspace, link: link)
    }

    func textFieldShouldReturn(_ textField: UITextField) -> Bool {
        if textField === terminalFindQuery {
            findTerminalText(.next)
        } else {
            sendTerminalInput(.text)
        }
        return false
    }

    private func toggleTerminalKeys() {
        guard terminalKeysButton.isEnabled else { return }
        terminalKeysExpanded.toggle()
        renderTerminal()
    }

    private func sendTerminalInput(_ input: TerminalInput) {
        guard terminalConversation == nil, phase == .trusted,
              let terminal = selectedTerminal, terminal.isLiveViewport, terminal.canInput,
              let version = terminal.version, let workspace, let link,
              terminalText.markedTextRange == nil else { return }
        let accepted: Bool
        switch input {
        case .text:
            guard let text = terminalText.text, !text.isEmpty else { return }
            accepted = workspace.sendTerminalText(
                attachment: link.attachment, view: terminal.view, observed: version, text: text
            )
            if accepted { terminalText.text = "" }
        case .key(let key):
            accepted = workspace.sendTerminalKey(
                attachment: link.attachment, view: terminal.view, observed: version, key: key
            )
        }
        terminalInputRejected = !accepted
        if accepted { publishPresence(interacted: true) }
        refreshTerminal(workspace, link: link)
    }

    private func retireTerminal() {
        guard let terminal = selectedTerminal else { return }
        cancelTerminalPaste()
        selectedTerminal = nil
        reportedTerminalVisibility = nil
        if terminalConversation != nil { clearTerminalConversation() }
        resetTerminalFind()
        if let workspace, let link {
            _ = workspace.closeTerminal(attachment: link.attachment, view: terminal.view)
        }
        terminalViewport.present("")
        terminalStatus.text = nil
        terminalText.resignFirstResponder()
        terminalText.text = ""
        terminalInputRejected = false
        publishPresence()
        renderTerminal()
    }

    private func beginConnection(resuming: Bool) {
        guard !retired else { return }
        reconnectTask?.cancel()
        reconnectTask = nil
        if resuming {
            guard phase == .trusted || phase == .untrusted || phase == .disconnected else { return }
        } else {
            guard phase == .idle || phase == .failed else { return }
        }
        stopLiveUpdates()
        retireTerminal()
        let previous = link
        if let previous { _ = workspace?.connectionLost(attachment: previous.attachment) }
        link = nil
        power = nil
        setPanelList(panelList)
        setWorkspaceWarnings([])
        setCollaborators([])
        let ticket = UUID()
        operation = ticket
        let workspace: WorkspaceControl
        do {
            if resuming {
                guard let existing = self.workspace else { throw ConnectionFailure.retired }
                workspace = existing
            } else {
                guard let opening = try navigation.beginWorkspaceSync(
                    scene: scene, workspace: location, client: "ios-workspace"
                ) else { throw ConnectionFailure.retired }
                self.workspace = opening
                workspace = opening
            }
        } catch {
            fail(ticket: ticket, resuming: resuming)
            return
        }
        setPhase(resuming ? .reconnecting : .opening)
        Task { [weak self, connect] in
            do {
                if let previous {
                    try await Self.transport { previous.peer.close() }
                }
                let peer = try await connect()
                var adopted = false
                defer { if !adopted { Self.close(peer) } }
                guard let self, self.operation == ticket else { return }
                let attachment = resuming ? try workspace.reattach() : workspace.attachment()
                guard let attachment else { throw ConnectionFailure.retired }
                let link = Link(peer: peer, attachment: attachment)
                self.link = link
                adopted = true
                try await self.advance(workspace, link: link, ticket: ticket, resuming: resuming)
            } catch DirectAppCompositionError.pairingChanged {
                self?.fail(ticket: ticket, resuming: resuming, pairingChanged: true)
            } catch {
                self?.fail(ticket: ticket, resuming: resuming)
            }
        }
    }

    private func advance(
        _ workspace: WorkspaceControl,
        link: Link,
        ticket: UUID,
        resuming: Bool
    ) async throws {
        let advanced = try await Self.transport {
            try link.peer.advance(workspace: workspace, attachment: link.attachment)
        }
        guard operation == ticket else { return }
        guard advanced, let snapshot = workspace.snapshot() else { throw ConnectionFailure.retired }
        if snapshot.canChooseInitialTrust {
            setPhase(.awaitingTrust)
            return
        }
        guard snapshot.ready,
              snapshot.trust == .trusted || snapshot.trust == .untrusted
        else { throw ConnectionFailure.unexpectedState }
        if !resuming {
            guard try workspace.finish() else { throw ConnectionFailure.retired }
            committed = true
            historySaveFailed = false
            await saveHistory(for: workspace)
            guard operation == ticket else { return }
        }
        refreshPanels(workspace, link: link)
        power = workspace.powerState(attachment: link.attachment)
        setWorkspaceWarnings(workspace.workspaceWarnings(attachment: link.attachment))
        reconnectAttempt = 0
        refreshPush(workspace, link: link)
        refreshAttention(workspace, link: link)
        panelViewer?.refresh(workspace, attachment: link.attachment)
        setPhase(snapshot.trust == .trusted ? .trusted : .untrusted)
        publishPresence()
        monitorNetwork()
        observeLive(workspace, link: link, ticket: ticket)
    }

    private func saveHistory(for workspace: WorkspaceControl) async {
        let saveFailed: Bool
        do {
            try await checkpointHistory()
            saveFailed = false
        } catch {
            saveFailed = true
        }
        guard committed, self.workspace === workspace else { return }
        historySaveFailed = saveFailed
    }

    private func retryHistory() {
        guard committed, historySaveFailed, !historyRetryInFlight, let workspace else { return }
        historyRetryInFlight = true
        render()
        Task { [weak self] in
            guard let self else { return }
            await self.saveHistory(for: workspace)
            self.historyRetryInFlight = false
            self.render()
        }
    }

    private func observeLive(_ workspace: WorkspaceControl, link: Link, ticket: UUID) {
        stopLiveUpdates()
        guard !sceneInBackground else { return }
        liveUpdates = Task { [weak self] in
            while !Task.isCancelled {
                do {
                    let active = try await Self.transport {
                        try link.peer.pollLive(workspace: workspace, attachment: link.attachment)
                    }
                    guard !Task.isCancelled, let self, self.operation == ticket else { return }
                    guard active, let snapshot = workspace.snapshot() else { throw ConnectionFailure.retired }
                    if snapshot.canChooseInitialTrust {
                        self.retireTerminal()
                        self.power = nil
                        self.setPanelList(self.panelList)
                        self.setWorkspaceWarnings([])
                        self.setCollaborators([])
                        self.setPhase(.awaitingTrust)
                        return
                    }
                    guard snapshot.ready else {
                        self.retireTerminal()
                        self.power = nil
                        self.setPanelList(self.panelList)
                        self.setWorkspaceWarnings([])
                        self.setCollaborators([])
                        self.renderPower()
                        continue
                    }
                    guard snapshot.trust == .trusted || snapshot.trust == .untrusted else {
                        throw ConnectionFailure.unexpectedState
                    }
                    let phase: Phase = snapshot.trust == .trusted ? .trusted : .untrusted
                    self.refreshPanels(workspace, link: link)
                    self.refreshTerminal(workspace, link: link)
                    self.refreshPower(workspace, link: link)
                    self.refreshPush(workspace, link: link)
                    self.refreshAttention(workspace, link: link)
                    self.panelViewer?.refresh(workspace, attachment: link.attachment)
                    self.setWorkspaceWarnings(workspace.workspaceWarnings(attachment: link.attachment))
                    self.setCollaborators(workspace.collaborators(attachment: link.attachment))
                    if self.phase != phase { self.setPhase(phase) }
                } catch {
                    guard !Task.isCancelled, let self, self.operation == ticket else { return }
                    let recoverLoss = self.liveRecoveryDeadline.map { ContinuousClock.now < $0 } == true
                    self.fail(ticket: ticket, resuming: true)
                    if recoverLoss {
                        self.beginConnection(resuming: true)
                    }
                    return
                }
            }
        }
    }

    private func chooseTrust(_ trusted: Bool) {
        guard phase == .awaitingTrust, let workspace, let link else { return }
        let ticket = operation
        let resuming = committed
        setPhase(.deciding)
        Task { [weak self] in
            guard let self, self.operation == ticket else { return }
            do {
                guard try workspace.decideTrust(attachment: link.attachment, trusted: trusted) else {
                    throw ConnectionFailure.retired
                }
                try await self.advance(workspace, link: link, ticket: ticket, resuming: resuming)
            } catch {
                self.fail(ticket: ticket, resuming: resuming)
            }
        }
    }

    private func cancelOpen() {
        guard phase == .opening || phase == .awaitingTrust else { return }
        operation = UUID()
        if !committed { _ = workspace?.cancel() }
        closeLink()
        if !committed { workspace = nil }
        setPhase(committed ? .disconnected : .idle)
        if !committed { returnToWelcome() }
    }

    private func fail(ticket: UUID, resuming: Bool, pairingChanged: Bool = false) {
        guard operation == ticket else { return }
        if !resuming { _ = workspace?.cancel() }
        closeLink()
        if !resuming { workspace = nil }
        let retryPhase: Phase = resuming ? .disconnected : .failed
        setPhase(pairingChanged ? .pairingChanged : retryPhase)
        if resuming && !pairingChanged { scheduleReconnect() }
    }

    private func closeWorkspace() {
        guard phase == .trusted || phase == .untrusted || phase == .disconnected else { return }
        do {
            if workspace?.snapshot() != nil {
                guard try navigation.closeWorkspace(workspace: location) else {
                    throw ConnectionFailure.retired
                }
            }
            operation = UUID()
            dismissPanelViewer()
            closeLink()
            workspace = nil
            committed = false
            setPanelList(nil)
            setPhase(.idle)
            returnToWelcome()
        } catch {
            closeLink()
            setPhase(.disconnected)
        }
    }

    private func returnToWelcome() {
        guard let navigationController, navigationController.topViewController === self else { return }
        navigationController.popViewController(animated: true)
    }

    private func closeLink() {
        stopLiveUpdates()
        retireTerminal()
        if let link {
            _ = workspace?.connectionLost(attachment: link.attachment)
            Self.close(link.peer)
        }
        link = nil
        power = nil
        pushState = nil
        agentAttention = []
        renderAttention()
        setPanelList(panelList)
        setWorkspaceWarnings([])
        setCollaborators([])
    }

    private func stopLiveUpdates() {
        liveUpdates?.cancel()
        liveUpdates = nil
        liveRecoveryDeadline = nil
    }

    func retireScene() {
        guard !retired else { return }
        retired = true
        pathMonitor?.cancel()
        networkRecovery?.cancel()
        reconnectTask?.cancel()
        reconnectTask = nil
        dismissPanelViewer()
        operation = UUID()
        if !committed { _ = workspace?.cancel() }
        closeLink()
        workspace = nil
        committed = false
        setPanelList(nil)
        setPhase(.idle)
    }

    private nonisolated static func close(_ peer: DirectWorkspacePeer) {
        DispatchQueue.global(qos: .userInitiated).async { peer.close() }
    }

    private nonisolated static func transport<Value: Sendable>(
        _ operation: @escaping @Sendable () throws -> Value
    ) async throws -> Value {
        try await withCheckedThrowingContinuation { continuation in
            DispatchQueue.global(qos: .userInitiated).async {
                continuation.resume(with: Result(catching: operation))
            }
        }
    }
}
