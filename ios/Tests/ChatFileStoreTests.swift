// Run: swiftc ios/Cate/App/ChatFileStore.swift ios/Tests/ChatFileStoreTests.swift -o /tmp/cate-chat-file-tests && /tmp/cate-chat-file-tests
import Foundation

@main
enum ChatFileStoreTests {
    static func main() throws {
        let folder = FileManager.default.temporaryDirectory.appending(path: "cate-chat-files-\(UUID().uuidString)", directoryHint: .isDirectory)
        defer { try? FileManager.default.removeItem(at: folder) }
        let store = ChatFileStore(folder: folder, limit: 1000)
        // Line breaks in an image's bytes are its own.
        let image = Data([0x89, 0x0A, 0x00, 0x0A, 0xFF])
        precondition(store.load("a", workspaceId: "one") == nil)
        store.save("a", workspaceId: "one", type: "image/png", data: image)

        // The next launch has it, for that workspace alone.
        let next = ChatFileStore(folder: folder, limit: 1000)
        let kept = next.load("a", workspaceId: "one")
        precondition(kept?.type == "image/png" && kept?.data == image)
        precondition(abs(kept!.at.timeIntervalSinceNow) < 10)
        precondition(next.load("a", workspaceId: "two") == nil)

        // A file that changed takes the old one's place.
        store.save("a", workspaceId: "one", type: "image/jpeg", data: Data([1]))
        precondition(store.load("a", workspaceId: "one")?.data == Data([1]))

        // The oldest go first when there is no more room.
        for (index, key) in ["b", "c", "d"].enumerated() {
            Thread.sleep(forTimeInterval: 0.02)
            store.save(key, workspaceId: index == 0 ? "two" : "one", type: "image/png", data: Data(count: 400))
        }
        precondition(store.load("a", workspaceId: "one") == nil)
        precondition(store.load("b", workspaceId: "two") == nil)
        precondition(store.load("c", workspaceId: "one") != nil)
        precondition(store.load("d", workspaceId: "one") != nil)

        // A forgotten workspace leaves nothing behind.
        store.save("e", workspaceId: "two", type: "image/png", data: image)
        store.remove(workspaceId: "one")
        precondition(store.load("d", workspaceId: "one") == nil)
        precondition(store.load("e", workspaceId: "two") != nil)
        print("Chat file store tests passed")
    }
}
