// A web view of a workspace, in the workspace's data store. Before a frame
// loads a loopback URL, `route` forwards its port to the runtime's machine
// (LoopbackPorts). The controller owns the web view so it outlives SwiftUI
// updates; `WebPage` puts it on screen.

import SwiftUI
import WebKit

@MainActor
class WebPageController: NSObject {
    let webView: WKWebView
    /// Forwards a loopback URL's port before a frame loads it.
    let route: (URL?) async -> Void

    init(store: WKWebsiteDataStore, route: @escaping (URL?) async -> Void, configure: (WKWebViewConfiguration) -> Void = { _ in }) {
        self.route = route
        let config = WKWebViewConfiguration()
        config.websiteDataStore = store
        config.allowsInlineMediaPlayback = true
        configure(config)
        webView = WKWebView(frame: .zero, configuration: config)
        webView.allowsBackForwardNavigationGestures = true
        #if DEBUG
        webView.isInspectable = true
        #endif
        super.init()
    }
}

struct WebPage: UIViewRepresentable {
    @Environment(\.palette) private var palette
    let controller: WebPageController
    /// A web page keeps the canvas every browser gives it (a page that sets no
    /// background counts on it); a file of the workspace sits on the theme's.
    var ownBackground = false

    func makeUIView(context: Context) -> WKWebView {
        let view = controller.webView
        view.isOpaque = ownBackground
        // The system's own edge under a header has a line.
        view.scrollView.topEdgeEffect.isHidden = true
        return view
    }

    func updateUIView(_ view: WKWebView, context: Context) {
        view.underPageBackgroundColor = ownBackground ? nil : UIColor(palette.canvas)
    }
}

extension WKWebView {
    /// Light or dark, by the color the page itself has at its edges.
    var pageScheme: ColorScheme { underPageBackgroundColor.resolvedColor(with: traitCollection).scheme }
}

extension UIColor {
    /// The scheme whose text reads on this color.
    var scheme: ColorScheme {
        var red: CGFloat = 0, green: CGFloat = 0, blue: CGFloat = 0, alpha: CGFloat = 0
        getRed(&red, green: &green, blue: &blue, alpha: &alpha)
        return 0.299 * red + 0.587 * green + 0.114 * blue > 0.5 ? .light : .dark
    }
}
