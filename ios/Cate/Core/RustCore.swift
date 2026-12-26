// The Rust core behind its C interface (CateCore.h): a call goes in with an
// id, and one callback brings back its answer and what the core asks the app.
// Everything from the core reaches the main actor in the order it was sent.

import Foundation

@MainActor
final class RustCore {
    /// The core asks the app: the method and its parameters as JSON; the
    /// returned JSON answers it.
    var onRequest: ((String, String) async throws -> String)?

    private var core: OpaquePointer?
    private var replies: [UInt64: CheckedContinuation<String, Error>] = [:]
    private var next: UInt64 = 0

    /// Starts the core. The app keeps this object for as long as it runs.
    func start() -> Bool {
        core = cate_core_create(receiveFromCore, Unmanaged.passUnretained(self).toOpaque())
        return core != nil
    }

    func call(_ method: String, _ json: String) async throws -> String {
        guard let core else { throw CoreError.stopped }
        next += 1
        let id = next
        return try await withCheckedThrowingContinuation { reply in
            replies[id] = reply
            cate_core_call(core, id, method, json)
        }
    }

    fileprivate func receive(kind: Int32, id: UInt64, method: String, json: String) {
        switch kind {
        case 0:
            // Runs up to its first suspension at once, so that requests are
            // handled in the order the core made them.
            Task.immediate { [weak self] in
                guard let self, let handle = self.onRequest else { return }
                do {
                    self.answer(id, ok: true, try await handle(method, json))
                } catch {
                    self.answer(id, ok: false, String(describing: error))
                }
            }
        case 1:
            replies.removeValue(forKey: id)?.resume(returning: json)
        default:
            replies.removeValue(forKey: id)?.resume(throwing: CoreError.failed(json))
        }
    }

    private func answer(_ id: UInt64, ok: Bool, _ json: String) {
        guard let core else { return }
        cate_core_answer(core, id, ok, json)
    }
}

private func receiveFromCore(
    context: UnsafeMutableRawPointer?, kind: Int32, id: UInt64,
    method: UnsafePointer<CChar>, json: UnsafePointer<CChar>
) {
    guard let context else { return }
    let core = Unmanaged<RustCore>.fromOpaque(context).takeUnretainedValue()
    let method = String(cString: method)
    let json = String(cString: json)
    DispatchQueue.main.async {
        MainActor.assumeIsolated { core.receive(kind: kind, id: id, method: method, json: json) }
    }
}
