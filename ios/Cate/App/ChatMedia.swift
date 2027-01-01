// What a chat shows besides words: files (sent with a prompt, shown or linked
// by a reply, made or looked at in a step) as small previews, and the agents
// its agent started. A preview is fetched when its row shows
// (`agents.preview`), scaled down once and kept in memory, and on disk for the
// next launch (`ChatFileStore`); a tap shows an image large over the chat
// (`ChatImageViewer`) and opens any other file in a file panel.

import ImageIO
import SwiftUI
import WebKit

/// The chat a row belongs to.
struct ChatSource: Hashable {
    let workspaceId: String
    let panelId: String
    let subagentId: String?
}

/// The chat of an agent the panel's agent started.
struct SubagentRoute: Hashable {
    let workspaceId: String
    let panelId: String
    let subagent: Subagent
}

extension EnvironmentValues {
    @Entry var chatSource: ChatSource?
}

/// What a file's preview draws.
enum ChatFilePreview: Sendable {
    case image(UIImage)
    case markdown(String)
}

@MainActor
enum ChatFileCache {
    private final class Entry {
        let preview: ChatFilePreview
        /// When the computer sent it.
        let at: Date
        init(_ preview: ChatFilePreview, at: Date) { (self.preview, self.at) = (preview, at) }
    }
    private static let previews: NSCache<NSString, Entry> = {
        let cache = NSCache<NSString, Entry>()
        cache.totalCostLimit = 96 * 1024 * 1024
        return cache
    }()
    /// A preview's longest side, in pixels.
    nonisolated private static let maxPixels = 900
    /// The same for an image shown large: enough to zoom in, and bounded.
    nonisolated private static let maxFullPixels = 4096
    /// A file may change under its path: a preview older than this is read
    /// again when its row shows, while the old one stays on screen. What a
    /// CLI's store holds under its own id never changes.
    private static let fresh: TimeInterval = 10

    private static func key(_ id: String, _ source: ChatSource) -> NSString {
        [source.workspaceId, source.panelId, source.subagentId ?? "", id].joined(separator: "\u{0}") as NSString
    }

    static func cached(_ id: String, _ source: ChatSource) -> ChatFilePreview? { previews.object(forKey: key(id, source))?.preview }

    static func cachedImage(_ id: String, _ source: ChatSource) -> UIImage? {
        if case .image(let image) = cached(id, source) { image } else { nil }
    }

    /// What was on screen last, also before this launch; `load` makes sure it
    /// is still so.
    static func kept(_ id: String, _ source: ChatSource) async -> ChatFilePreview? {
        if let preview = cached(id, source) { return preview }
        let key = key(id, source)
        guard let (preview, at) = await fromDisk(key as String, source.workspaceId, maxPixels: maxPixels) else { return nil }
        // The computer may have answered meanwhile.
        if previews.object(forKey: key) == nil { remember(Entry(preview, at: at), key) }
        return cached(id, source) ?? preview
    }

    static func load(_ id: String, _ source: ChatSource, _ core: CoreHost) async -> ChatFilePreview? {
        let key = key(id, source)
        let entry = previews.object(forKey: key)
        if let entry, isCurrent(id, entry.at) { return entry.preview }
        guard let preview = await read(id, source, core, key: key as String, maxPixels: maxPixels) else { return entry?.preview }
        remember(Entry(preview, at: .now), key)
        return preview
    }

    /// Shows an image in full: the one on disk, then the computer's if that
    /// may be another by now. Not kept in memory, for its size. False when
    /// there is none.
    static func showFull(_ id: String, _ source: ChatSource, _ core: CoreHost, show: (UIImage) -> Void) async -> Bool {
        let key = key(id, source) as String + "\u{0}full"
        let kept = await fromDisk(key, source.workspaceId, maxPixels: maxFullPixels)
        if let kept, case .image(let image) = kept.preview {
            show(image)
            if isCurrent(id, kept.at) { return true }
        }
        guard case .image(let image) = await read(id, source, core, key: key, maxPixels: maxFullPixels) else { return kept != nil }
        show(image)
        return true
    }

    private static func isCurrent(_ id: String, _ at: Date) -> Bool { !id.hasPrefix("/") || at.timeIntervalSinceNow > -fresh }

    private static func remember(_ entry: Entry, _ key: NSString) {
        let cost = if case .image(let image) = entry.preview { Int(image.size.width * image.size.height * 4) } else { 16 * 1024 }
        previews.setObject(entry, forKey: key, cost: cost)
    }

    /// What the computer has, kept on disk under `key`.
    private static func read(_ id: String, _ source: ChatSource, _ core: CoreHost, key: String, maxPixels: Int) async -> ChatFilePreview? {
        #if DEBUG
        if id.hasPrefix("fixture:") { return await fixture(String(id.dropFirst(8))) }
        #endif
        if TextPreview.kind(id) == .html {
            guard let image = await ChatPageSnapshot.take({ try await core.filePage(source.workspaceId, path: id, configure: $0) }) else { return nil }
            if let data = image.pngData() { await toDisk(key, source.workspaceId, type: "image/png", data: data) }
            return .image(image)
        }
        var params: [String: Any] = ["workspaceId": source.workspaceId, "panelId": source.panelId, "id": id]
        if let subagentId = source.subagentId { params["subagentId"] = subagentId }
        // The computer sends a small one, unless it is shown large.
        if maxPixels == Self.maxPixels { params["maxPixels"] = maxPixels }
        guard let answer = try? await core.call("agents.preview", params, as: ChatFileData?.self),
              let data = Data(base64Encoded: answer.data),
              let preview = await decode(answer.type, data, maxPixels: maxPixels) else { return nil }
        await toDisk(key, source.workspaceId, type: answer.type, data: data)
        return preview
    }

    @concurrent
    nonisolated private static func fromDisk(_ key: String, _ workspaceId: String, maxPixels: Int) async -> (preview: ChatFilePreview, at: Date)? {
        guard let kept = ChatFileStore.shared.load(key, workspaceId: workspaceId),
              let preview = await decode(kept.type, kept.data, maxPixels: maxPixels) else { return nil }
        return (preview, kept.at)
    }

    @concurrent
    nonisolated private static func toDisk(_ key: String, _ workspaceId: String, type: String, data: Data) async {
        ChatFileStore.shared.save(key, workspaceId: workspaceId, type: type, data: data)
    }

    /// As much of a text as a preview has room for.
    nonisolated private static func start(of text: String) -> String {
        text.split(separator: "\n", omittingEmptySubsequences: false).prefix(18).joined(separator: "\n").prefix(900).description
    }

    @concurrent
    nonisolated private static func decode(_ type: String, _ data: Data, maxPixels: Int) async -> ChatFilePreview? {
        if type == "text/markdown" { return .markdown(start(of: String(decoding: data, as: UTF8.self))) }
        guard let source = CGImageSourceCreateWithData(data as CFData, nil) else { return nil }
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceShouldCacheImmediately: true,
            kCGImageSourceThumbnailMaxPixelSize: maxPixels,
        ]
        return CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary).map { .image(UIImage(cgImage: $0)) }
    }

    #if DEBUG
    private static func fixture(_ name: String) async -> ChatFilePreview? {
        switch TextPreview.kind(name) {
        case .markdown: .markdown("# Plan\n\n1. Read the **insets** once\n2. Fade the header\n\n| Step | State |\n|---|---|\n| One | Done |")
        case .html:
            await ChatPageSnapshot.take { configure in
                let page = WebPageController(store: .nonPersistent(), route: { _ in }, configure: configure)
                page.webView.loadHTMLString("<meta name=viewport content='width=device-width'><body style='font:17px system-ui;margin:0'><h1 style='background:#245;color:#fff;padding:20px;margin:0'>Report</h1><p style='padding:20px'>Everything passed.</p>", baseURL: nil)
                return page
            }.map { .image($0) }
        default: UIImage(systemName: name).map { .image($0) }
        }
    }
    #endif
}

/// Pages drawn once off screen, one after another, as an image: a chat keeps
/// no live web views. Their scripts do not run until the file is opened.
@MainActor
private enum ChatPageSnapshot {
    private static var last: Task<UIImage?, Never>?
    private static let size = CGSize(width: 390, height: 270)

    static func take(_ open: @escaping @MainActor (@escaping @MainActor (WKWebViewConfiguration) -> Void) async throws -> WebPageController) async -> UIImage? {
        let before = last
        let own = Task { () -> UIImage? in
            _ = await before?.value
            guard let page = try? await open({ $0.defaultWebpagePreferences.allowsContentJavaScript = false }) else { return nil }
            let view = page.webView
            view.frame = CGRect(origin: .zero, size: size)
            let loading = Loading()
            view.navigationDelegate = loading
            guard await loading.finished() else { return nil }
            return try? await view.takeSnapshot(configuration: nil)
        }
        last = own
        return await own.value
    }

    private final class Loading: NSObject, WKNavigationDelegate {
        private var done: Bool?
        private var waiting: CheckedContinuation<Bool, Never>?

        /// Whether the page came, within a few seconds.
        func finished() async -> Bool {
            if let done { return done }
            let timeout = Task { [weak self] in
                try? await Task.sleep(for: .seconds(8))
                self?.end(false)
            }
            defer { timeout.cancel() }
            return await withCheckedContinuation { waiting = $0 }
        }

        private func end(_ came: Bool) {
            guard done == nil else { return }
            done = came
            waiting?.resume(returning: came)
            waiting = nil
        }

        func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) { end(true) }
        func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: any Error) { end(false) }
        func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: any Error) { end(false) }
        func webView(_ webView: WKWebView, decidePolicyFor response: WKNavigationResponse) async -> WKNavigationResponsePolicy {
            if let status = (response.response as? HTTPURLResponse)?.statusCode, status >= 400 {
                end(false)
                return .cancel
            }
            return .allow
        }
    }
}

/// Previews in a row that scrolls sideways. Each has its size before its
/// content arrives, so nothing under it moves.
struct ChatFiles: View {
    let ids: [String]
    let imageSide: CGFloat
    var trailing = false

    var body: some View {
        if !ids.isEmpty {
            ScrollView(.horizontal) {
                HStack(alignment: .top, spacing: 8) {
                    ForEach(Array(ids.enumerated()), id: \.offset) { _, id in ChatFile(id: id, imageSide: imageSide) }
                }
            }
            .scrollIndicators(.hidden)
            .scrollClipDisabled()
            .defaultScrollAnchor(trailing ? .trailing : .leading, for: .alignment)
            .frame(height: ids.map { ChatFile.size($0, imageSide: imageSide).height }.max())
        }
    }
}

private struct ChatFile: View {
    @Environment(CoreHost.self) private var core
    @Environment(\.chatSource) private var source
    @Environment(\.navigate) private var navigate
    @Environment(\.showChatImage) private var showImage
    let id: String
    let imageSide: CGFloat
    @State private var preview: ChatFilePreview?
    @State private var failed = false
    @State private var opening = false
    /// Why it did not open.
    @State private var refusal: String?

    /// Markdown and pages: a card with the file's name.
    private static func isDocument(_ id: String) -> Bool { TextPreview.kind(id) != nil }

    static func size(_ id: String, imageSide: CGFloat) -> CGSize {
        isDocument(id) ? CGSize(width: 260, height: 180) : CGSize(width: imageSide, height: imageSide)
    }

    var body: some View {
        let shown = preview ?? source.flatMap { ChatFileCache.cached(id, $0) }
        let size = Self.size(id, imageSide: imageSide)
        let name = (id as NSString).lastPathComponent
        Button(action: open) {
            VStack(spacing: 0) {
                if Self.isDocument(id) {
                    HStack(spacing: 6) {
                        Image(systemName: TextPreview.kind(id) == .html ? "globe" : "doc.text")
                        Text(name).lineLimit(1).truncationMode(.middle)
                        Spacer(minLength: 0)
                        if opening { ProgressView().controlSize(.mini) }
                    }
                    .font(.caption.weight(.medium))
                    .foregroundStyle(.theme(\.textSecondary))
                    .padding(.horizontal, 12)
                    .frame(height: 34)
                }
                content(shown)
            }
            .frame(width: size.width, height: size.height, alignment: .top)
            .background(.theme(\.raised))
            .clipShape(.rect(cornerRadius: 16))
            .contentShape(.rect(cornerRadius: 16))
        }
        .buttonStyle(.plain)
        .disabled(failed && shown == nil)
        .accessibilityLabel(Self.isDocument(id) ? name : "Image")
        .accessibilityHint(Self.isDocument(id) ? "Opens the file" : "Shows it large")
        .chatFileRefusal($refusal)
        .task(id: id) {
            guard let source else { return }
            if let kept = await ChatFileCache.kept(id, source), !Task.isCancelled { preview = kept }
            let loaded = await ChatFileCache.load(id, source, core)
            if Task.isCancelled { return }
            if let loaded { preview = loaded }
            failed = loaded == nil
        }
    }

    @ViewBuilder
    private func content(_ shown: ChatFilePreview?) -> some View {
        switch shown {
        case .image(let image):
            // Takes the room it is given, whatever the image's own size.
            Color.clear.overlay(alignment: Self.isDocument(id) ? .top : .center) { Image(uiImage: image).resizable().scaledToFill() }.clipped()
        case .markdown(let text):
            Color.clear.overlay(alignment: .topLeading) {
                MarkdownText(text: text, selectable: false).equatable()
                    .frame(width: 380, alignment: .leading)
                    .fixedSize()
                    .scaleEffect(0.62, anchor: .topLeading)
                    .padding(.leading, 12)
            }
            .clipped()
            .allowsHitTesting(false)
        case nil:
            ZStack {
                if failed {
                    Label("Not available", systemImage: "questionmark.folder").labelStyle(.iconOnly).foregroundStyle(.theme(\.textMuted))
                } else {
                    ProgressView()
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    /// An image large over the chat, any other file in a panel.
    private func open() {
        guard let source, !opening else { return }
        guard Self.isDocument(id) else { return showImage(ChatImage(id: id, source: source)) }
        opening = true
        Task {
            do {
                if let route = try await core.openChatFile(id, source) { navigate(route) }
            } catch {
                refusal = error.localizedDescription
            }
            opening = false
        }
    }
}

extension CoreHost {
    /// Opens a chat's file in a file panel, one already showing it when there
    /// is one; the route to it.
    func openChatFile(_ id: String, _ source: ChatSource) async throws -> PanelRoute? {
        var params: [String: Any] = ["workspaceId": source.workspaceId, "panelId": source.panelId, "id": id]
        if let subagentId = source.subagentId { params["subagentId"] = subagentId }
        return try await call("agents.openFile", params, as: String?.self).map { PanelRoute(workspaceId: source.workspaceId, panelId: $0) }
    }
}

extension View {
    /// Says why a chat's file did not open.
    func chatFileRefusal(_ refusal: Binding<String?>) -> some View {
        alert("Couldn't open this file", isPresented: Binding { refusal.wrappedValue != nil } set: { if !$0 { refusal.wrappedValue = nil } }) {
            Button("OK", role: .cancel) {}
        } message: {
            Text(refusal.wrappedValue ?? "")
        }
    }
}

/// The agents the agent started here: what each does and whether it still
/// does; a tap opens its chat.
struct SubagentsRow: View {
    @Environment(\.navigate) private var navigate
    @Environment(\.chatSource) private var source
    let subagents: [Subagent]

    var body: some View {
        VStack(spacing: 0) {
            ForEach(subagents) { subagent in
                if subagent.id != subagents.first?.id { Divider().padding(.leading, 44) }
                Button {
                    if let source { navigate(SubagentRoute(workspaceId: source.workspaceId, panelId: source.panelId, subagent: subagent)) }
                } label: {
                    HStack(spacing: 12) {
                        Group {
                            switch subagent.finished {
                            case true: Image(systemName: "checkmark.circle.fill").foregroundStyle(.theme(\.textMuted))
                            case false: ProgressView().controlSize(.small)
                            default: Image(systemName: "person.crop.circle").foregroundStyle(.theme(\.textMuted))
                            }
                        }
                        .frame(width: 20)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(subagent.title)
                                .font(.subheadline.weight(.medium))
                                .foregroundStyle(.theme(\.textPrimary))
                                .lineLimit(1)
                            Text(subagent.doing ?? [subagent.kind ?? "Subagent", subagent.finished == false ? "Working" : nil].compactMap(\.self).joined(separator: " · "))
                                .font(.caption)
                                .foregroundStyle(.theme(\.textSecondary))
                                .lineLimit(1)
                        }
                        Spacer(minLength: 0)
                        Image(systemName: "chevron.right")
                            .font(.caption2.weight(.semibold))
                            .foregroundStyle(.theme(\.textMuted))
                    }
                    .padding(.horizontal, 12)
                    .padding(.vertical, 10)
                    .contentShape(.rect)
                }
                .buttonStyle(.plain)
                .accessibilityElement(children: .combine)
                .accessibilityValue(subagent.finished.map { $0 ? "Finished" : "Working" } ?? "")
            }
        }
        .background(.theme(\.surface), in: .rect(cornerRadius: 16))
    }
}
