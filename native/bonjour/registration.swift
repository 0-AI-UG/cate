import Darwin
import dnssd
import Foundation

private enum RegistrationError: LocalizedError {
    case invalidHint
    case invalidSocket
    case daemon(DNSServiceErrorType)
    case readiness(Int32)
    case timeout
    case withdrawn

    var errorDescription: String? {
        switch self {
        case .invalidHint: "Invalid Direct discovery hint."
        case .invalidSocket: "Bonjour did not provide a registration socket."
        case .daemon(let code): "Bonjour registration error (\(code))."
        case .readiness(let code): "Could not wait for Bonjour registration (\(code))."
        case .timeout: "Bonjour registration timed out."
        case .withdrawn: "Bonjour withdrew the service registration."
        }
    }
}

// DNSServiceProcessResult invokes the callback synchronously. Both the
// registration and the context stay on the helper's main thread.
private final class RegistrationReply {
    var result: Result<Void, RegistrationError>?
}

func registerDirect(port: UInt16, interface: UInt32, hint: String) throws {
    let bytes = Array(hint.utf8)
    guard bytes.count == 64,
        bytes.allSatisfy({ (48...57).contains($0) || (97...102).contains($0) })
    else {
        throw RegistrationError.invalidHint
    }
    // A single DNS-SD TXT field with a one-byte length.
    let field = Array("hint=".utf8) + bytes
    let record = [UInt8(field.count)] + field
    let reply = RegistrationReply()
    let name = "Cate Direct " + UUID().uuidString.lowercased()
    var reference: DNSServiceRef?
    let status = record.withUnsafeBytes { record in
        DNSServiceRegister(
            &reference, 0, interface, name, directServiceType, "local.", nil,
            port.bigEndian, UInt16(record.count), record.baseAddress,
            { _, flags, error, _, _, _, context in
                guard let context else { return }
                let reply = Unmanaged<RegistrationReply>.fromOpaque(context).takeUnretainedValue()
                if error != kDNSServiceErr_NoError {
                    reply.result = .failure(.daemon(error))
                } else if flags & DNSServiceFlags(kDNSServiceFlagsAdd) != 0 {
                    reply.result = .success(())
                } else {
                    reply.result = .failure(.withdrawn)
                }
            }, Unmanaged.passUnretained(reply).toOpaque())
    }
    guard status == kDNSServiceErr_NoError else { throw RegistrationError.daemon(status) }
    guard let reference else { throw RegistrationError.invalidSocket }
    defer { DNSServiceRefDeallocate(reference) }

    let socket = DNSServiceRefSockFD(reference)
    guard socket >= 0 else { throw RegistrationError.invalidSocket }
    var descriptors = [
        pollfd(fd: STDIN_FILENO, events: Int16(POLLIN), revents: 0),
        pollfd(fd: socket, events: Int16(POLLIN), revents: 0),
    ]
    let deadline = ProcessInfo.processInfo.systemUptime + 5
    var acknowledged = false
    while true {
        var wait: Int32 = -1
        if !acknowledged {
            let remaining = ceil((deadline - ProcessInfo.processInfo.systemUptime) * 1000)
            guard remaining > 0 else { throw RegistrationError.timeout }
            wait = Int32(remaining)
        }
        let ready = poll(&descriptors, 2, wait)
        if ready < 0 {
            if errno == EINTR { continue }
            throw RegistrationError.readiness(errno)
        }
        guard ready > 0 else { throw RegistrationError.timeout }
        // Parent owns the write end and uses it only as a lifetime lease.
        guard descriptors[0].revents == 0 else { return }
        if descriptors[1].revents & Int16(POLLIN) == 0 {
            throw RegistrationError.withdrawn
        }
        let processed = DNSServiceProcessResult(reference)
        guard processed == kDNSServiceErr_NoError else { throw RegistrationError.daemon(processed) }
        if let result = reply.result {
            try result.get()
            if !acknowledged {
                try emit(["kind": "registered"])
                acknowledged = true
            }
        }
    }
}
