// What an agent asks, answered in its chat: to allow a tool call, to start on
// its plan, or its questions. All of it is shown, and what "always" allows is
// said beside it. The runtime gives the agent the answer; what goes wrong is
// said here, and the terminal is a tap away.

import SwiftUI

/// What the person made of an ask so far.
struct AskDraft: Equatable {
    /// Of each question: the options picked and the words written.
    var picked: [Int: [String]] = [:]
    var own: [Int: String] = [:]
    /// What to change about a plan.
    var change = ""

    /// One option, or the person's own words, unless several may be picked.
    mutating func pick(_ label: String, of question: ChatAsk.Question, at index: Int) {
        let now = picked[index] ?? []
        if now.contains(label) { picked[index] = now.filter { $0 != label } }
        else if question.multiple == true { picked[index] = question.options.map(\.label).filter { $0 == label || now.contains($0) } }
        else { picked[index] = [label]; own[index] = nil }
    }

    mutating func write(_ text: String, for question: ChatAsk.Question, at index: Int) {
        own[index] = text
        if question.multiple != true, !text.trimmed.isEmpty { picked[index] = nil }
    }

    /// The answers to all of them; nil while one has none.
    func answers(to questions: [ChatAsk.Question]) -> ChatAnswer? {
        let given = questions.indices.map { index in
            (picked[index] ?? []) + [own[index]?.trimmed ?? ""].filter { !$0.isEmpty }
        }
        return given.contains(where: \.isEmpty) ? nil : .answers(given)
    }
}

private extension String {
    var trimmed: String { trimmingCharacters(in: .whitespacesAndNewlines) }
}

/// The answer being given to what an agent asks (`ChatAsk`).
@MainActor
@Observable
final class AskAnswering {
    private(set) var ask: ChatAsk?
    private(set) var sending = false
    private(set) var failure: String?
    private var drafted: (id: String, draft: AskDraft) = ("", AskDraft())

    /// What the card draws with.
    var revision: String { "\(ask?.id ?? ""):\(sending):\(failure ?? "")" }

    func failure(for ask: ChatAsk) -> String? { self.ask?.id == ask.id ? failure : nil }

    /// Kept while the card is scrolled away, and gone with what was asked.
    func draft(for ask: ChatAsk) -> Binding<AskDraft> {
        Binding { self.drafted.id == ask.id ? self.drafted.draft : AskDraft() } set: { self.drafted = (ask.id, $0) }
    }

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
    let answer: (ChatAnswer) -> Void
    let open: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            switch ask.content {
            case let .permission(request, detail): PermissionAsk(request: request, detail: detail, always: ask.always, answer: answer)
            case let .plan(plan): PlanAsk(plan: plan, always: ask.always, draft: answering.draft(for: ask), answer: answer)
            case let .questions(questions, detail): QuestionsAsk(questions: questions, detail: detail, draft: answering.draft(for: ask), answer: answer)
            }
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
}

private struct PermissionAsk: View {
    @Environment(\.palette) private var palette
    let request: String
    let detail: String?
    let always: String?
    let answer: (ChatAnswer) -> Void

    var body: some View {
        Label("Allow this?", systemImage: "hand.raised").font(.callout.weight(.semibold))
        // Whole, however long: it is what gets allowed.
        Text(request)
            .font(.footnote.monospaced())
            .textSelection(.enabled)
            .fixedSize(horizontal: false, vertical: true)
            .padding(10)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(palette.background, in: .rect(cornerRadius: 10))
            .accessibilityIdentifier("ask-request")
        if let detail { AskDetail(text: detail) }
        HStack(spacing: 10) {
            AskButton("Deny") { answer(.deny) }.buttonStyle(.glass)
            AskButton("Allow") { answer(.allow(always: false)) }.buttonStyle(.glassProminent)
        }
        if let always { AlwaysButton(title: "Always allow", covers: always) { answer(.allow(always: true)) } }
    }
}

private struct PlanAsk: View {
    let plan: String
    let always: String?
    @Binding var draft: AskDraft
    let answer: (ChatAnswer) -> Void

    var body: some View {
        Label("Start on this plan?", systemImage: "list.bullet.clipboard").font(.callout.weight(.semibold))
        MarkdownText(text: plan, selectable: false).equatable().accessibilityIdentifier("ask-plan")
        AskField(placeholder: "What to change", text: $draft.change)
        HStack(spacing: 10) {
            AskButton("Change plan") { answer(.revise(draft.change.trimmed)) }
                .buttonStyle(.glass)
                .disabled(draft.change.trimmed.isEmpty)
            // Starting would leave unsaid what is written.
            AskButton("Start") { answer(.allow(always: false)) }
                .buttonStyle(.glassProminent)
                .disabled(!draft.change.trimmed.isEmpty)
        }
        if let always {
            AlwaysButton(title: "Start and always allow", covers: always) { answer(.allow(always: true)) }
                .disabled(!draft.change.trimmed.isEmpty)
        }
    }
}

private struct QuestionsAsk: View {
    @Environment(\.palette) private var palette
    let questions: [ChatAsk.Question]
    let detail: String?
    @Binding var draft: AskDraft
    let answer: (ChatAnswer) -> Void

    var body: some View {
        ForEach(Array(questions.enumerated()), id: \.offset) { index, question in
            VStack(alignment: .leading, spacing: 8) {
                if let header = question.header { Text(header).font(.caption).foregroundStyle(palette.textSecondary) }
                Text(question.question).font(.callout.weight(.semibold)).fixedSize(horizontal: false, vertical: true)
                if question.multiple == true { Text("Pick any").font(.caption).foregroundStyle(palette.textSecondary) }
                ForEach(question.options, id: \.label) { option in
                    row(option, of: question, at: index)
                }
                if question.own == true {
                    AskField(placeholder: question.options.isEmpty ? "Your answer" : "Something else", text: Binding {
                        draft.own[index] ?? ""
                    } set: { draft.write($0, for: question, at: index) })
                }
            }
        }
        if let detail { AskDetail(text: detail) }
        let answers = draft.answers(to: questions)
        AskButton("Answer") { if let answers { answer(answers) } }
            .buttonStyle(.glassProminent)
            .disabled(answers == nil)
    }

    private func row(_ option: ChatAsk.Option, of question: ChatAsk.Question, at index: Int) -> some View {
        let picked = draft.picked[index]?.contains(option.label) == true
        let shape = question.multiple == true ? "square" : "circle"
        return Button { draft.pick(option.label, of: question, at: index) } label: {
            HStack(alignment: .firstTextBaseline, spacing: 10) {
                Image(systemName: picked ? "checkmark.\(shape).fill" : shape)
                VStack(alignment: .leading, spacing: 2) {
                    Text(option.label)
                    if let description = option.description {
                        Text(description).font(.footnote).foregroundStyle(palette.textSecondary)
                    }
                }
                .multilineTextAlignment(.leading)
                .fixedSize(horizontal: false, vertical: true)
            }
            .font(.callout)
            .padding(10)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(palette.background, in: .rect(cornerRadius: 10))
            .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .accessibilityLabel(option.label)
        .accessibilityAddTraits(picked ? .isSelected : [])
    }
}

// MARK: - Shared parts

private struct AskButton: View {
    let title: String
    let action: () -> Void
    init(_ title: String, action: @escaping () -> Void) { self.title = title; self.action = action }

    var body: some View {
        Button(action: action) { Text(title).frame(maxWidth: .infinity) }.controlSize(.large)
    }
}

/// Allows more than this once: `covers` says all of it.
private struct AlwaysButton: View {
    @Environment(\.palette) private var palette
    let title: String
    let covers: String
    let action: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            AskButton(title, action: action).buttonStyle(.glass)
            Text(covers)
                .font(.caption)
                .foregroundStyle(palette.textSecondary)
                .fixedSize(horizontal: false, vertical: true)
                .accessibilityIdentifier("ask-always")
        }
    }
}

private struct AskDetail: View {
    @Environment(\.palette) private var palette
    let text: String

    var body: some View {
        Text(text)
            .font(.caption.monospaced())
            .foregroundStyle(palette.textSecondary)
            .fixedSize(horizontal: false, vertical: true)
    }
}

private struct AskField: View {
    @Environment(\.palette) private var palette
    let placeholder: String
    @Binding var text: String

    var body: some View {
        TextField(placeholder, text: $text, axis: .vertical)
            .font(.callout)
            .lineLimit(1...6)
            .padding(10)
            .background(palette.background, in: .rect(cornerRadius: 10))
    }
}
