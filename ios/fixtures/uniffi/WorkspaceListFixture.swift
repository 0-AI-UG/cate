import UIKit

@main
final class WorkspaceListFixture: UIResponder, UIApplicationDelegate {
    func application(_ application: UIApplication,
                     configurationForConnecting session: UISceneSession,
                     options: UIScene.ConnectionOptions) -> UISceneConfiguration {
        let configuration = UISceneConfiguration(name: nil, sessionRole: session.role)
        configuration.delegateClass = WorkspaceListScene.self
        return configuration
    }
}

final class WorkspaceListScene: UIResponder, UIWindowSceneDelegate {
    var window: UIWindow?

    func scene(_ scene: UIScene, willConnectTo session: UISceneSession,
               options: UIScene.ConnectionOptions) {
        guard let scene = scene as? UIWindowScene else { return }
        let workspaces = FixtureWorkspaces()
        do {
            try workspaces.seed()
        } catch {
            try? report("UIKit workspace fixture failed: \(error)")
            return
        }
        let window = UIWindow(windowScene: scene)
        self.window = window
        let list = WorkspaceListController(navigation: workspaces.navigation, scene: workspaces.scene)
        window.rootViewController = UINavigationController(rootViewController: list)
        window.makeKeyAndVisible()
        Task { @MainActor in
            do {
                try list.verifyInteractions(workspaces)
                try self.report("UIKit workspace selection, close, restore, and forget passed")
            } catch {
                try? self.report("UIKit workspace fixture failed: \(error)")
            }
        }
    }

    private func report(_ result: String) throws {
        let cache = try FileManager.default.url(for: .cachesDirectory, in: .userDomainMask,
                                                appropriateFor: nil, create: true)
        try Data("\(result)\n".utf8).write(to: cache.appendingPathComponent("navigation-result.txt"),
                                           options: .atomic)
    }
}

private enum FixtureFailure: Error {
    case navigation(String)
}

private func check(_ condition: @autoclosure () throws -> Bool, _ description: String) throws {
    guard try condition() else { throw FixtureFailure.navigation(description) }
}

private struct FixtureWorkspaces {
    let navigation = SceneNavigation()
    let scene: UInt64 = 1
    let local = WorkspaceLocation(folder: "/fixture/Studio", remoteHost: nil)
    let remote = WorkspaceLocation(folder: "/fixture/Studio", remoteHost: 4)
    let archive = WorkspaceLocation(folder: "/fixture/Archive", remoteHost: nil)
    let discarded = WorkspaceLocation(folder: "/fixture/Notes", remoteHost: nil)

    func seed() throws {
        try check(navigation.openScene(scene: scene, preferred: nil), "create the fixture scene")
        for workspace in [local, remote, archive, discarded] {
            guard let open = try navigation.beginWorkspaceOpen(scene: scene, workspace: workspace) else {
                throw FixtureFailure.navigation("start the fixture open")
            }
            try check(navigation.finishWorkspaceOpen(open: open), "seed synchronized fixture history")
        }
        try check(navigation.closeWorkspace(workspace: archive), "seed one closed recent workspace")
        try check(navigation.selectWorkspace(scene: scene, workspace: local), "select the local fixture")
    }
}

private final class WorkspaceListController: UIViewController {
    private enum Action: String {
        case select, close, restore, forget
    }

    private struct Control {
        let workspace: WorkspaceLocation
        let action: Action
        let button: UIButton
    }

    private let navigation: SceneNavigation
    private let scene: UInt64
    private let list = UIStackView()
    private var controls: [Control] = []
    private var interactionFailure: Error?

    init(navigation: SceneNavigation, scene: UInt64) {
        self.navigation = navigation
        self.scene = scene
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) { return nil }

    override func viewDidLoad() {
        super.viewDidLoad()
        title = "Workspaces"
        view.backgroundColor = .systemGroupedBackground
        let scroll = UIScrollView()
        scroll.translatesAutoresizingMaskIntoConstraints = false
        list.translatesAutoresizingMaskIntoConstraints = false
        list.axis = .vertical
        list.spacing = 12
        scroll.addSubview(list)
        view.addSubview(scroll)
        NSLayoutConstraint.activate([
            scroll.topAnchor.constraint(equalTo: view.safeAreaLayoutGuide.topAnchor),
            scroll.bottomAnchor.constraint(equalTo: view.safeAreaLayoutGuide.bottomAnchor),
            scroll.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            scroll.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            list.topAnchor.constraint(equalTo: scroll.contentLayoutGuide.topAnchor, constant: 16),
            list.bottomAnchor.constraint(equalTo: scroll.contentLayoutGuide.bottomAnchor, constant: -16),
            list.leadingAnchor.constraint(equalTo: scroll.contentLayoutGuide.leadingAnchor, constant: 16),
            list.trailingAnchor.constraint(equalTo: scroll.contentLayoutGuide.trailingAnchor, constant: -16),
            list.widthAnchor.constraint(equalTo: scroll.frameLayoutGuide.widthAnchor, constant: -32),
        ])

        do {
            try reload()
        } catch {
            interactionFailure = error
        }
    }

    private func reload() throws {
        guard let snapshot = try navigation.sceneSnapshot(scene: scene) else {
            throw FixtureFailure.navigation("read the fixture scene")
        }
        list.arrangedSubviews.forEach { $0.removeFromSuperview() }
        controls.removeAll()
        section("Open Workspaces", workspaces: snapshot.sidebar, selected: snapshot.selected, isOpen: true)
        let closed = snapshot.recent.filter { !snapshot.sidebar.contains($0) }
        section("Recent Workspaces", workspaces: closed, selected: nil, isOpen: false)
    }

    private func section(_ title: String, workspaces: [WorkspaceLocation], selected: WorkspaceLocation?,
                         isOpen: Bool) {
        guard !workspaces.isEmpty else { return }
        let heading = UILabel()
        heading.text = title
        heading.font = .preferredFont(forTextStyle: .headline)
        heading.adjustsFontForContentSizeCategory = true
        heading.accessibilityTraits.insert(.header)
        list.addArrangedSubview(heading)
        for workspace in workspaces {
            let row = UIStackView()
            row.isLayoutMarginsRelativeArrangement = true
            row.directionalLayoutMargins = NSDirectionalEdgeInsets(top: 4, leading: 4, bottom: 4, trailing: 8)
            row.spacing = 4
            row.alignment = .center
            row.backgroundColor = .secondarySystemGroupedBackground
            row.layer.cornerRadius = 12
            let label = locationLabel(workspace)
            let primary = button(isOpen ? .select : .restore, workspace: workspace, title: label)
            primary.contentHorizontalAlignment = .leading
            primary.titleLabel?.numberOfLines = 0
            primary.heightAnchor.constraint(greaterThanOrEqualToConstant: 44).isActive = true
            if workspace == selected {
                primary.accessibilityTraits.insert(.selected)
                primary.setImage(UIImage(systemName: "checkmark"), for: .normal)
            }
            let secondary = button(isOpen ? .close : .forget, workspace: workspace,
                                   title: isOpen ? "Close" : "Forget")
            secondary.setContentHuggingPriority(.required, for: .horizontal)
            secondary.setContentCompressionResistancePriority(.required, for: .horizontal)
            secondary.heightAnchor.constraint(greaterThanOrEqualToConstant: 44).isActive = true
            row.addArrangedSubview(primary)
            row.addArrangedSubview(secondary)
            list.addArrangedSubview(row)
        }
    }

    private func locationLabel(_ workspace: WorkspaceLocation) -> String {
        let origin = workspace.remoteHost.map { "Remote Host \($0)" } ?? "Local"
        return "\(workspace.folder) · \(origin)"
    }

    private func button(_ action: Action, workspace: WorkspaceLocation, title: String) -> UIButton {
        let button = UIButton(type: .system)
        button.setTitle(title, for: .normal)
        button.titleLabel?.font = .preferredFont(forTextStyle: .body)
        button.titleLabel?.adjustsFontForContentSizeCategory = true
        button.accessibilityLabel = "\(action.rawValue.capitalized) \(locationLabel(workspace))"
        button.addAction(UIAction { [weak self] _ in self?.perform(action, workspace: workspace) },
                         for: .touchUpInside)
        controls.append(Control(workspace: workspace, action: action, button: button))
        return button
    }

    private func perform(_ action: Action, workspace: WorkspaceLocation) {
        do {
            let accepted: Bool
            switch action {
            case .select: accepted = try navigation.selectWorkspace(scene: scene, workspace: workspace)
            case .close: accepted = try navigation.closeWorkspace(workspace: workspace)
            case .restore: accepted = try navigation.restoreWorkspace(workspace: workspace)
            case .forget: accepted = try navigation.forgetWorkspace(workspace: workspace)
            }
            try check(accepted, "apply \(action.rawValue)")
            try reload()
        } catch {
            interactionFailure = error
        }
    }

    func verifyInteractions(_ workspaces: FixtureWorkspaces) throws {
        let (local, remote, archive, discarded) = (workspaces.local, workspaces.remote, workspaces.archive,
                                                   workspaces.discarded)
        func control(_ action: Action, _ workspace: WorkspaceLocation) -> UIButton? {
            controls.first { $0.action == action && $0.workspace == workspace }?.button
        }
        func press(_ action: Action, _ workspace: WorkspaceLocation) throws {
            guard let button = control(action, workspace), button.window != nil else {
                throw FixtureFailure.navigation("missing visible \(action.rawValue) control")
            }
            button.sendActions(for: .touchUpInside)
            if let interactionFailure { throw interactionFailure }
        }
        if let interactionFailure { throw interactionFailure }
        try check(control(.select, local)?.accessibilityTraits.contains(.selected) == true,
                  "local workspace initially selected")
        try check(control(.select, remote)?.accessibilityLabel != control(.select, local)?.accessibilityLabel,
                  "same path on distinct hosts has a distinct control label")
        try press(.select, remote)
        try check(control(.select, remote)?.accessibilityTraits.contains(.selected) == true,
                  "remote workspace selected through its control")
        try press(.close, remote)
        try check(control(.select, local)?.accessibilityTraits.contains(.selected) == true,
                  "closing the remote workspace selects the remaining local workspace")
        try check(control(.select, remote) == nil, "closed workspace moves to recents")
        try press(.restore, remote)
        try press(.select, remote)
        try press(.close, discarded)
        try press(.forget, discarded)
        try check(try navigation.sceneSnapshot(scene: scene)?.recent.contains(discarded) == false,
                  "forget removes the workspace from recent history")
        try check(control(.restore, discarded) == nil && control(.restore, archive)?.window != nil,
                  "rendered recents retain only remaining history")
    }

}
