import Darwin
import Dispatch
import Foundation
import dnssd

private let maxServices = 32
private let maxAddressesPerService = 8

private struct Service: Hashable {
    let name: String
    let type: String
    let domain: String
    let interface: UInt32
}

private struct Endpoint: Hashable {
    let address: String
    let port: UInt16
}

private struct Lookup {
    let operation: DNSServiceRef
    let resolveUntil: DispatchTime?
    let port: UInt16?
    var endpoints: Set<Endpoint> = []
}

// The browse ref, subordinate operations and callbacks all live on queue.
private final class Browser: @unchecked Sendable {
    let queue = DispatchQueue(label: "cate.direct.discovery")
    private let hint: [UInt8]
    private var browse: DNSServiceRef?
    private var lookups: [Service: Lookup] = [:]
    private var published: [Endpoint: Int] = [:]
    private var expiry: DispatchSourceTimer?

    init(hint: String) {
        self.hint = Array(hint.utf8)
    }

    private var context: UnsafeMutableRawPointer {
        Unmanaged.passUnretained(self).toOpaque()
    }

    func start(interface: UInt32) throws {
        var ref: DNSServiceRef?
        let result = DNSServiceBrowse(&ref, 0, interface, directServiceType, "local.", {
            _, flags, interface, error, name, type, domain, context in
            let owner = browser(context)
            guard error == kDNSServiceErr_NoError else {
                owner.fail()
                return
            }
            guard let name, let type, let domain,
                  let name = String(validatingCString: name),
                  let type = String(validatingCString: type),
                  let domain = String(validatingCString: domain) else { return }
            let service = Service(
                name: name, type: type, domain: domain, interface: interface
            )
            if flags & UInt32(kDNSServiceFlagsAdd) != 0 {
                owner.resolve(service)
            } else {
                owner.withdraw(service)
            }
        }, context)
        guard result == kDNSServiceErr_NoError, let ref else {
            throw NSError(domain: "CateBonjour", code: Int(result))
        }
        let schedule = DNSServiceSetDispatchQueue(ref, queue)
        guard schedule == kDNSServiceErr_NoError else {
            DNSServiceRefDeallocate(ref)
            throw NSError(domain: "CateBonjour", code: Int(schedule))
        }
        browse = ref
        let timer = DispatchSource.makeTimerSource(queue: queue)
        timer.schedule(deadline: .now() + .seconds(1), repeating: .seconds(1))
        timer.setEventHandler { [weak self] in self?.expireResolves() }
        timer.resume()
        expiry = timer
    }

    func close() {
        expiry?.cancel()
        expiry = nil
        for lookup in lookups.values {
            DNSServiceRefDeallocate(lookup.operation)
        }
        lookups.removeAll()
        published.removeAll()
        if let browse {
            DNSServiceRefDeallocate(browse)
            self.browse = nil
        }
    }

    private func fail() {
        close()
        try? emit(["kind": "error"])
    }

    private func expireResolves() {
        let now = DispatchTime.now()
        let expired = lookups.compactMap { service, lookup in
            lookup.resolveUntil.map { $0 <= now } == true ? service : nil
        }
        for service in expired {
            withdraw(service)
        }
    }

    private func resolve(_ service: Service) {
        guard lookups.count < maxServices, lookups[service] == nil else { return }
        var ref: DNSServiceRef?
        let result = DNSServiceResolve(
            &ref, 0, service.interface, service.name, service.type, service.domain,
            { ref, _, interface, error, _, host, networkPort, length, txt, context in
                browser(context).resolved(
                    ref, interface: interface, error: error, host: host,
                    port: UInt16(bigEndian: networkPort), length: length, txt: txt
                )
            }, context
        )
        guard result == kDNSServiceErr_NoError, let ref else { return }
        guard DNSServiceSetDispatchQueue(ref, queue) == kDNSServiceErr_NoError else {
            DNSServiceRefDeallocate(ref)
            return
        }
        lookups[service] = Lookup(operation: ref, resolveUntil: .now() + .seconds(5), port: nil)
    }

    private func resolved(
        _ ref: DNSServiceRef?, interface: UInt32, error: DNSServiceErrorType,
        host: UnsafePointer<CChar>?, port: UInt16, length: UInt16, txt: UnsafePointer<UInt8>?
    ) {
        guard let service = lookupService(ref) else { return }
        if error == kDNSServiceErr_ServiceNotRunning {
            fail()
            return
        }
        var valueLength: UInt8 = 0
        guard error == kDNSServiceErr_NoError, interface == service.interface,
              let host, let hostname = String(validatingCString: host), !hostname.isEmpty,
              interface == UInt32.max || hostname.lowercased().hasSuffix(".local."),
              port != 0, let txt,
              let value = TXTRecordGetValuePtr(length, txt, "hint", &valueLength),
              valueLength == hint.count,
              UnsafeRawBufferPointer(start: value, count: Int(valueLength))
                .elementsEqual(hint) else {
            withdraw(service)
            return
        }
        withdraw(service)

        var query: DNSServiceRef?
        // A service supplied by the LAN cannot redirect the helper to unicast DNS.
        let flags = interface == UInt32.max ? 0 : UInt32(kDNSServiceFlagsForceMulticast)
        let protocols = UInt32(kDNSServiceProtocol_IPv4 | kDNSServiceProtocol_IPv6)
        let result = DNSServiceGetAddrInfo(
            &query, flags, interface, protocols, hostname, {
                ref, flags, interface, error, _, address, _, context in
                browser(context).observed(ref, flags: flags, interface: interface, error: error,
                                          address: address)
            }, context
        )
        guard result == kDNSServiceErr_NoError, let query else { return }
        guard DNSServiceSetDispatchQueue(query, queue) == kDNSServiceErr_NoError else {
            DNSServiceRefDeallocate(query)
            return
        }
        lookups[service] = Lookup(operation: query, resolveUntil: nil, port: port)
    }

    private func lookupService(_ ref: DNSServiceRef?) -> Service? {
        lookups.first { $0.value.operation == ref }?.key
    }

    private func observed(
        _ ref: DNSServiceRef?, flags: DNSServiceFlags, interface: UInt32,
        error: DNSServiceErrorType, address: UnsafePointer<sockaddr>?
    ) {
        guard let service = lookupService(ref),
              var lookup = lookups[service], let port = lookup.port else { return }
        // DNSServiceGetAddrInfo can report absence of one address family while
        // the other family remains live. Only a daemon failure retires the query.
        if error == kDNSServiceErr_ServiceNotRunning {
            fail()
            return
        }
        guard error == kDNSServiceErr_NoError, interface == service.interface,
              let address, let host = numericHost(address, interface) else { return }
        let endpoint = Endpoint(address: host, port: port)
        if flags & UInt32(kDNSServiceFlagsAdd) != 0 {
            guard isOnLink(address, interface),
                  lookup.endpoints.count < maxAddressesPerService,
                  lookup.endpoints.insert(endpoint).inserted else { return }
            let count = published[endpoint, default: 0]
            published[endpoint] = count + 1
            if count == 0 { publish("add", endpoint) }
        } else if lookup.endpoints.remove(endpoint) != nil {
            release(endpoint)
        }
        lookups[service] = lookup
    }

    private func withdraw(_ service: Service) {
        guard let lookup = lookups.removeValue(forKey: service) else { return }
        DNSServiceRefDeallocate(lookup.operation)
        for endpoint in lookup.endpoints {
            release(endpoint)
        }
    }

    private func release(_ endpoint: Endpoint) {
        guard let count = published[endpoint] else { return }
        if count > 1 {
            published[endpoint] = count - 1
        } else {
            published.removeValue(forKey: endpoint)
            publish("remove", endpoint)
        }
    }

    private func publish(_ kind: String, _ endpoint: Endpoint) {
        try? emit(["kind": kind, "address": endpoint.address, "port": endpoint.port])
    }
}

private func browser(_ context: UnsafeMutableRawPointer?) -> Browser {
    Unmanaged<Browser>.fromOpaque(context!).takeUnretainedValue()
}

private func numericHost(_ source: UnsafePointer<sockaddr>, _ interface: UInt32) -> String? {
    let family = Int32(source.pointee.sa_family)
    var buffer = [CChar](repeating: 0, count: Int(INET6_ADDRSTRLEN))
    var scope: UInt32 = 0
    let converted: Bool
    switch family {
    case AF_INET:
        guard source.pointee.sa_len >= MemoryLayout<sockaddr_in>.size else { return nil }
        var address = source.withMemoryRebound(to: sockaddr_in.self, capacity: 1) {
            $0.pointee.sin_addr
        }
        let value = UInt32(bigEndian: address.s_addr)
        let first = value >> 24
        guard value != 0, value != UInt32.max, !(224...239).contains(first),
              (first == 127) == (interface == UInt32.max) else { return nil }
        converted = inet_ntop(family, &address, &buffer, socklen_t(buffer.count)) != nil
    case AF_INET6:
        guard source.pointee.sa_len >= MemoryLayout<sockaddr_in6>.size else { return nil }
        let socketAddress = source.withMemoryRebound(to: sockaddr_in6.self, capacity: 1) {
            $0.pointee
        }
        var address = socketAddress.sin6_addr
        let canDiscover = withUnsafeBytes(of: address) { bytes in
            if bytes[0] == 0xff || bytes.allSatisfy({ $0 == 0 }) {
                return false
            }
            if bytes.prefix(10).allSatisfy({ $0 == 0 }) && bytes[10] == 0xff && bytes[11] == 0xff {
                return false
            }
            let loopback = bytes.prefix(15).allSatisfy { $0 == 0 } && bytes[15] == 1
            return loopback == (interface == UInt32.max)
        }
        guard canDiscover else { return nil }
        if withUnsafeBytes(of: address, { $0[0] == 0xfe && $0[1] & 0xc0 == 0x80 }) {
            guard interface != 0, interface != UInt32.max,
                  socketAddress.sin6_scope_id == 0 || socketAddress.sin6_scope_id == interface
            else { return nil }
            scope = interface
        }
        converted = inet_ntop(family, &address, &buffer, socklen_t(buffer.count)) != nil
    default:
        return nil
    }
    guard converted else { return nil }
    let host = buffer.withUnsafeBufferPointer { String(cString: $0.baseAddress!) }
    return scope == 0 ? host : "\(host)%\(scope)"
}

// DNS-SD records are untrusted. A matching public hint cannot direct QUIC
// outside the active prefix on the interface that delivered the record.
private func isOnLink(_ remote: UnsafePointer<sockaddr>, _ interface: UInt32) -> Bool {
    if interface == UInt32.max { return true } // numericHost already required loopback.
    guard interface != 0, let address = addressBytes(remote) else { return false }
    var head: UnsafeMutablePointer<ifaddrs>?
    guard getifaddrs(&head) == 0 else { return false }
    defer { if let head { freeifaddrs(head) } }
    let required = UInt32(IFF_UP | IFF_RUNNING | IFF_MULTICAST)
    let excluded = UInt32(IFF_LOOPBACK | IFF_POINTOPOINT)
    var cursor = head
    while let item = cursor?.pointee {
        cursor = item.ifa_next
        guard item.ifa_flags & required == required, item.ifa_flags & excluded == 0,
              let name = item.ifa_name, if_nametoindex(name) == interface,
              let local = item.ifa_addr, let mask = item.ifa_netmask,
              let localBytes = addressBytes(local), let maskBytes = addressBytes(mask)
        else { continue }
        if samePrefix(address, localBytes, maskBytes) { return true }
    }
    return false
}

private func addressBytes(_ address: UnsafePointer<sockaddr>) -> [UInt8]? {
    switch Int32(address.pointee.sa_family) {
    case AF_INET where address.pointee.sa_len >= MemoryLayout<sockaddr_in>.size:
        return address.withMemoryRebound(to: sockaddr_in.self, capacity: 1) {
            withUnsafeBytes(of: $0.pointee.sin_addr, Array.init)
        }
    case AF_INET6 where address.pointee.sa_len >= MemoryLayout<sockaddr_in6>.size:
        return address.withMemoryRebound(to: sockaddr_in6.self, capacity: 1) {
            withUnsafeBytes(of: $0.pointee.sin6_addr, Array.init)
        }
    default:
        return nil
    }
}

private func samePrefix(_ remote: [UInt8], _ local: [UInt8], _ mask: [UInt8]) -> Bool {
    guard remote.count == local.count, local.count == mask.count else { return false }
    var prefixLength = 0
    var hostIsZero = true
    var hostIsBroadcast = true
    for index in mask.indices {
        let bits = mask[index]
        let ones = bits.nonzeroBitCount
        guard ones == (~bits).leadingZeroBitCount,
              prefixLength == index * 8 || ones == 0,
              remote[index] & bits == local[index] & bits else { return false }
        prefixLength += ones
        let host = remote[index] & ~bits
        hostIsZero = hostIsZero && host == 0
        hostIsBroadcast = hostIsBroadcast && host == ~bits
    }
    guard prefixLength > 0 else { return false }
    return remote.count != 4 || prefixLength >= 31 || (!hostIsZero && !hostIsBroadcast)
}

func browseDirect(interface: UInt32, hint: String) throws {
    let owner = Browser(hint: hint)
    try owner.queue.sync { try owner.start(interface: interface) }
    defer { owner.queue.sync { owner.close() } }
    if #available(macOS 10.15.4, *) {
        while let bytes = try FileHandle.standardInput.read(upToCount: 4096), !bytes.isEmpty {}
    } else {
        while !FileHandle.standardInput.readData(ofLength: 4096).isEmpty {}
    }
}
