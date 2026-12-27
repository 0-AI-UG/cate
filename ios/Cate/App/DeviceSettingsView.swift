import SwiftUI

struct DeviceSettingsRoute: Hashable {}

/// This device's settings, the same in every workspace: the canvas grid,
/// where tapped links open and the saved connection labels.
struct DeviceSettingsView: View {
    @Environment(CoreHost.self) private var core
    @Environment(\.palette) private var palette
    @AppStorage(MapGrid.key) private var grid = MapGrid.lines

    var body: some View {
        List {
            Section {
                Picker(selection: $grid) {
                    ForEach(MapGrid.allCases, id: \.self) { Text($0.title).tag($0) }
                } label: {
                    Label("Canvas grid", systemImage: "grid")
                }
                Picker(selection: Binding(get: { core.linkOpenTarget }, set: { core.setLinkOpenTarget($0) })) {
                    Text("Ask Each Time").tag("ask")
                    Text("In Cate").tag("cate")
                    Text("In Safari").tag("external")
                } label: {
                    Label("Open links", systemImage: "link")
                }
            }
            .listRowBackground(palette.surface)
            Section {
                Link("Privacy Policy", destination: URL(string: "https://cate.cero-ai.com/mobile/privacy")!)
                Link("Support", destination: URL(string: "https://cate.cero-ai.com/mobile/support")!)
            }
            .listRowBackground(palette.surface)
        }
        .scrollContentBackground(.hidden)
        .background(palette.background)
        .headerFade(palette.background)
        .navigationTitle("Settings")
        .navigationBarTitleDisplayMode(.inline)
    }
}
