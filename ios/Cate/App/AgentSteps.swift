// The steps of an agent's turn (the tool calls its hooks reported). What still
// runs always shows, with what it does and for how long; what ended folds into
// one compact row: how many, which tools. A step opens to the whole command
// and the end of what came of it, an edit to the lines it changed; the latest
// edits show while the rest is folded. A ghost stands where steps ran before the
// runtime kept them: something happened there, not what.

import SwiftUI

struct AgentStepsRow: View {
    let item: AgentConversation.Item

    /// The files the steps made or looked at, each once, the latest ones.
    private var files: [String] {
        var seen = Set<String>()
        return Array(item.steps.compactMap(\.file).filter { seen.insert($0).inserted }.suffix(6))
    }

    var body: some View {
        if item.ghost {
            GhostSteps()
        } else {
            VStack(alignment: .leading, spacing: 8) {
                StepList(steps: item.steps)
                // What it looked at or made, without opening the steps.
                ChatFiles(ids: files, imageSide: 88)
            }
        }
    }
}

private struct StepList: View {
    let steps: [AgentStep]
    @Environment(\.resizeChatRow) private var resizeRow
    @State private var open = false

    var body: some View {
        let failed = steps.count { $0.state == "failed" }
        VStack(alignment: .leading, spacing: 6) {
            // One alone needs no count.
            if steps.count > 1 {
                Button {
                    resizeRow { open.toggle() }
                } label: {
                    HStack(spacing: 8) {
                        Image(systemName: "wrench.and.screwdriver")
                            .font(.footnote)
                            .foregroundStyle(.theme(\.textMuted))
                            .frame(width: 16)
                        Text("\(steps.count) steps")
                            .foregroundStyle(.theme(\.textSecondary))
                            .contentTransition(.numericText(value: Double(steps.count)))
                            .animation(.snappy, value: steps.count)
                        Text(failed > 0 ? "\(failed) failed · \(tools)" : tools)
                            .foregroundStyle(.theme(\.textMuted))
                            .lineLimit(1)
                            .contentTransition(.opacity)
                            .animation(.easeInOut(duration: 0.2), value: tools)
                        Spacer(minLength: 0)
                        Image(systemName: "chevron.right")
                            .font(.caption2.weight(.semibold))
                            .foregroundStyle(.theme(\.textMuted))
                            .rotationEffect(.degrees(open ? 90 : 0))
                    }
                    .font(.subheadline)
                    .padding(.vertical, 4)
                    .contentShape(.rect)
                }
                .buttonStyle(.plain)
                .accessibilityHint(open ? "Hides the steps" : "Shows the steps")
            }
            // Folded, what runs, the latest edits and what came last still show.
            ForEach(open || steps.count == 1 ? steps : folded, id: \.key) { step in
                StepLine(step: step)
            }
        }
    }

    private var folded: [AgentStep] {
        let edits = Set(steps.filter { $0.edits != nil }.suffix(3).map(\.key))
        return steps.filter { $0.running || $0 == steps.last || edits.contains($0.key) }
    }

    /// Which tools ran, most used first: "Bash ×5 · Read ×3".
    private var tools: String {
        var counts: [String: Int] = [:]
        var order: [String] = []
        for step in steps {
            if counts[step.tool] == nil { order.append(step.tool) }
            counts[step.tool, default: 0] += 1
        }
        return order
            .sorted { counts[$0]! > counts[$1]! }
            .map { counts[$0]! > 1 ? "\($0) ×\(counts[$0]!)" : $0 }
            .joined(separator: " · ")
    }
}

private extension AgentStep {
    /// A CLI may use a call's id again.
    var key: String { "\(id ?? "")\0\(at)" }
}

private struct StepLine: View {
    let step: AgentStep
    @Environment(\.resizeChatRow) private var resizeRow
    @State private var open = false

    /// What opening it adds.
    private var more: Bool { step.detail != nil || step.output != nil || step.edits?.contains { !$0.diff.isEmpty } == true || (step.subject?.count ?? 0) > 60 }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Button {
                resizeRow { open.toggle() }
            } label: {
                HStack(alignment: .top, spacing: 8) {
                    StepMark(step: step, symbol: Self.symbol(step.tool))
                    VStack(alignment: .leading, spacing: 2) {
                        HStack(alignment: .firstTextBaseline, spacing: 6) {
                            Text(step.description ?? step.tool)
                                .foregroundStyle(.theme(\.textPrimary))
                                .lineLimit(open ? nil : 1)
                            if let edits = step.edits {
                                EditCounts(additions: edits.reduce(0) { $0 + $1.additions }, deletions: edits.reduce(0) { $0 + $1.deletions })
                            }
                            Spacer(minLength: 4)
                            StepTime(step: step)
                        }
                        .font(.footnote)
                        if let subject = step.subject, !(open && step.detail != nil) {
                            Text(subject)
                                .font(.caption.monospaced())
                                .foregroundStyle(.theme(\.textSecondary))
                                .lineLimit(open ? nil : 2)
                                .multilineTextAlignment(.leading)
                        }
                    }
                }
                .contentShape(.rect)
            }
            .buttonStyle(.plain)
            // Not disabled: that would draw it faint.
            .allowsHitTesting(more)
            .accessibilityElement(children: .combine)
            .accessibilityValue(step.state ?? "")
            .accessibilityHint(more ? (open ? "Hides the details" : step.edits != nil ? "Shows the changed lines" : "Shows the command and its output") : "")
            if open {
                VStack(alignment: .leading, spacing: 8) {
                    if let detail = step.detail { block(detail) }
                    if let output = step.output { block(output) }
                    ForEach(step.edits ?? [], id: \.self) { edit in
                        if !edit.diff.isEmpty { EditLines(edit: edit, named: step.edits!.count > 1) }
                    }
                }
                .padding(.leading, 24)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func block(_ text: String) -> some View {
        Text(text)
            .font(.caption.monospaced())
            .foregroundStyle(.theme(\.textSecondary))
            .textSelection(.enabled)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(10)
            .background(.theme(\.surface), in: .rect(cornerRadius: 10))
    }

    /// A symbol for what a tool does, by its name as the agent CLIs call it.
    private static func symbol(_ tool: String) -> String {
        let name = tool.lowercased()
        if name.contains("bash") || name.contains("shell") || name.contains("exec") || name.contains("command") { return "terminal" }
        if name.contains("edit") || name.contains("write") || name.contains("patch") { return "pencil" }
        if name.contains("read") || name.contains("view") { return "doc.text" }
        if name.contains("grep") || name.contains("glob") || name.contains("search") || name.contains("find") { return "magnifyingglass" }
        if name == "web" || name.contains("fetch") { return "globe" }
        if name == "plan" { return "checklist" }
        if name == "question" { return "questionmark.bubble" }
        if name.contains("task") || name.contains("agent") { return "person.2" }
        return "wrench.and.screwdriver"
    }
}

private struct EditCounts: View {
    let additions: Int
    let deletions: Int

    var body: some View {
        HStack(spacing: 4) {
            if additions > 0 { Text("+\(additions)").foregroundStyle(.green) }
            if deletions > 0 { Text("−\(deletions)").foregroundStyle(.red) }
        }
        .font(.caption.monospacedDigit())
        .fixedSize()
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(additions) lines added, \(deletions) lines removed")
    }
}

/// The lines an edit changed in one file; long ones scroll sideways.
private struct EditLines: View {
    let edit: FileEdit
    let named: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if named {
                HStack(spacing: 6) {
                    Text(edit.path).lineLimit(1).truncationMode(.head)
                    EditCounts(additions: edit.additions, deletions: edit.deletions)
                }
                .font(.caption.monospaced())
                .foregroundStyle(.theme(\.textSecondary))
                .padding([.horizontal, .top], 10)
            }
            ScrollView(.horizontal) {
                VStack(alignment: .leading, spacing: 0) {
                    ForEach(Array(edit.diff.split(separator: "\n", omittingEmptySubsequences: false).enumerated()), id: \.offset) { _, line in
                        Text(line.isEmpty ? " " : String(line))
                            .foregroundStyle(line.hasPrefix("@@") ? .theme(\.textMuted) : .theme(\.textPrimary))
                            .padding(.horizontal, 10)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .background(line.hasPrefix("+") ? Color.green.opacity(0.16) : line.hasPrefix("-") ? Color.red.opacity(0.16) : .clear)
                    }
                    if edit.cut == true {
                        Text("…").foregroundStyle(.theme(\.textMuted)).padding(.horizontal, 10)
                            .accessibilityLabel("More lines changed")
                    }
                }
                .font(.caption.monospaced())
                .textSelection(.enabled)
                .fixedSize(horizontal: true, vertical: false)
            }
            .scrollBounceBehavior(.basedOnSize, axes: .horizontal)
            .padding(.vertical, 8)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(.theme(\.surface), in: .rect(cornerRadius: 10))
        .clipShape(.rect(cornerRadius: 10))
        .accessibilityIdentifier("edit-lines")
    }
}

/// Whether a step runs, failed or was stopped; done, what kind of tool it was.
private struct StepMark: View {
    let step: AgentStep
    let symbol: String

    var body: some View {
        Group {
            switch step.state {
            case "running": ProgressView().controlSize(.mini)
            case "failed": Image(systemName: "xmark.circle").foregroundStyle(.red)
            case "stopped": Image(systemName: "stop.circle").foregroundStyle(.theme(\.textMuted))
            default: Image(systemName: symbol).foregroundStyle(.theme(\.textMuted))
            }
        }
        .font(.footnote)
        .frame(width: 16, height: 16)
    }
}

/// How long a step runs or ran, and that nothing waits for it.
private struct StepTime: View {
    let step: AgentStep

    var body: some View {
        HStack(spacing: 4) {
            if step.background == true { Text("Background") }
            if step.state == "stopped" { Text("Stopped") }
            if step.running {
                ElapsedText(since: step.at)
            } else if let ended = step.endedAt.flatMap(ChatArrival.date), let began = ChatArrival.date(step.at),
                      let took = Elapsed.text(from: began, to: ended) {
                Text(took)
            }
        }
        .font(.caption2.monospacedDigit())
        .foregroundStyle(.theme(\.textMuted))
        .fixedSize()
    }
}

/// How long something has run, counting.
struct ElapsedText: View {
    let since: String

    var body: some View {
        if let began = ChatArrival.date(since) {
            TimelineView(.periodic(from: began, by: 1)) { context in
                Text(Elapsed.text(from: began, to: context.date) ?? "")
            }
        }
    }
}

/// Steps ran here, before this runtime started keeping them.
private struct GhostSteps: View {
    var body: some View {
        HStack(spacing: 8) {
            Image(systemName: "wrench.and.screwdriver")
                .font(.footnote)
                .frame(width: 16)
            HStack(spacing: 6) {
                ForEach([44.0, 70, 36], id: \.self) { width in
                    Capsule().frame(width: width, height: 8)
                }
            }
            .opacity(0.5)
            Spacer(minLength: 0)
            Text("Earlier steps")
                .font(.subheadline)
        }
        .foregroundStyle(.theme(\.textMuted))
        .padding(.vertical, 4)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("The agent took steps here before Cate kept them")
    }
}
