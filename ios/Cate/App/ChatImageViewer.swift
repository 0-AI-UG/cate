// A chat's image, large over the chat: pinch or double tap to zoom, drag down
// or close to get back to where the chat was. It is read again in full, with
// the row's preview shown meanwhile. "Open on canvas" opens its file in a
// panel, as a tap on any other file of a chat does.

import SwiftUI

/// The image a chat shows large.
struct ChatImage: Identifiable {
    let id: String
    let source: ChatSource
}

extension EnvironmentValues {
    /// Shows one of the chat's images large, over the chat.
    @Entry var showChatImage: (ChatImage) -> Void = { _ in }
}

struct ChatImageViewer: View {
    @Environment(CoreHost.self) private var core
    @Environment(\.dismiss) private var dismiss
    let shown: ChatImage
    let navigate: (PanelRoute) -> Void
    @State private var image: UIImage?
    @State private var failed = false
    @State private var opening = false
    @State private var refusal: String?

    var body: some View {
        ZStack {
            Color.black.ignoresSafeArea()
            if let image = image ?? ChatFileCache.cachedImage(shown.id, shown.source) {
                ZoomableImage(image: image, dismiss: { dismiss() })
                    .ignoresSafeArea()
                    .accessibilityElement()
                    .accessibilityLabel("Image")
                    .accessibilityAddTraits(.isImage)
                    .accessibilityIdentifier("chat-image")
            } else if failed {
                ContentUnavailableView("Not available", systemImage: "questionmark.folder")
            } else {
                ProgressView()
            }
        }
        .overlay(alignment: .top) {
            HStack {
                Button("Close", systemImage: "xmark") { dismiss() }
                    .labelStyle(.iconOnly)
                    .buttonBorderShape(.circle)
                Spacer()
                Button(action: open) {
                    Label("Open on canvas", systemImage: "rectangle.on.rectangle")
                        .opacity(opening ? 0 : 1)
                        .overlay { if opening { ProgressView() } }
                }
                .disabled(opening)
            }
            .buttonStyle(.glass)
            .controlSize(.large)
            .padding(.horizontal, 16)
            .padding(.top, 8)
        }
        .environment(\.colorScheme, .dark)
        .chatFileRefusal($refusal)
        .task {
            let full = await ChatFileCache.fullImage(shown.id, shown.source, core)
            if Task.isCancelled { return }
            image = full
            failed = full == nil
        }
    }

    private func open() {
        opening = true
        Task {
            do {
                if let route = try await core.openChatFile(shown.id, shown.source) {
                    dismiss()
                    navigate(route)
                }
            } catch {
                refusal = error.localizedDescription
            }
            opening = false
        }
    }
}

private struct ZoomableImage: UIViewRepresentable {
    let image: UIImage
    let dismiss: () -> Void

    func makeUIView(context: Context) -> ZoomView { ZoomView() }

    func updateUIView(_ view: ZoomView, context: Context) {
        view.dismiss = dismiss
        view.show(image)
    }
}

private final class ZoomView: UIScrollView, UIScrollViewDelegate {
    var dismiss: () -> Void = {}
    private let imageView = UIImageView()
    /// The size the image was last fitted to.
    private var fitted = CGSize.zero

    /// How far down a slow drag closes it; a flick does sooner.
    private static let closeDistance: CGFloat = 60

    init() {
        super.init(frame: .zero)
        delegate = self
        contentInsetAdjustmentBehavior = .never
        showsVerticalScrollIndicator = false
        showsHorizontalScrollIndicator = false
        alwaysBounceVertical = true
        addSubview(imageView)
        let tap = UITapGestureRecognizer(target: self, action: #selector(toggleZoom))
        tap.numberOfTapsRequired = 2
        addGestureRecognizer(tap)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    /// The full image takes the preview's place without losing the zoom.
    func show(_ image: UIImage) {
        guard imageView.image !== image else { return }
        let first = imageView.image == nil
        imageView.image = image
        if first { setNeedsLayout() } else { limitZoom() }
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        guard bounds.size != fitted, bounds.width > 0, bounds.height > 0,
              let size = imageView.image?.size, size.width > 0, size.height > 0 else { return }
        fitted = bounds.size
        zoomScale = 1
        let fit = min(bounds.width / size.width, bounds.height / size.height)
        imageView.frame = CGRect(x: 0, y: 0, width: size.width * fit, height: size.height * fit)
        contentSize = imageView.frame.size
        limitZoom()
        center()
        contentOffset = CGPoint(x: -contentInset.left, y: -contentInset.top)
    }

    /// Far enough in to read a tall page's text.
    private func limitZoom() {
        guard let image = imageView.image, imageView.bounds.width > 0 else { return }
        maximumZoomScale = max(4, image.size.width / imageView.bounds.width)
    }

    /// An image smaller than the screen stays in its middle.
    private func center() {
        contentInset = UIEdgeInsets(top: max(0, (bounds.height - contentSize.height) / 2),
                                    left: max(0, (bounds.width - contentSize.width) / 2), bottom: 0, right: 0)
    }

    @objc private func toggleZoom(_ tap: UITapGestureRecognizer) {
        guard zoomScale <= 1.01 else { return setZoomScale(1, animated: true) }
        // At least as wide as the screen: a tall page becomes readable.
        let scale = min(maximumZoomScale, max(2.5, bounds.width / max(imageView.bounds.width, 1)))
        let point = tap.location(in: imageView)
        let size = CGSize(width: bounds.width / scale, height: bounds.height / scale)
        zoom(to: CGRect(x: point.x - size.width / 2, y: point.y - size.height / 2, width: size.width, height: size.height), animated: true)
    }

    func viewForZooming(in scrollView: UIScrollView) -> UIView? { imageView }

    func scrollViewDidZoom(_ scrollView: UIScrollView) { center() }

    func scrollViewWillEndDragging(_ scrollView: UIScrollView, withVelocity velocity: CGPoint, targetContentOffset: UnsafeMutablePointer<CGPoint>) {
        guard zoomScale <= 1.01 else { return }
        let pulled = -(contentOffset.y + contentInset.top)
        if pulled > Self.closeDistance || (pulled > 10 && velocity.y < -0.5) { dismiss() }
    }
}
