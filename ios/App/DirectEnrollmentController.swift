import UIKit

/// The shell confirms the user's intent before asking the enrollment owner to act.
@MainActor
final class DirectEnrollmentController: UIViewController {
    private let owner: DirectEnrollmentOwner
    private let didEnroll: (SavedWorkspacePairing) -> Void
    private let invitation = UITextField()
    private let pasteInvitation = UIPasteControl(configuration: .init())
    private let status = UILabel()
    private let join = UIButton(configuration: .filled())
    private let cancel = UIButton(configuration: .bordered())
    private var attempt: Task<Void, Never>?
    private var pendingPaste: UUID?
    private var retired = false

    init(owner: DirectEnrollmentOwner, didEnroll: @escaping (SavedWorkspacePairing) -> Void) {
        self.owner = owner
        self.didEnroll = didEnroll
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) { nil }

    deinit { attempt?.cancel() }

    override func viewDidLoad() {
        super.viewDidLoad()
        title = "Pair Workspace"
        view.backgroundColor = .systemGroupedBackground

        invitation.placeholder = "Direct invitation"
        invitation.accessibilityIdentifier = "direct-invitation"
        invitation.borderStyle = .roundedRect
        invitation.isSecureTextEntry = true
        invitation.autocapitalizationType = .none
        invitation.autocorrectionType = .no
        invitation.spellCheckingType = .no
        invitation.addAction(UIAction { [weak self] _ in
            self?.pendingPaste = nil
            self?.render()
        }, for: .editingChanged)

        pasteConfiguration = UIPasteConfiguration(forAccepting: NSString.self)
        pasteInvitation.target = self
        pasteInvitation.accessibilityIdentifier = "direct-paste-invitation"
        pasteInvitation.accessibilityLabel = "Paste Direct Invitation"
        pasteInvitation.setContentHuggingPriority(.required, for: .horizontal)

        status.text = "Pairing grants access as the runtime’s machine user."
        status.font = .preferredFont(forTextStyle: .body)
        status.adjustsFontForContentSizeCategory = true
        status.numberOfLines = 0

        join.configuration?.title = "Confirm Pairing"
        join.accessibilityIdentifier = "direct-confirm-pairing"
        join.addAction(UIAction { [weak self] _ in self?.confirm() }, for: .touchUpInside)
        cancel.configuration?.title = "Cancel"
        cancel.addAction(UIAction { [weak self] _ in self?.attempt?.cancel() }, for: .touchUpInside)

        let entry = UIStackView(arrangedSubviews: [invitation, pasteInvitation])
        entry.spacing = 8
        let content = UIStackView(arrangedSubviews: [status, entry, join, cancel])
        content.axis = .vertical
        content.spacing = 12
        content.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(content)
        NSLayoutConstraint.activate([
            content.topAnchor.constraint(equalTo: view.safeAreaLayoutGuide.topAnchor, constant: 24),
            content.leadingAnchor.constraint(equalTo: view.layoutMarginsGuide.leadingAnchor),
            content.trailingAnchor.constraint(equalTo: view.layoutMarginsGuide.trailingAnchor),
            invitation.heightAnchor.constraint(greaterThanOrEqualToConstant: 44),
            pasteInvitation.widthAnchor.constraint(greaterThanOrEqualToConstant: 44),
            join.heightAnchor.constraint(greaterThanOrEqualToConstant: 44),
            cancel.heightAnchor.constraint(greaterThanOrEqualToConstant: 44),
        ])
        render()
    }

    override func viewDidDisappear(_ animated: Bool) {
        super.viewDidDisappear(animated)
        if isMovingFromParent || isBeingDismissed || navigationController?.isBeingDismissed == true {
            attempt?.cancel()
        }
    }

    private var enteredCode: String {
        invitation.text?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
    }

    override func canPaste(_ itemProviders: [NSItemProvider]) -> Bool {
        !retired && attempt == nil && itemProviders.count == 1
            && itemProviders[0].canLoadObject(ofClass: NSString.self)
    }

    override func paste(itemProviders: [NSItemProvider]) {
        guard canPaste(itemProviders), let provider = itemProviders.first else { return }
        let ticket = UUID()
        pendingPaste = ticket
        provider.loadObject(ofClass: NSString.self) { [weak self] item, _ in
            let text = item as? String
            Task { @MainActor in
                guard let self, self.pendingPaste == ticket else { return }
                self.pendingPaste = nil
                guard !self.retired, self.attempt == nil, let text else { return }
                self.invitation.text = text
                self.render()
            }
        }
    }

    private func render() {
        invitation.isEnabled = !retired && attempt == nil
        pasteInvitation.isEnabled = invitation.isEnabled
        join.isEnabled = !retired && attempt == nil && !enteredCode.isEmpty
        cancel.isHidden = retired || attempt == nil
    }

    func retireScene() {
        retired = true
        attempt?.cancel()
        pendingPaste = nil
        invitation.text = nil
        if isViewLoaded { render() }
    }

    private func confirm() {
        let code = enteredCode
        guard !retired, attempt == nil, !code.isEmpty else { return }
        pendingPaste = nil
        invitation.resignFirstResponder()
        status.text = "Pairing workspace…"
        attempt = Task { [weak self, owner] in
            do {
                let saved = try await owner.enroll(confirmedCode: code)
                try Task.checkCancellation()
                guard let self else { return }
                self.attempt = nil
                self.invitation.text = nil
                self.render()
                self.didEnroll(saved)
            } catch {
                guard let self else { return }
                self.attempt = nil
                self.status.text = "Pairing didn’t finish. Check the invitation or ask for a new one."
                self.render()
            }
        }
        render()
    }
}
