// The files chats showed, on disk for the next launch: what the computer sent,
// by workspace, in the system's caches folder. The oldest go once they take
// too much room.

import CryptoKit
import Foundation

struct ChatFileStore: Sendable {
    struct Kept: Sendable {
        let type: String
        let data: Data
        /// When the computer sent it.
        let at: Date
    }

    static let shared = ChatFileStore(
        folder: FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0].appending(path: "chat-files", directoryHint: .isDirectory),
        limit: 200 * 1024 * 1024
    )

    let folder: URL
    /// In bytes.
    let limit: Int

    func load(_ key: String, workspaceId: String) -> Kept? {
        let url = file(key, workspaceId)
        // A file is its media type, a line break and its content.
        guard let bytes = try? Data(contentsOf: url), let end = bytes.firstIndex(of: 0x0A),
              let at = try? url.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate else { return nil }
        return Kept(type: String(decoding: bytes[..<end], as: UTF8.self), data: Data(bytes[(end + 1)...]), at: at)
    }

    func save(_ key: String, workspaceId: String, type: String, data: Data) {
        let url = file(key, workspaceId)
        try? FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
        try? (Data("\(type)\n".utf8) + data).write(to: url, options: .atomic)
        prune()
    }

    func remove(workspaceId: String) {
        try? FileManager.default.removeItem(at: folder.appending(path: Self.name(workspaceId)))
    }

    private func prune() {
        let keys: Set<URLResourceKey> = [.isRegularFileKey, .fileSizeKey, .contentModificationDateKey]
        guard let all = FileManager.default.enumerator(at: folder, includingPropertiesForKeys: Array(keys)) else { return }
        var files: [(url: URL, size: Int, at: Date)] = []
        for case let url as URL in all {
            guard let values = try? url.resourceValues(forKeys: keys), values.isRegularFile == true else { continue }
            files.append((url, values.fileSize ?? 0, values.contentModificationDate ?? .distantPast))
        }
        var total = files.reduce(0) { $0 + $1.size }
        for file in files.sorted(by: { $0.at < $1.at }) where total > limit {
            try? FileManager.default.removeItem(at: file.url)
            total -= file.size
        }
    }

    private func file(_ key: String, _ workspaceId: String) -> URL {
        folder.appending(path: Self.name(workspaceId), directoryHint: .isDirectory).appending(path: Self.name(key))
    }

    private static func name(_ text: String) -> String {
        SHA256.hash(data: Data(text.utf8)).map { String(format: "%02x", $0) }.joined()
    }
}
