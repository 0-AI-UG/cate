// The workspace's skills in a sheet, to put one on the canvas or give one to
// an agent. Installing and removing them stays on the desktop.

import SwiftUI

struct SkillPicker: View {
    /// Where a picked skill goes.
    enum Target {
        case canvas(id: String, center: CGPoint)
        case agent(panelId: String)
    }

    private struct Skills: Decodable {
        let trusted: Bool
        let skills: [Skill]
    }

    private struct Skill: Decodable, Identifiable {
        let name: String
        let title: String
        let description: String
        var given: Bool
        var id: String { name }
    }

    @Environment(CoreHost.self) private var core
    @Environment(\.dismiss) private var dismiss
    let workspaceId: String
    let target: Target
    @Environment(\.palette) private var palette
    @State private var skills: Skills?
    @State private var loaded = false
    @State private var query = ""
    @State private var adding: String?
    @State private var failed = false

    var body: some View {
        NavigationStack {
            List(shown) { skill in
                Button { add(skill) } label: { row(skill) }
                    .buttonStyle(.plain)
                    .disabled(skill.given || adding != nil)
                    .accessibilityAddTraits(skill.given ? .isSelected : [])
            }
            .overlay { empty }
            .scrollContentBackground(.hidden)
            .background(palette.background)
            .headerFade(palette.background)
            .navigationTitle("Skills")
            .navigationBarTitleDisplayMode(.inline)
            .searchable(text: $query, prompt: "Search skills")
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Close", systemImage: "xmark", role: .cancel) { dismiss() }
                }
            }
        }
        .presentationDetents([.medium, .large])
        .task { await load() }
        .alert("The skill could not be added.", isPresented: $failed) {
            Button("OK", role: .cancel) {}
        } message: {
            switch target {
            case .agent: Text("Skills reach an agent on a canvas. Check that this one is on a canvas and its computer is connected.")
            case .canvas: Text("Check that the computer is connected.")
            }
        }
    }

    private func row(_ skill: Skill) -> some View {
        HStack(spacing: 12) {
            Image(systemName: "puzzlepiece.extension")
                .foregroundStyle(.tint)
                .frame(width: 24)
            VStack(alignment: .leading, spacing: 2) {
                Text(skill.title).font(.body.weight(.medium)).foregroundStyle(.theme(\.textPrimary))
                if !skill.description.isEmpty {
                    Text(skill.description).font(.footnote).foregroundStyle(.theme(\.textSecondary)).lineLimit(2)
                }
            }
            Spacer(minLength: 0)
            if adding == skill.name {
                ProgressView()
            } else if skill.given {
                Image(systemName: "checkmark").foregroundStyle(.tint).accessibilityLabel("Added")
            }
        }
        .contentShape(.rect)
    }

    @ViewBuilder private var empty: some View {
        if !loaded {
            ProgressView()
        } else if let skills {
            if !skills.trusted {
                ContentUnavailableView("Workspace Not Trusted", systemImage: "lock", description: Text("Skills need a trusted workspace."))
            } else if skills.skills.isEmpty {
                ContentUnavailableView("No Skills", systemImage: "puzzlepiece.extension", description: Text("Add skills to this workspace on the desktop."))
            } else if shown.isEmpty {
                ContentUnavailableView.search(text: query)
            }
        } else {
            ContentUnavailableView {
                Label("Could Not Load Skills", systemImage: "wifi.exclamationmark")
            } actions: {
                Button("Try Again") { Task { await load() } }
            }
        }
    }

    private var shown: [Skill] {
        guard let skills, skills.trusted else { return [] }
        let words = query.trimmingCharacters(in: .whitespaces)
        if words.isEmpty { return skills.skills }
        return skills.skills.filter { $0.title.localizedStandardContains(words) || $0.name.localizedStandardContains(words) || $0.description.localizedStandardContains(words) }
    }

    private func load() async {
        loaded = false
        var params: [String: Any] = ["workspaceId": workspaceId]
        if case .agent(let panelId) = target { params["panelId"] = panelId }
        let answer = (try? await core.call("skills.list", params, as: Skills?.self)) ?? nil
        if Task.isCancelled { return }
        skills = answer
        loaded = true
    }

    private func add(_ skill: Skill) {
        adding = skill.name
        Task {
            var params: [String: Any] = ["workspaceId": workspaceId, "name": skill.name]
            let method: String
            switch target {
            case .agent(let panelId):
                method = "agents.addSkill"
                params["panelId"] = panelId
            case .canvas(let id, let center):
                method = "canvas.addSkill"
                params["canvasId"] = id
                params["center"] = ["x": center.x.rounded(), "y": center.y.rounded()]
            }
            let done = (try? await core.call(method, params, as: Bool.self)) ?? false
            adding = nil
            if done { dismiss() } else { failed = true }
        }
    }
}
