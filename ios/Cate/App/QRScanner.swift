// Scanning workspace pairing QR codes (client feature `camera`).

import SwiftUI
import VisionKit

enum QRScanner {
    /// The device has a camera that can scan.
    @MainActor static var isSupported: Bool { DataScannerViewController.isSupported }

    /// It has one, and Cate may use it.
    @MainActor static var isAvailable: Bool {
        DataScannerViewController.isSupported && DataScannerViewController.isAvailable
    }

    /// The QR code's universal link, or the app scheme the link's web page
    /// opens (cate's `isPairingLink`).
    static func isPairingLink(_ text: String) -> Bool {
        text.hasPrefix("https://connect.cate.cero-ai.com/pair#") || text.lowercased().hasPrefix("cate://pair?")
    }
}

/// The camera, looking for a pairing QR code: reports the first it sees.
struct QRScannerView: UIViewControllerRepresentable {
    /// The camera runs.
    let active: Bool
    let scanned: (String) -> Void

    func makeCoordinator() -> Coordinator { Coordinator(scanned: scanned, accepts: QRScanner.isPairingLink) }

    func makeUIViewController(context: Context) -> DataScannerViewController {
        let scanner = DataScannerViewController(
            recognizedDataTypes: [.barcode(symbologies: [.qr])],
            qualityLevel: .balanced,
            isGuidanceEnabled: false,
            isHighlightingEnabled: true
        )
        scanner.delegate = context.coordinator
        return scanner
    }

    func updateUIViewController(_ scanner: DataScannerViewController, context: Context) {
        let active = active
        // Not before the scanner is on screen.
        DispatchQueue.main.async {
            if active { try? scanner.startScanning() } else { scanner.stopScanning() }
        }
    }

    static func dismantleUIViewController(_ scanner: DataScannerViewController, coordinator: Coordinator) {
        scanner.stopScanning()
    }

    @MainActor
    final class Coordinator: NSObject, DataScannerViewControllerDelegate {
        private var scanned: ((String) -> Void)?
        private let accepts: (String) -> Bool

        init(scanned: @escaping (String) -> Void, accepts: @escaping (String) -> Bool) {
            self.scanned = scanned
            self.accepts = accepts
        }

        func dataScanner(_ scanner: DataScannerViewController, didAdd items: [RecognizedItem], allItems: [RecognizedItem]) {
            for item in items {
                guard case .barcode(let barcode) = item,
                      let text = barcode.payloadStringValue,
                      accepts(text),
                      let scanned else { continue }
                // Once: the scanner keeps reporting while it closes.
                self.scanned = nil
                UINotificationFeedbackGenerator().notificationOccurred(.success)
                scanned(text)
                return
            }
        }
    }
}
