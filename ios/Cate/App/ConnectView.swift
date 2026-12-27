// Connecting this phone to a computer and all its workspaces, once per
// computer: the sheet is the camera, looking for the pairing QR code the
// computer shows. Typing the code is the way without it: from the camera, or
// at once when there is none or Cate may not use it. The QR code's pairing
// link is only ever scanned, here or by the Camera app (which opens Cate with
// it, `link`); it is never typed or pasted.

import AVFoundation
import SwiftUI

struct ConnectView: View {
    @Environment(CoreHost.self) private var core
    @Environment(\.dismiss) private var dismiss
    /// A scanned link that opened the app: connect with it at once.
    let link: String?
    let connected: () -> Void

    private enum Camera {
        case asking, ready, denied, missing
    }

    @State private var camera = Camera.asking
    @State private var typing = false
    @State private var busy = false
    @State private var error: String?
    /// A new scanner after a code that did not connect: each reports once.
    @State private var attempt = 0

    var body: some View {
        NavigationStack {
            Group {
                if link != nil {
                    linked
                } else {
                    switch camera {
                    case .asking: Color.black.ignoresSafeArea()
                    case .ready: scanner
                    case .denied, .missing: codeEntry
                    }
                }
            }
            .navigationTitle("Connect a computer")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel", systemImage: "xmark") { dismiss() }.disabled(busy)
                }
            }
            .navigationDestination(isPresented: $typing) {
                codeEntry
                    .navigationTitle("Enter code")
                    .navigationBarTitleDisplayMode(.inline)
            }
        }
        .presentationDragIndicator(.visible)
        .interactiveDismissDisabled(busy)
        .task {
            if let link { await connect(link) } else { await openCamera() }
        }
        // What went wrong on one page says nothing on the other.
        .onChange(of: typing) { error = nil }
    }

    /// The link that opened the app is connecting, or did not.
    private var linked: some View {
        VStack(spacing: 16) {
            if let error {
                ContentUnavailableView("Could not connect", systemImage: "exclamationmark.triangle", description: Text(error))
            } else {
                ProgressView().controlSize(.large)
                Text("Connecting to the computer").foregroundStyle(.theme(\.textSecondary))
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(.theme(\.background))
    }

    private var scanner: some View {
        // Off while the code is typed over it.
        QRScannerView(active: !typing && !busy) { scanned in
            Task { await connect(scanned) }
        }
        .id(attempt)
        .ignoresSafeArea()
        .overlay { ScanFrame().padding(.bottom, 120) }
        .overlay(alignment: .bottom) { scanControls }
        .toolbarBackgroundVisibility(.hidden, for: .navigationBar)
        .toolbarColorScheme(.dark, for: .navigationBar)
    }

    private var scanControls: some View {
        GlassEffectContainer(spacing: 12) {
            VStack(spacing: 12) {
                Group {
                    if busy {
                        HStack(spacing: 10) {
                            ProgressView()
                            Text("Connecting to the computer")
                        }
                    } else if let error {
                        VStack(spacing: 10) {
                            Label(error, systemImage: "exclamationmark.triangle")
                            Button("Scan again") {
                                self.error = nil
                                attempt += 1
                            }
                            .fontWeight(.semibold)
                        }
                    } else {
                        Text("On the computer, choose Share in Cate, then Pair a device. Point the camera at the QR code.")
                    }
                }
                .font(.callout)
                .multilineTextAlignment(.center)
                .padding(.horizontal, 20)
                .padding(.vertical, 14)
                .frame(maxWidth: .infinity)
                .glassEffect(.regular, in: .rect(cornerRadius: 24))
                Button { typing = true } label: {
                    Label("Enter code instead", systemImage: "keyboard")
                        .frame(maxWidth: .infinity)
                }
                .buttonStyle(.glass)
                .controlSize(.large)
                .foregroundStyle(.white)
                .disabled(busy)
            }
        }
        .padding(.horizontal, 20)
        .padding(.bottom, 12)
        .animation(.snappy, value: busy)
        .animation(.snappy, value: error)
        // Over the camera, whatever the theme.
        .environment(\.colorScheme, .dark)
    }

    private var codeEntry: some View {
        CodeEntry(cameraDenied: camera == .denied, busy: busy, error: error) { code in
            guard !QRScanner.isPairingLink(code) else {
                error = "That is the QR code's link. Scan the QR code, or type the code shown below it."
                return
            }
            Task { await connect(code) }
        }
    }

    /// Asks for the camera the first time; the scanner needs the answer.
    private func openCamera() async {
        guard QRScanner.isSupported else { camera = .missing; return }
        let allowed = await AVCaptureDevice.requestAccess(for: .video)
        camera = !allowed ? .denied : QRScanner.isAvailable ? .ready : .missing
    }

    private func connect(_ input: String) async {
        guard !busy else { return }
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

/// The corners of the square the QR code goes in.
private struct ScanFrame: View {
    var body: some View {
        RoundedRectangle(cornerRadius: 36, style: .continuous)
            .stroke(.white.opacity(0.9), style: StrokeStyle(lineWidth: 4, lineCap: .round))
            .frame(width: 240, height: 240)
            .mask {
                // Only the corners: the middle of each side is cut out.
                ZStack {
                    Rectangle().frame(width: 260, height: 260)
                    Rectangle().frame(width: 120, height: 260).blendMode(.destinationOut)
                    Rectangle().frame(width: 260, height: 120).blendMode(.destinationOut)
                }
                .compositingGroup()
            }
            .allowsHitTesting(false)
            .accessibilityHidden(true)
    }
}

/// Typing the pairing code the computer shows below its QR code.
private struct CodeEntry: View {
    let cameraDenied: Bool
    let busy: Bool
    let error: String?
    let connect: (String) -> Void
    @Environment(\.palette) private var palette
    @State private var code = ""
    @FocusState private var focused: Bool

    private var trimmed: String { code.trimmingCharacters(in: .whitespacesAndNewlines) }

    var body: some View {
        Form {
            Section {
                TextField("XXXX-XXXX-XXXX-XXXX-XXXX-XXXX-XXXX-XXXX-XXXX", text: $code, axis: .vertical)
                    .font(.body.monospaced())
                    .textInputAutocapitalization(.characters)
                    .autocorrectionDisabled()
                    .lineLimit(2...3)
                    .focused($focused)
                    .disabled(busy)
                    .onSubmit(submit)
                PasteButton(payloadType: String.self) { texts in
                    guard let text = texts.first else { return }
                    Task { @MainActor in code = text }
                }
                .buttonBorderShape(.capsule)
                .disabled(busy)
            } footer: {
                Text("On the computer, choose Share in Cate, then Pair a device, or run `cate serve`. The code is below the QR code.")
            }
            .listRowBackground(ThemeSurface())
            if let error {
                Section { Label(error, systemImage: "exclamationmark.triangle") }
                    .listRowBackground(ThemeSurface())
            }
            if cameraDenied, let settings = URL(string: UIApplication.openSettingsURLString) {
                Section {
                    Link(destination: settings) { Label("Allow the camera in Settings", systemImage: "camera") }
                } footer: {
                    Text("With the camera, Cate scans the QR code instead.")
                }
                .listRowBackground(ThemeSurface())
            }
        }
        .scrollContentBackground(.hidden)
        .background(.theme(\.background))
        .headerFade(palette.background)
        .safeAreaInset(edge: .bottom) {
            Button(action: submit) {
                Group {
                    if busy { ProgressView() } else { Text("Connect").fontWeight(.semibold) }
                }
                .frame(maxWidth: .infinity)
            }
            .buttonStyle(.glassProminent)
            .controlSize(.large)
            .disabled(trimmed.isEmpty || busy)
            .padding(.horizontal, 20)
            .padding(.bottom, 12)
        }
        .onAppear { focused = true }
    }

    private func submit() {
        guard !trimmed.isEmpty, !busy else { return }
        connect(trimmed)
    }
}

private struct ThemeSurface: View {
    var body: some View { Rectangle().fill(.theme(\.surface)) }
}
