// What an agent asks to be allowed, answered in its chat: the command, shown
// whole, with Allow and Deny. The runtime gives the answer in the agent's
// terminal; what goes wrong is said here, and the terminal is a tap away.

import SwiftUI

/// The answer being given to what an agent asks (`ChatAsk`).
@MainActor
@Observable
final class AskAnswering {
    private(set) var ask: ChatAsk?
    private(set) var sending = false
    private(set) var failure: String?

    /// What the card draws with.
    var revision: String { "\(ask?.id ?? ""):\(sending):\(failure ?? "")" }

    func failure(for ask: ChatAsk) -> String? { self.ask?.id == ask.id ? failure : nil }

    func begin(_ ask: ChatAsk) {
        self.ask = ask
        sending = true
        failure = nil
    }

    func end(_ failure: String?) {
        sending = false
        self.failure = failure
    }
}

struct AgentAskCard: View {
    @Environment(\.palette) private var palette
    let ask: ChatAsk
    let answering: AskAnswering
    let answer: (String) -> Void
    let open: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            permission
            if let failure = answering.failure(for: ask) {
                Label(failure, systemImage: "exclamationmark.triangle")
                    .font(.footnote)
                    .foregroundStyle(palette.textPrimary)
            }
            Button("Open terminal", systemImage: "terminal", action: open)
                .buttonStyle(.borderless)
                .font(.footnote)
        }
        .padding(14)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(palette.surface, in: .rect(cornerRadius: 16))
        .overlay { RoundedRectangle(cornerRadius: 16).strokeBorder(palette.borderStrong, lineWidth: 0.5) }
        .disabled(answering.sending)
        .overlay(alignment: .topTrailing) { if answering.sending { ProgressView().padding(14) } }
    }

    @ViewBuilder
    private var permission: some View {
        Label("Allow this?", systemImage: "hand.raised").font(.callout.weight(.semibold))
        // Whole, however long: it is what gets allowed.
        Text(ask.request)
            .font(.footnote.monospaced())
            .textSelection(.enabled)
            .fixedSize(horizontal: false, vertical: true)
            .padding(10)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(palette.background, in: .rect(cornerRadius: 10))
            .accessibilityIdentifier("ask-request")
        if let detail = ask.detail {
            Text(detail)
                .font(.caption.monospaced())
                .foregroundStyle(palette.textSecondary)
                .fixedSize(horizontal: false, vertical: true)
        }
        HStack(spacing: 10) {
            Button { answer("deny") } label: { Text("Deny").frame(maxWidth: .infinity) }
                .buttonStyle(.glass)
            Button { answer("allow") } label: { Text("Allow").frame(maxWidth: .infinity) }
                .buttonStyle(.glassProminent)
        }
        .controlSize(.large)
    }
}
