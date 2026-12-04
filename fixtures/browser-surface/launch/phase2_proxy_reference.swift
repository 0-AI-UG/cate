import CFNetwork
import Foundation

let arguments = Array(CommandLine.arguments.dropFirst())
precondition(arguments.count == 3)
let mode = arguments[0]
let port = Int(arguments[1])!
precondition((1...65535).contains(port))
let target = URL(string: arguments[2])! as CFURL
let candidates: CFArray
switch mode {
case "system":
    let injected: [String: Any] = [
        kCFNetworkProxiesHTTPEnable as String: 1,
        kCFNetworkProxiesHTTPProxy as String: "127.0.0.1",
        kCFNetworkProxiesHTTPPort as String: port,
    ]
    candidates = CFNetworkCopyProxiesForURL(target, injected as CFDictionary).takeRetainedValue()
case "pac":
    // Constant script content with no DNS or external fetch.
    let script = """
        function FindProxyForURL(url, host) {
            return host === 'outside.example.invalid' ? 'PROXY 127.0.0.1:\(port)' : 'DIRECT';
        }
        """
    var error: Unmanaged<CFError>?
    guard let evaluated = CFNetworkCopyProxiesForAutoConfigurationScript(script as CFString, target, &error) else {
        fatalError("the private reference PAC could not be evaluated")
    }
    candidates = evaluated.takeRetainedValue()
default:
    fatalError("unsupported private reference mode")
}
let first = (candidates as! [[String: Any]])[0]
let type = first[kCFProxyTypeKey as String] as! String
if type == kCFProxyTypeNone as String {
    print("direct")
} else {
    precondition(type == kCFProxyTypeHTTP as String)
    let host = first[kCFProxyHostNameKey as String] as! String
    let observedPort = first[kCFProxyPortNumberKey as String] as! Int
    precondition(host == "127.0.0.1" && observedPort == port)
    print("\(host):\(observedPort)")
}
