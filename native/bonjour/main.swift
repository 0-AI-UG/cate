import Darwin
import Foundation

let directServiceType = "_cate-direct._udp"

enum UsageError: Error {
    case invalidArguments
}

func emit(_ fields: [String: Any]) throws {
    var line = try JSONSerialization.data(withJSONObject: fields)
    line.append(10)
    if #available(macOS 10.15.4, *) {
        try FileHandle.standardOutput.write(contentsOf: line)
    } else {
        FileHandle.standardOutput.write(line)
    }
}

func run(_ arguments: [String]) throws {
    guard arguments.count == 3 || arguments.count == 4,
          let interface = UInt32(arguments[1]),
          arguments[2].utf8.count == 64,
          arguments[2].utf8.allSatisfy({ (48...57).contains($0) || (97...102).contains($0) })
    else {
        throw UsageError.invalidArguments
    }

    switch arguments[0] {
    case "browse" where arguments.count == 3:
        try browseDirect(interface: interface, hint: arguments[2])
    case "register" where arguments.count == 4:
        guard interface != 0, let port = UInt16(arguments[3]), port != 0 else {
            throw UsageError.invalidArguments
        }
        try registerDirect(port: port, interface: interface, hint: arguments[2])
    default:
        throw UsageError.invalidArguments
    }
}

do {
    try run(Array(CommandLine.arguments.dropFirst()))
} catch {
    try? emit(["kind": "error"])
    exit(EXIT_FAILURE)
}
