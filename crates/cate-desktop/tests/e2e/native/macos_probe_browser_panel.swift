import AppKit
import ApplicationServices
import Carbon
import CoreGraphics
import Darwin
import Foundation
import ImageIO
import Network
import ScreenCaptureKit
import Vision

private enum BrowserFaviconFixtureFormat: String {
    case png, ico, jpeg, gif, svg

    var title: String { "Fixture Favicon" + (self == .png ? "" : " \(rawValue.uppercased())") }
    var route: String { "raster.\(rawValue)" }

    var color: [Int] {
        switch self {
        case .png: [253, 5, 199]
        case .ico: [245, 6, 170]
        case .jpeg: [6, 245, 190]
        case .gif: [245, 162, 204]
        case .svg: [30, 245, 59]
        }
    }

    func payload() -> (String, Data)? {
        switch self {
        case .png:
            let png = "iVBORw0KGgoAAAANSUhEUgAAAAgAAAAICAYAAADED76LAAAAE0lEQVR4nGP4y3r8Pz7MMDIUAAC1XbIBvqzoagAAAABJRU5ErkJggg=="
            return Data(base64Encoded: png).map { ("image/png", $0) }
        case .ico:
            // An 8×8, 32-bit DIB with a clear transparency mask.
            var dib = Data([40, 0, 0, 0, 8, 0, 0, 0, 16, 0, 0, 0, 1, 0, 32, 0])
            dib.append(contentsOf: repeatElement(0, count: 24))
            for _ in 0..<64 { dib.append(contentsOf: [170, 6, 245, 255]) }
            dib.append(contentsOf: repeatElement(0, count: 32))
            var icon = Data([0, 0, 1, 0, 1, 0, 8, 8, 0, 0, 1, 0, 32, 0])
            var length = UInt32(dib.count).littleEndian
            withUnsafeBytes(of: &length) { icon.append(contentsOf: $0) }
            icon.append(contentsOf: [22, 0, 0, 0])
            icon.append(dib)
            return ("image/x-icon", icon)
        case .jpeg:
            let jpeg = """
                /9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQH/
                2wBDAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQH/wAARCAAIAAgDAREAAhEBAxEB/8QAFAAB
                AAAAAAAAAAAAAAAAAAAACf/EABQQAQAAAAAAAAAAAAAAAAAAAAD/xAAVAQEBAAAAAAAAAAAAAAAAAAAHCv/EABQRAQAAAAAAAAAAAAAAAAAAAAD/2gAMAwEAAhEDEQA/AE4NCGd//9k=
                """
            return Data(base64Encoded: jpeg, options: .ignoreUnknownCharacters).map { ("image/jpeg", $0) }
        case .gif:
            let gif = "R0lGODlhCAAIAPAAAPWizAAAACH5BAAAAAAALAAAAAAIAAgAAAIHhI+py+1dAAA7"
            return Data(base64Encoded: gif).map { ("image/gif", $0) }
        case .svg:
            let svg = """
                <svg xmlns="http://www.w3.org/2000/svg" width="8" height="8" viewBox="0 0 8 8">
                <rect width="8" height="8" fill="#1ef53b"/>
                </svg>
                """
            return ("image/svg+xml", Data(svg.utf8))
        }
    }
}

@MainActor
private final class BrowserPanelOrigin {
    struct TimerSample {
        let received: ContinuousClock.Instant
        let ticks: Int
        let hidden: Bool
    }

    static let initialTitle = "Fixture Sunrise"
    static let updatedTitle = "Fixture Moonlight"
    static let faviconTitle = BrowserFaviconFixtureFormat.png.title

    let page = "/canvas-" + UUID().uuidString.lowercased()
    var linkedPage: String { "\(page)/linked" }
    var redirectPage: String { "\(page)/redirect" }
    var failedPage: String { "\(page)/truncated" }
    private let verifyClick: Bool
    private let verifyWheel: Bool
    private let verifyWheelRouting: Bool
    private let verifyEditorWheelRouting: Bool
    private let verifyNavigation: Bool
    private let verifyKeyboard: Bool
    private let verifyRetry: Bool
    private let verifyHistory: Bool
    private let verifyRedirectHistory: Bool
    private let verifyTitle: Bool
    private let verifyTitleDrag: Bool
    private let alternatePalette: Bool
    private let verifyReload: Bool
    private let verifyTraversal: Bool
    private let verifyLiveHistory: Bool
    private let listener: NWListener
    private let queue = DispatchQueue(label: "cate.fixture.browser-panel")
    private var streams: [ObjectIdentifier: NWConnection] = [:]
    private var mutation: NWConnection?
    private var heldPage: NWConnection?
    private var heldFavicon: NWConnection?
    var forbiddenFaviconURL: String?
    var faviconFormat: BrowserFaviconFixtureFormat = .png
    private(set) var port: NWEndpoint.Port?
    private(set) var acceptedConnections = 0
    private(set) var pageRequests = 0
    private(set) var linkedPageRequests = 0
    private(set) var redirectRequests = 0
    private(set) var mutationRequests = 0
    private(set) var semanticEvents: [String] = []
    private(set) var credentialEvents: [String] = []
    private(set) var credentialAnchor: [Int]?
    private(set) var slowImageRequested: ContinuousClock.Instant?
    private(set) var slowImageReleased = false
    private(set) var timerSamples: [TimerSample] = []
    private(set) var failedPageRequests = 0
    private(set) var faviconRequests: [String] = []
    private(set) var failure: String?

    init(verifyClick: Bool, verifyWheel: Bool, verifyWheelRouting: Bool, verifyEditorWheelRouting: Bool,
         verifyNavigation: Bool, verifyKeyboard: Bool,
         verifyRetry: Bool, verifyHistory: Bool, verifyRedirectHistory: Bool, verifyTitle: Bool,
         verifyTitleDrag: Bool, alternatePalette: Bool = false, verifyReload: Bool = false,
         verifyTraversal: Bool = false, verifyLiveHistory: Bool = false) throws {
        self.verifyClick = verifyClick
        self.verifyWheel = verifyWheel
        self.verifyWheelRouting = verifyWheelRouting
        self.verifyEditorWheelRouting = verifyEditorWheelRouting
        self.verifyNavigation = verifyNavigation
        self.verifyKeyboard = verifyKeyboard
        self.verifyRetry = verifyRetry
        self.verifyHistory = verifyHistory
        self.verifyRedirectHistory = verifyRedirectHistory
        self.verifyTitle = verifyTitle
        self.verifyTitleDrag = verifyTitleDrag
        self.alternatePalette = alternatePalette
        self.verifyReload = verifyReload
        self.verifyTraversal = verifyTraversal
        self.verifyLiveHistory = verifyLiveHistory
        let parameters = NWParameters.tcp
        parameters.requiredLocalEndpoint = .hostPort(host: "127.0.0.1", port: .any)
        listener = try NWListener(using: parameters)
        listener.stateUpdateHandler = { [weak self] state in
            Task { @MainActor in
                guard let self else { return }
                switch state {
                case .ready: self.port = self.listener.port
                case .failed(let error): self.failure = "private HTTP listener failed: \(error)"
                default: break
                }
            }
        }
        listener.newConnectionHandler = { [weak self] connection in
            Task { @MainActor in
                guard let self else {
                    connection.cancel()
                    return
                }
                self.acceptedConnections += 1
                guard self.streams.count < 8 else {
                    connection.cancel()
                    return
                }
                self.streams[ObjectIdentifier(connection)] = connection
                connection.start(queue: self.queue)
                self.readRequest(connection, bytes: Data())
            }
        }
        listener.start(queue: queue)
    }

    func stop() {
        listener.cancel()
        for connection in streams.values {
            connection.cancel()
        }
        streams.removeAll()
    }

    func releaseMutation() throws {
        guard let mutation, mutationRequests == 1 else {
            throw ProbeError("the routed page did not hold exactly one mutation request")
        }
        self.mutation = nil
        send(mutation, contentType: "text/plain", body: "paint")
    }

    func releasePage() throws {
        guard let heldPage, pageRequests == 1 else {
            throw ProbeError("the routed page did not hold exactly one document request")
        }
        self.heldPage = nil
        sendNavigationPage(heldPage, linked: false)
    }

    func releaseFavicon() throws {
        guard let heldFavicon, let (type, image) = faviconFormat.payload() else {
            throw ProbeError("the private origin did not hold the valid favicon")
        }
        self.heldFavicon = nil
        let header = "HTTP/1.1 200 OK\r\nContent-Type: \(type)\r\nContent-Length: \(image.count)\r\n" +
            "Cache-Control: no-store\r\nConnection: close\r\n\r\n"
        sendReply(heldFavicon, Data(header.utf8) + image)
    }

    private func readRequest(_ connection: NWConnection, bytes: Data) {
        connection.receive(minimumIncompleteLength: 1, maximumLength: 4097 - bytes.count) {
            [weak self] incoming, _, complete, error in
            Task { @MainActor in
                guard let self else { return }
                var request = bytes
                if let incoming { request.append(incoming) }
                if error != nil || request.count > 4096 {
                    self.reject(connection, "private browser fixture request failed or exceeded its bound")
                } else if let headersEnd = request.range(of: Data("\r\n\r\n".utf8)) {
                    self.handle(connection, headers: request[..<headersEnd.lowerBound])
                } else if complete {
                    self.reject(connection, "private browser fixture request ended before its headers")
                } else {
                    self.readRequest(connection, bytes: request)
                }
            }
        }
    }

    private func handle(_ connection: NWConnection, headers: Data) {
        guard let port, let text = String(data: headers, encoding: .utf8) else {
            reject(connection, "private browser fixture received invalid HTTP headers")
            return
        }
        let lines = text.components(separatedBy: "\r\n")
        let authority = "host: 127.0.0.1:\(port.rawValue)"
        guard lines.dropFirst().filter({ $0.lowercased().hasPrefix("host:") }).map({ $0.lowercased() }) == [authority] else {
            reject(connection, "the browser did not preserve the private workspace authority")
            return
        }
        if let forbiddenFaviconURL {
            let request = lines.first
            if request == "GET \(page) HTTP/1.1", pageRequests == 0 {
                pageRequests += 1
                send(connection, contentType: "text/html; charset=utf-8", body: """
                    <!doctype html><meta charset=utf-8><title>\(faviconFormat.title)</title>
                    <link rel=icon href="\(forbiddenFaviconURL)/direct.png">
                    <link rel=icon href="\(page)/boundary">
                    <link rel=icon href="\(page)/icon">
                    <style>html{background:#1d67bb}body{margin:0}
                    aside{position:fixed;inset:0 0 0 50%;background:#f1a92b}</style><aside></aside>
                    """)
            } else if let route = ["boundary", "icon", faviconFormat.route].first(where: {
                request == "GET \(page)/\($0) HTTP/1.1" && !faviconRequests.contains($0)
            }) {
                faviconRequests.append(route)
                if route == faviconFormat.route {
                    heldFavicon = connection
                } else {
                    let location = route == "icon" ? "\(page)/\(faviconFormat.route)" : "\(forbiddenFaviconURL)/redirected.png"
                    sendReply(connection, "HTTP/1.1 302 Found\r\nLocation: \(location)\r\nContent-Length: 0\r\n" +
                              "Cache-Control: no-store\r\nConnection: close\r\n\r\n")
                }
            } else {
                reject(connection, "unexpected scoped favicon request: \(request ?? "missing request line")")
            }
            return
        }
        if verifyLiveHistory {
            if lines.first == "GET \(page) HTTP/1.1", pageRequests == 0 {
                pageRequests += 1
                sendLiveHistoryPage(connection)
            } else if lines.first == "GET \(linkedPage) HTTP/1.1", linkedPageRequests == 0 {
                linkedPageRequests += 1
                sendNavigationPage(connection, linked: true)
            } else {
                reject(connection, "unexpected request during live Browser history: \(lines.first ?? "missing request line")")
            }
            return
        }
        if verifyTraversal {
            if lines.first == "GET \(page) HTTP/1.1", pageRequests < 3 {
                pageRequests += 1
                sendNavigationPage(connection, linked: false)
            } else if lines.first == "GET \(linkedPage) HTTP/1.1", linkedPageRequests < 3 {
                linkedPageRequests += 1
                sendNavigationPage(connection, linked: true)
            } else {
                reject(connection, "unexpected request during Browser traversal: \(lines.first ?? "missing request line")")
            }
            return
        }
        let browserCliMode = ProcessInfo.processInfo.environment["CATE_NATIVE_FIXTURE_BROWSER_CLI_MODE"]
        let loadGesture = ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_LOAD_GESTURE"]
        let timerProfile = ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_TIMER_PROFILE"] == "1"
        let startMemory = ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_START_MEMORY"] == "1"
        if startMemory, lines.first == "GET \(page)/manual-navigation-ready HTTP/1.1",
           pageRequests == 1, mutationRequests == 0 {
            mutationRequests += 1
            send(connection, contentType: "text/plain", body: "ready")
            return
        }
        let tickPrefix = "GET \(page)/ticks/"
        if timerProfile, let request = lines.first, request.hasPrefix(tickPrefix), request.hasSuffix(" HTTP/1.1") {
            let values = request.dropFirst(tickPrefix.count).dropLast(" HTTP/1.1".count).split(separator: "/")
            guard values.count == 2, let ticks = Int(values[0]), ticks >= (timerSamples.last?.ticks ?? 0),
                  values[1] == "visible" || values[1] == "hidden" else {
                reject(connection, "invalid telemetry from the private timer page")
                return
            }
            timerSamples.append(TimerSample(received: ContinuousClock().now, ticks: ticks, hidden: values[1] == "hidden"))
            send(connection, contentType: "text/plain", body: "ok")
            return
        }
        if loadGesture != nil, lines.first == "GET \(page)/slow.svg HTTP/1.1", slowImageRequested == nil {
            let clock = ContinuousClock()
            let requested = clock.now
            slowImageRequested = requested
            Task { @MainActor in
                do {
                    try await clock.sleep(until: requested.advanced(by: .milliseconds(4500)))
                } catch {
                    self.failure = "the slow Browser image response was canceled"
                    return
                }
                self.slowImageReleased = true
                self.send(connection, contentType: "image/svg+xml",
                          body: "<svg xmlns='http://www.w3.org/2000/svg' width='10' height='10'><rect width='10' height='10' fill='blue'/></svg>")
            }
            return
        }
        if browserCliMode != nil, lines.first == "GET \(page)/submitted?text=hello%20cate HTTP/1.1",
           pageRequests == 1, mutationRequests == 0 {
            mutationRequests += 1
            send(connection, contentType: "text/plain", body: "accepted")
            return
        }
        let semantic = ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_SEMANTIC_FIXTURE"] == "1"
        let semanticPrefix = "GET \(page)/semantic/"
        if semantic, let request = lines.first,
           let event = ["ready", "armed", "moving", "wrapped-first", "wrapped-later", "transient", "persistent",
                        "checkbox", "durable-added", "durable-clicked"]
                .first(where: { request == semanticPrefix + $0 + " HTTP/1.1" }) {
            semanticEvents.append(event)
            send(connection, contentType: "text/plain", body: "ok")
            return
        }
        let passwordForms = ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_PASSWORD_FORMS"] == "1"
        let credentialPrefix = "GET \(page)/credential/"
        if passwordForms, let request = lines.first, request.hasPrefix(credentialPrefix),
           request.hasSuffix(" HTTP/1.1") {
            let path = request.dropFirst(credentialPrefix.count).dropLast(" HTTP/1.1".count)
            let segments = path.split(separator: "/")
            let events = ["ready", "username-focus", "ordinary-focus", "autofill-ready", "password-focus", "paired-fill",
                          "formless-ready", "formless-click", "username-step", "step-password-focus", "password-enter",
                          "native-submit"]
            guard let event = segments.first, events.contains(String(event)) else {
                reject(connection, "invalid password fixture event")
                return
            }
            if event == "password-focus" {
                let anchor = segments.dropFirst().compactMap { Int($0) }
                guard anchor.count == 4, segments.count == 5,
                      anchor.allSatisfy({ (0...20_000).contains($0) }),
                      anchor[2] > 0, anchor[3] > 0 else {
                    reject(connection, "invalid private password field rectangle")
                    return
                }
                credentialAnchor = anchor
            } else if segments.count != 1 {
                reject(connection, "invalid password fixture event arguments")
                return
            }
            credentialEvents.append(String(event))
            send(connection, contentType: "text/plain", body: "ok")
            return
        }
        let screenshotCase = ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_SCREENSHOT_CASE"]
        if screenshotCase != nil, lines.first == "GET \(page)/screenshot-ready HTTP/1.1",
           pageRequests == 1, mutationRequests == 0 {
            mutationRequests += 1
            send(connection, contentType: "text/plain", body: "ready")
            return
        }
        if verifyTitleDrag, ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_AX_SCALE"] == "1",
           lines.first == "GET \(page)/controls-ready HTTP/1.1", pageRequests == 1, mutationRequests == 0 {
            mutationRequests += 1
            send(connection, contentType: "text/plain", body: "ready")
            return
        }
        if lines.first == "GET \(page) HTTP/1.1", pageRequests == 0 {
            pageRequests += 1
            if passwordForms {
                guard let fixture = ProcessInfo.processInfo.environment["CATE_NATIVE_PASSWORD_FIXTURE_HTML"],
                      let html = try? String(contentsOfFile: fixture, encoding: .utf8) else {
                    reject(connection, "missing private Browser password fixture HTML")
                    return
                }
                send(connection, contentType: "text/html; charset=utf-8",
                     body: html.replacingOccurrences(of: "__PAGE__", with: page))
                return
            }
            if startMemory {
                send(connection, contentType: "text/html; charset=utf-8", body: """
                    <!doctype html><meta charset=utf-8><title>Manual navigation</title><link rel=icon href='data:,'>
                    <p>Ready</p><script>
                    if (document.title === 'Manual navigation') fetch('\(page)/manual-navigation-ready');
                    </script>
                    """)
                return
            }
            if timerProfile {
                send(connection, contentType: "text/html; charset=utf-8", body: """
                    <!doctype html><meta charset=utf-8><title>Timer test</title><link rel=icon href='data:,'>
                    <style>html{background:#1d67bb}body{margin:0}
                    aside{position:fixed;inset:0 0 0 50%;background:#f1a92b}</style>
                    <aside></aside><p>Alive</p><script>
                    let ticks=0, reporting=false;
                    setInterval(()=>ticks++,50);
                    setInterval(async ()=>{
                        if(reporting)return;
                        reporting=true;
                        try{await fetch('\(page)/ticks/'+ticks+'/'+document.visibilityState);}
                        finally{reporting=false;}
                    },200);
                    </script>
                    """)
                return
            }
            if loadGesture != nil {
                send(connection, contentType: "text/html; charset=utf-8", body: """
                    <!doctype html><meta charset=utf-8><title>Network load</title><link rel=icon href='data:,'>
                    <style>html{background:#1d67bb}body{margin:0}
                    aside{position:fixed;inset:0 0 0 50%;background:#f1a92b}
                    html.loaded{background:#f1a92b}html.loaded aside{background:#1d67bb}</style>
                    <aside></aside><img src="\(page)/slow.svg"
                    onload="document.documentElement.classList.add('loaded')">
                    """)
                return
            }
            if browserCliMode != nil {
                if semantic {
                    sendSemanticControls(connection)
                } else {
                    sendCliForm(connection)
                }
                return
            }
            if let screenshotCase {
                sendScreenshotPerformancePage(connection, mode: screenshotCase)
                return
            }
            if verifyRetry {
                heldPage = connection
                return
            }
            if verifyKeyboard {
                sendKeyboardPage(connection)
                return
            }
            if verifyTitleDrag {
                if ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_AX_SCALE"] == "1" {
                    sendLargeAccessibilityPage(connection)
                } else {
                    sendTitleDragPage(connection)
                }
                return
            }
            if verifyNavigation {
                sendNavigationPage(connection, linked: false)
                return
            }
            let wheelStyle = verifyWheel ? """
                main,section{position:relative;height:100vh}aside{position:absolute}
                section{height:300vh;background:#2f974d}
                html.changed section aside{background:#943ece}
                """ : ""
            let clickStyle = verifyClick ? """
                button{position:fixed;left:32vw;top:20vh;width:36vw;height:60vh}
                main button{position:absolute}
                html.clicked{background:#6c35ae}html.clicked aside{background:#d54351}
                """ : ""
            let button = verifyClick ? "<button type=button id=activate>Change page colors</button>" : ""
            let firstPage = "<aside></aside>\(button)"
            let content = verifyWheel ? "<main>\(firstPage)</main><section><aside></aside></section>" : firstPage
            let alphaSwatches = ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_PNG_SWATCHES"] == "1"
                ? """
                  <div style="position:fixed;inset:35vh 36vw;z-index:2;background:white;display:grid;grid-template-columns:repeat(3,1fr)">
                  <span style="background:rgba(0,0,0,0)"></span><span style="background:rgb(0,0,0)"></span>
                  <span style="background:rgba(0,0,0,0.5019607843137255)"></span></div>
                  """ : ""
            // After the diagonal pan, the original click point can hit the page outside the button.
            let clickTarget = verifyEditorWheelRouting ? "document.querySelector('main')" : "document.getElementById('activate')"
            let clickScript = verifyClick ? """
                \(clickTarget).addEventListener('click',event=>{
                if(event.button===0)document.documentElement.classList.toggle('clicked')
                });
                """ : ""
            let scrollStyle = verifyWheelRouting ? """
                html.wheel-moved main{background:#2f974d}
                html.wheel-moved main aside{background:#943ece}
                """ : ""
            let scrollScript = verifyWheelRouting ? """
                addEventListener('scroll',()=>{
                    if(scrollY>0)document.documentElement.classList.add('wheel-moved');
                },{passive:true});
                """ : ""
            let title = verifyTitle ? "<title>\(Self.initialTitle)</title>" : ""
            let changePage = verifyTitle
                ? "document.title='\(Self.updatedTitle)'"
                : "document.documentElement.classList.add('changed')"
            let scheduleChange = verifyHistory || verifyTitle || verifyEditorWheelRouting
                ? "window.addEventListener('load', () => setTimeout(change, 0), {once:true});"
                : "change();"
            send(connection, contentType: "text/html; charset=utf-8", body: """
                <!doctype html><meta charset=utf-8><link rel=icon href='data:,'>\(title)
                <style>
                html{background:\(alternatePalette ? "#6c35ae" : "#1d67bb")}body{margin:0}
                aside{position:fixed;inset:0 0 0 50%;background:\(alternatePalette ? "#d54351" : "#f1a92b")}
                html.changed{background:#f1a92b}html.changed aside{background:#1d67bb}
                \(wheelStyle)
                \(clickStyle)
                \(scrollStyle)
                </style>\(content)\(alphaSwatches)
                <script>\(clickScript)
                \(scrollScript)
                function change(){fetch('\(page)/change').then(r=>r.text()).then(body=>{
                if(body==='paint')\(changePage)
                });}
                \(scheduleChange)</script>
                """)
        } else if verifyReload, lines.first == "GET \(page) HTTP/1.1", pageRequests == 1, mutationRequests == 1 {
            pageRequests += 1
            send(connection, contentType: "text/html; charset=utf-8", body: """
                <!doctype html><meta charset=utf-8><link rel=icon href='data:,'>
                <style>
                html{background:#6c35ae}body{margin:0}
                aside{position:fixed;inset:0 0 0 50%;background:#d54351}
                </style><aside></aside>
                """)
        } else if verifyRedirectHistory, lines.first == "GET \(redirectPage) HTTP/1.1",
                  pageRequests == 1, redirectRequests == 0 {
            redirectRequests += 1
            sendReply(connection, "HTTP/1.1 302 Found\r\nLocation: \(linkedPage)\r\nContent-Length: 0\r\n" +
                "Cache-Control: no-store\r\nConnection: close\r\n\r\n")
        } else if verifyNavigation, lines.first == "GET \(linkedPage) HTTP/1.1",
                  pageRequests == 1, linkedPageRequests == 0, !verifyRedirectHistory || redirectRequests == 1 {
            linkedPageRequests += 1
            sendNavigationPage(connection, linked: true)
        } else if verifyHistory, lines.first == "GET \(failedPage) HTTP/1.1", failedPageRequests == 0 {
            failedPageRequests += 1
            // Servo can paint this document even though the main resource ends early.
            send(connection, contentType: "text/html; charset=utf-8", body: """
                <!doctype html><meta charset=utf-8><link rel=icon href='data:,'>
                <style>
                html{background:#c14920}body{margin:0}
                aside{position:fixed;inset:0 0 0 50%;background:#25878c}
                </style><aside></aside>
                """, missingBytes: 4096)
        } else if !verifyNavigation, !verifyKeyboard,
                  lines.first == "GET \(page)/change HTTP/1.1", mutationRequests == 0 {
            mutationRequests += 1
            mutation = connection
        } else {
            let request = lines.first ?? "missing request line"
            reject(connection, "unexpected Browser fixture request: \(request) after \(pageRequests) initial, \(linkedPageRequests) linked, and \(mutationRequests) mutation requests")
        }
    }

    private func sendKeyboardPage(_ connection: NWConnection) {
        send(connection, contentType: "text/html; charset=utf-8", body: """
            <!doctype html><meta charset=utf-8><link rel=icon href='data:,'>
            <style>
            html{background:#1d67bb}body{margin:0}
            aside{position:fixed;inset:0 0 0 50%;background:#f1a92b}
            input{position:fixed;left:34vw;top:20vh;width:32vw;height:60vh;
              box-sizing:border-box;text-align:center}
            html.focused{background:#6c35ae}html.focused aside{background:#d54351}
            html.submitted{background:#f1a92b}html.submitted aside{background:#1d67bb}
            </style><aside></aside>
            <form id=entry><input id=editor type=text aria-label='Fixture text' autocomplete=off></form>
            <script>
            const root=document.documentElement, editor=document.getElementById('editor');
            const before=[], edits=[], keys=[];
            editor.addEventListener('focus',()=>root.classList.add('focused'));
            editor.addEventListener('blur',()=>root.classList.remove('focused'));
            editor.addEventListener('beforeinput',e=>before.push([e.inputType,e.data,editor.value]));
            editor.addEventListener('input',e=>edits.push([e.inputType,e.data]));
            editor.addEventListener('keydown',e=>{if(e.key==='Backspace'||e.key==='Enter')keys.push(e.key)});
            document.getElementById('entry').addEventListener('submit',e=>{
              e.preventDefault();
              const expectedBefore=[['insertText','a',''],['insertText','é','a'],
                ['insertText','x','aé'],['deleteContentBackward',null,'aéx']];
              const expectedEdits=expectedBefore.map(([type,data])=>[type,data]);
              if(document.activeElement===editor&&editor.value==='aé'&&
                 JSON.stringify(before)===JSON.stringify(expectedBefore)&&
                 JSON.stringify(edits)===JSON.stringify(expectedEdits)&&keys.join('|')==='Backspace|Enter')
                root.classList.add('submitted');
            });
            </script>
            """)
    }

    private func sendNavigationPage(_ connection: NWConnection, linked: Bool) {
        let left = linked ? "f1a92b" : "1d67bb"
        let right = linked ? "1d67bb" : "f1a92b"
        let destination = verifyRedirectHistory ? redirectPage : linkedPage
        let link = linked || verifyTraversal ? "" : "<a href='\(destination)'>Open linked page</a>"
        send(connection, contentType: "text/html; charset=utf-8", body: """
            <!doctype html><meta charset=utf-8><link rel=icon href='data:,'>
            <style>
            html{background:#\(left)}body{margin:0}
            aside{position:fixed;inset:0 0 0 50%;background:#\(right)}
            a{position:fixed;left:32vw;top:20vh;width:36vw;height:60vh;
              display:grid;place-items:center;overflow:hidden;outline:0}
            </style><aside></aside>\(link)
            """)
    }

    private func sendLiveHistoryPage(_ connection: NWConnection) {
        send(connection, contentType: "text/html; charset=utf-8", body: """
            <!doctype html><meta charset=utf-8><title>Live history fixture</title><link rel=icon href='data:,'>
            <style>
            html{background:#1d67bb}body{margin:0}
            aside{position:fixed;inset:0 0 0 50%;background:#f1a92b}
            button{position:fixed;left:40vw;top:40vh;width:20vw;height:20vh}
            html.retained{background:#6c35ae}html.retained aside{background:#d54351}
            html.fragment{background:#2f974d}html.fragment aside{background:#943ece}
            </style><aside></aside><button id=change type=button>Change fixture state</button>
            <script>
            let clicks=0;
            const root=document.documentElement;
            const paint=()=>root.className=location.hash==='#retained'?'fragment':clicks?'retained':'';
            document.getElementById('change').addEventListener('click',()=>{
              if(++clicks===2)history.pushState(null,'','#retained');
              paint();
            });
            addEventListener('popstate',paint);
            </script>
            """)
    }

    private func sendCliForm(_ connection: NWConnection) {
        send(connection, contentType: "text/html; charset=utf-8", body: """
            <!doctype html><meta charset=utf-8><title>Form Ready</title><link rel=icon href='data:,'>
            <style>
            html{background:#1d67bb}body{margin:0}
            aside{position:fixed;inset:0 0 0 50%;background:#f1a92b}
            input{position:fixed;left:24px;top:24px;width:144px;height:24px;z-index:1}
            html.changed{background:#f1a92b}html.changed aside{background:#1d67bb}
            </style>
            <aside></aside><form><input type=search aria-label="Query"></form>
            <script>
            const query = document.querySelector('input');
            document.querySelector('form').addEventListener('submit',async event=>{
                event.preventDefault();
                if (query.value !== 'hello cate') return;
                const submitted = await fetch('\(page)/submitted?text='+encodeURIComponent(query.value));
                if (await submitted.text() === 'accepted') document.documentElement.classList.add('changed');
            });
            </script>
            """)
    }

    private func sendSemanticControls(_ connection: NWConnection) {
        if ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_DURABLE_IDS"] == "1" {
            send(connection, contentType: "text/html; charset=utf-8", body: """
                <!doctype html><meta charset=utf-8><title>Semantic Browser fixture</title><link rel=icon href='data:,'>
                <style>
                html{background:#1d67bb}body{margin:0;color:white}
                aside{position:fixed;inset:0 0 0 50%;background:#f1a92b}
                #controls{position:absolute;top:24px;left:24px;width:206px}
                </style>
                <aside aria-hidden=true></aside><div id=controls>
                <button id=original>Durable original</button>
                <button id=add>Add sibling</button>
                </div>
                <script>
                const emit = event => fetch('\(page)/semantic/' + event);
                document.querySelector('#original').onclick = () => emit('durable-clicked');
                document.querySelector('#add').onclick = () => {
                    const sibling = document.createElement('button');
                    sibling.textContent = 'New sibling';
                    document.querySelector('#controls').prepend(sibling);
                    emit('durable-added');
                };
                requestAnimationFrame(() => { emit('ready'); });
                </script>
                """)
            return
        }
        if ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_AX_PROJECTION"] == "1" {
            send(connection, contentType: "text/html; charset=utf-8", body: """
                <!doctype html><meta charset=utf-8><title>Semantic Browser fixture</title><link rel=icon href='data:,'>
                <style>
                html{background:#1d67bb}body{margin:0;color:white}
                aside{position:fixed;inset:0 0 0 50%;background:#f1a92b}
                #controls{position:absolute;top:24px;left:24px;width:206px}
                #marker{display:list-item;list-style-type:disc;min-height:1em;margin-left:20px}
                </style>
                <aside aria-hidden=true></aside><div id=controls>
                <div><a href='#unused'><span>Docs</span></a></div>
                <span>   </span>
                <div>Some prose</div>
                <input id=remember type=checkbox aria-label="Remember me">
                <span id=marker></span>
                <button aria-expanded=false aria-level=2>Menu</button>
                </div>
                <script>
                const checkbox = document.querySelector('#remember');
                const marker = document.querySelector('#marker');
                checkbox.focus({preventScroll:true});
                requestAnimationFrame(() => {
                    if (document.activeElement === checkbox && !checkbox.checked &&
                        !checkbox.required && !checkbox.readOnly &&
                        getComputedStyle(marker).listStyleType === 'disc') {
                        fetch('\(page)/semantic/ready');
                    }
                });
                </script>
                """)
            return
        }
        let locatorFixture = ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_SEMANTIC_LOCATORS"] == "1"
            ? """
              <section aria-label="Save fixture">
                <button>Save draft</button><button>Save</button>
                <a href='#unused'>Saved  items</a><input aria-label="Email">
              </section>
              """
            : ""
        send(connection, contentType: "text/html; charset=utf-8", body: """
            <!doctype html><meta charset=utf-8><title>Semantic Browser fixture</title><link rel=icon href='data:,'>
            <style>
            html{background:#1d67bb}body{margin:0;color:white}
            aside{position:fixed;inset:0 0 0 50%;background:#f1a92b}
            #controls{position:absolute;top:24px;left:24px;width:206px}
            #arm{width:80px;height:24px}#moving{animation:moving .22s infinite alternate linear}
            @keyframes moving{from{transform:translateX(0)}to{transform:translateX(35px)}}
            #wrapped{width:62px;line-height:20px;margin-top:55px}
            .covered{position:relative;width:max-content}
            .cover{position:absolute;inset:0;background:#fff;color:black;z-index:2}
            </style>
            <aside></aside><main id=controls>
            <button id=arm>Arm</button><input aria-label="Focused textbox" value=baseline>
            <button id=moving>Moving control</button>
            <p id=wrapped><a id=link href='#unused' aria-label='Wrapped target'>Wrapped target lines</a></p>
            <div class=covered><button id=temporary>Temporary cover target</button><span id=transient class=cover hidden>Wait</span></div>
            <div class=covered><button id=persistent>Persistent cover target</button><div id=consent class=cover>Accept cookies</div></div>
            <label><input id=check type=checkbox>Prevented checkbox</label>
            \(locatorFixture)
            </main>
            <script>
            const emit = event => fetch('\(page)/semantic/' + event);
            const el = id => document.getElementById(id);
            el('arm').onclick = () => {
                emit('armed');
                el('transient').hidden = false;
                setTimeout(() => { el('transient').hidden = true; }, 700);
            };
            el('moving').onclick = () => emit('moving');
            el('link').onclick = event => {
                event.preventDefault();
                const line = el('link').getClientRects()[0];
                emit(event.clientY >= line.top && event.clientY <= line.bottom ? 'wrapped-first' : 'wrapped-later');
            };
            el('temporary').onclick = () => emit('transient');
            el('persistent').onclick = () => emit('persistent');
            el('check').onclick = event => { event.preventDefault(); emit('checkbox'); };
            document.querySelector('input').focus({preventScroll:true});
            requestAnimationFrame(() => emit('ready'));
            </script>
            """)
    }

    private func sendScreenshotPerformancePage(_ connection: NWConnection, mode: String) {
        let fields = mode == "dense" ? (0..<500).map { index in
            let type = index == 499 ? "password" : "text"
            let value = index == 499 ? "fixture-password" : "value-\(index)"
            return "<label>Field \(index)<input type='\(type)' value='\(value)'></label>"
        }.joined() : ""
        let background = mode == "opaque" ? "white" : "transparent"
        send(connection, contentType: "text/html; charset=utf-8", body: """
            <!doctype html><meta charset=utf-8><title>Screenshot performance</title><link rel=icon href='data:,'>
            <style>
            html,body{margin:0;min-height:100vh;background:\(background)}
            #left,#right,#green{position:fixed;z-index:1}
            #left{inset:10vh 65vw 10vh 10vw;background:#1d67bb}
            #right{inset:10vh 10vw 10vh 65vw;background:#f1a92b}
            #green{inset:35vh 38vw;background:rgb(20,180,70)}
            #fields{position:absolute;top:110vh}
            </style>
            <main><div id=left></div><div id=right></div><div id=green></div><section id=fields>\(fields)</section></main>
            <script>
            if (document.querySelector('#green') &&
                document.querySelectorAll('#fields input').length === \(mode == "dense" ? 500 : 0)) {
                fetch('\(page)/screenshot-ready');
            }
            </script>
            """)
    }

    private func sendLargeAccessibilityPage(_ connection: NWConnection) {
        let controls = (1...10_000).map { "<button>Control \($0)</button>" }.joined()
        send(connection, contentType: "text/html; charset=utf-8", body: """
            <!doctype html><meta charset=utf-8><title>Large DOM</title><link rel=icon href='data:,'>
            <style>
            html{background:#1d67bb}body{margin:0}
            aside{position:fixed;inset:0 0 0 50%;background:#f1a92b}
            main{position:absolute;left:40%;width:20%;margin-top:16px}
            </style><aside></aside><main>\(controls)</main>
            <script>
            const buttons = document.querySelectorAll('main button');
            if (buttons.length === 10000 && buttons[9999].textContent === 'Control 10000') {
                fetch('\(page)/controls-ready');
            }
            </script>
            """)
    }

    private func sendTitleDragPage(_ connection: NWConnection) {
        send(connection, contentType: "text/html; charset=utf-8", body: """
            <!doctype html><meta charset=utf-8><title>Draggable browser</title><link rel=icon href='data:,'>
            <style>
            html{background:#1d67bb}body{margin:0}
            aside{position:fixed;inset:0 0 0 50%;background:#f1a92b}
            h1{position:fixed;left:35vw;top:8vh;margin:0;font:16px sans-serif}
            input,button{position:fixed;box-sizing:border-box;text-align:center}
            input{left:32vw;top:32vh;width:36vw;height:18vh}
            button{left:34vw;top:54vh;width:32vw;height:18vh}
            html.focused{background:#6c35ae}html.focused aside{background:#d54351}
            html.saved{background:#f1a92b}html.saved aside{background:#1d67bb}
            </style><aside></aside><h1>Browser page</h1>
            <form id=entry><input id=name aria-label="Name" autocomplete=off><button type=submit>Save</button></form>
            <script>
            const root=document.documentElement, nameField=document.getElementById('name');
            nameField.addEventListener('focus',()=>root.classList.add('focused'));
            nameField.addEventListener('blur',()=>root.classList.remove('focused'));
            document.getElementById('entry').addEventListener('submit',event=>{
                event.preventDefault();
                document.body.dataset.saved=nameField.value;
                if(document.body.dataset.saved==='Moved workflow')root.classList.add('saved');
            });
            </script>
            """)
    }

    private func send(_ connection: NWConnection, contentType: String, body: String, missingBytes: Int = 0) {
        let reply = "HTTP/1.1 200 OK\r\nContent-Type: \(contentType)\r\nContent-Length: \(body.utf8.count + missingBytes)\r\n" +
            "Cache-Control: no-store\r\nConnection: close\r\n\r\n\(body)"
        sendReply(connection, reply)
    }

    private func sendReply(_ connection: NWConnection, _ reply: String) {
        sendReply(connection, Data(reply.utf8))
    }

    private func sendReply(_ connection: NWConnection, _ reply: Data) {
        connection.send(content: reply, isComplete: true, completion: .contentProcessed {
            [weak self] error in
            Task { @MainActor in
                if let error { self?.failure = "private browser fixture response failed: \(error)" }
                self?.close(connection)
            }
        })
    }

    private func close(_ connection: NWConnection) {
        streams.removeValue(forKey: ObjectIdentifier(connection))
        connection.cancel()
    }

    private func reject(_ connection: NWConnection, _ message: String) {
        failure = message
        close(connection)
    }
}

private enum BrowserPanelPalette {
    case initial, changed, clicked, scrolled, failed

    var colors: (left: [Int], right: [Int]) {
        let blue = [29, 103, 187]
        let amber = [241, 169, 43]
        switch self {
        case .initial: return (blue, amber)
        case .changed: return (amber, blue)
        case .clicked: return ([108, 53, 174], [213, 67, 81])
        case .scrolled: return ([47, 151, 77], [148, 62, 206])
        case .failed: return ([193, 73, 32], [37, 135, 140])
        }
    }
}

private struct BrowserPanelHistory {
    struct Entry: Decodable {
        let url: String
        let visitCount: UInt64
    }

    private struct Registration: Decodable { let root: [UInt8] }
    private struct Store: Decodable { let entries: [Entry] }
    private let address: URL

    init(workspace: URL) throws {
        let workspaceBytes: [UInt8]? = workspace.withUnsafeFileSystemRepresentation { path in
            guard let path, let canonical = realpath(path, nil) else { return nil }
            defer { free(canonical) }
            return Array(UnsafeRawBufferPointer(start: canonical, count: strlen(canonical)))
        }
        guard let workspaceBytes else {
            throw ProbeError("the History witness could not resolve its private workspace path")
        }
        let registry = workspace.deletingLastPathComponent().appendingPathComponent("d/workspaces", isDirectory: true)
        let keys: Set<URLResourceKey> = [.isDirectoryKey, .isSymbolicLinkKey]
        let decoder = JSONDecoder()
        let matches = try FileManager.default.contentsOfDirectory(at: registry, includingPropertiesForKeys: Array(keys))
            .filter { candidate in
                let kind = try candidate.resourceValues(forKeys: keys)
                guard kind.isDirectory == true, kind.isSymbolicLink != true,
                      let bytes = try? Data(contentsOf: candidate.appendingPathComponent("workspace-root.json")),
                      let record = try? decoder.decode(Registration.self, from: bytes) else { return false }
                return record.root == workspaceBytes
            }
        guard matches.count == 1, let directory = matches.first else {
            throw ProbeError("the History witness did not find the exact private workspace registration")
        }
        address = directory.appendingPathComponent("browser/history.json")
    }

    func entries() throws -> [Entry] {
        do {
            return try JSONDecoder().decode(Store.self, from: Data(contentsOf: address)).entries
        } catch let error as CocoaError where error.code == .fileReadNoSuchFile {
            return []
        }
    }

    func visitCount(for url: String) throws -> UInt64 {
        let matched = try entries().filter { $0.url == url }
        guard matched.count <= 1 else { throw ProbeError("the History witness found duplicate rows for \(url)") }
        return matched.first?.visitCount ?? 0
    }

    func observesSingleVisits(to expected: Set<String>) throws -> Bool {
        let entries = try entries()
        let visited = Set(entries.map(\.url))
        guard entries.count == visited.count, visited.isSubset(of: expected),
              entries.allSatisfy({ $0.visitCount == 1 }) else {
            throw ProbeError("the private History contains an unexpected or repeated visit")
        }
        return visited == expected
    }
}

struct BrowserFixtureDocument: Decodable {
    struct Tab: Decodable {
        let id: UInt64
        let url: String
        let navigation: UInt64
    }

    struct Panel: Decodable {
        struct Fields: Decodable {
            struct Browser: Decodable {
                let tabs: [Tab]
                let zoom: Double?
            }
            let url: String?
            let browser: Browser?
        }
        let kind: String
        let fields: Fields
    }

    struct Document: Decodable { let panels: [String: Panel] }
    let document: Document
}

extension MacOSProbeInput {
    static func startRelationLayerPage(until deadline: ContinuousClock.Instant) async throws
        -> (address: String, title: String, stop: () -> Void) {
        let origin = try BrowserPanelOrigin(
            verifyClick: false, verifyWheel: false, verifyWheelRouting: false, verifyEditorWheelRouting: false,
            verifyNavigation: false, verifyKeyboard: false, verifyRetry: false, verifyHistory: false,
            verifyRedirectHistory: false, verifyTitle: false, verifyTitleDrag: false
        )
        do {
            let port = try await waitFor(until: deadline, failure: "the private relation Browser origin did not open") {
                if let failure = origin.failure { throw ProbeError(failure) }
                return origin.port
            }
            return ("http://127.0.0.1:\(port.rawValue)\(origin.page)", BrowserPanelOrigin.initialTitle, origin.stop)
        } catch {
            origin.stop()
            throw error
        }
    }

    @available(macOS 14.0, *)
    @MainActor
    static func verifyConcurrentBrowserPanels(pid: Int32, report: URL) async throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(69))
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)

        func makeOrigin(alternate: Bool) throws -> BrowserPanelOrigin {
            try BrowserPanelOrigin(verifyClick: false, verifyWheel: false, verifyWheelRouting: false,
                                   verifyEditorWheelRouting: false, verifyNavigation: false,
                                   verifyKeyboard: false, verifyRetry: false, verifyHistory: false,
                                   verifyRedirectHistory: false, verifyTitle: false, verifyTitleDrag: false,
                                   alternatePalette: alternate)
        }
        let primary = try makeOrigin(alternate: false)
        defer { primary.stop() }
        let peer = try makeOrigin(alternate: true)
        defer { peer.stop() }

        func address(_ origin: BrowserPanelOrigin) async throws -> String {
            let port = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(4))),
                                         failure: "the concurrent Browser origin did not open") {
                if let failure = origin.failure { throw ProbeError(failure) }
                return origin.port
            }
            return "http://127.0.0.1:\(port.rawValue)\(origin.page)"
        }
        let primaryAddress = try await address(primary)
        let peerAddress = try await address(peer)

        func windowID(_ window: AXUIElement) -> CGWindowID? {
            guard let bounds = screenBounds(window),
                  let descriptions = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements],
                                                                kCGNullWindowID) as? [[String: Any]] else {
                return nil
            }
            let matches: [CGWindowID] = descriptions.compactMap { record in
                guard record[kCGWindowOwnerPID as String] as? Int32 == pid,
                      record[kCGWindowLayer as String] as? Int == 0,
                      let raw = record[kCGWindowBounds as String] as? [String: Any],
                      let frame = CGRect(dictionaryRepresentation: raw as CFDictionary),
                      abs(frame.minX - bounds.minX) <= 1, abs(frame.minY - bounds.minY) <= 1,
                      abs(frame.width - bounds.width) <= 1, abs(frame.height - bounds.height) <= 1 else {
                    return nil
                }
                return record[kCGWindowNumber as String] as? UInt32
            }
            return matches.count == 1 ? matches.first : nil
        }

        let windows: (canvas: AXUIElement, canvasID: CGWindowID,
                      detached: AXUIElement, detachedID: CGWindowID) = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(8))),
            failure: "the fixture did not present its Canvas and detached Browser windows"
        ) {
            try DisplayState().requireInputSession()
            guard let candidates = attribute(app, kAXWindowsAttribute) as? [AXUIElement],
                  candidates.count == 2, candidates.allSatisfy({ owns($0, pid: pid) }) else { return nil }
            let canvases = try candidates.filter {
                try unique(in: $0, pid: pid, role: kAXGroupRole, label: "Canvas Toolbar") != nil
            }
            guard canvases.count == 1, let canvas = canvases.first,
                  let detached = candidates.first(where: { !CFEqual($0, canvas) }),
                  let canvasID = windowID(canvas), let detachedID = windowID(detached),
                  canvasID != detachedID, ownedWindowIDs(pid: pid) == [canvasID, detachedID] else { return nil }
            return (canvas, canvasID, detached, detachedID)
        }

        func exactWindows() -> Bool {
            ownedWindowIDs(pid: pid) == [windows.canvasID, windows.detachedID] &&
                windowID(windows.canvas) == windows.canvasID && windowID(windows.detached) == windows.detachedID
        }

        func focused(_ window: AXUIElement) -> Bool {
            focusedWindow(app, pid: pid).map { CFEqual($0, window) } == true
        }

        func open(_ url: String, in window: AXUIElement) async throws {
            var nextRaise = clock.now
            func control(_ label: String, role: String = kAXButtonRole,
                         value: String? = nil) async throws -> AXUIElement {
                var observation = "no accessibility sample"
                do {
                    return try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(6))),
                                             failure: "the owned Browser window did not expose \(label)") {
                        try DisplayState().requireInputSession()
                        guard exactWindows() else {
                            observation = "owned window IDs \(ownedWindowIDs(pid: pid).sorted()), expected \([windows.canvasID, windows.detachedID].sorted())"
                            return nil
                        }
                        if !focused(window) {
                            observation = "exact window pair, target is not focused"
                            if clock.now >= nextRaise {
                                if NSWorkspace.shared.frontmostApplication?.processIdentifier != pid {
                                    _ = NSRunningApplication(processIdentifier: pid)?.activate()
                                }
                                let raised = AXUIElementPerformAction(window, kAXRaiseAction as CFString)
                                observation += ", AXRaise=\(raised.rawValue)"
                                nextRaise = clock.now.advanced(by: .milliseconds(500))
                            }
                            return nil
                        }
                        guard let element = try unique(in: window, pid: pid, role: role, label: label) else {
                            observation = "exact focused window has no \(role) labeled \(label)"
                            return nil
                        }
                        guard role != kAXButtonRole || attribute(element, kAXEnabledAttribute) as? Bool == true else {
                            observation = "exact focused window has a disabled \(role) labeled \(label)"
                            return nil
                        }
                        if let value, (attribute(element, kAXValueAttribute) as? String ?? "") != value {
                            observation = "exact focused window has \(role) labeled \(label) with an unexpected AXValue"
                            return nil
                        }
                        return element
                    }
                } catch {
                    let id = CFEqual(window, windows.canvas) ? windows.canvasID : windows.detachedID
                    trace("Concurrent Browser window \(id): \(observation)")
                    throw error
                }
            }
            let field = try await control("Web address", role: kAXTextFieldRole, value: "")
            let status = AXUIElementSetAttributeValue(field, kAXValueAttribute as CFString, url as CFString)
            guard status == .success else {
                throw ProbeError("the owned Browser denied an Accessibility address edit (AXError \(status.rawValue))")
            }
            _ = try await control("Web address", role: kAXTextFieldRole, value: url)
            let go = try await control("Open address")
            try press(go, until: deadline, name: "Open address")
            // The start page's Open address button leaves once the tab commits the address.
            let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(6))),
                                            failure: "the Browser tab did not leave its start page") {
                try unique(in: window, pid: pid, role: kAXButtonRole, label: "Open address") == nil ? true : nil
            }
            _ = try await control("Web address", role: kAXTextFieldRole, value: url)
        }

        try await open(primaryAddress, in: windows.canvas)
        try await open(peerAddress, in: windows.detached)

        func capture(_ name: String, in window: AXUIElement, id: CGWindowID, address: String,
                     palette: BrowserPanelPalette, timeout: Duration) async throws {
            func region() throws -> CGRect? {
                guard let url = try unique(in: window, pid: pid, role: kAXTextFieldRole, label: "Web address"),
                      attribute(url, kAXValueAttribute) as? String == address,
                      let page = try unique(in: window, pid: pid, role: kAXGroupRole, label: "Browser page")
                else { return nil }
                return screenBounds(page)
            }
            func ready() throws -> Bool {
                try DisplayState().requireInputSession()
                if let failure = primary.failure ?? peer.failure { throw ProbeError(failure) }
                return exactWindows() && focused(windows.detached)
            }
            try await MacOSWindowProbe.capture(
                pid: pid, to: report.appendingPathComponent(name), emitSummary: false,
                until: min(deadline, clock.now.advanced(by: timeout)), desktop: true,
                expectedLabels: [], windowID: id, prepareSample: { try ready() }
            ) { image, frame in
                guard try ready(), let page = try region(), page.width > 40, page.height > 40,
                      frame.contains(page) else { return false }
                return try browserColors(in: image, window: frame, region: page, palette: palette,
                                         dimmed: id == windows.canvasID)
            }
        }

        try await capture("browser-concurrent-canvas.png", in: windows.canvas, id: windows.canvasID,
                          address: primaryAddress, palette: .initial, timeout: .seconds(18))
        try await capture("browser-concurrent-detached.png", in: windows.detached, id: windows.detachedID,
                          address: peerAddress, palette: .clicked, timeout: .seconds(12))
        _ = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(4))),
                              failure: "both live Browsers did not reach their held repaint requests") {
            if let failure = primary.failure ?? peer.failure { throw ProbeError(failure) }
            return primary.mutationRequests == 1 && peer.mutationRequests == 1 ? true : nil
        }
        try DisplayState().requireInputSession()
        guard exactWindows(), focused(windows.detached) else {
            throw ProbeError("the detached Browser lost focus before the background repaint")
        }
        try primary.releaseMutation()
        try await capture("browser-concurrent-canvas-repaint.png", in: windows.canvas, id: windows.canvasID,
                          address: primaryAddress, palette: .changed, timeout: .seconds(12))
        try await capture("browser-concurrent-detached-retained.png", in: windows.detached, id: windows.detachedID,
                          address: peerAddress, palette: .clicked, timeout: .seconds(6))
        guard exactWindows(), focused(windows.detached), primary.pageRequests == 1, peer.pageRequests == 1,
              primary.mutationRequests == 1, peer.mutationRequests == 1,
              primary.failure == nil, peer.failure == nil else {
            throw ProbeError("the concurrent Browsers did not preserve their windows, focus and origin requests")
        }
        trace("verified the unfocused Canvas Browser repainted while the detached Browser retained its own pixels")
        var evidence = ["canvasWindow": windows.canvasID, "detachedWindow": windows.detachedID]
        if ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_DETACHED_SETTINGS"] == "1" {
            let expectedIDs: Set<CGWindowID> = [windows.canvasID, windows.detachedID]
            guard let menu = try unique(in: windows.detached, pid: pid, role: kAXButtonRole, label: "Browser menu"),
                  let bounds = screenBounds(menu), !bounds.isEmpty else {
                throw ProbeError("the detached Browser did not expose a visible menu trigger")
            }
            let restore = try placeBrowserPointer(app: app, pid: pid, window: windows.detached,
                                                  windowID: windows.detachedID, page: bounds,
                                                  expectedWindowIDs: expectedIDs)
            defer { restore() }
            _ = try await postBrowserPointer(app: app, pid: pid, window: windows.detached,
                                             windowID: windows.detachedID, page: bounds, click: true, wheel: false,
                                             physicalInput: true, deadline: deadline, expectedWindowIDs: expectedIDs)
            let settings: AXUIElement = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(4))),
                failure: "the detached Browser menu did not expose Browser settings…"
            ) {
                guard exactWindows(), focused(windows.detached) else { return nil }
                return try unique(in: windows.detached, pid: pid, role: kAXMenuItemRole, label: "Browser settings…")
            }
            try press(settings, until: deadline, name: "Browser settings…")
            let close: AXUIElement = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(5))),
                failure: "Browser Settings did not open in the original main window"
            ) {
                guard exactWindows(), focused(windows.canvas),
                      let openLinks = try unique(in: windows.canvas, pid: pid, role: kAXButtonRole, label: "Open links"),
                      let linksBounds = screenBounds(openLinks), !linksBounds.isEmpty,
                      screenBounds(windows.canvas)?.contains(linksBounds) == true else { return nil }
                return try unique(in: windows.canvas, pid: pid, role: kAXButtonRole, label: "Hide Browser Settings")
            }
            if ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_PROXY_CONTROLS"] == "1" {
                guard let proxy = try unique(in: windows.canvas, pid: pid, role: kAXTextFieldRole, label: "Proxy URL"),
                      attribute(proxy, kAXEnabledAttribute) as? Bool == true else {
                    throw ProbeError("mounted Browser Settings has no editable Proxy URL for a proxy endpoint or PAC script")
                }
            }
            try press(close, until: deadline, name: "Hide Browser Settings")
            let _: Bool = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(4))),
                failure: "closing Settings did not preserve both Browser windows and addresses"
            ) {
                guard exactWindows(), focused(windows.canvas),
                      try unique(in: windows.canvas, pid: pid, role: kAXButtonRole, label: "Hide Browser Settings") == nil,
                      try unique(in: windows.canvas, pid: pid, role: kAXTextFieldRole, label: "Web address",
                                 expectedValue: primaryAddress) != nil,
                      try unique(in: windows.detached, pid: pid, role: kAXTextFieldRole, label: "Web address",
                                 expectedValue: peerAddress) != nil else { return nil }
                return true
            }
            trace("the detached Browser opened Browser Settings in its original main window")
            evidence["detachedBrowserSettings"] = 1
        }
        try MacOSWindowProbe.printJSON(evidence)
    }

    @MainActor
    private static func foregroundBrowserWindow(
        app: AXUIElement, pid: Int32, expected: AXUIElement? = nil,
        until deadline: ContinuousClock.Instant
    ) async throws -> (window: AXUIElement, id: CGWindowID) {
        let clock = ContinuousClock()
        var nextActivation = clock.now
        var requestedRaise = false
        return try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(6))),
            failure: "the exact owned Browser fixture window did not become frontmost and on-screen"
        ) {
            try DisplayState().requireInputSession()
            guard owns(app, pid: pid),
                  let windows = attribute(app, kAXWindowsAttribute) as? [AXUIElement],
                  windows.count == 1, let window = windows.first, owns(window, pid: pid),
                  attribute(window, kAXRoleAttribute) as? String == kAXWindowRole,
                  (attribute(window, kAXTitleAttribute) as? String)?.hasSuffix("Cate") == true,
                  expected.map({ CFEqual($0, window) }) ?? true else { return nil }
            let visible = ownedWindowIDs(pid: pid)
            let isFrontmost = NSWorkspace.shared.frontmostApplication?.processIdentifier == pid
            if requestedRaise, visible.count == 1, let id = visible.first, isFrontmost,
               focusedWindow(app, pid: pid).map({ CFEqual($0, window) }) == true {
                return (window, id)
            }
            if clock.now >= nextActivation {
                let frontmost = isFrontmost ? "already-frontmost"
                    : String(AXUIElementSetAttributeValue(app, kAXFrontmostAttribute as CFString, kCFBooleanTrue).rawValue)
                let raised = AXUIElementPerformAction(window, kAXRaiseAction as CFString)
                trace("Browser fixture activation for owned pid \(pid): AXFrontmost=\(frontmost) AXRaise=\(raised.rawValue)")
                requestedRaise = true
                nextActivation = clock.now.advanced(by: .milliseconds(500))
            }
            return nil
        }
    }

    @MainActor
    private static func traceBrowserFirstFrameFailure(app: AXUIElement, pid: Int32,
                                                       window: AXUIElement, windowID: CGWindowID,
                                                       address: AXUIElement, expectedAddress: String,
                                                       region: CGRect, bounds: CGRect,
                                                       palette: BrowserPanelPalette,
                                                       lastSample: String?, lastOwnedSample: String?,
                                                       until deadline: ContinuousClock.Instant) async {
        func ownsExactWindow() -> Bool {
            guard owns(app, pid: pid), owns(window, pid: pid),
                  attribute(window, kAXRoleAttribute) as? String == kAXWindowRole,
                  (attribute(window, kAXTitleAttribute) as? String)?.hasSuffix("Cate") == true,
                  let windows = attribute(app, kAXWindowsAttribute) as? [AXUIElement],
                  windows.count == 1, let current = windows.first else { return false }
            return CFEqual(current, window)
        }
        func currentAddress() throws -> AXUIElement? {
            guard ownsExactWindow(),
                  let current = try unique(in: window, pid: pid, role: kAXTextFieldRole,
                                           label: "Web address"),
                  attribute(current, kAXValueAttribute) as? String == expectedAddress else { return nil }
            return current
        }
        func regionIsUncovered() throws -> Bool {
            guard focusedWindow(app, pid: pid).map({ CFEqual($0, window) }) == true,
                  ownedWindowIDs(pid: pid) == [windowID], try currentAddress() != nil,
                  screenBounds(window) == bounds, bounds.contains(region),
                  let windows = CGWindowListCopyWindowInfo([.optionOnScreenAboveWindow, .excludeDesktopElements],
                                                           windowID) as? [[String: Any]] else { return false }
            return windows.allSatisfy { above in
                if above[kCGWindowAlpha as String] as? Double == 0 { return true }
                guard let raw = above[kCGWindowBounds as String] as? [String: Any],
                      let rect = CGRect(dictionaryRepresentation: raw as CFDictionary) else { return false }
                return !rect.intersects(region)
            }
        }
        do {
            try DisplayState().requireInputSession()
            let exactWindow = ownsExactWindow()
            let visible = ownedWindowIDs(pid: pid)
            let frontmost = NSWorkspace.shared.frontmostApplication?.processIdentifier == pid
            let focused = ownedElement(app, kAXFocusedWindowAttribute, pid: pid)
                .map { CFEqual($0, window) } == true
            let originalAddressOwned = owns(address, pid: pid)
            let originalAddressValueMatches = originalAddressOwned &&
                attribute(address, kAXValueAttribute) as? String == expectedAddress
            trace("Browser first-frame window \(windowID): exactAXWindow=\(exactWindow) " +
                  "onScreenWindowCount=\(visible.count) expectedIDOnScreen=\(visible.contains(windowID)) " +
                  "appFrontmost=\(frontmost) exactAXFocus=\(focused) " +
                  "originalAddressOwned=\(originalAddressOwned) originalAddressValueMatches=\(originalAddressValueMatches)")
            trace("Browser first-frame last pixel sample: \(lastSample ?? "none")")
            trace("Browser first-frame last owned page sample: \(lastOwnedSample ?? "none")")
            let current = try currentAddress()
            trace("Browser first-frame exact address selector: found=\(current != nil) " +
                  "replaced=\(current.map { !CFEqual($0, address) } ?? false)")
            guard current != nil else {
                return
            }
            let loading = try unique(in: window, pid: pid, role: kAXStaticTextRole, label: "Loading page…") != nil
            let retry = try unique(in: window, pid: pid, role: kAXButtonRole, label: "Try Again") != nil
            guard try currentAddress() != nil else {
                trace("Browser first-frame AX status discarded because the owned page changed during inspection")
                return
            }
            trace("Browser first-frame AX status in window \(windowID): loading=\(loading) retry=\(retry)")
        } catch {
            trace("Browser first-frame AX status unavailable: \(error.localizedDescription)")
            return
        }
        do {
            guard #available(macOS 15.2, *), ContinuousClock().now < deadline, try regionIsUncovered() else {
                trace("Browser first-frame screen sample unavailable for the owned page")
                return
            }
            // Compare the compositor's screen pixels with the failed per-window capture.
            // Keep only the comparison result and discard it if ownership changed.
            let image = try await SCScreenshotManager.captureImage(in: region)
            try DisplayState().requireInputSession()
            guard try regionIsUncovered() else {
                trace("Browser first-frame screen sample discarded because the owned page changed")
                return
            }
            let matches = try browserColors(in: image, window: region, region: region, palette: palette)
            trace("Browser first-frame screen sample in window \(windowID): paletteMatches=\(matches)")
        } catch {
            trace("Browser first-frame screen sample unavailable: \(error.localizedDescription)")
        }
    }

    @MainActor
    private static func verifyLargeBrowserAccessibility(in window: AXUIElement, pid: Int32) throws {
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(10))
        var pending = [window]
        var visited = Set<AXUIElement>()
        var page: AXUIElement?
        while let element = pending.popLast() {
            guard clock.now < deadline, visited.count < 40_000 else {
                throw ProbeError("finding the Browser accessibility group exceeded the observation budget")
            }
            guard owns(element, pid: pid), visited.insert(element).inserted else { continue }
            if attribute(element, kAXRoleAttribute) as? String == kAXGroupRole, hasLabel(element, "Browser page") {
                page = element
                break
            }
            pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
        }
        guard let page else { throw ProbeError("the rendered page has no owned accessibility group") }

        let expected = Set((1...10_000).map { "Control \($0)" })
        var observed = Set<String>()
        pending = [page]
        visited.removeAll()
        while let element = pending.popLast() {
            guard clock.now < deadline, visited.count < 40_000 else {
                throw ProbeError("observing the Browser page exceeded the 10000-control budget")
            }
            guard owns(element, pid: pid), visited.insert(element).inserted else { continue }
            if attribute(element, kAXRoleAttribute) as? String == kAXButtonRole {
                for key in [kAXTitleAttribute, kAXDescriptionAttribute, kAXValueAttribute] {
                    if let label = attribute(element, key) as? String, expected.contains(label) {
                        observed.insert(label)
                        break
                    }
                }
            }
            pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
        }
        guard observed == expected else {
            throw ProbeError("the rendered Browser page confirmed 10000 DOM controls but exposes \(observed.count) of them through Accessibility")
        }
    }

    @MainActor
    private static func browserCliReceipt(in root: URL, step: String, kind: String?,
                                          until deadline: ContinuousClock.Instant) async throws -> [String: Any] {
        let ready = root.appendingPathComponent("browser-cli-\(step).ready")
        let receipt: [String: Any] = try await waitFor(until: deadline, failure: "the real PTY did not complete Browser CLI step \(step)") {
            if !FileManager.default.fileExists(atPath: ready.path),
               let raw = try? String(contentsOf: root.appendingPathComponent("browser-cli.failure"), encoding: .utf8) {
                let failed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
                if failed == step {
                    let prefix = root.appendingPathComponent("browser-cli-\(step)")
                    let status = (try? String(contentsOf: prefix.appendingPathExtension("exit"), encoding: .utf8))?
                        .trimmingCharacters(in: .whitespacesAndNewlines) ?? "unknown"
                    let detail = (try? String(contentsOf: prefix.appendingPathExtension("err"), encoding: .utf8))?
                        .split(separator: "\n").first.map(String.init) ?? "no CLI diagnostic"
                    throw ProbeError("PTY Browser CLI step \(step) exited \(status): \(detail)")
                }
                throw ProbeError("PTY Browser CLI did not complete \(step): \(failed)")
            }
            guard FileManager.default.fileExists(atPath: ready.path) else { return nil }
            let bytes = try Data(contentsOf: root.appendingPathComponent("browser-cli-\(step).json"))
            guard let receipt = try JSONSerialization.jsonObject(with: bytes) as? [String: Any] else {
                throw ProbeError("PTY Browser CLI step \(step) did not return a JSON object")
            }
            if let kind {
                guard let outcome = receipt["outcome"] as? [String: Any],
                      outcome["kind"] as? String == kind,
                      let panel = outcome["panel"] as? [String: Any],
                      panel["id"] as? String == "browser-cli-fixture" else {
                    throw ProbeError("PTY Browser CLI step \(step) did not return \(kind) for the fixture panel")
                }
            }
            return receipt
        }
        return receipt
    }

    private static func blankBrowserAddresses(in window: AXUIElement, pid: Int32) throws -> [AXUIElement] {
        var addresses: [AXUIElement] = []
        var pending = [window]
        var visited = Set<AXUIElement>()
        while let element = pending.popLast() {
            guard owns(element, pid: pid), visited.insert(element).inserted else { continue }
            guard visited.count < 1024, pending.count < 1024 else {
                throw ProbeError("the Browser start-page Accessibility tree exceeded its node budget")
            }
            if attribute(element, kAXRoleAttribute) as? String == kAXTextFieldRole,
               hasLabel(element, "Web address"), (attribute(element, kAXValueAttribute) as? String ?? "").isEmpty {
                addresses.append(element)
            }
            pending.append(contentsOf: attribute(element, kAXChildrenAttribute) as? [AXUIElement] ?? [])
        }
        return addresses
    }

    /// Electron's address bar: focuses the Browser "Web address" field showing
    /// `current`, writes `address` and submits it with the start page's
    /// "Open address" button, or with Return in the focused field on any other
    /// page. Pass `field` when several Browser panels show the same address.
    /// Re-read the focused page after navigation or a tab change. A click
    /// here would hide a failure to transfer keyboard focus.
    static func waitForBrowserPageKeyboard(in window: AXUIElement, app: AXUIElement, pid: Int32,
                                            until deadline: ContinuousClock.Instant) async throws -> AXUIElement {
        try await waitFor(
            until: min(deadline, ContinuousClock().now.advanced(by: .seconds(6))),
            failure: "the Browser page did not take keyboard focus after navigation"
        ) {
            guard focusedWindow(app, pid: pid).map({ CFEqual($0, window) }) == true,
                  let page = try unique(in: window, pid: pid, role: kAXGroupRole, label: "Browser page")
            else { return nil }
            var focus = ownedElement(app, kAXFocusedUIElementAttribute, pid: pid)
            for _ in 0..<20 {
                guard let node = focus else { return nil }
                if CFEqual(node, page) { return page }
                focus = ownedElement(node, kAXParentAttribute, pid: pid)
            }
            return nil
        }
    }

    static func openBrowserAddress(_ address: String, from current: String, field: AXUIElement? = nil,
                                   app: AXUIElement, pid: Int32, until deadline: ContinuousClock.Instant,
                                   activate: Bool = false) async throws {
        let clock = ContinuousClock()
        let target: AXUIElement
        let owner: AXUIElement
        if let field {
            guard let window = focusedWindow(app, pid: pid), owns(field, pid: pid) else {
                throw ProbeError("the supplied Browser address field has no focused owned window")
            }
            target = field
            owner = window
        } else {
            let control = try await desktopControl("Web address", role: kAXTextFieldRole, app: app, pid: pid,
                                                   until: deadline, activate: activate, expectedValue: current)
            target = control.element
            owner = control.window
        }

        func mountedField(expected: String) throws -> AXUIElement? {
            guard let window = focusedWindow(app, pid: pid), CFEqual(window, owner) else { return nil }
            if field != nil {
                // A caller that chose one of several inputs must keep its exact node.
                return attribute(target, kAXRoleAttribute) as? String == kAXTextFieldRole ? target : nil
            }
            if let exact = try unique(in: window, pid: pid, role: kAXTextFieldRole, label: "Web address",
                                      expectedValue: expected) {
                return exact
            }
            // Read a live field even if the value is wrong, to diagnose the
            // failure without mistaking another Browser's editor for this one.
            return try? unique(in: window, pid: pid, role: kAXTextFieldRole, label: "Web address")
        }

        try DisplayState().requireInputSession()
        let editDeadline = min(deadline, clock.now.advanced(by: .seconds(5)))
        guard let mounted = try mountedField(expected: current),
              (attribute(mounted, kAXValueAttribute) as? String ?? "") == current else {
            throw ProbeError("the owned Browser address changed before its focus action")
        }
        try auditInputFocus("Browser address focus request", pid: pid, expectedWindow: owner)
        let status = AXUIElementSetAttributeValue(mounted, kAXFocusedAttribute as CFString, kCFBooleanTrue)
        guard status == .success else {
            throw ProbeError("the Browser Web address field did not accept focus (AXError \(status.rawValue))")
        }

        var observation = "no address field in the original window"
        func report(_ live: AXUIElement, expected: String) {
            let focus = attribute(live, kAXFocusedAttribute) as? Bool
            let value = attribute(live, kAXValueAttribute) as? String
            observation = "original AX node \(CFEqual(live, target)), focused \(String(describing: focus)), "
                + "value observed \(value != nil), exact value \((value ?? "") == expected)"
        }

        let focused: AXUIElement
        do {
            focused = try await waitFor(until: editDeadline, failure: "the mounted Browser address did not take keyboard focus") {
                guard let live = try mountedField(expected: current) else { return nil }
                report(live, expected: current)
                return attribute(live, kAXFocusedAttribute) as? Bool == true
                    && (attribute(live, kAXValueAttribute) as? String ?? "") == current ? live : nil
            }
        } catch {
            trace("Browser address focus: \(observation)")
            throw error
        }

        let write = AXUIElementSetAttributeValue(focused, kAXValueAttribute as CFString, address as CFString)
        guard write == .success else {
            throw ProbeError("the Browser denied the Web address edit (AXError \(write.rawValue))")
        }
        let editedField: AXUIElement
        do {
            editedField = try await waitFor(until: editDeadline, failure: "the focused Browser address did not retain the exact edit") {
                guard let live = try mountedField(expected: address) else { return nil }
                report(live, expected: address)
                return attribute(live, kAXValueAttribute) as? String == address
                    && attribute(live, kAXFocusedAttribute) as? Bool == true ? live : nil
            }
        } catch {
            trace("Browser address value: \(observation)")
            throw error
        }
        guard current.isEmpty else {
            try await pressShortcut(CGKeyCode(kVK_Return), flags: [], app: app, pid: pid, until: deadline)
            return
        }
        // The start page's own toolbar holds the Open address button.
        let open: AXUIElement = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(5))),
            failure: "the Browser start page did not offer Open address beside its Web address field"
        ) {
            var ancestor = editedField
            for _ in 0..<4 {
                guard let raw = attribute(ancestor, kAXParentAttribute),
                      CFGetTypeID(raw) == AXUIElementGetTypeID() else { return nil }
                ancestor = raw as! AXUIElement
                if let button = try unique(in: ancestor, pid: pid, role: kAXButtonRole, label: "Open address") {
                    return attribute(button, kAXEnabledAttribute) as? Bool == true ? button : nil
                }
            }
            return nil
        }
        try press(open, until: deadline, name: "Open address")
    }

    private static func browserHostFootprints(owner pid: Int32) throws -> [UInt64] {
        guard let desktop = NSRunningApplication(processIdentifier: pid)?.executableURL else {
            throw ProbeError("cannot identify the signed Browser fixture executable")
        }
        let host = desktop.deletingLastPathComponent().appendingPathComponent("cate-browser-host").path
        let count = proc_listallpids(nil, 0)
        guard count > 0 else { throw ProbeError("cannot enumerate native Browser host processes") }
        var pids = [pid_t](repeating: 0, count: Int(count) + 64)
        let returned = pids.withUnsafeMutableBytes { proc_listallpids($0.baseAddress, Int32($0.count)) }
        guard returned > 0 else { throw ProbeError("cannot sample native Browser host processes") }
        return try pids.prefix(Int(returned)).compactMap { process in
            var bytes = [UInt8](repeating: 0, count: 4096)
            let length = bytes.withUnsafeMutableBytes { proc_pidpath(process, $0.baseAddress, UInt32($0.count)) }
            guard length > 0, String(decoding: bytes.prefix(while: { $0 != 0 }), as: UTF8.self) == host else { return nil }
            var metrics = rusage_info_v4()
            let status = withUnsafeMutablePointer(to: &metrics) {
                $0.withMemoryRebound(to: rusage_info_t?.self, capacity: 1) {
                    proc_pid_rusage(process, RUSAGE_INFO_V4, $0)
                }
            }
            guard status == 0, metrics.ri_phys_footprint > 0 else {
                throw ProbeError("cannot read the private Browser host's physical memory footprint")
            }
            return metrics.ri_phys_footprint
        }
    }

    @available(macOS 14.0, *)
    static func verifyBrowserPanel(pid: Int32, report: URL, workspace: URL, usePhysicalInput: Bool,
                                   verifyEditorWheelRouting: Bool, verifyTitleDrag: Bool) async throws {
        try DisplayState().requireInputSession()
        let privateRoot = try workspace.resourceValues(forKeys: [.isDirectoryKey, .isSymbolicLinkKey])
        guard privateRoot.isDirectory == true, privateRoot.isSymbolicLink != true else {
            throw ProbeError("the Browser Canvas witness requires its isolated workspace")
        }
        let verifyHistory = ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_HISTORY"] == "1"
        let verifyToolbar = ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_TOOLBAR"] == "1"
        let verifyLinkHistory = ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_LINK_HISTORY"] == "1"
        let verifyRedirectHistory = ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_REDIRECT_HISTORY"] == "1"
        let verifyNavigationHistory = verifyLinkHistory || verifyRedirectHistory
        let verifyWheel = ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_WHEEL"] == "1" || verifyHistory
        let verifyWheelRouting = verifyEditorWheelRouting ||
            ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_WHEEL_ROUTING"] == "1"
        let verifyClick = ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_CLICK"] == "1"
        let verifySurfaceOverlay = ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_SURFACE_OVERLAY"] == "1"
        let composition = ProcessInfo.processInfo.environment["CATE_NATIVE_FIXTURE_BROWSER_CANVAS_COMPOSITION"]
        guard composition == nil || (usePhysicalInput && (composition == "aperture" || composition == "nested")) else {
            throw ProbeError("run the Canvas Browser composition witness in the signed development fixture")
        }
        let browserCliMode = ProcessInfo.processInfo.environment["CATE_NATIVE_FIXTURE_BROWSER_CLI_MODE"]
        let loadGesture = ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_LOAD_GESTURE"]
        let timerProfile = ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_TIMER_PROFILE"] == "1"
        let startMemory = ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_START_MEMORY"] == "1"
        let verifyNavigation = ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_NAVIGATION"] == "1" || verifyNavigationHistory
        let verifyKeyboard = ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_KEYBOARD"] == "1"
        let verifyRetry = ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_RETRY"] == "1"
        let verifyLoadingStatus = ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_LOADING_STATUS"] == "1"
        let verifyTitle = ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_TITLE"] == "1"
        let verifyReload = ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_RELOAD"] == "1"
        let verifyTraversal = ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_TRAVERSAL"] == "1"
        let verifyLiveHistory = ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_LIVE_HISTORY"] == "1"
        let verifyFaviconLibrary = ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_FAVICON_LIBRARY"] == "1"
        let verifyFaviconRaster = ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_FAVICON_RASTER"] == "1"
        let verifyFaviconSVG = ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_FAVICON_SVG"] == "1"
        var extraFaviconFormats: [BrowserFaviconFixtureFormat] = verifyFaviconRaster ? [.ico, .jpeg, .gif] : []
        if verifyFaviconSVG { extraFaviconFormats.append(.svg) }
        let verifyFavicon = verifyFaviconLibrary || !extraFaviconFormats.isEmpty ||
            ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_FAVICON"] == "1"
        let verifyHistoryTraversal = verifyTraversal || verifyLiveHistory
        guard !verifyFavicon || (usePhysicalInput && !verifyWheel && !verifyWheelRouting && !verifyClick &&
                                 !verifyNavigation && !verifyKeyboard && !verifyRetry && !verifyTitle &&
                                 !verifyTitleDrag && !verifyReload && !verifyToolbar && !verifyHistoryTraversal) else {
            throw ProbeError("run the Browser favicon witness on its own in the signed dev app")
        }
        guard !verifyHistoryTraversal || (usePhysicalInput && !(verifyTraversal && verifyLiveHistory) &&
                                          !verifyWheel && !verifyWheelRouting && !verifyClick && !verifyNavigation &&
                                          !verifyKeyboard && !verifyRetry && !verifyTitle && !verifyTitleDrag &&
                                          !verifyReload && !verifyToolbar) else {
            throw ProbeError("run the Browser traversal witness on its own in the signed dev app")
        }
        guard !verifyReload || (usePhysicalInput && !verifyWheel && !verifyWheelRouting && !verifyClick &&
                                 !verifyNavigation && !verifyKeyboard && !verifyRetry && !verifyTitle && !verifyTitleDrag) else {
            throw ProbeError("run the Browser Reload witness on its own in the signed dev app")
        }
        guard !verifyTitleDrag || (usePhysicalInput && !verifyWheel && !verifyWheelRouting && !verifyClick &&
                                   !verifyNavigation && !verifyKeyboard && !verifyRetry && !verifyTitle) else {
            throw ProbeError("run the Browser title drag on its own in the signed dev app")
        }
        guard !verifyWheelRouting || (usePhysicalInput && !verifyWheel && !verifyClick && !verifyNavigation &&
                                      !verifyKeyboard && !verifyRetry && !verifyTitle) else {
            throw ProbeError("run the Browser Canvas wheel routing witness on its own in the signed dev app")
        }
        guard !verifyLinkHistory || !verifyRedirectHistory else {
            throw ProbeError("run each Browser Canvas navigation History witness on its own")
        }
        guard !verifyHistory || (!verifyClick && !verifyNavigation && !verifyKeyboard && !verifyRetry) else {
            throw ProbeError("run the Browser Canvas History witness on its own")
        }
        guard !verifyRetry || (!verifyClick && !verifyWheel && !verifyNavigation && !verifyKeyboard) else {
            throw ProbeError("run the Browser Canvas Retry witness on its own")
        }
        guard !verifyNavigation || (!verifyClick && !verifyWheel) else {
            throw ProbeError("run the Browser Canvas navigation witness on its own")
        }
        guard !verifyKeyboard || (!verifyClick && !verifyWheel && !verifyNavigation) else {
            throw ProbeError("run the Browser Canvas keyboard witness on its own")
        }
        guard !verifyTitle || (!verifyClick && !verifyWheel && !verifyNavigation && !verifyKeyboard && !verifyRetry) else {
            throw ProbeError("run the Browser Canvas title witness on its own")
        }
        if (verifyKeyboard || verifyHistoryTraversal || verifySurfaceOverlay || !extraFaviconFormats.isEmpty) &&
            !CGPreflightPostEventAccess() {
            throw ProbeError("the Browser Canvas keyboard witness requires Post Event access")
        }
        let clock = ContinuousClock()
        let verifyInput = verifyClick || verifyWheel || verifyNavigation || verifyKeyboard || verifyTitleDrag
        let seconds = browserCliMode != nil || loadGesture != nil || timerProfile || startMemory || verifyHistory || verifyNavigationHistory || verifyRetry || verifyTitle || verifyWheelRouting || verifyReload ||
            verifyHistoryTraversal || verifyFavicon || verifySurfaceOverlay || composition != nil ||
            (verifyClick && verifyWheel) ? 69 : (verifyInput ? 64 : 54)
        let deadline = clock.now.advanced(by: .seconds(seconds))
        let origin = try BrowserPanelOrigin(
            verifyClick: verifyClick || verifyWheelRouting, verifyWheel: verifyWheel || verifyWheelRouting,
            verifyWheelRouting: verifyWheelRouting, verifyEditorWheelRouting: verifyEditorWheelRouting,
            verifyNavigation: verifyNavigation,
            verifyKeyboard: verifyKeyboard, verifyRetry: verifyRetry || verifyLoadingStatus, verifyHistory: verifyHistory,
            verifyRedirectHistory: verifyRedirectHistory, verifyTitle: verifyTitle, verifyTitleDrag: verifyTitleDrag,
            verifyReload: verifyReload, verifyTraversal: verifyTraversal, verifyLiveHistory: verifyLiveHistory
        )
        defer {
            trace("Browser origin received \(origin.pageRequests) page, \(origin.linkedPageRequests) linked-page, and \(origin.mutationRequests) repaint requests")
            origin.stop()
        }
        let port: NWEndpoint.Port = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(4))),
            failure: "the private Browser Canvas origin did not open"
        ) {
            if let failure = origin.failure { throw ProbeError(failure) }
            return origin.port
        }
        let authority = "http://127.0.0.1:\(port.rawValue)"
        let address = authority + origin.page
        let passwordForms = ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_PASSWORD_FORMS"] == "1"
        if passwordForms {
            let seeded = try passwordFixtureCommand("seed", workspace: workspace, authority: authority)
            guard seeded.count == 2, seeded.exactOrigin, seeded.autofillSeeded, seeded.otherOriginEmpty else {
                throw ProbeError("the private runtime did not seed and isolate the synthetic confirmations")
            }
        }
        let forbiddenOrigin = try verifyFavicon ? BrowserPanelOrigin(
            verifyClick: false, verifyWheel: false, verifyWheelRouting: false, verifyEditorWheelRouting: false,
            verifyNavigation: false, verifyKeyboard: false, verifyRetry: false, verifyHistory: false,
            verifyRedirectHistory: false, verifyTitle: false, verifyTitleDrag: false
        ) : nil
        defer { forbiddenOrigin?.stop() }
        if let forbiddenOrigin {
            let forbiddenPort: NWEndpoint.Port = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(4))),
                failure: "the second private Browser favicon origin did not open"
            ) {
                if let failure = forbiddenOrigin.failure { throw ProbeError(failure) }
                return forbiddenOrigin.port
            }
            guard port != forbiddenPort else { throw ProbeError("the favicon origins share the same port") }
            origin.forbiddenFaviconURL = "http://127.0.0.1:\(forbiddenPort.rawValue)\(forbiddenOrigin.page)"
        }
        let history = try (verifyHistory || verifyNavigationHistory || verifyTitle || verifyReload || verifyFaviconLibrary)
            ? BrowserPanelHistory(workspace: workspace) : nil
        if let history, try !history.entries().isEmpty {
            throw ProbeError("the History witness requires an empty private workspace history")
        }
        let app = AXUIElementCreateApplication(pid)
        try boundMessaging(app)
        let owned = try await foregroundBrowserWindow(app: app, pid: pid, until: deadline)
        if composition != nil {
            let tab = try await desktopControl("Browser", role: kAXRadioButtonRole, app: app, pid: pid, until: deadline)
            guard CFEqual(tab.window, owned.window), let bounds = screenBounds(tab.element) else {
                throw ProbeError("the composition fixture did not mount its Browser tab")
            }
            let restore = try placeBrowserPointer(app: app, pid: pid, window: owned.window,
                                                  windowID: owned.id, page: bounds)
            defer { restore() }
            _ = try await postBrowserPointer(app: app, pid: pid, window: owned.window, windowID: owned.id,
                                             page: bounds, click: true, wheel: false, physicalInput: true,
                                             deadline: deadline)
        } else if !verifyTitleDrag && browserCliMode == nil {
            if verifyToolbar && usePhysicalInput {
                try await verifyBrowserToolbar(app: app, pid: pid, window: owned.window,
                                               windowID: owned.id, until: deadline)
            } else {
                try await pressDesktopControl("Add Browser Panel", app: app, pid: pid, until: deadline)
            }
            let position = "Create new browser at position 1"
            let needsPlacement: Bool = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(6))),
                failure: "the Canvas neither offered a Browser placement nor showed the new address"
            ) {
                guard let window = focusedWindow(app, pid: pid), CFEqual(window, owned.window),
                      ownedWindowIDs(pid: pid) == [owned.id] else { return nil }
                if try unique(in: window, pid: pid, role: kAXButtonRole, label: position) != nil {
                    return true
                }
                if try unique(in: window, pid: pid, role: kAXTextFieldRole, label: "Web address",
                              expectedValue: "") != nil {
                    return false
                }
                return nil
            }
            if needsPlacement {
                try await pressDesktopControl(position, app: app, pid: pid, until: deadline)
            }
        }
        try await zoomCanvasToFit(app: app, pid: pid, until: deadline)
        if ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_PASSWORD_MANAGER_CONTENT"] == "1" {
            try await verifyBrowserPasswordManagerContent(app: app, pid: pid, until: deadline)
            return
        }
        var startPages = 0
        var initialHostCount = 0
        var startField: AXUIElement?
        if startMemory {
            for count in 2...4 {
                try await pressDesktopControl("Add Browser Panel", app: app, pid: pid, until: deadline)
                try await pressDesktopControl("Create new browser at position 1", app: app, pid: pid, until: deadline)
                try await zoomCanvasToFit(app: app, pid: pid, until: deadline)
                let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(5))),
                                                failure: "the Canvas did not mount \(count) unused Browser pages") {
                    try blankBrowserAddresses(in: owned.window, pid: pid).count == count ? true : nil
                }
            }
            let addresses = try blankBrowserAddresses(in: owned.window, pid: pid)
            startPages = addresses.count
            initialHostCount = try browserHostFootprints(owner: pid).count
            guard initialHostCount == 0, startPages == 4, let field = addresses.last else {
                throw ProbeError("mounting four unused Browser start pages launched a Browser host before demand")
            }
            startField = field
        }
        if verifyTitleDrag {
            // The drag compares screen deltas to saved world coordinates.
            try await pressDesktopControl("Reset Zoom", app: app, pid: pid, until: deadline)
            try await waitForCanvasZoom(100, app: app, pid: pid, until: deadline)
            try await panBrowserDragFixture(app: app, pid: pid, window: owned.window,
                                            windowID: owned.id, until: deadline)
        }
        let fixtureRoot = workspace.deletingLastPathComponent()
        var cliCaller: NSDictionary?
        if browserCliMode != nil {
            try Data("\(address)\n".utf8).write(to: fixtureRoot.appendingPathComponent("browser-cli-origin"),
                                                 options: .atomic)
            let before = try await browserCliReceipt(in: fixtureRoot, step: "before", kind: "listed", until: deadline)
            let loaded = try await browserCliReceipt(in: fixtureRoot, step: "load", kind: "applied", until: deadline)
            guard let caller = before["caller"] as? NSDictionary, caller == loaded["caller"] as? NSDictionary,
                  let previous = before["outcome"] as? [String: Any], previous["active_tab"] as? Int == 1,
                  let next = loaded["outcome"] as? [String: Any], next["tab"] as? Int == 1,
                  let tabs = next["tabs"] as? [[String: Any]], tabs.first?["url"] as? String == address else {
                throw ProbeError("the real PTY did not navigate its Browser tab using its original caller")
            }
            cliCaller = caller
        } else {
            try await openBrowserAddress(address, from: "", field: startField, app: app, pid: pid,
                                         until: deadline)
        }

        var capturedWindow: CGWindowID?
        func capture(_ filename: String, address: String, palette: BrowserPanelPalette, dimmed: Bool = false,
                     timeout: Duration = .seconds(18), peerWitness: ((CGRect) -> Bool)? = nil) async throws ->
            (window: AXUIElement, id: CGWindowID, region: CGRect, localRegion: CGRect, peer: CGRect?) {
            if capturedWindow == nil {
                let foreground = try await foregroundBrowserWindow(app: app, pid: pid, expected: owned.window,
                                                                    until: deadline)
                guard foreground.id == owned.id else {
                    throw ProbeError("the owned Browser fixture window changed before its first sample")
                }
                trace("verified frontmost Browser fixture pid \(pid), on-screen window \(foreground.id)")
            }
            let url = try await desktopControl("Web address", role: kAXTextFieldRole, app: app, pid: pid,
                                               until: deadline, expectedValue: address)
            let page = try await desktopControl("Browser page", role: kAXGroupRole, app: app,
                                                pid: pid, until: deadline)
            let windows = ownedWindowIDs(pid: pid)
            guard windows.count == 1, let windowID = windows.first,
                  windowID == owned.id, CFEqual(url.window, owned.window),
                  capturedWindow == nil || capturedWindow == windowID,
                  CFEqual(url.window, page.window), let region = screenBounds(page.element),
                  let windowBounds = screenBounds(url.window) else {
                throw ProbeError("the owned Browser panel did not expose a stable page surface")
            }
            guard region.width > 40, region.height > 40, windowBounds.contains(region) else {
                throw ProbeError("the Browser panel was too small for a visible pixel witness")
            }
            let localRegion = region.offsetBy(dx: -windowBounds.minX, dy: -windowBounds.minY)
            var capturedRegion = region
            var capturedPeer: CGRect?
            var lastSample: String?
            var lastOwnedSample: String?
            var nextRaise = clock.now
            var reportedRaise = false
            func ownsForeground() -> Bool {
                ownedWindowIDs(pid: pid) == [windowID] &&
                    focusedWindow(app, pid: pid).map { CFEqual($0, url.window) } == true
            }
            trace("sampling the owned Browser page at \(region) in window \(windowID)")
            // The controls were already verified in this window's AX tree.
            // Browser content can change how image OCR groups the address bar.
            do {
                try await MacOSWindowProbe.capture(
                    pid: pid, to: report.appendingPathComponent(filename),
                    until: min(deadline, clock.now.advanced(by: timeout)),
                    desktop: true, expectedLabels: [], windowID: windowID,
                    prepareSample: {
                        try DisplayState().requireInputSession()
                        if ownsForeground() { return true }
                        let windows = attribute(app, kAXWindowsAttribute) as? [AXUIElement] ?? []
                        if let candidate = windows.first {
                            guard windows.count == 1, owns(candidate, pid: pid), CFEqual(candidate, url.window) else {
                                throw ProbeError("the Browser fixture changed its owned window during sampling")
                            }
                        }
                        if clock.now >= nextRaise {
                            guard let running = NSRunningApplication(processIdentifier: pid),
                                  !running.isTerminated else {
                                throw ProbeError("the owned Browser fixture quit during sampling")
                            }
                            // A hidden app can briefly expose no AX windows.
                            if running.isHidden { _ = running.unhide() }
                            let activated = running.activate()
                            let frontmost = AXUIElementSetAttributeValue(
                                app, kAXFrontmostAttribute as CFString, kCFBooleanTrue)
                            let raised = windows.first.map {
                                String(AXUIElementPerformAction($0, kAXRaiseAction as CFString).rawValue)
                            } ?? "window unavailable"
                            if !reportedRaise {
                                trace("Browser sample reacquiring window \(windowID): " +
                                      "activate=\(activated) AXFrontmost=\(frontmost.rawValue) AXRaise=\(raised)")
                                reportedRaise = true
                            }
                            nextRaise = clock.now.advanced(by: .milliseconds(500))
                        }
                        return false
                    }
                ) { image, window in
                    try DisplayState().requireInputSession()
                    guard ownsForeground() else {
                        lastSample = "discarded because the owned window lost foreground"
                        return false
                    }
                    if let failure = origin.failure { throw ProbeError(failure) }
                    let currentRegion = localRegion.offsetBy(dx: window.minX, dy: window.minY)
                    guard window.size == windowBounds.size, window.contains(currentRegion) else {
                        lastSample = "discarded because the owned window geometry changed"
                        return false
                    }
                    capturedRegion = currentRegion
                    guard try browserColors(in: image, window: window, region: currentRegion,
                                            palette: palette, dimmed: dimmed) else {
                        lastSample = "owned page region did not match the expected palette"
                        lastOwnedSample = lastSample
                        return false
                    }
                    if let peerWitness {
                        let besideBrowser = if verifyEditorWheelRouting {
                            try editorWheelTarget(in: url.window, pid: pid)
                        } else {
                            try browserPeerBounds(in: image, window: window)
                        }
                        guard let peer = besideBrowser, window.contains(peer),
                              peerWitness(peer) else {
                            lastSample = "page palette matched but the peer witness failed"
                            lastOwnedSample = lastSample
                            return false
                        }
                        capturedPeer = peer
                    }
                    return true
                }
            } catch {
                if capturedWindow == nil {
                    await traceBrowserFirstFrameFailure(app: app, pid: pid, window: url.window, windowID: windowID,
                                                        address: url.element, expectedAddress: address, region: region,
                                                        bounds: windowBounds, palette: palette, lastSample: lastSample,
                                                        lastOwnedSample: lastOwnedSample,
                                                        until: deadline)
                }
                throw error
            }
            capturedWindow = windowID
            return (url.window, windowID, capturedRegion, localRegion, capturedPeer)
        }

        if let loadGesture {
            let requested = try await waitFor(until: deadline, failure: "the mounted page did not request the slow SVG") {
                if let failure = origin.failure { throw ProbeError(failure) }
                return origin.slowImageRequested
            }
            let movedAt = try await profileLoadingBrowserGesture(
                zoom: loadGesture == "zoom", app: app, pid: pid, window: owned.window,
                windowID: owned.id, until: requested.advanced(by: .milliseconds(4500))
            )
            guard !origin.slowImageReleased else {
                throw ProbeError("Canvas geometry changed after the delayed SVG was released")
            }
            _ = try await capture("browser-loaded-after-\(loadGesture).png", address: address, palette: .changed)
            guard origin.pageRequests == 1, origin.slowImageReleased, origin.failure == nil else {
                throw ProbeError("the page did not finish its original network load after the Canvas gesture")
            }
            let elapsed = requested.duration(to: movedAt).components
            try MacOSWindowProbe.printJSON([
                "browserLoadUsedZoom": loadGesture == "zoom" ? 1 : 0, "browserLoadDocumentRequests": 1,
                "browserLoadSlowImageDelayMs": 4500,
                "browserLoadTransformDuringNetworkMs": elapsed.seconds * 1000 + elapsed.attoseconds / 1_000_000_000_000_000,
            ])
            return
        }

        if verifyLoadingStatus {
            func loadingElement(in window: AXUIElement) throws -> AXUIElement? {
                for role in [kAXGroupRole, kAXStaticTextRole] {
                    if let element = try unique(in: window, pid: pid, role: role, label: "Loading page…") {
                        return element
                    }
                }
                return nil
            }
            let loading: AXUIElement = try await waitFor(
                until: deadline, failure: "the mounted Browser did not expose a loading label"
            ) {
                guard let window = focusedWindow(app, pid: pid), CFEqual(window, owned.window) else { return nil }
                return try loadingElement(in: window)
            }
            _ = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(5))),
                                  failure: "the native Browser did not request the held loading page") {
                if let failure = origin.failure { throw ProbeError(failure) }
                return origin.pageRequests == 1 ? true : nil
            }
            let role = attribute(loading, kAXRoleAttribute) as? String ?? ""
            let subrole = attribute(loading, kAXSubroleAttribute) as? String ?? ""
            let busy = attribute(loading, "AXBusy") as? Bool ?? false
            let live = attribute(loading, "AXARIALive") as? String ?? ""
            try origin.releasePage()
            let ready = try await capture("browser-loading-status-ready.png", address: address, palette: .initial)
            guard CFEqual(ready.window, owned.window), try loadingElement(in: ready.window) == nil,
                  origin.pageRequests == 1, origin.failure == nil else {
                throw ProbeError("the loading label did not clear on the original rendered Browser page")
            }
            struct LoadingStatus: Encodable {
                let loadingLabel = "Loading page…"
                let loadingRole: String
                let loadingSubrole: String
                let busy: Bool
                let live: String
                let documentRequests: Int
                let labelClearedOnReady = true
            }
            try MacOSWindowProbe.printJSON(LoadingStatus(
                loadingRole: role, loadingSubrole: subrole, busy: busy, live: live,
                documentRequests: origin.pageRequests
            ))
            return
        }

        if verifyRetry {
            let verifyIsolation = ProcessInfo.processInfo.environment["CATE_NATIVE_FIXTURE_PANEL_ISOLATION"] == "1"
            _ = try await desktopControl("Loading page…", role: kAXStaticTextRole,
                                         app: app, pid: pid, until: deadline)
            let siblingLabel = "Right Fixture Panel"
            if verifyIsolation {
                _ = try await desktopControl(siblingLabel, role: kAXRadioButtonRole, app: app, pid: pid, until: deadline)
            }
            // Let the held response approach the two snapshot deadlines before polling Accessibility.
            try await clock.sleep(until: min(deadline, clock.now.advanced(by: .seconds(35))))
            var retry: (window: AXUIElement, element: AXUIElement)
            do {
                retry = try await desktopControl("Try Again", role: kAXButtonRole,
                                                 app: app, pid: pid, until: deadline, activate: true,
                                                 maximumWait: .seconds(55))
            } catch {
                let windows = ownedWindowIDs(pid: pid)
                trace("Browser Retry selector failed with \(windows.count) owned on-screen windows")
                if let windowID = windows.first {
                    try? await MacOSWindowProbe.capture(
                        pid: pid, to: report.appendingPathComponent("browser-canvas-retry-missing.png"),
                        until: clock.now.advanced(by: .seconds(3)),
                        desktop: true, expectedLabels: [], windowID: windowID
                    )
                }
                throw error
            }
            if verifyIsolation {
                _ = try await desktopControl("Failed to load page", role: kAXStaticTextRole,
                                             app: app, pid: pid, until: deadline)
                let sibling = try await desktopControl(siblingLabel, role: kAXRadioButtonRole,
                                                       app: app, pid: pid, until: deadline)
                guard CFEqual(sibling.window, retry.window), ownedWindowIDs(pid: pid) == [owned.id] else {
                    throw ProbeError("the Browser failure replaced the sibling or its owning Canvas")
                }
                try press(sibling.element, until: deadline, name: siblingLabel)
                retry = try await desktopControl("Try Again", role: kAXButtonRole, app: app, pid: pid, until: deadline)
            }
            try origin.releasePage()
            try press(retry.element, until: deadline, name: "Try Again")
            let rendered = try await capture("browser-canvas-retried.png", address: address, palette: .initial)
            guard CFEqual(rendered.window, retry.window), origin.pageRequests == 1, origin.failure == nil else {
                throw ProbeError("Retry did not display the original routed document in the same window")
            }
            if verifyIsolation {
                let sibling = try await desktopControl(siblingLabel, role: kAXRadioButtonRole,
                                                       app: app, pid: pid, until: deadline)
                guard CFEqual(sibling.window, rendered.window),
                      try unique(in: rendered.window, pid: pid, role: kAXButtonRole, label: "Try Again") == nil else {
                    throw ProbeError("Retry did not clear the local fallback beside the live sibling")
                }
                try MacOSWindowProbe.printJSON([
                    "browserPageRequests": origin.pageRequests, "browserRetries": 1,
                    "inlineBrowserFailure": 1, "siblingActivatedDuringFailure": 1, "fallbackCleared": 1,
                ])
            } else {
                try MacOSWindowProbe.printJSON(["browserPageRequests": origin.pageRequests, "browserRetries": 1])
            }
            return
        }

        if startMemory {
            let _: Bool = try await waitFor(until: deadline, failure: "the manually navigated Browser never ran its private page") {
                if let failure = origin.failure { throw ProbeError(failure) }
                return origin.mutationRequests == 1 ? true : nil
            }
            let mounted = try await desktopControl("Web address", role: kAXTextFieldRole, app: app, pid: pid,
                                                   until: deadline, expectedValue: address)
            let hosts = try browserHostFootprints(owner: pid)
            let unusedAfter = try blankBrowserAddresses(in: mounted.window, pid: pid).count
            guard CFEqual(mounted.window, owned.window), hosts.count == 1, let footprint = hosts.first,
                  unusedAfter == 3, origin.pageRequests == 1 else {
                throw ProbeError("manual Browser demand produced \(hosts.count) hosts, \(unusedAfter) unused pages, and \(origin.pageRequests) routed loads")
            }
            try MacOSWindowProbe.printJSON([
                "browserStartPagesBeforeNavigation": UInt64(startPages),
                "browserStartPagesAfterNavigation": UInt64(unusedAfter),
                "browserHostsBeforeNavigation": UInt64(initialHostCount),
                "browserHostsAfterNavigation": UInt64(hosts.count),
                "browserFirstHostPhysicalBytes": footprint,
            ])
            return
        }
        // The routed host allows up to 20 seconds of rendering per snapshot attempt.
        let initial = try await capture("browser-canvas-initial.png", address: address, palette: .initial,
                                        dimmed: verifyTitleDrag || browserCliMode != nil, timeout: .seconds(45))
        if let composition {
            if composition == "aperture" {
                try await verifyBrowserCanvasAperture(app: app, pid: pid, window: initial.window, windowID: initial.id,
                                                      page: initial.region, report: report, until: deadline)
            } else {
                try await verifyBrowserNestedOcclusion(app: app, pid: pid, window: initial.window, windowID: initial.id,
                                                       page: initial.region, report: report, until: deadline)
            }
            guard origin.pageRequests == 1, origin.failure == nil else {
                throw ProbeError("the Browser Canvas composition change reloaded the private document")
            }
            try MacOSWindowProbe.printJSON([
                composition == "aperture" ? "browserApertureClippedAndRestored" : "browserNestedOcclusionHeld": 1,
                "browserPageRequests": origin.pageRequests,
            ])
            return
        }
        if verifySurfaceOverlay {
            guard usePhysicalInput, !verifyTitleDrag, browserCliMode == nil else {
                throw ProbeError("run the Browser surface overlay witness in the signed development fixture")
            }
            try await verifyBrowserSurfaceOverlay(app: app, pid: pid, window: initial.window,
                                                  windowID: initial.id, page: initial.region,
                                                  report: report, until: deadline)
            guard origin.pageRequests == 1, origin.failure == nil else {
                throw ProbeError("the Browser overlay changed the loaded page")
            }
            try MacOSWindowProbe.printJSON([
                "browserPageRequests": origin.pageRequests,
                "lateOverlayCoveredGuest": 1,
                "hiddenOverlayRevealedGuest": 1,
            ])
            return
        }
        if passwordForms {
            try await verifyPasswordForms(origin, workspace: workspace, authority: authority, app: app, pid: pid,
                                          window: initial.window, windowID: initial.id, region: initial.region,
                                          deadline: deadline)
            return
        }
        if timerProfile {
            let before = try await waitFor(until: deadline, failure: "the mounted timer page did not publish live ticks") {
                origin.timerSamples.last.flatMap { $0.ticks >= 4 ? $0 : nil }
            }
            guard let minimize = ownedElement(initial.window, kAXMinimizeButtonAttribute, pid: pid) else {
                throw ProbeError("the owned native Browser window did not expose a minimize control")
            }
            try press(minimize, until: deadline, name: "Minimize Browser fixture window")
            defer {
                _ = AXUIElementSetAttributeValue(initial.window, kAXMinimizedAttribute as CFString, kCFBooleanFalse)
            }
            func hidden() -> Bool {
                attribute(initial.window, kAXMinimizedAttribute) as? Bool == true && ownedWindowIDs(pid: pid).isEmpty
            }
            let hiddenAt = try await waitFor(until: deadline, failure: "the Browser application did not leave the screen") {
                hidden() ? clock.now : nil
            }
            try await clock.sleep(until: hiddenAt.advanced(by: .milliseconds(1500)))
            let sampleStart = clock.now
            try await clock.sleep(until: sampleStart.advanced(by: .seconds(2)))
            guard hidden(), origin.pageRequests == 1, origin.failure == nil else {
                throw ProbeError("the timer profile did not keep its original Browser hidden")
            }
            let sampleEnd = clock.now
            let observations = origin.timerSamples.filter { $0.received >= sampleStart && $0.received <= sampleEnd }
            guard let first = observations.first, let last = observations.last,
                  first.ticks >= before.ticks, last.ticks > first.ticks else {
                throw ProbeError("no advancing page timer was observed while the native Browser window was hidden")
            }
            try MacOSWindowProbe.printJSON([
                "browserHiddenManualTicksObserved": last.ticks - first.ticks,
                "browserHiddenTimerReports": observations.count,
                "browserHiddenDOMReports": observations.filter(\.hidden).count,
                "browserHiddenManualSampleMs": 2000, "browserHiddenSettleMs": 1500,
            ])
            return
        }
        if let browserCliMode, let cliCaller {
            func receive(_ step: String, _ kind: String?) async throws -> [String: Any] {
                let receipt = try await browserCliReceipt(in: fixtureRoot, step: step, kind: kind, until: deadline)
                guard receipt["caller"] as? NSDictionary == cliCaller else {
                    throw ProbeError("Browser CLI step \(step) used another caller")
                }
                return receipt
            }
            let semantic = ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_SEMANTIC_FIXTURE"] == "1"
            if semantic {
                let _: Bool = try await waitFor(until: deadline, failure: "the semantic Browser controls did not load") {
                    origin.semanticEvents.contains("ready") ? true : nil
                }
            }
            try Data().write(to: fixtureRoot.appendingPathComponent("browser-cli-drive"), options: .atomic)
            if browserCliMode == "snapshot" {
                _ = try await receive("snapshot", nil)
                if semantic {
                    struct Receipt: Encodable {
                        let status: Int
                        let error: String
                        let output: String
                    }
                    struct SemanticReport: Encodable {
                        let browserSemanticEvents: [String]
                        let browserSemanticReceipts: [String: Receipt]
                    }
                    var steps = ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_AX_PROJECTION"] == "1"
                        ? ["ax-projection"]
                        : ["snapshot-with-image", "snapshot-without-image", "baseline-reuse", "moving", "wrapped", "arm",
                           "transient-cover", "persistent-cover", "checked"]
                    if ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_SEMANTIC_LOCATORS"] == "1" {
                        steps += ["locator-partial", "locator-whitespace", "locator-role-only",
                                  "locator-exact", "locator-exact-case"]
                    }
                    let durableIds = ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_DURABLE_IDS"] == "1"
                    if durableIds {
                        steps = ["durable-first", "durable-add", "durable-wait", "durable-second",
                                 "durable-click-old", "durable-click-unknown"]
                    }
                    var results: [String: Receipt] = [:]
                    for step in steps {
                        let prefix = fixtureRoot.appendingPathComponent("browser-semantic-\(step)")
                        let status = try String(contentsOf: prefix.appendingPathExtension("exit"), encoding: .utf8)
                        let errors = try String(contentsOf: prefix.appendingPathExtension("err"), encoding: .utf8)
                        let output = try String(contentsOf: prefix.appendingPathExtension("out"), encoding: .utf8)
                        results[step] = Receipt(
                            status: Int(status.trimmingCharacters(in: .whitespacesAndNewlines)) ?? -1,
                            error: String(errors.prefix(512)),
                            output: String(output.prefix(32_768))
                        )
                    }
                    if durableIds, results["durable-click-old"]?.status == 0 {
                        let _: Bool = try await waitFor(until: deadline, failure: "the original element click did not reach the page") {
                            origin.semanticEvents.contains("durable-clicked") ? true : nil
                        }
                    }
                    try MacOSWindowProbe.printJSON(SemanticReport(
                        browserSemanticEvents: origin.semanticEvents, browserSemanticReceipts: results
                    ))
                    return
                }
                try MacOSWindowProbe.printJSON(["browserCliSnapshots": 1])
                return
            }
            for step in ["click", "type", "press"] {
                let report = try await receive(step, "done")
                guard let outcome = report["outcome"] as? [String: Any], outcome["tab"] as? Int == 1 else {
                    throw ProbeError("Browser CLI step \(step) did not reach the active fixture tab")
                }
            }
            let submitted = try await capture("browser-cli-submitted.png", address: address, palette: .changed,
                                              dimmed: true)
            guard submitted.id == initial.id, origin.pageRequests == 1, origin.mutationRequests == 1,
                  origin.failure == nil else {
                throw ProbeError("PTY Browser CLI did not submit the exact local form in its original window")
            }
            let after = try await receive("after", "listed")
            guard let afterOutcome = after["outcome"] as? [String: Any],
                  afterOutcome["active_tab"] as? Int == 1,
                  let tabs = afterOutcome["tabs"] as? [[String: Any]], tabs.count == 1 else {
                throw ProbeError("the Browser actions did not preserve the original active tab")
            }
            try MacOSWindowProbe.printJSON([
                "browserCliActiveTab": 1, "browserCliActions": 3,
                "browserCliFormSubmissions": 1, "browserCliRemainingTabs": 1,
            ])
            return
        }
        if let mode = ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_SCREENSHOT_CASE"] {
            let _: Bool = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(8))),
                failure: "the rendered page did not confirm the screenshot fixture controls"
            ) {
                if let failure = origin.failure { throw ProbeError(failure) }
                return origin.pageRequests == 1 && origin.mutationRequests == 1 ? true : nil
            }
            let started = clock.now
            let screenshot = try await capture("browser-sampled-window.png", address: address, palette: .initial)
            let elapsed = started.duration(to: clock.now).components
            guard screenshot.id == initial.id, screenshot.localRegion == initial.localRegion,
                  let window = screenBounds(screenshot.window) else {
                throw ProbeError("screenshot observation changed the owned Browser geometry")
            }
            let samples = try decodedBrowserPngSwatches(report.appendingPathComponent("browser-sampled-window.png"),
                                                         window: window.size, page: screenshot.localRegion)
            let sample = samples[1]
            let expected = [20, 180, 70, 255]
            guard zip(sample, expected).allSatisfy({ abs($0.0 - $0.1) <= 5 }) else {
                throw ProbeError("the Browser window PNG displayed \(sample), expected \(expected)")
            }
            struct ScreenshotEvidence: Encodable {
                let browserScreenshotCase: String
                let browserWindowImageFormat: String
                let browserWindowSampleRGBA: [Int]
                let browserScreenshotFields: Int
                let browserWindowCaptureMs: Int64
            }
            try MacOSWindowProbe.printJSON(ScreenshotEvidence(
                browserScreenshotCase: mode, browserWindowImageFormat: "PNG",
                browserWindowSampleRGBA: sample, browserScreenshotFields: mode == "dense" ? 500 : 0,
                browserWindowCaptureMs: elapsed.seconds * 1000 + elapsed.attoseconds / 1_000_000_000_000_000
            ))
            return
        }
        if ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_PNG_SWATCHES"] == "1" {
            guard !verifyTitleDrag, origin.pageRequests == 1, origin.failure == nil,
                  let window = screenBounds(initial.window) else {
                throw ProbeError("the Browser PNG fixture did not render its owned local swatches")
            }
            let png = report.appendingPathComponent("browser-canvas-initial.png")
            let samples = try decodedBrowserPngSwatches(png, window: window.size, page: initial.localRegion)
            let expected = [[255, 255, 255, 255], [0, 0, 0, 255], [127, 127, 127, 255]]
            guard samples == expected else {
                throw ProbeError("the decoded Browser window PNG alpha samples were \(samples), expected \(expected)")
            }
            try MacOSWindowProbe.printJSON(["browserWindowPngRGBA": samples])
            return
        }
        if verifyTitleDrag && ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_AX_SCALE"] == "1" {
            let _: Bool = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(8))),
                failure: "the rendered page did not confirm all 10000 DOM controls"
            ) {
                if let failure = origin.failure { throw ProbeError(failure) }
                return origin.pageRequests == 1 && origin.mutationRequests == 1 ? true : nil
            }
            try verifyLargeBrowserAccessibility(in: initial.window, pid: pid)
            try MacOSWindowProbe.printJSON(["browserAXControls": 10_000])
            return
        }
        if verifyTitleDrag && ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_AX_FIELDS"] == "1" {
            guard origin.pageRequests == 1, origin.failure == nil,
                  let surface = try unique(in: initial.window, pid: pid, role: kAXGroupRole, label: "Browser page") else {
                throw ProbeError("the Browser AX fixture did not render its owned local form")
            }
            let name = try unique(in: surface, pid: pid, role: kAXTextFieldRole, label: "Name")
            let save = try unique(in: surface, pid: pid, role: kAXButtonRole, label: "Save")
            guard name != nil, save != nil else {
                throw ProbeError("the rendered Browser form does not expose its Name field and Save button as AX descendants")
            }
            try MacOSWindowProbe.printJSON(["browserAXFormControls": 2])
            return
        }
        if let forbiddenOrigin {
            func witnessFavicon(_ source: BrowserPanelOrigin, file: String) async throws {
                let format = source.faviconFormat
                let _: Bool = try await waitFor(
                    until: min(deadline, clock.now.advanced(by: .seconds(6))),
                    failure: "the same-origin redirect did not reach the \(format.rawValue) favicon response"
                ) {
                    if let failure = source.failure ?? forbiddenOrigin.failure { throw ProbeError(failure) }
                    return Set(source.faviconRequests) == ["icon", "boundary", format.route] ? true : nil
                }
                try source.releaseFavicon()
                let tab = try await desktopControl(format.title, role: kAXButtonRole, app: app,
                                                   pid: pid, until: deadline)
                guard CFEqual(initial.window, tab.window), let bounds = screenBounds(tab.element) else {
                    throw ProbeError("the favicon tab did not preserve the owned Browser window")
                }
                try await MacOSWindowProbe.capture(
                    pid: pid, to: report.appendingPathComponent(file),
                    until: min(deadline, clock.now.advanced(by: .seconds(8))),
                    desktop: true, expectedLabels: [], windowID: initial.id,
                    pixelWitness: { image, window in
                        if let failure = source.failure ?? forbiddenOrigin.failure { throw ProbeError(failure) }
                        return try browserFaviconColor(in: image, window: window, tab: bounds, color: format.color)
                    }
                )
                guard source.pageRequests == 1, source.faviconRequests.count == 3 else {
                    throw ProbeError("the published \(format.rawValue) favicon made an unexpected page request")
                }
            }
            try await witnessFavicon(origin, file: "browser-favicon-tab.png")
            trace("the owned Browser tab painted the deferred same-origin favicon after its page frame")
            var evidence = ["browserFaviconVisible": 1, "faviconSameOriginRedirect": 1]
            if verifyFaviconLibrary, let history {
                try await verifyBrowserFaviconLibrary(
                    app: app, pid: pid, window: initial.window, windowID: initial.id,
                    workspace: workspace, report: report, address: address, history: history, until: deadline
                )
                evidence["browserFaviconBookmarkVisible"] = 1
                evidence["browserFaviconHistoryVisible"] = 1
            }
            var currentAddress = address
            for format in extraFaviconFormats {
                let source = try BrowserPanelOrigin(
                    verifyClick: false, verifyWheel: false, verifyWheelRouting: false, verifyEditorWheelRouting: false,
                    verifyNavigation: false, verifyKeyboard: false, verifyRetry: false, verifyHistory: false,
                    verifyRedirectHistory: false, verifyTitle: false, verifyTitleDrag: false
                )
                defer { source.stop() }
                source.faviconFormat = format
                source.forbiddenFaviconURL = origin.forbiddenFaviconURL
                let port: NWEndpoint.Port = try await waitFor(
                    until: min(deadline, clock.now.advanced(by: .seconds(4))),
                    failure: "the private \(format.rawValue) favicon origin did not open"
                ) {
                    if let failure = source.failure { throw ProbeError(failure) }
                    return source.port
                }
                let nextAddress = "http://127.0.0.1:\(port.rawValue)\(source.page)"
                guard ownedWindowIDs(pid: pid) == [initial.id] else {
                    throw ProbeError("the \(format.rawValue) favicon address left the original Browser window")
                }
                try await openBrowserAddress(nextAddress, from: currentAddress, app: app, pid: pid,
                                             until: deadline)
                _ = try await capture("browser-favicon-\(format.rawValue)-page.png",
                                      address: nextAddress, palette: .initial)
                try await witnessFavicon(source, file: "browser-favicon-\(format.rawValue)-tab.png")
                evidence["browserFavicon\(format.rawValue.uppercased())Visible"] = 1
                currentAddress = nextAddress
            }
            guard forbiddenOrigin.acceptedConnections == 0 else {
                throw ProbeError("a favicon made an unexpected cross-origin connection")
            }
            evidence["faviconCrossOriginRequests"] = 0
            try MacOSWindowProbe.printJSON(evidence)
            return
        }
        if verifyHistoryTraversal {
            let linkedAddress = authority + origin.linkedPage
            let document = try browserFixtureDocument(in: workspace)
            func confirmedTab(_ url: String) async throws -> (panel: String, tab: UInt64, navigation: UInt64) {
                try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(5))),
                                  failure: "Browser traversal did not confirm the expected address in its shared tab") {
                    let snapshot = try JSONDecoder().decode(BrowserFixtureDocument.self, from: Data(contentsOf: document))
                    let tabs = snapshot.document.panels.flatMap { id, panel in
                        (panel.kind == "browser" ? panel.fields.browser?.tabs ?? [] : [])
                            .map { (id, $0) }
                    }
                    guard tabs.count == 1, let (panel, tab) = tabs.first else {
                        throw ProbeError("Browser traversal changed the number of tabs in its fixture")
                    }
                    return tab.url == url ? (panel, tab.id, tab.navigation) : nil
                }
            }
            let original = try await confirmedTab(address)
            @discardableResult
            func witness(_ step: String, address: String, palette: BrowserPanelPalette,
                         generation: UInt64) async throws -> CGRect {
                let prefix = verifyLiveHistory ? "browser-live-history" : "browser-traversal"
                let page = try await capture("\(prefix)-\(step).png", address: address, palette: palette)
                let current = try await confirmedTab(address)
                guard page.localRegion == initial.localRegion, current.panel == original.panel,
                      current.tab == original.tab, current.navigation == original.navigation + generation else {
                    throw ProbeError("Browser traversal changed the panel, tab, or expected navigation generation")
                }
                trace("Browser traversal \(step) displayed the confirmed address and page colors")
                return page.region
            }
            func click(_ bounds: CGRect) async throws {
                let restore = try placeBrowserPointer(app: app, pid: pid, window: initial.window,
                                                      windowID: initial.id, page: bounds)
                defer { restore() }
                _ = try await postBrowserPointer(app: app, pid: pid, window: initial.window, windowID: initial.id,
                                                 page: bounds, click: true, wheel: false, physicalInput: true,
                                                 deadline: deadline)
            }
            func clickToolbar(_ label: String) async throws {
                let control = try await desktopControl(label, role: kAXButtonRole, app: app, pid: pid, until: deadline)
                guard CFEqual(control.window, initial.window), let bounds = screenBounds(control.element),
                      !bounds.isEmpty else {
                    throw ProbeError("Browser \(label) was outside the owned window")
                }
                try await click(bounds)
            }

            if verifyLiveHistory {
                try await click(initial.region)
                try await witness("set-state", address: address, palette: .clicked, generation: 0)
            }
            try await openBrowserAddress(linkedAddress, from: address, app: app, pid: pid, until: deadline)
            try await witness("second-address", address: linkedAddress, palette: .changed, generation: 1)

            try await clickToolbar("Back")
            if verifyLiveHistory {
                let fragment = address + "#retained"
                let retained = try await witness("restored-state", address: address, palette: .clicked, generation: 2)
                try await click(retained)
                try await witness("push-state", address: fragment, palette: .scrolled, generation: 3)
                try await clickToolbar("Back")
                try await witness("same-document-back", address: address, palette: .clicked, generation: 4)
                try await clickToolbar("Forward")
                try await witness("same-document-forward", address: fragment, palette: .scrolled, generation: 5)
                guard origin.pageRequests == 1, origin.linkedPageRequests == 1, origin.failure == nil else {
                    throw ProbeError("live Browser history did not retain the document without another request")
                }
                try MacOSWindowProbe.printJSON([
                    "browserPageRequests": origin.pageRequests, "browserLinkedPageRequests": origin.linkedPageRequests,
                    "browserLiveDocumentRestorations": 1, "browserSameDocumentTraversals": 2, "browserPixelStates": 7,
                ])
                return
            }
            try await witness("toolbar-back", address: address, palette: .initial, generation: 2)
            try await clickToolbar("Forward")
            try await witness("toolbar-forward", address: linkedAddress, palette: .changed, generation: 3)

            let keys = try browserTraversalKeys()
            _ = try await waitForBrowserPageKeyboard(in: initial.window, app: app, pid: pid, until: deadline)
            try await pressShortcut(keys.back, app: app, pid: pid, until: deadline)
            try await witness("keyboard-back", address: address, palette: .initial, generation: 4)
            _ = try await waitForBrowserPageKeyboard(in: initial.window, app: app, pid: pid, until: deadline)
            try await pressShortcut(keys.forward, app: app, pid: pid, until: deadline)
            try await witness("keyboard-forward", address: linkedAddress, palette: .changed, generation: 5)

            let requestCounts = (origin.pageRequests, origin.linkedPageRequests)
            guard origin.failure == nil, requestCounts == (1, 1) || requestCounts == (3, 3) else {
                throw ProbeError("Browser traversal expected paired request counts of 1 or 3, received \(requestCounts)")
            }
            try MacOSWindowProbe.printJSON([
                "browserPageRequests": origin.pageRequests, "browserLinkedPageRequests": origin.linkedPageRequests,
                "browserToolbarTraversals": 2, "browserKeyboardTraversals": 2, "browserPixelStates": 6,
            ])
            return
        }
        if verifyTitleDrag {
            try await dragBrowserTitle(app: app, pid: pid, window: initial.window, windowID: initial.id,
                                       workspace: workspace, report: report, until: deadline)
            let moved = try await capture("browser-canvas-dragged.png", address: address, palette: .initial)
            guard moved.localRegion == initial.localRegion.offsetBy(dx: 180, dy: 120) else {
                throw ProbeError("the visible Browser page did not move by the confirmed Canvas delta")
            }
            let verifyZoom = ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_DRAG_FORM_ZOOM"] == "1"
            let positioned: (window: AXUIElement, id: CGWindowID, region: CGRect, localRegion: CGRect, peer: CGRect?)
            if verifyZoom {
                try await stepCanvasZoom(-2, app: app, pid: pid, fromCurrentZoom: true, until: deadline)
                positioned = try await capture("browser-canvas-dragged-zoomed.png", address: address, palette: .initial)
                guard positioned.id == moved.id, positioned.localRegion.width < moved.localRegion.width * 0.9,
                      positioned.localRegion.height < moved.localRegion.height * 0.9 else {
                    throw ProbeError("Canvas zoom did not shrink the same routed Browser page")
                }
                trace("Canvas zoom shrank the live Browser page from \(moved.localRegion.size) to \(positioned.localRegion.size)")
            } else {
                positioned = moved
            }
            func click(at ratio: CGFloat, in page: CGRect) async throws {
                let target = CGRect(x: page.midX - 16,
                                    y: page.minY + page.height * ratio - 16,
                                    width: 32, height: 32)
                let restore = try placeBrowserPointer(app: app, pid: pid, window: positioned.window,
                                                      windowID: positioned.id, page: target)
                defer { restore() }
                _ = try await postBrowserPointer(app: app, pid: pid, window: positioned.window, windowID: positioned.id,
                                                 page: target, click: true, wheel: false, physicalInput: true,
                                                 deadline: deadline)
            }
            try await click(at: 0.41, in: positioned.region)
            let focused = try await capture("browser-canvas-dragged-focused.png", address: address, palette: .clicked)
            try postBrowserKeys(app: app, pid: pid, window: focused.window, windowID: focused.id, page: focused.region,
                                keys: Array("Moved workflow".utf16).map { (CGKeyCode(kVK_ANSI_A), $0) })
            let activePage = verifyZoom ? focused : positioned
            try await click(at: 0.63, in: activePage.region)
            let saved = try await capture("browser-canvas-dragged-saved.png", address: address, palette: .changed)
            guard saved.localRegion == activePage.localRegion, origin.pageRequests == 1, origin.failure == nil else {
                throw ProbeError("the Browser form did not save in the original routed page after the drag")
            }
            var evidence = [
                "browserCanvasDragX": 180, "browserCanvasDragY": 120, "browserPageRequests": origin.pageRequests,
                "browserPostDragFormSaves": 1,
            ]
            if verifyZoom {
                evidence["browserCanvasZoomOutsBeforeFormSave"] = 2
            }
            try MacOSWindowProbe.printJSON(evidence)
            return
        }
        if let history {
            let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(5))),
                                            failure: "the loaded page did not publish one History visit") {
                try history.observesSingleVisits(to: [address]) ? true : nil
            }
        }
        let restoreInitialPointer = usePhysicalInput && (verifyKeyboard || verifyNavigation)
            ? try placeBrowserPointer(app: app, pid: pid, window: initial.window,
                                      windowID: initial.id, page: initial.region)
            : {}
        defer { restoreInitialPointer() }
        if verifyKeyboard || verifyNavigation {
            _ = try await postBrowserPointer(
                app: app, pid: pid, window: initial.window, windowID: initial.id, page: initial.region,
                click: true, wheel: false, physicalInput: usePhysicalInput,
                deadline: min(deadline, clock.now.advanced(by: .seconds(10)))
            )
        }
        if verifyKeyboard {
            let focused = try await capture("browser-canvas-field-focused.png", address: address, palette: .clicked)
            guard focused.localRegion == initial.localRegion else {
                throw ProbeError("the Browser panel moved during the field click")
            }
            let verifyIme = ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_IME"] == "1"
            if verifyIme {
                try requireBrowserDeadKeyLayout()
                let a = try layoutKeyCode(for: "a")
                let e = try layoutKeyCode(for: "e")
                let x = try layoutKeyCode(for: "x")
                // Cancel the first dead key. Then commit the same dead key with E.
                // The page checks the full beforeinput sequence and exact text.
                try postBrowserKeys(app: app, pid: pid, window: focused.window, windowID: focused.id,
                                    page: focused.region, keys: [
                                        (a, nil), (e, nil), (CGKeyCode(kVK_Escape), nil),
                                        (e, nil), (e, nil), (x, nil), (CGKeyCode(kVK_Delete), nil),
                                        (CGKeyCode(kVK_Return), nil),
                                    ], flagsByIndex: [1: .maskAlternate, 3: .maskAlternate])
            } else {
                try postBrowserKeys(app: app, pid: pid, window: focused.window, windowID: focused.id,
                                    page: focused.region)
            }
            let submitted = try await capture("browser-canvas-submitted.png", address: address, palette: .changed)
            guard submitted.localRegion == initial.localRegion, origin.pageRequests == 1, origin.failure == nil else {
                throw ProbeError("the Browser Canvas keyboard submission must stay on the original document")
            }
            trace("captured focused and submitted form pixels in the same Browser Canvas document")
            try MacOSWindowProbe.printJSON([
                "browserPageRequests": origin.pageRequests,
                "browserPixelStates": 3,
                "browserPrimaryClicks": 1,
                "browserPrintableKeys": 3,
                "browserBackspaceKeys": 1,
                "browserEnterKeys": 1,
                "browserDeadKeyCommitAndCancel": verifyIme ? 1 : 0,
            ])
            return
        }
        if verifyNavigation {
            let linkedAddress = authority + origin.linkedPage
            let linked = try await capture(
                "browser-canvas-navigated.png", address: linkedAddress, palette: .changed
            )
            guard linked.localRegion == initial.localRegion, origin.pageRequests == 1, origin.linkedPageRequests == 1,
                  origin.redirectRequests == (verifyRedirectHistory ? 1 : 0),
                  origin.mutationRequests == 0, origin.failure == nil else {
                throw ProbeError("the Browser Canvas link must load each document once in the same panel")
            }
            trace("captured both workspace-routed documents after one Browser Canvas link click")
            var evidence = [
                "browserPageRequests": origin.pageRequests,
                "browserLinkedPageRequests": origin.linkedPageRequests,
                "browserPixelStates": 2,
                "browserPrimaryClicks": 1,
            ]
            if let history {
                let expected: Set<String> = [address, linkedAddress]
                let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(5))),
                                                failure: "the linked page did not publish one History visit") {
                    try history.observesSingleVisits(to: expected) ? true : nil
                }
                let quietUntil = clock.now.advanced(by: .seconds(3))
                guard quietUntil < deadline else { throw ProbeError("too little time to observe the linked History visit") }
                while clock.now < quietUntil {
                    guard try history.observesSingleVisits(to: expected) else {
                        throw ProbeError("one of the two visits disappeared from private History")
                    }
                    try await clock.sleep(until: min(quietUntil, clock.now.advanced(by: .milliseconds(100))))
                }
                evidence["browserHistoryVisitCount"] = 2
                evidence["browserLinkedPageVisitCount"] = 1
                if verifyRedirectHistory {
                    evidence["browserRedirectRequests"] = origin.redirectRequests
                    evidence["browserRedirectVisitCount"] = 0
                }
            }
            try MacOSWindowProbe.printJSON(evidence)
            return
        }
        let _: Bool = try await waitFor(until: deadline, failure: "the routed page did not fetch its mutation") {
            if let failure = origin.failure { throw ProbeError(failure) }
            return origin.pageRequests == 1 && origin.mutationRequests == 1 ? true : nil
        }
        if verifyTitle, let history {
            let initialTitle = try await desktopControl(BrowserPanelOrigin.initialTitle, role: kAXButtonRole,
                                                        app: app, pid: pid, until: deadline)
            guard CFEqual(initial.window, initialTitle.window) else {
                throw ProbeError("the initial tab title did not belong to the rendered Browser page")
            }
            trace("observed Browser tab title \(BrowserPanelOrigin.initialTitle)")
            try origin.releaseMutation()
            let updatedTitle = try await desktopControl(BrowserPanelOrigin.updatedTitle, role: kAXButtonRole,
                                                        app: app, pid: pid, until: deadline)
            let originalPage = try await capture("browser-canvas-title-updated.png", address: address, palette: .initial)
            guard CFEqual(initial.window, updatedTitle.window), originalPage.localRegion == initial.localRegion,
                  try unique(in: updatedTitle.window, pid: pid, role: kAXButtonRole,
                             label: BrowserPanelOrigin.initialTitle) == nil else {
                throw ProbeError("the live title did not replace the initial title over the original Browser page")
            }
            trace("observed Browser tab title \(BrowserPanelOrigin.updatedTitle) over the same rendered page")
            let quietUntil = clock.now.advanced(by: .seconds(3))
            guard quietUntil < deadline else { throw ProbeError("too little time to observe History after the title changed") }
            while clock.now < quietUntil {
                if let failure = origin.failure { throw ProbeError(failure) }
                guard try history.observesSingleVisits(to: [address]) else {
                    throw ProbeError("the private History lost its original visit after the title changed")
                }
                try await clock.sleep(until: min(quietUntil, clock.now.advanced(by: .milliseconds(100))))
            }
            try MacOSWindowProbe.printJSON([
                "browserPageRequests": origin.pageRequests,
                "browserMutationRequests": origin.mutationRequests,
                "browserTabTitleStates": 2,
                "browserHistoryVisitCount": 1,
            ])
            return
        }
        if verifyWheelRouting && !verifyEditorWheelRouting {
            // The Editor fixture already fits both panels after numbered placement.
            // Zooming out again can shrink its Browser page below the pixel witness.
            try await stepCanvasZoom(-4, app: app, pid: pid, fromCurrentZoom: true, until: deadline)
        }
        try origin.releaseMutation()
        let changed = try await capture("browser-canvas-changed.png", address: address, palette: .changed,
                                        peerWitness: verifyWheelRouting ? { _ in true } : nil)
        if verifyReload, let history {
            let document = try browserFixtureDocument(in: workspace)
            func tabIdentity() throws -> (panel: String, tab: UInt64, navigation: UInt64) {
                let snapshot = try JSONDecoder().decode(BrowserFixtureDocument.self, from: Data(contentsOf: document))
                let matches = snapshot.document.panels.flatMap { id, panel in
                    (panel.kind == "browser" ? panel.fields.browser?.tabs ?? [] : [])
                        .filter { $0.url == address }
                        .map { (panel: id, tab: $0.id, navigation: $0.navigation) }
                }
                guard matches.count == 1, let tab = matches.first else {
                    throw ProbeError("the Reload witness did not find its exact shared tab")
                }
                return tab
            }
            let before = try tabIdentity()
            let restorePointer = try placeBrowserPointer(app: app, pid: pid, window: changed.window,
                                                         windowID: changed.id, page: changed.region)
            defer { restorePointer() }
            _ = try await postBrowserPointer(app: app, pid: pid, window: changed.window, windowID: changed.id,
                                             page: changed.region, click: true, wheel: false, physicalInput: true,
                                             deadline: deadline)
            try await clock.sleep(until: min(deadline, clock.now.advanced(by: .milliseconds(60))))
            try await pressShortcut(layoutKeyCode(for: "r"), app: app, pid: pid, until: deadline)
            let reloaded = try await capture("browser-canvas-reloaded.png", address: address, palette: .clicked)
            let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(5))),
                                            failure: "the reloaded page did not publish its second History visit") {
                let entries = try history.entries()
                guard entries.count == 1, entries.first?.url == address,
                      let visits = entries.first?.visitCount, visits <= 2 else {
                    throw ProbeError("Reload changed the private History unexpectedly")
                }
                return visits == 2 ? true : nil
            }
            let after = try tabIdentity()
            guard reloaded.localRegion == changed.localRegion, before == after, origin.pageRequests == 2,
                  origin.mutationRequests == 1, origin.failure == nil else {
                throw ProbeError("Reload did not replace the pixels at the same shared tab navigation")
            }
            let evidence: [String: UInt64] = [
                "browserPageRequests": UInt64(origin.pageRequests), "browserPixelStates": 3,
                "browserReloads": 1, "browserNavigation": before.navigation, "browserHistoryVisitCount": 2,
            ]
            try MacOSWindowProbe.printJSON(evidence)
            return
        }
        if verifyWheelRouting {
            func sceneGeometry() throws -> (chrome: CGRect, toolbar: CGRect)? {
                guard let window = focusedWindow(app, pid: pid), CFEqual(window, changed.window),
                      ownedWindowIDs(pid: pid) == [changed.id], let bounds = screenBounds(window),
                      let chrome = try unique(in: window, pid: pid, role: kAXButtonRole, label: "Browser menu"),
                      let toolbar = try unique(in: window, pid: pid, role: kAXButtonRole, label: "Zoom Out"),
                      let chromeBounds = screenBounds(chrome), bounds.contains(chromeBounds),
                      let toolbarBounds = screenBounds(toolbar), bounds.contains(toolbarBounds) else { return nil }
                return (chromeBounds, toolbarBounds)
            }
            func pointer(_ bounds: CGRect, click: Bool, wheel: Bool, pixels: Int32? = nil,
                         horizontal: Int32 = 0) async throws {
                let restore = try placeBrowserPointer(app: app, pid: pid, window: changed.window,
                                                      windowID: changed.id, page: bounds)
                defer { restore() }
                _ = try await postBrowserPointer(app: app, pid: pid, window: changed.window,
                                                 windowID: changed.id, page: bounds, click: click, wheel: wheel,
                                                 physicalInput: true, wheelPixels: pixels, horizontalPixels: horizontal,
                                                 deadline: min(deadline, clock.now.advanced(by: .seconds(4))))
            }
            if verifyEditorWheelRouting {
                // Establish page focus before transferring it to the Editor body.
                try await pointer(changed.region, click: true, wheel: false)
                let live = try await capture("browser-canvas-before-editor-click.png", address: address,
                                             palette: .clicked)
                guard live.localRegion == changed.localRegion else {
                    throw ProbeError("the Browser moved when it first took page focus")
                }
            }
            guard let before = try sceneGeometry(), let peer = changed.peer else {
                throw ProbeError("the owned Browser fixture did not fully expose its peer and Canvas controls")
            }
            let wheel: Int32 = verifyEditorWheelRouting ? 40 : 24
            let horizontal: Int32 = verifyEditorWheelRouting ? 40 : 0
            if verifyEditorWheelRouting { trace("clicking the visible Wheel Editor body at \(peer)") }
            try await pointer(peer, click: true, wheel: false)
            try await pointer(changed.region, click: false, wheel: true, pixels: wheel, horizontal: horizontal)
            let moved: (chrome: CGRect, toolbar: CGRect) = try await waitFor(
                until: min(deadline, clock.now.advanced(by: .seconds(4))),
                failure: "the unfocused wheel did not move the Browser chrome within the Canvas"
            ) {
                try DisplayState().requireInputSession()
                guard let current = try sceneGeometry() else { return nil }
                let dx = abs(current.chrome.minX - before.chrome.minX)
                guard current.toolbar == before.toolbar,
                      current.chrome.size == before.chrome.size,
                      (verifyEditorWheelRouting ? dx >= 8 : dx < 1),
                      abs(current.chrome.minY - before.chrome.minY) >= 8 else { return nil }
                return current
            }
            let dx = moved.chrome.minX - before.chrome.minX
            let dy = moved.chrome.minY - before.chrome.minY
            func peerMoved(_ current: CGRect) -> Bool {
                abs(current.midX - peer.midX - dx) < 2 && abs(current.midY - peer.midY - dy) < 2
            }
            let panned = try await capture("browser-canvas-panned.png", address: address,
                                            palette: verifyEditorWheelRouting ? .clicked : .changed,
                                            dimmed: true, peerWitness: peerMoved)
            guard panned.localRegion.size == changed.localRegion.size,
                  abs(panned.localRegion.minX - changed.localRegion.minX - dx) < 1,
                  abs(panned.localRegion.minY - changed.localRegion.minY - dy) < 1 else {
                throw ProbeError("the panned Browser page did not move with the Canvas")
            }
            let refocus = verifyEditorWheelRouting ? changed.region : panned.region
            guard panned.region.contains(CGPoint(x: refocus.midX, y: refocus.midY)) else {
                throw ProbeError("the original Browser click point no longer hit the panned page")
            }
            try await pointer(refocus, click: true, wheel: false)
            let focused = try await capture("browser-canvas-refocused.png", address: address,
                                             palette: verifyEditorWheelRouting ? .changed : .clicked)
            guard focused.localRegion == panned.localRegion else {
                throw ProbeError("the Browser page moved as it regained focus")
            }
            try await pointer(focused.region, click: false, wheel: true, pixels: wheel)
            let scrolled = try await capture("browser-canvas-focused-wheel.png", address: address, palette: .scrolled,
                                             peerWitness: peerMoved)
            guard let after = try sceneGeometry(), after.chrome == moved.chrome,
                  after.toolbar == moved.toolbar, scrolled.localRegion == focused.localRegion,
                  origin.pageRequests == 1, origin.mutationRequests == 1, origin.failure == nil else {
                throw ProbeError("the focused wheel moved the Canvas or replaced the routed Browser page")
            }
            var evidence = [
                "browserUnfocusedWheelPixels": Int(wheel),
                "browserFocusedWheelPixels": Int(wheel),
                "browserCanvasPanPoints": Int(dy.rounded()),
                "browserPageRequests": origin.pageRequests,
                "browserPixelStates": 4,
            ]
            if verifyEditorWheelRouting {
                evidence["browserEditorBodyClicks"] = 1
                evidence["browserUnfocusedHorizontalWheelPixels"] = Int(horizontal)
                evidence["browserCanvasHorizontalPanPoints"] = Int(dx.rounded())
            }
            try MacOSWindowProbe.printJSON(evidence)
            return
        }
        let restoreChangedPointer = usePhysicalInput && (verifyClick || verifyWheel)
            ? try placeBrowserPointer(app: app, pid: pid, window: changed.window,
                                      windowID: changed.id, page: changed.region)
            : {}
        defer { restoreChangedPointer() }
        var pixelStates = 2
        var wheelPixels: Int32?
        if verifyClick {
            _ = try await postBrowserPointer(
                app: app, pid: pid, window: changed.window, windowID: changed.id, page: changed.region,
                click: true, wheel: false, physicalInput: usePhysicalInput,
                deadline: min(deadline, clock.now.advanced(by: .seconds(10)))
            )
            let clicked = try await capture("browser-canvas-clicked.png", address: address, palette: .clicked)
            guard clicked.localRegion == changed.localRegion else {
                throw ProbeError("the Browser panel moved during the page click")
            }
            pixelStates += 1
        }
        if verifyWheel {
            wheelPixels = try await postBrowserPointer(
                app: app, pid: pid, window: changed.window, windowID: changed.id, page: changed.region,
                click: !verifyClick, wheel: true, physicalInput: usePhysicalInput,
                deadline: min(deadline, clock.now.advanced(by: .seconds(10)))
            )
            let scrolled = try await capture("browser-canvas-scrolled.png", address: address, palette: .scrolled)
            guard scrolled.localRegion == changed.localRegion else {
                throw ProbeError("the Browser panel moved during the page wheel input")
            }
            pixelStates += 1
        }
        guard origin.pageRequests == 1, origin.mutationRequests == 1, origin.failure == nil else {
            throw ProbeError("the Browser Canvas pixels did not come from one routed document")
        }
        trace("captured \(pixelStates) Browser Canvas pixel states from one workspace-routed page")
        var evidence = [
            "browserPageRequests": origin.pageRequests,
            "browserMutationRequests": origin.mutationRequests,
            "browserPixelStates": pixelStates,
        ]
        if let wheelPixels { evidence["browserWheelPixels"] = Int(wheelPixels) }
        if verifyClick { evidence["browserPrimaryClicks"] = 1 }
        if verifyToolbar && usePhysicalInput { evidence["browserToolbarPhysicalClicks"] = 1 }
        if let history {
            guard try history.visitCount(for: address) == 1 else {
                throw ProbeError("the page repaint or wheel input changed its History visit count")
            }
            let failedAddress = authority + origin.failedPage
            try await openBrowserAddress(failedAddress, from: address, app: app, pid: pid, until: deadline,
                                         activate: true)
            let failed = try await capture("browser-canvas-truncated.png", address: failedAddress, palette: .failed)
            guard failed.localRegion == initial.localRegion, origin.failedPageRequests == 1, origin.failure == nil else {
                throw ProbeError("the truncated response did not appear once in the original Browser panel")
            }
            let quietUntil = clock.now.advanced(by: .seconds(3))
            guard quietUntil < deadline else { throw ProbeError("too little time to observe History after failure") }
            while clock.now < quietUntil {
                let entries = try history.entries()
                guard entries.count == 1, entries.first?.url == address, entries.first?.visitCount == 1 else {
                    throw ProbeError("the private History changed after the truncated main document loaded")
                }
                try await clock.sleep(until: min(quietUntil, clock.now.advanced(by: .milliseconds(100))))
            }
            evidence["browserPixelStates"] = pixelStates + 1
            evidence["browserHistoryVisitCount"] = 1
            evidence["browserFailedPageRequests"] = origin.failedPageRequests
            evidence["browserFailedPageVisitCount"] = 0
        }
        try MacOSWindowProbe.printJSON(evidence)
    }

    struct PasswordFixtureState: Codable {
        let count: Int
        let exactOrigin: Bool
        let otherOriginEmpty: Bool
        let autofillSeeded: Bool
        let spaCaptured: Bool
        let stepCaptured: Bool
        let replacementSaved: Bool
    }

    static func passwordFixtureCommand(_ command: String, workspace: URL,
                                               authority: String) throws -> PasswordFixtureState {
        guard let engine = ProcessInfo.processInfo.environment["CATE_NATIVE_FIXTURE_ENGINE"] else {
            throw ProbeError("inject the isolated MemoryVault fixture executable")
        }
        let process = Process()
        let output = Pipe()
        process.executableURL = URL(fileURLWithPath: engine)
        process.arguments = [command, workspace.path, workspace.deletingLastPathComponent().appendingPathComponent("d").path,
                             authority]
        process.standardOutput = output
        try process.run()
        process.waitUntilExit()
        guard process.terminationStatus == 0 else {
            throw ProbeError("the isolated runtime could not \(command) the fixture vault")
        }
        return try JSONDecoder().decode(PasswordFixtureState.self, from: output.fileHandleForReading.readDataToEndOfFile())
    }

    @MainActor
    private static func verifyPasswordForms(_ origin: BrowserPanelOrigin, workspace: URL, authority: String,
                                            app: AXUIElement, pid: Int32, window: AXUIElement, windowID: CGWindowID,
                                            region: CGRect, deadline: ContinuousClock.Instant) async throws {
        let clock = ContinuousClock()
        func event(_ name: String) async throws {
            let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(5))),
                                            failure: "the mounted password form did not report \(name)") {
                if let failure = origin.failure { throw ProbeError(failure) }
                return origin.credentialEvents.contains(name) ? true : nil
            }
        }
        func click(_ x: CGFloat, _ y: CGFloat) async throws {
            let target = CGRect(x: region.minX + region.width * x - 16, y: region.minY + region.height * y - 16,
                                width: 32, height: 32)
            let restore = try placeBrowserPointer(app: app, pid: pid, window: window, windowID: windowID, page: target)
            defer { restore() }
            _ = try await postBrowserPointer(app: app, pid: pid, window: window, windowID: windowID,
                                             page: target, click: true, wheel: false, physicalInput: true,
                                             deadline: min(deadline, clock.now.advanced(by: .seconds(3))))
        }
        func suggestion() throws -> AXUIElement? {
            try unique(in: window, pid: pid, role: kAXButtonRole, label: "cate-fixture-autofill")
        }
        func settle() async throws {
            try await clock.sleep(until: clock.now.advanced(by: .milliseconds(350)))
        }
        func acceptSaveIfPresent() async throws {
            try await settle()
            if let save = try unique(in: window, pid: pid, role: kAXButtonRole, label: "Save Password") {
                try press(save, until: deadline, name: "Save Password")
            }
        }

        try await event("ready")
        try await click(0.28, 0.32)
        try await event("username-focus")
        try await settle()
        let usernameOffer = try suggestion() != nil
        try await click(0.68, 0.32)
        try await event("ordinary-focus")
        try await settle()
        let ordinaryDismissed = try suggestion() == nil

        try await click(0.50, 0.68)
        try await event("autofill-ready")
        try await click(0.68, 0.32)
        try await event("password-focus")
        try await settle()
        let offer = try suggestion()
        var anchored = false
        if let offer, let geometry = origin.credentialAnchor, let bounds = screenBounds(offer) {
            let widthScale = region.width / CGFloat(geometry[2])
            let heightScale = region.height / CGFloat(geometry[3])
            anchored = abs(bounds.minX - (region.minX + CGFloat(geometry[0]) * widthScale)) < 3
                && abs(bounds.minY - (region.minY + CGFloat(geometry[1] + 6) * heightScale)) < 3
            try press(offer, until: deadline, name: "the synthetic credential suggestion")
            try await event("paired-fill")
        }
        let popupDismissed = try suggestion() == nil
        if ProcessInfo.processInfo.environment["CATE_NATIVE_BROWSER_PASSWORD_FILL_ONLY"] == "1" {
            let stored = try passwordFixtureCommand("inspect", workspace: workspace, authority: authority)
            guard usernameOffer, ordinaryDismissed, offer != nil, anchored, popupDismissed,
                  origin.credentialEvents.contains("paired-fill"),
                  origin.pageRequests == 1, origin.failure == nil,
                  stored.exactOrigin, stored.otherOriginEmpty, stored.autofillSeeded else {
                throw ProbeError("the mounted form did not show and fill only its exact-origin saved login")
            }
            try MacOSWindowProbe.printJSON(["nativeBrowserSavedLoginFill": true,
                                           "nativeBrowserSavedLoginAnchored": anchored])
            return
        }

        try await click(0.50, 0.68)
        try await event("formless-ready")
        try await click(0.50, 0.68)
        try await event("formless-click")
        try await acceptSaveIfPresent()
        try await click(0.50, 0.68)
        try await event("username-step")
        try await click(0.68, 0.32)
        try await event("step-password-focus")
        try postBrowserKeys(app: app, pid: pid, window: window, windowID: windowID, page: region,
                            keys: [(CGKeyCode(kVK_Return), nil)])
        try await event("password-enter")
        try await acceptSaveIfPresent()
        try await click(0.50, 0.68)
        try await event("native-submit")
        try await acceptSaveIfPresent()

        guard origin.pageRequests == 1, origin.failure == nil else {
            throw ProbeError("a credential event left the admitted private Browser document")
        }
        let stored = try passwordFixtureCommand("inspect", workspace: workspace, authority: authority)
        guard stored.exactOrigin, stored.otherOriginEmpty, stored.autofillSeeded else {
            throw ProbeError("saved fixture credentials escaped the admitted loopback origin")
        }
        struct PasswordReport: Encodable {
            let credentialEvents: [String]
            let usernameOffer: Bool
            let ordinaryDismissed: Bool
            let passwordOffer: Bool
            let anchored: Bool
            let popupDismissed: Bool
            let stored: PasswordFixtureState
        }
        try MacOSWindowProbe.printJSON(PasswordReport(
            credentialEvents: origin.credentialEvents, usernameOffer: usernameOffer,
            ordinaryDismissed: ordinaryDismissed, passwordOffer: offer != nil, anchored: anchored,
            popupDismissed: popupDismissed, stored: stored
        ))
    }

    @MainActor
    private static func verifyBrowserToolbar(app: AXUIElement, pid: Int32, window: AXUIElement,
                                             windowID: CGWindowID, until deadline: ContinuousClock.Instant) async throws {
        let toolbar = try await desktopControl("Canvas Toolbar", role: kAXGroupRole,
                                               app: app, pid: pid, until: deadline)
        guard CFEqual(toolbar.window, window), let bounds = screenBounds(toolbar.element),
              let windowBounds = screenBounds(window), windowBounds.contains(bounds) else {
            throw ProbeError("the owned Canvas Toolbar was outside the development window")
        }
        let control = try await desktopControl("Add Browser Panel", role: kAXButtonRole,
                                               app: app, pid: pid, until: deadline)
        guard CFEqual(control.window, window), let button = screenBounds(control.element),
              bounds.contains(button), !button.isEmpty else {
            throw ProbeError("Add Browser Panel was outside the floating Canvas Toolbar")
        }
        let restore = try placeBrowserPointer(app: app, pid: pid, window: window, windowID: windowID, page: button)
        defer { restore() }
        _ = try await postBrowserPointer(app: app, pid: pid, window: window, windowID: windowID,
                                         page: button, click: true, wheel: false, physicalInput: true,
                                         deadline: deadline)
        trace("clicked Add Browser Panel in the floating Canvas Toolbar")
    }

    static func placeBrowserPointer(app: AXUIElement, pid: Int32, window: AXUIElement,
                                            windowID: CGWindowID, page: CGRect,
                                            expectedWindowIDs: Set<CGWindowID>? = nil) throws -> () -> Void {
        try DisplayState().requireInputSession()
        let location = CGPoint(x: page.midX, y: page.midY)
        let system = AXUIElementCreateSystemWide()
        try boundMessaging(system)
        var hit: AXUIElement?
        let expected = expectedWindowIDs ?? [windowID]
        guard CGPreflightPostEventAccess(), expected.contains(windowID),
              let focused = focusedWindow(app, pid: pid), CFEqual(focused, window),
              ownedWindowIDs(pid: pid) == expected, screenBounds(window).map({ $0.contains(page) }) == true,
              AXUIElementCopyElementAtPosition(system, Float(location.x), Float(location.y), &hit) == .success,
              hit.map({ owns($0, pid: pid) }) == true, let pointer = CGEvent(source: nil)?.location,
              CGWarpMouseCursorPosition(location) == .success else {
            throw ProbeError("could not place the pointer over the owned development Browser page")
        }
        let target = CGRect(x: location.x - 2, y: location.y - 2, width: 4, height: 4)
        return {
            if CGEvent(source: nil).map({ target.contains($0.location) }) == true {
                _ = CGWarpMouseCursorPosition(pointer)
            }
        }
    }

    static func postBrowserPointer(app: AXUIElement, pid: Int32, window: AXUIElement,
                                           windowID: CGWindowID, page: CGRect, click: Bool, wheel: Bool,
                                           physicalInput: Bool = false,
                                           mouseButton: CGMouseButton = .left,
                                           wheelPixels: Int32? = nil,
                                           horizontalPixels: Int32 = 0,
                                           deadline: ContinuousClock.Instant,
                                           expectedWindowIDs: Set<CGWindowID>? = nil) async throws -> Int32? {
        let expected = expectedWindowIDs ?? [windowID]
        guard CGPreflightPostEventAccess(), expected.contains(windowID) else {
            throw ProbeError("the Browser Canvas input witness requires Post Event access")
        }
        let interior = page.insetBy(dx: page.width * (wheel ? 0.25 : 0.42), dy: page.height / 4)
        func ownsWindow() -> Bool {
            focusedWindow(app, pid: pid).map { CFEqual($0, window) } == true &&
                ownedWindowIDs(pid: pid) == expected &&
                screenBounds(window).map { $0.contains(page) } == true
        }
        // AppKit can hit-test the actual pointer even for a PID-directed event.
        trace("place the system pointer inside the Browser page at \(interior)")
        let location: CGPoint = try await waitFor(until: deadline,
            failure: "the system pointer was outside the owned Browser page") {
            try DisplayState().requireInputSession()
            guard ownsWindow(), let pointer = CGEvent(source: nil)?.location,
                  interior.contains(pointer) else { return nil }
            return pointer
        }
        let system = physicalInput ? AXUIElementCreateSystemWide() : nil
        if let system { try boundMessaging(system) }
        func ownsPointer() -> Bool {
            guard let pointer = CGEvent(source: nil)?.location, interior.contains(pointer) else { return false }
            guard let system else { return true }
            var hit: AXUIElement?
            return abs(pointer.x - location.x) < 2 && abs(pointer.y - location.y) < 2
                && AXUIElementCopyElementAtPosition(system, Float(pointer.x), Float(pointer.y), &hit) == .success
                && hit.map { owns($0, pid: pid) } == true
        }
        func post(_ event: CGEvent) {
            if physicalInput {
                event.post(tap: .cghidEventTap)
            } else {
                event.postToPid(pid)
            }
        }
        let clock = ContinuousClock()
        if physicalInput {
            guard ownsWindow(), ownsPointer(),
                  let move = CGEvent(mouseEventSource: nil, mouseType: .mouseMoved,
                                     mouseCursorPosition: location, mouseButton: .left) else {
                throw ProbeError("could not move over the owned development Browser page")
            }
            post(move)
            try await clock.sleep(until: min(deadline, clock.now.advanced(by: .milliseconds(60))))
        }
        let clickEvents: [CGEventType] = click
            ? (mouseButton == .right ? [.rightMouseDown, .rightMouseUp] : [.leftMouseDown, .leftMouseUp])
            : []
        for type in clickEvents {
            guard ownsWindow(), ownsPointer(),
                  let event = CGEvent(mouseEventSource: nil, mouseType: type,
                                      mouseCursorPosition: location, mouseButton: mouseButton) else {
                throw ProbeError("the owned pointer target changed before the click")
            }
            event.flags = []
            event.setIntegerValueField(.mouseEventClickState, value: 1)
            event.setIntegerValueField(.mouseEventWindowUnderMousePointer, value: Int64(windowID))
            event.setIntegerValueField(.mouseEventWindowUnderMousePointerThatCanHandleThisEvent,
                                       value: Int64(windowID))
            post(event)
        }
        guard wheel else {
            trace("posted a \(mouseButton == .right ? "right" : "primary") click to the owned target")
            return nil
        }
        if physicalInput {
            // Let AppKit deliver the primary click before asking the focused page to scroll.
            try await clock.sleep(until: min(deadline, clock.now.advanced(by: .milliseconds(60))))
        }
        let pixels = wheelPixels ?? Int32(min(8_000, (page.height * 3).rounded(.up)))
        guard let wheelEvent = CGEvent(scrollWheelEvent2Source: nil, units: .pixel,
                                       wheelCount: horizontalPixels == 0 ? 1 : 2,
                                       wheel1: -pixels, wheel2: -horizontalPixels, wheel3: 0) else {
            throw ProbeError("could not create the Browser page wheel event")
        }
        guard !physicalInput || clock.now < deadline, ownsWindow(), ownsPointer() else {
            throw ProbeError("the Browser page geometry changed before the wheel event")
        }
        wheelEvent.location = location
        wheelEvent.flags = []
        post(wheelEvent)
        trace("posted \(pixels) vertical and \(horizontalPixels) horizontal wheel pixels to the owned Browser page\(physicalInput ? " through HID" : "")")
        return pixels
    }

    private static func browserTraversalKeys() throws -> (back: CGKeyCode, forward: CGKeyCode) {
        guard let source = TISCopyCurrentKeyboardLayoutInputSource()?.takeRetainedValue(),
              let identifier = TISGetInputSourceProperty(source, kTISPropertyInputSourceID) else {
            throw ProbeError("the Browser traversal witness could not identify the keyboard layout")
        }
        let layout = Unmanaged<CFString>.fromOpaque(identifier).takeUnretainedValue() as String
        switch layout {
        case "com.apple.keylayout.German", "com.apple.keylayout.German-DIN-2137",
             "com.apple.keylayout.Austrian", "com.apple.keylayout.SwissGerman":
            // GPUI enables the system key equivalents for Command-bracket.
            return (try layoutKeyCode(for: "ö"), try layoutKeyCode(for: "ä"))
        default:
            return (try layoutKeyCode(for: "["), try layoutKeyCode(for: "]"))
        }
    }

    private static func requireBrowserDeadKeyLayout() throws {
        guard let source = TISCopyCurrentKeyboardLayoutInputSource()?.takeRetainedValue(),
              let identifier = TISGetInputSourceProperty(source, kTISPropertyInputSourceID) else {
            throw ProbeError("the Browser IME witness could not identify the keyboard layout")
        }
        let layout = Unmanaged<CFString>.fromOpaque(identifier).takeUnretainedValue() as String
        guard ["com.apple.keylayout.US", "com.apple.keylayout.ABC"].contains(layout) else {
            throw ProbeError("the Browser IME witness uses the installed US or ABC dead-key layout")
        }
    }

    private static func postBrowserKeys(app: AXUIElement, pid: Int32, window: AXUIElement,
                                        windowID: CGWindowID, page: CGRect,
                                        keys: [(CGKeyCode, UInt16?)] = [
            (CGKeyCode(kVK_ANSI_A), 0x0061),
            (CGKeyCode(kVK_ANSI_E), 0x00e9),
            (CGKeyCode(kVK_ANSI_X), 0x0078),
            (CGKeyCode(kVK_Delete), nil),
            (CGKeyCode(kVK_Return), nil),
        ], flagsByIndex: [Int: CGEventFlags] = [:]) throws {
        for (index, key) in keys.enumerated() {
            let (code, character) = key
            for keyDown in [true, false] {
                try DisplayState().requireInputSession()
                guard focusedWindow(app, pid: pid).map({ CFEqual($0, window) }) == true,
                      ownedWindowIDs(pid: pid) == [windowID],
                      screenBounds(window).map({ $0.contains(page) }) == true,
                      let event = CGEvent(keyboardEventSource: nil, virtualKey: code, keyDown: keyDown) else {
                    throw ProbeError("the owned Browser window changed before a key event")
                }
                event.flags = flagsByIndex[index] ?? []
                if keyDown, var character {
                    event.keyboardSetUnicodeString(stringLength: 1, unicodeString: &character)
                }
                event.postToPid(pid)
            }
        }
    }

    @available(macOS 14.0, *)
    @MainActor
    private static func verifyBrowserFaviconLibrary(
        app: AXUIElement, pid: Int32, window: AXUIElement, windowID: CGWindowID,
        workspace: URL, report: URL, address: String, history: BrowserPanelHistory,
        until deadline: ContinuousClock.Instant
    ) async throws {
        struct Bookmarks: Decodable {
            struct Row: Decodable { let url: String }
            let bookmarks: [Row]
        }
        let clock = ContinuousClock()
        let bookmarkFile = try browserFixtureDocument(in: workspace).deletingLastPathComponent()
            .appendingPathComponent("browser/bookmarks.json")
        func bookmarkURLs() throws -> [String] {
            do {
                return try JSONDecoder().decode(Bookmarks.self, from: Data(contentsOf: bookmarkFile)).bookmarks.map(\.url)
            } catch let error as CocoaError where error.code == .fileReadNoSuchFile {
                return []
            }
        }
        func chooseMenu(_ label: String) async throws {
            let trigger = try await desktopControl("Browser menu", role: kAXButtonRole, app: app, pid: pid,
                                                   until: deadline)
            guard CFEqual(trigger.window, window), let bounds = screenBounds(trigger.element) else {
                throw ProbeError("the favicon Browser menu changed its owned window")
            }
            let restore = try placeBrowserPointer(app: app, pid: pid, window: window, windowID: windowID, page: bounds)
            defer { restore() }
            _ = try await postBrowserPointer(app: app, pid: pid, window: window, windowID: windowID,
                                             page: bounds, click: true, wheel: false, physicalInput: true,
                                             deadline: deadline)
            let item = try await desktopControl(label, role: kAXMenuItemRole, app: app, pid: pid, until: deadline)
            guard CFEqual(item.window, window), ownedWindowIDs(pid: pid) == [windowID] else {
                throw ProbeError("the favicon Browser menu item changed its owned window")
            }
            try press(item.element, until: deadline, name: label)
        }
        func captureRow(_ section: String, role: String, in group: String? = nil, file: String) async throws {
            let title = BrowserPanelOrigin.faviconTitle
            // The tab chip carries the same title, so History rows are read
            // inside the History page.
            let row: (window: AXUIElement, element: AXUIElement)
            if let group {
                let page = try await desktopControl(group, role: kAXGroupRole, app: app, pid: pid,
                                                    until: deadline)
                let element: AXUIElement = try await waitFor(
                    until: min(deadline, clock.now.advanced(by: .seconds(6))),
                    failure: "the \(group) page did not list the favicon page"
                ) {
                    try unique(in: page.element, pid: pid, role: role, label: title)
                }
                row = (page.window, element)
            } else {
                row = try await desktopControl(title, role: role, app: app, pid: pid, until: deadline)
            }
            guard CFEqual(row.window, window), let button = screenBounds(row.element) else {
                throw ProbeError("the \(section) favicon row changed its owned window")
            }
            // Each list has exactly one persisted URL. Its row, labeled with the
            // page title, holds the thumbnail at its leading edge.
            try await MacOSWindowProbe.capture(
                pid: pid, to: report.appendingPathComponent(file),
                until: min(deadline, clock.now.advanced(by: .seconds(8))),
                desktop: true, expectedLabels: [title], windowID: windowID,
                pixelWitness: { image, windowBounds in
                    guard windowBounds.contains(button) else { return false }
                    let leading = max(windowBounds.minX, button.minX - 32)
                    let strip = CGRect(x: leading, y: button.midY - 9,
                                       width: min(button.maxX, button.minX + 32) - leading, height: 18)
                    return try browserFaviconColor(in: image, window: windowBounds, tab: strip)
                }
            )
        }

        guard try bookmarkURLs().isEmpty else {
            throw ProbeError("the favicon bookmark witness requires empty private bookmarks")
        }
        // Electron's toolbar star bookmarks the displayed page.
        try await pressDesktopControl("Bookmark this page", app: app, pid: pid, until: deadline)
        let _: Bool = try await waitFor(
            until: min(deadline, clock.now.advanced(by: .seconds(6))),
            failure: "the favicon's exact page did not become the only Bookmark and History URL"
        ) {
            try bookmarkURLs() == [address] && history.observesSingleVisits(to: [address]) ? true : nil
        }
        _ = try await desktopControl("Remove bookmark", role: kAXButtonRole, app: app, pid: pid,
                                     until: deadline)
        try await chooseMenu("Bookmarks")
        try await captureRow("Bookmark", role: kAXMenuItemRole, file: "browser-favicon-bookmark.png")
        guard let windowBounds = screenBounds(window) else {
            throw ProbeError("the favicon Browser window lost its bounds")
        }
        try postBrowserKeys(app: app, pid: pid, window: window, windowID: windowID,
                            page: windowBounds, keys: [(CGKeyCode(kVK_Escape), nil)])
        // History opens in its own Browser tab, like Electron's chrome://history/.
        try await chooseMenu("History")
        _ = try await desktopControl("Search history", role: kAXTextFieldRole,
                                     app: app, pid: pid, until: deadline, expectedValue: "")
        try await captureRow("History", role: kAXButtonRole, in: "History", file: "browser-favicon-history.png")
        try await pressDesktopControl("Close History", app: app, pid: pid, until: deadline)
        _ = try await desktopControl("Web address", role: kAXTextFieldRole, app: app, pid: pid,
                                     until: deadline, expectedValue: address)
        trace("the exact Bookmarks submenu item and History row painted the tab's favicon")
    }

    @available(macOS 14.0, *)
    private static func verifyBrowserPasswordManagerContent(
        app: AXUIElement, pid: Int32, until deadline: ContinuousClock.Instant
    ) async throws {
        let start = try await desktopControl("Browser start page", role: kAXGroupRole, app: app,
                                             pid: pid, until: deadline)
        guard let content = screenBounds(start.element), !content.isEmpty else {
            throw ProbeError("the Browser's start page had no visible content area")
        }
        try await openBrowserAddress("chrome://password-manager/passwords", from: "", app: app, pid: pid,
                                     until: deadline)

        let manager = try await desktopControl("Password manager", role: kAXHeadingRole, app: app,
                                               pid: pid, until: deadline, maximumWait: .seconds(10))
        let advanced = try await desktopControl("Advanced", role: kAXButtonRole, app: app,
                                                pid: pid, until: deadline)
        guard CFEqual(manager.window, start.window), CFEqual(advanced.window, start.window),
              let advancedFrame = screenBounds(advanced.element) else {
            throw ProbeError("the Password manager and its Advanced action left the Browser window")
        }
        try press(advanced.element, until: deadline, name: "Advanced")
        let importHeading = try await desktopControl("Import passwords", role: kAXHeadingRole, app: app,
                                                     pid: pid, until: deadline)
        guard CFEqual(importHeading.window, start.window) else {
            throw ProbeError("the Password manager's import controls opened outside the Browser window")
        }
        var parent = ownedElement(importHeading.element, kAXParentAttribute, pid: pid)
        var fillsContent = false
        for _ in 0..<12 {
            guard let element = parent, !CFEqual(element, start.window) else { break }
            if let frame = screenBounds(element), frame.contains(advancedFrame),
               abs(frame.minX - content.minX) < 1, abs(frame.minY - content.minY) < 1,
               abs(frame.width - content.width) < 1, abs(frame.height - content.height) < 1 {
                fillsContent = true
                break
            }
            parent = ownedElement(element, kAXParentAttribute, pid: pid)
        }
        guard fillsContent else { throw ProbeError("the Password manager does not fill the Browser content area") }
        try MacOSWindowProbe.printJSON(["passwordManagerContentArea": true])
    }

    @available(macOS 14.0, *)
    private static func verifyBrowserSurfaceOverlay(
        app: AXUIElement, pid: Int32, window: AXUIElement, windowID: CGWindowID,
        page: CGRect, report: URL, until deadline: ContinuousClock.Instant
    ) async throws {
        let clock = ContinuousClock()
        let trigger = try await desktopControl("Browser menu", role: kAXButtonRole, app: app,
                                               pid: pid, until: deadline)
        guard CFEqual(trigger.window, window), let button = screenBounds(trigger.element) else {
            throw ProbeError("the live Browser lost its overlay trigger")
        }
        let restore = try placeBrowserPointer(app: app, pid: pid, window: window, windowID: windowID,
                                              page: button)
        defer { restore() }
        _ = try await postBrowserPointer(app: app, pid: pid, window: window, windowID: windowID,
                                         page: button, click: true, wheel: false, physicalInput: true,
                                         deadline: deadline)
        let menu = try await desktopControl("New Tab", role: kAXMenuItemRole, app: app, pid: pid,
                                            until: min(deadline, clock.now.advanced(by: .seconds(5))))
        guard CFEqual(menu.window, window), ownedWindowIDs(pid: pid) == [windowID] else {
            throw ProbeError("the overlay did not appear over the same Browser window")
        }
        let palette = BrowserPanelPalette.initial.colors
        let left = CGRect(x: page.minX + page.width * 0.12, y: page.minY + 10,
                          width: page.width * 0.33, height: page.height - 20)
        let right = left.offsetBy(dx: page.width * 0.43, dy: 0)
        let regions = [(left, palette.left), (right, palette.right)]
        let labels = ["New Tab", "Bookmarks", "History", "Passwords and autofill", "Fit panel"]
        var samples: [(CGRect, [Int])] = []
        for label in labels {
            guard let item = try unique(in: window, pid: pid, role: kAXMenuItemRole, label: label),
                  let bounds = screenBounds(item) else { continue }
            for (region, color) in regions {
                let overlap = region.intersection(bounds.insetBy(dx: 4, dy: 3))
                if overlap.width >= 12, overlap.height >= 8 { samples.append((overlap, color)) }
            }
        }
        guard let (footprint, color) = samples.max(by: {
            $0.0.width * $0.0.height < $1.0.width * $1.0.height
        }) else {
            throw ProbeError("the Browser menu did not overlap a painted guest region")
        }
        func witness(_ name: String, covered: Bool) async throws {
            try await MacOSWindowProbe.capture(
                pid: pid, to: report.appendingPathComponent(name),
                until: min(deadline, clock.now.advanced(by: .seconds(7))),
                desktop: true, expectedLabels: [], windowID: windowID,
                pixelWitness: { image, windowBounds in
                    try DisplayState().requireInputSession()
                    guard ownedWindowIDs(pid: pid) == [windowID],
                          focusedWindow(app, pid: pid).map({ CFEqual($0, window) }) == true,
                          windowBounds.contains(footprint) else { return false }
                    let visible = try browserFaviconColor(in: image, window: windowBounds,
                                                          tab: footprint, color: color)
                    return visible != covered
                })
        }
        try await witness("browser-canvas-overlay-visible.png", covered: true)
        try postBrowserKeys(app: app, pid: pid, window: window, windowID: windowID,
                            page: page, keys: [(CGKeyCode(kVK_Escape), nil)])
        let _: Bool = try await waitFor(until: min(deadline, clock.now.advanced(by: .seconds(5))),
                                        failure: "the Browser menu did not dismiss") {
            try unique(in: window, pid: pid, role: kAXMenuItemRole, label: "New Tab") == nil ? true : nil
        }
        try await witness("browser-canvas-overlay-hidden.png", covered: false)
    }

    private static func compositionTabBar(_ title: String, window: AXUIElement, pid: Int32) throws -> CGRect? {
        guard let tab = try unique(in: window, pid: pid, role: kAXRadioButtonRole, label: title),
              let bar = ownedElement(tab, kAXParentAttribute, pid: pid),
              attribute(bar, kAXRoleAttribute) as? String == kAXTabGroupRole else { return nil }
        return screenBounds(bar)
    }

    @available(macOS 14.0, *)
    private static func captureBrowserComposition(
        _ name: String, app: AXUIElement, pid: Int32, window: AXUIElement, windowID: CGWindowID,
        page: CGRect, points: [(CGPoint, Bool)], report: URL, until deadline: ContinuousClock.Instant
    ) async throws {
        try await MacOSWindowProbe.capture(
            pid: pid, to: report.appendingPathComponent(name), emitSummary: false,
            until: min(deadline, ContinuousClock().now.advanced(by: .seconds(7))),
            desktop: true, expectedLabels: [], windowID: windowID,
            pixelWitness: { image, windowBounds in
                try DisplayState().requireInputSession()
                guard focusedWindow(app, pid: pid).map({ CFEqual($0, window) }) == true,
                      ownedWindowIDs(pid: pid) == [windowID] else { return false }
                let palette = BrowserPanelPalette.initial.colors
                for (point, expected) in points {
                    let area = CGRect(x: point.x - 4, y: point.y - 4, width: 8, height: 8)
                    guard windowBounds.contains(area), page.contains(area) else {
                        throw ProbeError("the Browser composition sample was outside its original page or window")
                    }
                    let color = point.x < page.midX ? palette.left : palette.right
                    let dimmed = color.map { Int((Double($0) * 0.78).rounded()) }
                    let visible = try browserFaviconColor(in: image, window: windowBounds, tab: area, color: color)
                        || browserFaviconColor(in: image, window: windowBounds, tab: area, color: dimmed)
                    if visible != expected { return false }
                }
                return true
            }
        )
    }

    @available(macOS 14.0, *)
    private static func verifyBrowserCanvasAperture(
        app: AXUIElement, pid: Int32, window: AXUIElement, windowID: CGWindowID,
        page: CGRect, report: URL, until deadline: ContinuousClock.Instant
    ) async throws {
        let visible = CGPoint(x: page.minX + 0.22 * page.width, y: page.midY)
        let clipped = CGPoint(x: page.minX + 0.78 * page.width, y: page.midY)
        let clock = ContinuousClock()
        func divider() throws -> CGFloat? {
            guard let canvas = try compositionTabBar("Fixture Canvas", window: window, pid: pid),
                  let neighbor = try compositionTabBar("Aperture Neighbor", window: window, pid: pid),
                  abs(canvas.maxX - neighbor.minX) <= 3 else { return nil }
            return (canvas.maxX + neighbor.minX) / 2
        }
        let initial: CGFloat = try await waitFor(until: deadline, failure: "the seeded window did not mount two adjacent stacks") {
            guard let x = try divider(), x > page.maxX + 8 else { return nil }
            return x
        }
        func dragDivider(from: CGFloat, to: CGFloat) async throws {
            let system = AXUIElementCreateSystemWide()
            try boundMessaging(system)
            let previous = CGEvent(source: nil)?.location
            var x = from
            var held = false
            func post(_ kind: CGEventType) throws {
                try DisplayState().requireInputSession()
                let point = CGPoint(x: x, y: page.midY)
                var hit: AXUIElement?
                guard CGPreflightPostEventAccess(), NSWorkspace.shared.frontmostApplication?.processIdentifier == pid,
                      ownedWindowIDs(pid: pid) == [windowID],
                      focusedWindow(app, pid: pid).map({ CFEqual($0, window) }) == true,
                      screenBounds(window).map({ $0.contains(point) }) == true,
                      AXUIElementCopyElementAtPosition(system, Float(point.x), Float(point.y), &hit) == .success,
                      hit.map({ owns($0, pid: pid) }) == true,
                      CGWarpMouseCursorPosition(point) == .success,
                      let event = CGEvent(mouseEventSource: nil, mouseType: kind,
                                          mouseCursorPosition: point, mouseButton: .left) else {
                    throw ProbeError("the aperture divider drag left the owned Browser window")
                }
                event.flags = []
                event.post(tap: .cghidEventTap)
            }
            defer {
                if held { try? post(.leftMouseUp) }
                if let previous { _ = CGWarpMouseCursorPosition(previous) }
            }
            try post(.mouseMoved)
            try post(.leftMouseDown)
            held = true
            for step in 1...8 {
                x = from + (to - from) * CGFloat(step) / 8
                try post(.leftMouseDragged)
                try await clock.sleep(for: .milliseconds(35))
            }
            try post(.leftMouseUp)
            held = false
        }
        func witness(_ name: String, rightVisible: Bool) async throws {
            try await captureBrowserComposition(name, app: app, pid: pid, window: window, windowID: windowID,
                                                page: page, points: [(visible, true), (clipped, rightVisible)],
                                                report: report, until: deadline)
        }
        try await witness("browser-canvas-aperture-open.png", rightVisible: true)
        let narrowed = page.minX + 0.59 * page.width
        try await dragDivider(from: initial, to: narrowed)
        let actual: CGFloat = try await waitFor(until: deadline, failure: "the aperture did not narrow through the mounted Browser page") {
            guard let x = try divider(), visible.x + 12 < x, x < clipped.x - 12,
                  let surface = try unique(in: window, pid: pid, role: kAXGroupRole, label: "Browser page"),
                  let current = screenBounds(surface), abs(current.minX - page.minX) < 2,
                  abs(current.minY - page.minY) < 2 else { return nil }
            return x
        }
        try await witness("browser-canvas-aperture-narrow.png", rightVisible: false)
        try await dragDivider(from: actual, to: initial)
        let _: Bool = try await waitFor(until: deadline, failure: "the ancestor aperture or original Browser geometry did not return") {
            guard let x = try divider(), abs(x - initial) < 3,
                  let surface = try unique(in: window, pid: pid, role: kAXGroupRole, label: "Browser page"),
                  let current = screenBounds(surface), abs(current.minX - page.minX) < 2,
                  abs(current.minY - page.minY) < 2, abs(current.width - page.width) < 2,
                  abs(current.height - page.height) < 2 else { return nil }
            return true
        }
        try await witness("browser-canvas-aperture-restored.png", rightVisible: true)
    }

    @available(macOS 14.0, *)
    private static func verifyBrowserNestedOcclusion(
        app: AXUIElement, pid: Int32, window: AXUIElement, windowID: CGWindowID,
        page: CGRect, report: URL, until deadline: ContinuousClock.Instant
    ) async throws {
        guard let outer = try compositionTabBar("Outer Occluder", window: window, pid: pid),
              let inner = try compositionTabBar("Inner Occluder", window: window, pid: pid),
              let grip = try unique(in: window, pid: pid, role: kAXGroupRole, label: "Canvas node title bar"),
              let handle = screenBounds(grip), outer.minX + 12 < inner.minX, inner.maxX + 12 < outer.maxX,
              outer.minY + 12 < inner.minY,
              inner.minY + inner.width * (110.0 / 130.0) < outer.minY + outer.width * (180.0 / 245.0) else {
            throw ProbeError("the signed Browser fixture did not mount both nested Canvas occluders")
        }
        // The centers use the measured AX tab-bar width to scale the seeded
        // rectangles. Both inner and outer-only samples lie below node chrome.
        let y = inner.minY + inner.width * 0.67
        let intersection = CGPoint(x: inner.midX, y: y)
        let outerOnly = CGPoint(x: (outer.minX + inner.minX) / 2, y: y)
        let unobscured = CGPoint(x: page.maxX - 0.13 * page.width, y: y)
        guard unobscured.x > outer.maxX + 12, y < outer.minY + outer.width * (180.0 / 245.0) - 6,
              y < inner.minY + inner.width * (110.0 / 130.0) - 6,
              y > inner.maxY + 6 else {
            throw ProbeError("the two Canvas occluders could not be sampled independently of their chrome")
        }
        func witness(_ name: String, covered: Bool) async throws {
            try await captureBrowserComposition(
                name, app: app, pid: pid, window: window, windowID: windowID, page: page,
                points: [(outerOnly, !covered), (intersection, !covered), (unobscured, true)],
                report: report, until: deadline
            )
        }
        try await witness("browser-canvas-in-front.png", covered: false)
        let restore = try placeBrowserPointer(app: app, pid: pid, window: window, windowID: windowID, page: handle)
        defer { restore() }
        _ = try await postBrowserPointer(app: app, pid: pid, window: window, windowID: windowID,
                                         page: handle, click: true, wheel: false, physicalInput: true,
                                         mouseButton: .right, deadline: deadline)
        let command = try await desktopControl("Move to Back", role: kAXMenuItemRole, app: app, pid: pid, until: deadline)
        guard CFEqual(command.window, window) else {
            throw ProbeError("the Browser node's z-order action did not belong to the fixture window")
        }
        try press(command.element, until: deadline, name: "Move to Back")
        let _: Bool = try await waitFor(until: deadline, failure: "the Browser node menu did not close") {
            try unique(in: window, pid: pid, role: kAXMenuItemRole, label: "Move to Back") == nil ? true : nil
        }
        try await witness("browser-canvas-beneath-both-nodes.png", covered: true)
    }

    private static func browserFaviconColor(in image: CGImage, window: CGRect, tab: CGRect,
                                            color: [Int] = BrowserFaviconFixtureFormat.png.color) throws -> Bool {
        guard window.contains(tab), !tab.isEmpty, window.width > 0, window.height > 0,
              (8...2048).contains(image.width), (8...2048).contains(image.height) else {
            throw ProbeError("the favicon tab or its window had invalid pixel geometry")
        }
        let x = CGFloat(image.width) / window.width
        let y = CGFloat(image.height) / window.height
        let crop = CGRect(x: (tab.minX - window.minX) * x, y: (tab.minY - window.minY) * y,
                          width: tab.width * x, height: tab.height * y).integral
        guard let marker = image.cropping(to: crop), let space = CGColorSpace(name: CGColorSpace.sRGB),
              let canvas = CGContext(data: nil, width: marker.width, height: marker.height,
                                     bitsPerComponent: 8, bytesPerRow: marker.width * 4, space: space,
                                     bitmapInfo: CGBitmapInfo.byteOrder32Big.rawValue |
                                         CGImageAlphaInfo.premultipliedLast.rawValue),
              let data = canvas.data else {
            throw ProbeError("the favicon tab could not be read as a pixel crop")
        }
        canvas.draw(marker, in: CGRect(x: 0, y: 0, width: marker.width, height: marker.height))
        let bytes = data.assumingMemoryBound(to: UInt8.self)
        var matches = 0
        for offset in stride(from: 0, to: marker.width * marker.height * 4, by: 4) {
            if (0..<3).allSatisfy({ abs(Int(bytes[offset + $0]) - color[$0]) <= 8 }) &&
                Int(bytes[offset + 3]) >= 250 {
                matches += 1
            }
        }
        return matches >= 16
    }

    private static func decodedBrowserPngSwatches(_ path: URL, window: CGSize, page: CGRect) throws -> [[Int]] {
        guard let source = CGImageSourceCreateWithURL(path as CFURL, nil),
              CGImageSourceGetType(source) as String? == "public.png",
              let image = CGImageSourceCreateImageAtIndex(source, 0, nil),
              window.width > 0, window.height > 0,
              CGRect(origin: .zero, size: window).contains(page),
              let space = CGColorSpace(name: CGColorSpace.sRGB),
              let canvas = CGContext(data: nil, width: image.width, height: image.height,
                                     bitsPerComponent: 8, bytesPerRow: image.width * 4, space: space,
                                     bitmapInfo: CGBitmapInfo.byteOrder32Big.rawValue |
                                         CGImageAlphaInfo.premultipliedLast.rawValue),
              let data = canvas.data else {
            throw ProbeError("invalid Browser window PNG or swatch geometry")
        }
        canvas.draw(image, in: CGRect(x: 0, y: 0, width: image.width, height: image.height))
        let bytes = data.assumingMemoryBound(to: UInt8.self)
        let row = Int(page.midY / window.height * CGFloat(image.height))
        return [0.41, 0.50, 0.59].map { fraction in
            let x = page.minX + page.width * fraction
            let column = Int(x / window.width * CGFloat(image.width))
            let offset = 4 * (row * image.width + column)
            return (0..<4).map { Int(bytes[offset + $0]) }
        }
    }

    private static func browserColors(in image: CGImage, window: CGRect, region: CGRect,
                                      palette: BrowserPanelPalette, dimmed: Bool = false) throws -> Bool {
        guard window.contains(region), (8...2048).contains(image.width), (8...2048).contains(image.height),
              let space = CGColorSpace(name: CGColorSpace.sRGB),
              let canvas = CGContext(data: nil, width: image.width, height: image.height,
                                     bitsPerComponent: 8, bytesPerRow: image.width * 4, space: space,
                                     bitmapInfo: CGBitmapInfo.byteOrder32Big.rawValue |
                                         CGImageAlphaInfo.premultipliedLast.rawValue),
              let data = canvas.data else {
            throw ProbeError("invalid owned window geometry or browser pixel buffer")
        }
        canvas.draw(image, in: CGRect(x: 0, y: 0, width: image.width, height: image.height))
        let bytes = data.assumingMemoryBound(to: UInt8.self)
        func matches(_ fractions: [CGFloat], _ color: [Int]) -> Bool {
            // Inactive Canvas nodes have a 22% black overlay over the page.
            let expected = dimmed ? color.map { Int((Double($0) * 0.78).rounded()) } : color
            var correct = 0
            for y in [0.42, 0.50, 0.58] {
                let row = Int((region.minY + region.height * y - window.minY) / window.height * CGFloat(image.height))
                for x in fractions {
                    let column = Int((region.minX + region.width * x - window.minX) / window.width * CGFloat(image.width))
                    let offset = 4 * (row * image.width + column)
                    if bytes[offset + 3] >= 250 &&
                        (0..<3).allSatisfy({ abs(Int(bytes[offset + $0]) - expected[$0]) <= 8 }) {
                        correct += 1
                    }
                }
            }
            return correct >= 7
        }
        return matches([0.20, 0.25, 0.30], palette.colors.left) &&
            matches([0.70, 0.75, 0.80], palette.colors.right)
    }

    private static func editorWheelTarget(in window: AXUIElement, pid: Int32) throws -> CGRect? {
        guard let toggle = try unique(in: window, pid: pid, role: kAXButtonRole, label: "Files sidebar"),
              let bounds = screenBounds(toggle) else { return nil }
        // Click the Editor body below its header toggle.
        return bounds.offsetBy(dx: 0, dy: 2 * bounds.height)
    }

    private static func browserPeerBounds(in image: CGImage, window: CGRect) throws -> CGRect? {
        let request = VNRecognizeTextRequest()
        request.recognitionLevel = .accurate
        request.usesLanguageCorrection = false
        try VNImageRequestHandler(cgImage: image).perform([request])
        let text = request.results ?? []
        // The Canvas can elide the Surface title suffix at this zoom.
        let titles = text.filter {
            guard let label = $0.topCandidates(1).first?.string else { return false }
            return label.hasPrefix("Right Fixture ")
        }
        guard titles.count == 1, let box = titles.first?.boundingBox else { return nil }
        return CGRect(x: window.minX + box.minX * window.width, y: window.minY + (1 - box.maxY) * window.height,
                      width: box.width * window.width, height: box.height * window.height)
    }
}
