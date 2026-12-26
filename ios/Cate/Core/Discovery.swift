// Finding a computer on the same network: browse `_cate-direct._udp`, match
// the `hint` TXT entry the core asks for (a hash of the computer's key), and
// resolve the service to an IPv4 `host:port` the core can dial. A match is
// only a hint: the core trusts the address once the computer proved its key.

import Foundation
import Network

@MainActor
final class Discovery {
    /// The computer's addresses, or none when it does not answer in `timeout`.
    static func addresses(machineId: String, timeout: TimeInterval) async -> [String] {
        await withCheckedContinuation { continuation in
            let discovery = Discovery(machineId: machineId) { continuation.resume(returning: $0) }
            discovery.start(timeout: timeout)
        }
    }

    private let machineId: String
    private var finish: (([String]) -> Void)?
    private var browser: NWBrowser?
    private var resolving: [NWConnection] = []

    private init(machineId: String, finish: @escaping ([String]) -> Void) {
        self.machineId = machineId
        self.finish = finish
    }

    private func start(timeout: TimeInterval) {
        let browser = NWBrowser(for: .bonjourWithTXTRecord(type: "_cate-direct._udp", domain: nil), using: NWParameters())
        browser.browseResultsChangedHandler = { [self] results, _ in
            MainActor.assumeIsolated {
                for result in results where self.matches(result) { self.resolve(result.endpoint) }
            }
        }
        browser.stateUpdateHandler = { [self] state in
            if case .failed = state { MainActor.assumeIsolated { self.done([]) } }
        }
        self.browser = browser
        browser.start(queue: .main)
        DispatchQueue.main.asyncAfter(deadline: .now() + timeout) { [self] in
            MainActor.assumeIsolated { self.done([]) }
        }
    }

    private func matches(_ result: NWBrowser.Result) -> Bool {
        guard case .bonjour(let txt) = result.metadata else { return false }
        return txt["hint"] == machineId
    }

    /// Connecting to the service is how Network resolves it to an address.
    private func resolve(_ endpoint: NWEndpoint) {
        // UDP is ready once the address is known; nothing is sent.
        let parameters = NWParameters.udp
        if let ip = parameters.defaultProtocolStack.internetProtocol as? NWProtocolIP.Options {
            ip.version = .v4
        }
        let connection = NWConnection(to: endpoint, using: parameters)
        connection.stateUpdateHandler = { [self] state in
            MainActor.assumeIsolated {
                guard case .ready = state else { return }
                if case .hostPort(let host, let port) = connection.currentPath?.remoteEndpoint {
                    let address = "\(host)".split(separator: "%").first.map(String.init) ?? "\(host)"
                    self.done(["\(address):\(port.rawValue)"])
                }
            }
        }
        resolving.append(connection)
        connection.start(queue: .main)
    }

    private func done(_ addresses: [String]) {
        guard let finish else { return }
        self.finish = nil
        browser?.cancel()
        for connection in resolving { connection.cancel() }
        resolving.removeAll()
        finish(addresses)
    }
}
