// The steps of an agent's turn (the tool calls its hooks reported), folded
// into one compact row: how many, which tools; open, each step as a line of
// symbol and words, what it worked on after. Neutral throughout. A ghost stands where steps ran before the runtime kept them: something
// happened there, not what.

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
        VStack(alignment: .leading, spacing: 0) {
            Button {
                resizeRow { open.toggle() }
            } label: {
                HStack(spacing: 8) {
                    Image(systemName: "wrench.and.screwdriver")
                        .font(.footnote)
                        .foregroundStyle(.theme(\.textMuted))
                        .frame(width: 16)
                    Text(steps.count == 1 ? "1 step" : "\(steps.count) steps")
                        .foregroundStyle(.theme(\.textSecondary))
                        .contentTransition(.numericText(value: Double(steps.count)))
                        .animation(.snappy, value: steps.count)
                    Text(tools)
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
            if open {
                VStack(alignment: .leading, spacing: 6) {
                    ForEach(Array(steps.enumerated()), id: \.offset) { _, step in
                        StepLine(step: step)
                    }
                }
                .padding(.top, 4)
                .padding(.bottom, 2)
            }
        }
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

private struct StepLine: View {
    let step: AgentStep

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 8) {
            Image(systemName: Self.symbol(step.tool))
                .font(.footnote)
                .foregroundStyle(.theme(\.textMuted))
                .frame(width: 16)
            Text(step.tool)
                .font(.footnote)
                .foregroundStyle(.theme(\.textSecondary))
            if let subject = step.subject {
                Text(subject)
                    .font(.footnote.monospaced())
                    .foregroundStyle(.theme(\.textMuted))
                    .lineLimit(2)
                    .textSelection(.enabled)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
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
