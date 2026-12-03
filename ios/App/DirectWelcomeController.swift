import UIKit

@MainActor
final class DirectWelcomeController: UIViewController {
    struct WorkspaceRow {
        let choice: DirectWorkspaceChoice
        let folder: String?
        let sidebarPosition: Int?

        init(choice: DirectWorkspaceChoice, folder: String?, sidebarPosition: Int? = nil) {
            self.choice = choice
            self.folder = folder
            self.sidebarPosition = sidebarPosition
        }

        static func recentFirst(
            choices: [DirectWorkspaceChoice], recent: [WorkspaceLocation], sidebar: [WorkspaceLocation]
        ) -> [Self] {
            var history: [UInt64: (index: Int, folder: String)] = [:]
            for (index, location) in recent.enumerated() {
                if let host = location.remoteHost, history[host] == nil { history[host] = (index, location.folder) }
            }
            var sidebarOrder: [UInt64: Int] = [:]
            for (index, location) in sidebar.enumerated() {
                if let host = location.remoteHost, sidebarOrder[host] == nil { sidebarOrder[host] = index }
            }
            return choices.sorted { left, right in
                let leftIndex = history[left.remoteHost]?.index ?? Int.max
                let rightIndex = history[right.remoteHost]?.index ?? Int.max
                return leftIndex == rightIndex ? left.remoteHost < right.remoteHost : leftIndex < rightIndex
            }.map { choice in
                Self(choice: choice, folder: history[choice.remoteHost]?.folder,
                     sidebarPosition: sidebarOrder[choice.remoteHost])
            }
        }
    }

    enum State {
        case waiting(String, cancellable: Bool = false)
        case unavailable(String)
        case ready(workspaces: [WorkspaceRow], message: String)
    }

    var copyDeviceCode: (() -> Void)?
    var pairWorkspace: (() -> Void)?
    var openWorkspace: ((DirectWorkspaceChoice) -> Void)?
    var forgetWorkspace: ((DirectWorkspaceChoice) -> Void)?
    var refreshWorkspaces: (() -> Void)?
    var cancelWorkspaceLookup: (() -> Void)?
    var retry: (() -> Void)?

    private let status = UILabel()
    private lazy var copy = button("Copy Device Key", id: "welcome-copy-device-key") { $0.copyDeviceCode?() }
    private lazy var pair = button("Pair Workspace", id: "welcome-pair-workspace") { $0.pairWorkspace?() }
    private lazy var refresh = button("Refresh Saved Workspaces", id: "welcome-refresh-workspaces") {
        $0.refreshWorkspaces?()
    }
    private let workspaces = UIStackView()
    private let workspaceOrder = UISegmentedControl(items: ["Recent first", "Saved order"])
    private lazy var retryButton = button("Try Again", id: "welcome-retry", prominent: true) { $0.retry?() }
    private lazy var cancelLookup = button("Cancel", id: "welcome-cancel-lookup") { $0.cancelWorkspaceLookup?() }
    private lazy var confirmForget = button("Forget Workspace", id: "welcome-confirm-forget") {
        guard let row = $0.pendingForget else { return }
        $0.cancelConfirmation()
        $0.forgetWorkspace?(row.choice)
    }
    private lazy var cancelForget = button("Cancel", id: "welcome-cancel-forget") { $0.cancelConfirmation() }
    private var state = State.waiting("Preparing this device…")
    private var pendingForget: WorkspaceRow?

    override func viewDidLoad() {
        super.viewDidLoad()
        title = "Welcome"
        view.backgroundColor = .systemGroupedBackground
        status.font = .preferredFont(forTextStyle: .body)
        status.adjustsFontForContentSizeCategory = true
        status.numberOfLines = 0
        status.accessibilityIdentifier = "welcome-status"

        workspaces.axis = .vertical
        workspaces.spacing = 8
        workspaces.accessibilityIdentifier = "welcome-workspace-list"
        workspaceOrder.selectedSegmentIndex = 0
        workspaceOrder.accessibilityIdentifier = "welcome-workspace-order"
        workspaceOrder.accessibilityLabel = "Workspace order"
        workspaceOrder.heightAnchor.constraint(greaterThanOrEqualToConstant: 44).isActive = true
        workspaceOrder.addAction(UIAction { [weak self] _ in self?.render() }, for: .valueChanged)
        confirmForget.configuration?.baseForegroundColor = .systemRed
        let content = UIStackView(arrangedSubviews: [
            status, workspaceOrder, workspaces, pair, copy, refresh, retryButton, cancelLookup, confirmForget, cancelForget,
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
            scroll.leadingAnchor.constraint(equalTo: view.safeAreaLayoutGuide.leadingAnchor),
            scroll.trailingAnchor.constraint(equalTo: view.safeAreaLayoutGuide.trailingAnchor),
            scroll.bottomAnchor.constraint(equalTo: view.safeAreaLayoutGuide.bottomAnchor),
            content.topAnchor.constraint(equalTo: scroll.contentLayoutGuide.topAnchor, constant: 24),
            content.bottomAnchor.constraint(equalTo: scroll.contentLayoutGuide.bottomAnchor, constant: -24),
            content.leadingAnchor.constraint(equalTo: scroll.frameLayoutGuide.leadingAnchor, constant: 20),
            content.trailingAnchor.constraint(equalTo: scroll.frameLayoutGuide.trailingAnchor, constant: -20),
        ])
        render()
    }

    func show(_ state: State) {
        self.state = state
        pendingForget = nil
        if isViewLoaded { render() }
    }

    private func render() {
        confirmForget.isHidden = pendingForget == nil
        cancelForget.isHidden = pendingForget == nil
        cancelLookup.isHidden = true
        refresh.isHidden = true
        workspaceOrder.isHidden = true
        if let row = pendingForget {
            let title = row.folder ?? row.choice.pairing.record.endpoint
            status.text = "Forget \(title)? You’ll need a new invitation to pair this workspace on this device."
            copy.isHidden = true
            pair.isHidden = true
            workspaces.isHidden = true
            retryButton.isHidden = true
            return
        }
        switch state {
        case .waiting(let message, let cancellable):
            status.text = message
            copy.isHidden = true
            pair.isHidden = true
            workspaces.isHidden = true
            retryButton.isHidden = true
            cancelLookup.isHidden = !cancellable
        case .unavailable(let message):
            status.text = message
            copy.isHidden = true
            pair.isHidden = true
            workspaces.isHidden = true
            retryButton.isHidden = false
        case .ready(let rows, let message):
            status.text = message
            copy.isHidden = false
            pair.isHidden = false
            workspaceOrder.isHidden = rows.count < 2
            renderWorkspaces(rows)
            refresh.isHidden = false
            retryButton.isHidden = true
        }
    }

    private func renderWorkspaces(_ recentFirst: [WorkspaceRow]) {
        var rows = recentFirst
        if workspaceOrder.selectedSegmentIndex == 1 {
            rows = recentFirst.enumerated().sorted { left, right in
                let leftIndex = left.element.sidebarPosition ?? Int.max
                let rightIndex = right.element.sidebarPosition ?? Int.max
                return leftIndex == rightIndex ? left.offset < right.offset : leftIndex < rightIndex
            }.map { $0.element }
        }
        workspaces.arrangedSubviews.forEach { $0.removeFromSuperview() }
        workspaces.isHidden = rows.isEmpty
        let endpoints = Dictionary(grouping: rows) { $0.choice.pairing.record.endpoint }
        for row in rows {
            let choice = row.choice
            let endpoint = choice.pairing.record.endpoint
            let title = row.folder.map { ($0 as NSString).lastPathComponent } ?? endpoint
            let open = button(title, id: "welcome-open-workspace-\(choice.remoteHost)", prominent: true) {
                $0.openWorkspace?(choice)
            }
            open.configuration?.titleAlignment = .leading
            if let folder = row.folder {
                open.configuration?.subtitle = "\(folder) · \(endpoint)"
            } else if (endpoints[endpoint]?.count ?? 0) > 1 {
                let shortScope = choice.pairing.record.scope.prefix(4).map { String(format: "%02x", $0) }.joined()
                open.configuration?.subtitle = "Pairing \(shortScope)"
            }
            open.contentHorizontalAlignment = .leading
            let forget = button("Forget", id: "welcome-forget-workspace-\(choice.remoteHost)") {
                $0.pendingForget = row
                $0.render()
            }
            let actions = UIStackView(arrangedSubviews: [open, forget])
            actions.spacing = 8
            forget.setContentHuggingPriority(.required, for: .horizontal)
            workspaces.addArrangedSubview(actions)
        }
    }

    private func cancelConfirmation() {
        pendingForget = nil
        render()
    }

    private func button(
        _ title: String,
        id: String,
        prominent: Bool = false,
        action: @escaping (DirectWelcomeController) -> Void
    ) -> UIButton {
        var configuration: UIButton.Configuration = prominent ? .filled() : .bordered()
        configuration.title = title
        let control = UIButton(configuration: configuration)
        control.accessibilityIdentifier = id
        control.heightAnchor.constraint(greaterThanOrEqualToConstant: 44).isActive = true
        control.addAction(UIAction { [weak self] _ in
            if let self { action(self) }
        }, for: .touchUpInside)
        return control
    }
}
