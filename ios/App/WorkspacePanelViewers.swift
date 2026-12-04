import UIKit

/// A panel opened from the workspace's panel list over the workspace screen.
/// The workspace screen refreshes it from its live loop and tells it when the
/// attachment it was opened on is replaced.
@MainActor
protocol WorkspacePanelViewer: UIViewController {
    func refresh(_ workspace: WorkspaceControl, attachment: WorkspaceAttachment)
    func retire(_ workspace: WorkspaceControl?)
}

@MainActor
private func viewerLabel(_ id: String, style: UIFont.TextStyle = .footnote) -> UILabel {
    let label = UILabel()
    label.font = .preferredFont(forTextStyle: style)
    label.adjustsFontForContentSizeCategory = true
    label.numberOfLines = 0
    label.accessibilityIdentifier = id
    return label
}

@MainActor
private func viewerText(_ id: String) -> UITextView {
    let text = UITextView()
    text.isEditable = false
    text.font = UIFontMetrics(forTextStyle: .body).scaledFont(for: .monospacedSystemFont(ofSize: 14, weight: .regular))
    text.adjustsFontForContentSizeCategory = true
    text.backgroundColor = .secondarySystemGroupedBackground
    text.accessibilityIdentifier = id
    return text
}

/// An Editor panel's file, read only. Legacy mobile edited it through the
/// shared buffer; this view shows one capture of the file and reads it again
/// when the connection is replaced.
final class FilePanelViewController: UIViewController, WorkspacePanelViewer {
    private let panel: String
    private var fileView: WorkspaceFileView?
    private var attachment: WorkspaceAttachment?
    private let status = viewerLabel("direct-file-status")
    private let text = viewerText("direct-file-text")

    init(title: String, panel: String) {
        self.panel = panel
        super.init(nibName: nil, bundle: nil)
        self.title = title
    }

    required init?(coder: NSCoder) { nil }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemGroupedBackground
        status.text = "Reading the file…"
        let stack = UIStackView(arrangedSubviews: [status, text])
        stack.axis = .vertical
        stack.spacing = 12
        stack.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(stack)
        NSLayoutConstraint.activate([
            stack.topAnchor.constraint(equalTo: view.safeAreaLayoutGuide.topAnchor, constant: 16),
            stack.bottomAnchor.constraint(equalTo: view.safeAreaLayoutGuide.bottomAnchor, constant: -16),
            stack.leadingAnchor.constraint(equalTo: view.layoutMarginsGuide.leadingAnchor),
            stack.trailingAnchor.constraint(equalTo: view.layoutMarginsGuide.trailingAnchor),
        ])
    }

    func refresh(_ workspace: WorkspaceControl, attachment: WorkspaceAttachment) {
        if self.attachment !== attachment {
            self.attachment = attachment
            fileView = try? workspace.openFile(attachment: attachment, panel: panel)
            if fileView == nil { status.text = "This panel is no longer an Editor in the workspace." }
        }
        guard let fileView, let snapshot = workspace.fileSnapshot(attachment: attachment, view: fileView) else { return }
        let path = snapshot.path ?? ""
        switch snapshot.content {
        case .loading: status.text = "Reading \(path)…"
        case .text(let content):
            status.text = "\(path) · Read only"
            if text.text != content { text.text = content }
        case .binary: status.text = "\(path) is not a text file."
        case .noFile: status.text = "This Editor panel has no file open."
        case .linkedCheckout: status.text = "\(path) is in a linked checkout. Open it on the desktop."
        case .tooLarge: status.text = "\(path) is too large to show on this phone."
        case .failed(let reason): status.text = "Could not read \(path): \(reason)"
        }
        status.accessibilityValue = Self.phase(snapshot.content)
        text.isHidden = { if case .text = snapshot.content { false } else { true } }()
    }

    private static func phase(_ content: WorkspaceFileContent) -> String {
        switch content {
        case .loading: "loading"
        case .text: "text"
        case .binary: "binary"
        case .noFile: "no-file"
        case .linkedCheckout: "linked-checkout"
        case .tooLarge: "too-large"
        case .failed: "failed"
        }
    }

    func retire(_ workspace: WorkspaceControl?) {
        if let workspace, let attachment, let fileView {
            _ = workspace.closeFile(attachment: attachment, view: fileView)
        }
        fileView = nil
        attachment = nil
    }
}

/// Recorded agent edits, newest first, with one file's diff at a time.
final class ReviewPanelViewController: UIViewController, WorkspacePanelViewer, UITableViewDataSource, UITableViewDelegate {
    private var review: WorkspaceReviewView?
    private var attachment: WorkspaceAttachment?
    private var workspace: WorkspaceControl?
    private var records: [WorkspaceReviewRecord] = []
    private let status = viewerLabel("direct-review-status")
    private let table = UITableView(frame: .zero, style: .insetGrouped)
    private let diffTitle = viewerLabel("direct-review-diff-title", style: .headline)
    private let diff = viewerText("direct-review-diff")
    private lazy var olderButton: UIButton = {
        var configuration = UIButton.Configuration.bordered()
        configuration.title = "Load Older"
        let button = UIButton(configuration: configuration)
        button.accessibilityIdentifier = "direct-review-older"
        button.addAction(UIAction { [weak self] _ in self?.loadOlder() }, for: .touchUpInside)
        return button
    }()

    init(title: String) {
        super.init(nibName: nil, bundle: nil)
        self.title = title
    }

    required init?(coder: NSCoder) { nil }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemGroupedBackground
        status.text = "Reading agent edits…"
        table.dataSource = self
        table.delegate = self
        table.register(UITableViewCell.self, forCellReuseIdentifier: "File")
        table.accessibilityIdentifier = "direct-review-list"
        diff.isHidden = true
        diffTitle.isHidden = true
        let stack = UIStackView(arrangedSubviews: [status, table, olderButton, diffTitle, diff])
        stack.axis = .vertical
        stack.spacing = 8
        stack.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(stack)
        let diffHeight = diff.heightAnchor.constraint(equalTo: table.heightAnchor)
        diffHeight.priority = .defaultHigh
        NSLayoutConstraint.activate([
            stack.topAnchor.constraint(equalTo: view.safeAreaLayoutGuide.topAnchor, constant: 16),
            stack.bottomAnchor.constraint(equalTo: view.safeAreaLayoutGuide.bottomAnchor, constant: -16),
            stack.leadingAnchor.constraint(equalTo: view.layoutMarginsGuide.leadingAnchor),
            stack.trailingAnchor.constraint(equalTo: view.layoutMarginsGuide.trailingAnchor),
            diffHeight,
        ])
    }

    func refresh(_ workspace: WorkspaceControl, attachment: WorkspaceAttachment) {
        self.workspace = workspace
        if self.attachment !== attachment {
            self.attachment = attachment
            review = workspace.openReview(attachment: attachment)
        }
        guard let review, let snapshot = workspace.reviewSnapshot(attachment: attachment, view: review) else { return }
        switch snapshot.load {
        case .loading:
            status.text = "Reading agent edits…"
            status.accessibilityValue = "loading"
        case .failed:
            status.text = "Could not read agent edits. Retrying…"
            status.accessibilityValue = "failed"
        case .ready:
            let count = snapshot.records.count
            status.text = count == 0 ? "No agent edits recorded yet."
                : snapshot.truncated ? "Agent edits · older edits were dropped by the runtime"
                : "Agent edits"
            status.accessibilityValue = "ready"
        }
        if records != snapshot.records {
            records = snapshot.records
            table.reloadData()
        }
        olderButton.isHidden = !snapshot.hasOlder
        renderDiff(snapshot.diff)
    }

    private func renderDiff(_ shown: WorkspaceReviewDiff?) {
        diff.isHidden = shown == nil
        diffTitle.isHidden = shown == nil
        guard let shown else { return }
        diffTitle.text = shown.path
        switch shown.state {
        case .loading:
            diffTitle.accessibilityValue = "loading"
            diff.text = "Reading the change…"
        case .failed:
            diffTitle.accessibilityValue = "failed"
            diff.text = "Could not read this change."
        case .lines(let lines):
            diffTitle.accessibilityValue = "ready"
            let body = UIFont.monospacedSystemFont(ofSize: 13, weight: .regular)
            let text = NSMutableAttributedString()
            for (index, line) in lines.enumerated() {
                let (prefix, color): (String, UIColor) = switch line.kind {
                case .hunk: ("", .secondaryLabel)
                case .removed: ("-", .systemRed)
                case .added: ("+", .systemGreen)
                case .note: ("", .secondaryLabel)
                }
                text.append(NSAttributedString(
                    string: (index == 0 ? "" : "\n") + prefix + line.text,
                    attributes: [.font: body, .foregroundColor: color]
                ))
            }
            if diff.attributedText != text { diff.attributedText = text }
        }
    }

    private func loadOlder() {
        guard let workspace, let attachment, let review else { return }
        _ = workspace.loadOlderReview(attachment: attachment, view: review)
    }

    func numberOfSections(in tableView: UITableView) -> Int { records.count }

    func tableView(_ tableView: UITableView, titleForHeaderInSection section: Int) -> String? {
        let record = records[section]
        return record.commit.map { "\(record.agent) · \(String($0.prefix(8)))" } ?? record.agent
    }

    func tableView(_ tableView: UITableView, numberOfRowsInSection section: Int) -> Int {
        records[section].files.count
    }

    func tableView(_ tableView: UITableView, cellForRowAt indexPath: IndexPath) -> UITableViewCell {
        let file = records[indexPath.section].files[indexPath.row]
        let cell = tableView.dequeueReusableCell(withIdentifier: "File", for: indexPath)
        var content = cell.defaultContentConfiguration()
        content.text = file.path
        content.secondaryText = file.hasText ? file.change : "\(file.change) · No text reported"
        cell.contentConfiguration = content
        cell.accessibilityIdentifier = "direct-review-file-\(records[indexPath.section].id)-\(indexPath.row)"
        return cell
    }

    func tableView(_ tableView: UITableView, didSelectRowAt indexPath: IndexPath) {
        tableView.deselectRow(at: indexPath, animated: true)
        guard let workspace, let attachment, let review else { return }
        _ = workspace.showReviewDiff(
            attachment: attachment, view: review, record: records[indexPath.section].id, file: UInt32(indexPath.row)
        )
        refresh(workspace, attachment: attachment)
    }

    func retire(_ workspace: WorkspaceControl?) {
        if let workspace, let attachment, let review {
            _ = workspace.closeReview(attachment: attachment, view: review)
        }
        review = nil
        attachment = nil
        self.workspace = nil
    }
}
