// No screen of the app hides the navigation bar: without it, a screen has no
// back button and no swipe back. Should anything hide it all the same, it comes
// back at once, and the log says who did.

import os
import SwiftUI

extension View {
    /// Keeps the bar of the navigation stack this view is in on screen, from
    /// when the view first appears and for every screen pushed over it. Home
    /// has it, and the screens a notification opens before home appeared.
    func keepsNavigationBar() -> some View {
        background(NavigationBarGuard().accessibilityHidden(true))
    }
}

private struct NavigationBarGuard: UIViewControllerRepresentable {
    func makeUIViewController(context: Context) -> Controller { Controller() }
    func updateUIViewController(_ controller: Controller, context: Context) {}

    final class Controller: UIViewController {
        private static let log = Logger(subsystem: Bundle.main.bundleIdentifier ?? "Cate", category: "navigation")
        private weak var guarded: UINavigationController?
        private var observation: NSKeyValueObservation?

        override func loadView() {
            view = UIView()
            view.isUserInteractionEnabled = false
        }

        override func viewIsAppearing(_ animated: Bool) {
            super.viewIsAppearing(animated)
            guard let navigation = navigationController, navigation !== guarded else { return }
            guarded = navigation
            // The bar's own: the controller's `isNavigationBarHidden` tells no
            // observer. It changes inside the call that hides it.
            observation = navigation.navigationBar.observe(\.isHidden, options: [.initial]) { [weak navigation] bar, _ in
                MainActor.assumeIsolated {
                    guard bar.isHidden else { return }
                    let callers = Thread.callStackSymbols.joined(separator: "\n")
                    // Once what hid it is done.
                    Task { @MainActor in
                        guard let navigation, navigation.isNavigationBarHidden else { return }
                        Self.log.fault("The navigation bar was hidden by:\n\(callers, privacy: .public)")
                        navigation.setNavigationBarHidden(false, animated: false)
                    }
                }
            }
        }
    }
}
