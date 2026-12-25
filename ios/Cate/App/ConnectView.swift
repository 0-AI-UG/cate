// Connecting this phone to a computer and all its workspaces, once per
// computer: scan the pairing QR code the computer shows, or type its code. The
// QR code's pairing link is only ever scanned, here or by the Camera app
// (which opens Cate with it, `link`); it is never typed or pasted.

import SwiftUI

struct ConnectView: View {
    @Environment(CoreHost.self) private var core
    @Environment(\.dismiss) private var dismiss
    /// A scanned link that opened the app: connect with it at once.
    let link: String?
    let connected: () -> Void

    @State private var code = ""
    @State private var busy = false
    @State private var scanning = false
    @State private var error: String?

    private var trimmedCode: String { code.trimmingCharacters(in: .whitespacesAndNewlines) }

    var body: some View {
        NavigationStack {
            Form {
                if busy && link != nil {
                    Section {
                        LabeledContent("Connecting to the computer") { ProgressView() }
                    }
                } else {
                    if QRScanner.isAvailable {
                        Section {
                            Button("Scan QR code", systemImage: "qrcode.viewfinder") { scanning = true }
                                .disabled(busy)
                        }
                    }
                    Section {
                        TextField("XXXX-XXXX-XXXX-XXXX-XXXX-XXXX-XXXX-XXXX-XXXX", text: $code, axis: .vertical)
                            .font(.body.monospaced())
                            .textInputAutocapitalization(.characters)
                            .autocorrectionDisabled()
                            .lineLimit(2...3)
                            .disabled(busy)
                            .onSubmit { Task { await connectWithCode() } }
                        if UIPasteboard.general.hasStrings {
                            Button("Paste", systemImage: "doc.on.clipboard") {
                                code = UIPasteboard.general.string ?? code
                            }
                            .disabled(busy)
                        }
                    } header: {
                        Text(QRScanner.isAvailable ? "Or type the code" : "Pairing code")
                    } footer: {
                        Text("Connects this phone to a computer and all its workspaces. On the computer, choose Connect a Device in Cate, then Show a code, or run `cate serve`.")
                    }
                }
                if let error {
                    Section { Text(error).foregroundStyle(.red) }
                }
            }
            .scrollContentBackground(.hidden)
            .background(.theme(\.background))
            .navigationTitle("Connect a computer")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }.disabled(busy)
                }
                ToolbarItem(placement: .confirmationAction) {
                    if busy {
                        ProgressView()
                    } else {
                        Button("Connect") { Task { await connectWithCode() } }.disabled(trimmedCode.isEmpty)
                    }
                }
            }
            .fullScreenCover(isPresented: $scanning) {
                QRScannerView { scanned in
                    scanning = false
                    Task { await connect(scanned) }
                } cancel: {
                    scanning = false
                }
            }
        }
        .interactiveDismissDisabled(busy)
        .task {
            if let link { await connect(link) }
        }
    }

    private func connectWithCode() async {
        guard !trimmedCode.isEmpty, !busy else { return }
        if QRScanner.isPairingLink(trimmedCode) {
            error = "That is the QR code's link. Scan the QR code, or type the code shown below it."
            return
        }
        await connect(trimmedCode)
    }

    private func connect(_ input: String) async {
        busy = true
        error = nil
        let result = await core.pair(input)
        busy = false
        if result.ok {
            connected()
        } else {
            error = result.message ?? "Could not connect."
        }
    }
}
