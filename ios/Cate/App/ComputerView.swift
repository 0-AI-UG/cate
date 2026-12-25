// A computer this phone is connected with: how it is, the settings that belong
// to it and not to one workspace, adding a folder of it as a workspace, and
// forgetting it.

import SwiftUI

struct ComputerRoute: Hashable {
    let id: String
}

struct ComputerView: View {
    @Environment(CoreHost.self) private var core
    @Environment(\.palette) private var palette
    @Environment(\.navigate) private var navigate
    @Environment(\.goHome) private var goHome
    let id: String
    @State private var adding = false
    @State private var forgetting: WorkspaceWarning?

    var body: some View {
        let computer = core.computer(id)
        List {
            Group {
                if let computer {
                    Section {
                        ConnectionLabel(connection: computer.connection)
                        ConnectionActions(connection: computer.connection, computer: id, compact: true)
                    }
                    if computer.connection.usable {
                        Section {
                            Button("Add a Folder", systemImage: "folder.badge.plus") { adding = true }
                        } footer: {
                            Text("Makes a folder on \(computer.name) a workspace.")
                        }
                    }
                    if let whenClosed = computer.whenClosed {
                        AvailabilitySection(computer: computer, whenClosed: whenClosed)
                    }
                    if computer.power != nil || computer.push != nil {
                        AwaySection(computer: computer)
                    }
                    Section {
                        Button("Forget Computer", systemImage: "trash", role: .destructive) {
                            Task { forgetting = await core.forgetWarning(computer: id) }
                        }
                    }
                }
            }
            .listRowBackground(palette.surface)
        }
        .scrollContentBackground(.hidden)
        .background(palette.background)
        .navigationTitle(computer?.name ?? "Computer")
        .navigationBarTitleDisplayMode(.inline)
        .alert(
            forgetting?.message ?? "",
            isPresented: Binding(get: { forgetting != nil }, set: { if !$0 { forgetting = nil } }),
            presenting: forgetting
        ) { _ in
            Button("Forget Computer", role: .destructive) {
                Task {
                    await core.forget(computer: id)
                    goHome()
                }
            }
            Button("Cancel", role: .cancel) {}
        } message: { warning in
            Text(warning.detail)
        }
        .sheet(isPresented: $adding) {
            NavigationStack {
                FolderPicker(computer: id, path: "", cancel: { adding = false }) { workspaceId in
                    adding = false
                    navigate(workspaceId)
                }
            }
        }
    }
}

/// A folder on the computer: opens the folders in it, or adds it as a
/// workspace.
private struct FolderPicker: View {
    @Environment(CoreHost.self) private var core
    let computer: String
    /// Empty for the home folder.
    let path: String
    let cancel: () -> Void
    let added: (String) -> Void
    @State private var listing: FolderListing?
    @State private var error: String?
    @State private var busy = false
    @State private var failure: OpFailure?
    @State private var overlap: AddFolderResult.Overlap?

    var body: some View {
        Group {
            if let listing {
                List(listing.dirs, id: \.self) { name in
                    NavigationLink {
                        FolderPicker(computer: computer, path: "\(listing.path)/\(name)", cancel: cancel, added: added)
                    } label: {
                        Label(name, systemImage: "folder")
                    }
                    .listRowBackground(Color.clear)
                }
                .overlay {
                    if listing.dirs.isEmpty { ContentUnavailableView("No folders in here", systemImage: "folder") }
                }
            } else if let error {
                ContentUnavailableView("Could not list the folder", systemImage: "folder.badge.questionmark", description: Text(error))
            } else {
                ProgressView()
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .scrollContentBackground(.hidden)
        .background(.theme(\.background))
        .navigationTitle(listing.map { ($0.path as NSString).lastPathComponent } ?? "Folder")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            if path.isEmpty {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel", action: cancel) }
            }
            ToolbarItem(placement: .confirmationAction) {
                Button("Add") { add() }.disabled(listing == nil || busy)
            }
        }
        .alert(item: $failure) { Alert(title: Text($0.message)) }
        .alert(
            overlap?.message ?? "",
            isPresented: Binding(get: { overlap != nil }, set: { if !$0 { overlap = nil } }),
            presenting: overlap
        ) { other in
            Button("Stop \(other.name)", role: .destructive) { stop(other) }
            if other.inside {
                Button("Open \(other.name)") { added(other.workspaceId) }
            }
            Button("Cancel", role: .cancel) {}
        } message: { other in
            Text(other.detail)
        }
        .task {
            do { listing = try await core.folders(computer: computer, path: path) } catch { self.error = error.localizedDescription }
        }
    }

    private func add() {
        guard let listing else { return }
        busy = true
        Task {
            let result = await core.addFolder(computer: computer, root: listing.path)
            busy = false
            if result.ok, let id = result.workspaceId {
                added(id)
            } else if let other = result.overlap {
                overlap = other
            } else {
                failure = OpFailure(message: result.message ?? "Could not add the folder.")
            }
        }
    }

    /// Stops the workspace in the way for everyone, then adds the folder.
    private func stop(_ other: AddFolderResult.Overlap) {
        busy = true
        Task {
            let result = await core.stop(other.workspaceId)
            busy = false
            if result.ok { add() } else { failure = OpFailure(message: result.message ?? "Could not stop \(other.name).") }
        }
    }
}

/// What happens to the computer's workspaces once they are closed, as the
/// desktop's Availability page offers it: finish what's running, always stay
/// available or stop them (the default), worded for a computer that sleeps or
/// a server.
private struct AvailabilitySection: View {
    @Environment(CoreHost.self) private var core
    let computer: Computer
    let whenClosed: WhenClosed
    @State private var failure: OpFailure?

    private var server: Bool { !whenClosed.machineSleeps }

    private var choices: [(value: String, label: String)] {
        let always = (value: "always", label: server ? "Always stay available (recommended)" : "Always stay available")
        // A server is meant to stay available: that comes first.
        var list = server ? [always] : []
        list.append((value: "stop", label: "Stop"))
        list.append((value: "finish", label: "Finish what's running, then stop"))
        if !server { list.append(always) }
        if whenClosed.choice == "custom" { list.append((value: "custom", label: "Custom")) }
        return list
    }

    private var description: String {
        let work = whenClosed.commands ? "Agents and commands" : "Agents"
        switch whenClosed.choice {
        case "finish":
            return server
                ? "\(work) keep going until they are done, then the workspace stops."
                : "\(work) keep going until they are done. \(computer.name) stays awake until then, then sleeps as usual."
        case "always":
            return server
                ? "Workspaces keep running so you can connect from any device at any time."
                : "Workspaces keep running and \(computer.name) stays awake, so this phone can connect at any time. Uses more battery."
        case "stop":
            return "A workspace stops once no device uses it."
        default:
            return "Set by hand in the computer's settings.json. Picking another option replaces it."
        }
    }

    var body: some View {
        Section {
            Picker("After closing", selection: Binding(
                get: { whenClosed.choice },
                set: { choice in if choice != "custom" { set(choice, commands: true) } }
            )) {
                ForEach(choices, id: \.value) { Text($0.label).tag($0.value) }
            }
            if whenClosed.choice == "finish" {
                Toggle("Include terminal commands", isOn: Binding(
                    get: { whenClosed.commands },
                    set: { set("finish", commands: $0) }
                ))
            }
        } header: {
            Text("Availability")
        } footer: {
            if whenClosed.choice == "always" || server {
                Text(description)
            } else {
                Text("\(description) This phone cannot connect while \(computer.name) sleeps.")
            }
        }
        .alert(item: $failure) { Alert(title: Text($0.message)) }
    }

    private func set(_ choice: String, commands: Bool) {
        Task {
            let result = await core.action("machines.setWhenClosed", ["machine": computer.id, "choice": choice, "commands": commands])
            if !result.ok { failure = OpFailure(message: result.message ?? "Could not change the setting.") }
        }
    }
}

/// Keeping the computer awake while you are away, and whether this phone gets
/// alerts from it when the app is closed.
private struct AwaySection: View {
    @Environment(CoreHost.self) private var core
    @Environment(\.palette) private var palette
    let computer: Computer
    @State private var failure: OpFailure?

    private static let durations: [(label: String, minutes: Int?)] = [
        ("30 minutes", 30), ("1 hour", 60), ("5 hours", 300), ("Until turned off", nil),
    ]

    var body: some View {
        Section {
            if let power = computer.power {
                Menu {
                    ForEach(Self.durations, id: \.label) { duration in
                        Button(duration.label) { setPower(duration.minutes.map { $0 as Any } ?? NSNull()) }
                    }
                    if power.requested {
                        Button("Turn Off", role: .destructive) { setPower(false) }
                    }
                } label: {
                    LabeledContent {
                        powerLabel(power)
                    } label: {
                        Label("Keep awake", systemImage: power.holding ? "cup.and.saucer.fill" : "cup.and.saucer")
                    }
                }
                .foregroundStyle(palette.textPrimary)
            }
            if let push = computer.push {
                LabeledContent {
                    Text(push.blocked == nil && push.registered ? "On" : push.blocked == "cateConnectOff" ? "Off" : "Unavailable")
                } label: {
                    Label("Alerts while away", systemImage: "bell.badge")
                }
                if push.blocked == "cateConnectOff" {
                    Button("Turn On Cate Connect") {
                        Task {
                            let result = await core.action("push.useCateConnect", ["machine": computer.id])
                            if !result.ok { failure = OpFailure(message: result.message ?? "Could not turn on Cate Connect.") }
                        }
                    }
                }
            }
        } header: {
            Text("While you are away")
        } footer: {
            if computer.push?.blocked == "cateConnectOff" {
                Text("Alerts reach this phone through Cate Connect when the app is closed. The computer's network access is on the same network only.")
            } else if computer.push?.blocked == "serviceUnavailable" {
                Text("Cate Connect is not sending alerts right now. Agents still show here while the app is open.")
            } else if computer.power?.busy == true {
                Text("Kept awake by what happens when you close Cate.")
            }
        }
        .alert(item: $failure) { Alert(title: Text($0.message)) }
    }

    @ViewBuilder
    private func powerLabel(_ power: PowerState) -> some View {
        if power.requested, let endsAt = power.endsAt {
            Text("until \(Date(timeIntervalSince1970: endsAt / 1_000), style: .time)")
        } else if power.requested {
            Text("On")
        } else if power.busy {
            Text("Automatic")
        } else {
            Text("Off")
        }
    }

    private func setPower(_ duration: Any) {
        Task {
            let result = await core.action("power.set", ["machine": computer.id, "duration": duration])
            if !result.ok { failure = OpFailure(message: result.message ?? "Could not keep the computer awake.") }
        }
    }
}
