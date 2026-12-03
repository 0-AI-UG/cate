import Foundation

enum FixtureFailure: Error {
    case assertion(String)
}

func require(_ condition: @autoclosure () throws -> Bool, _ description: String) throws {
    guard try condition() else {
        throw FixtureFailure.assertion(description)
    }
}

func requireError(_ description: String, _ call: () throws -> Void) throws {
    do {
        try call()
    } catch is NavigationError {
        return
    }
    throw FixtureFailure.assertion(description)
}

@main
struct NavigationFixture {
    static func main() throws {
        let nav = SceneNavigation()
        let other = SceneNavigation()
        let local = WorkspaceLocation(folder: "/fixture", remoteHost: nil)
        let remote = WorkspaceLocation(folder: "/fixture", remoteHost: 4)
        let invalid = WorkspaceLocation(folder: "/fixture", remoteHost: 0)

        try requireError("nonzero scene identifiers") {
            _ = try nav.openScene(scene: 0, preferred: nil)
        }
        try require(nav.openScene(scene: 1, preferred: nil), "open local scene")
        try require(nav.openScene(scene: 2, preferred: nil), "open remote scene")
        try requireError("nonzero remote host identifiers") {
            _ = try nav.beginWorkspaceOpen(scene: 1, workspace: invalid)
        }

        let localOpen = try nav.beginWorkspaceOpen(scene: 1, workspace: local)!
        let remoteOpen = try nav.beginWorkspaceOpen(scene: 2, workspace: remote)!
        try require(nav.sceneSnapshot(scene: 1)?.recent.isEmpty == true, "opening only tracks intent")
        try require(nav.sceneSnapshot(scene: 2)?.opening == remote, "remote opening is scene-scoped")
        try require(nav.finishWorkspaceOpen(open: localOpen), "commit local synchronization")
        try require(!localOpen.isActive(), "local receipt is spent")
        try require(!nav.finishWorkspaceOpen(open: localOpen), "duplicate completion is fenced")

        try require(other.openScene(scene: 2, preferred: nil), "open independent scene owner")
        try require(!other.finishWorkspaceOpen(open: remoteOpen), "foreign owner cannot spend a receipt")
        try require(remoteOpen.isActive(), "foreign completion preserved the receipt")
        try require(nav.finishWorkspaceOpen(open: remoteOpen), "commit remote synchronization")
        try require(nav.sceneSnapshot(scene: 1)?.selected == local, "keep local scene selection")
        try require(nav.sceneSnapshot(scene: 2)?.selected == remote, "keep remote scene selection")
        try require(nav.sceneSnapshot(scene: 1)?.recent == [remote, local], "ordered shared history")

        let previous = try nav.beginWorkspaceOpen(scene: 1, workspace: local)!
        let current = try nav.beginWorkspaceOpen(scene: 1, workspace: remote)!
        try require(!nav.cancelWorkspaceOpen(open: previous), "replacement invalidated previous receipt")
        try require(current.isActive(), "replacement retains current receipt")
        try require(nav.closeScene(scene: 1), "close scene")
        try require(nav.openScene(scene: 1, preferred: local), "reuse scene identifier")
        try require(!nav.finishWorkspaceOpen(open: current), "reused scene fences late completion")

        func abandonOpen() throws {
            let abandoned = try nav.beginWorkspaceOpen(scene: 2, workspace: local)!
            try require(abandoned.isActive(), "temporary Swift object owns an open")
        }
        try abandonOpen()
        let restored = try nav.sceneSnapshot(scene: 2)!
        try require(restored.opening == nil, "dropping the foreign handle cancels its open")
        try require(restored.selected == remote, "drop preserves selected workspace")
        try require(restored.sidebar == [local, remote], "capture shared sidebar atomically")

        try require(nav.selectWorkspace(scene: 1, workspace: remote), "select a saved remote workspace")
        try require(nav.sceneSnapshot(scene: 1)?.selected == remote, "selection matches the remote host")
        try require(nav.closeWorkspace(workspace: remote), "close the remote workspace")
        try require(nav.sceneSnapshot(scene: 2)?.selected == local, "both scenes reconcile on close")
        try require(!nav.selectWorkspace(scene: 1, workspace: remote), "closed workspace cannot be selected")
        try require(nav.restoreWorkspace(workspace: remote), "restore the remote workspace from history")
        try require(nav.selectWorkspace(scene: 1, workspace: remote), "select the restored remote workspace")
        let pending = try nav.beginWorkspaceOpen(scene: 2, workspace: remote)!
        try require(nav.forgetWorkspace(workspace: remote), "forget the remote workspace")
        try require(!pending.isActive(), "forget retires a pending open")
        try require(!nav.finishWorkspaceOpen(open: pending), "a late completion cannot restore forgotten history")
        try require(nav.sceneSnapshot(scene: 1)?.recent == [local], "forget preserves the identical local path")
        print("Swift navigation fixture passed")
        try WorkspaceControlFixture.run()
    }
}
