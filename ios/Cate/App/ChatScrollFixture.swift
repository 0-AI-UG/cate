#if DEBUG
import SwiftUI

/// Simulator-only fixture using the production conversation and row views.
/// Launch with --chat-scroll-fixture; no runtime or paired workspace needed.
struct ChatScrollFixture: View {
    @State private var conversation = AgentConversation(panelId: "scroll-fixture")
    @State private var start = 30
    @State private var chunk = 0
    @State private var input = ChatInput()
    @State private var attachments = ComposerAttachments()

    static let asks: [(String, ChatAsk)] = [
        ("Ask permission", ChatAsk(id: "p", content: .permission(request: "git push --force origin main && rm -rf build dist node_modules/.cache && npm ci && npm run build", detail: nil), always: "Commands that start with git push, in this project")),
        ("Ask plan", ChatAsk(id: "l", content: .plan("# Paint the hall\n\n1. Wash the walls\n2. Paint them **blue**\n\n```sh\nnpm run paint\n```"), always: "Edits to files, until this session ends")),
        ("Ask questions", ChatAsk(id: "q", content: .questions([
            .init(question: "Which color?", header: "Color", options: [.init(label: "Red", description: "Warm"), .init(label: "Blue", description: "Cold and calm")], own: true),
            .init(question: "Which rooms?", options: [.init(label: "Hall"), .init(label: "Bath")], multiple: true),
        ], detail: nil))),
    ]

    var body: some View {
        NavigationStack {
            AgentChatScrollFixtureList(conversation: conversation, input: input, attachments: attachments)
                .navigationTitle("Chat scroll fixture")
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    if ProcessInfo.processInfo.arguments.contains("--chat-ask-fixture") {
                        ForEach(Self.asks, id: \.0) { name, ask in Button(name) { conversation.showFixtureAsk(ask) } }
                    } else {
                        Button("Stream burst") {
                            Task {
                                try? await Task.sleep(for: .seconds(1))
                                for _ in 0..<5 {
                                    try? await Task.sleep(for: .milliseconds(200))
                                    chunk += 1
                                    conversation.appendFixtureReply(chunk: chunk)
                                }
                            }
                        }
                        Button("Append reply") {
                            chunk += 1
                            conversation.appendFixtureReply(chunk: chunk)
                        }
                    }
                }
                .safeAreaInset(edge: .bottom) {
                    VStack(spacing: 0) {
                        Text(ChatScrollProbe.shared.report)
                            .accessibilityIdentifier("scroll-position-result")
                            .font(.caption.monospaced())
                            .lineLimit(2)
                            .frame(maxWidth: .infinity, minHeight: 52, maxHeight: 52)
                        TextField("Mock reply", text: Bindable(input).text)
                            .textFieldStyle(.roundedBorder).padding(.horizontal)
                    }
                    .padding(.vertical, 8)
                    .glassEffect(.regular, in: .rect(cornerRadius: 28))
                    .padding(.horizontal, 12)
                }
                .task {
                    conversation.loadFixturePage = {
                        ChatScrollProbe.shared.capture()
                        Task {
                            try? await Task.sleep(for: .milliseconds(300))
                            start = max(0, start - 10)
                            conversation.showFixturePage(start: start)
                        }
                    }
                    // Exercise history arriving after the initially empty view.
                    try? await Task.sleep(for: .milliseconds(400))
                    conversation.showFixturePage(start: start)
                    if ProcessInfo.processInfo.arguments.contains("--chat-perf") { await ChatPerfProbe().run(conversation) }
                }
        }
    }
}

/// Scrolls the fixture through a whole chat and streams a reply, counting
/// frames that came late. Launch with --chat-scroll-fixture --chat-perf.
@MainActor
final class ChatPerfProbe: NSObject {
    private var link: CADisplayLink?
    private var last: CFTimeInterval = 0
    private var frames = 0
    private var late: [Int] = []
    /// The main thread's own time per frame: a busy machine does not change it.
    private var work: [Double] = []
    private var worked = 0.0
    private var step: (() -> Void)?

    func run(_ conversation: AgentConversation) async {
        conversation.showFixturePage(start: 0)
        try? await Task.sleep(for: .seconds(4))
        guard let list = Self.list(in: UIApplication.shared.connectedScenes.compactMap { ($0 as? UIWindowScene)?.keyWindow }.first) else { print("CHAT_PERF no list"); return }
        let link = CADisplayLink(target: self, selector: #selector(tick))
        link.preferredFrameRateRange = CAFrameRateRange(minimum: 80, maximum: 120, preferred: 120)
        link.add(to: .main, forMode: .common)
        self.link = link
        for (name, by) in [("up", -25.0), ("down", 25.0), ("up again", -25.0)] {
            step = {
                let end = list.contentSize.height - list.bounds.height + list.contentInset.bottom
                list.contentOffset.y = min(end, max(-list.contentInset.top, list.contentOffset.y + by))
            }
            await measure("scroll \(name) height=\(Int(list.contentSize.height))", seconds: 5)
        }
        step = nil
        for chunk in 0..<16 {
            conversation.appendFixtureReply(chunk: chunk)
            if chunk == 0 { reset() }
            try? await Task.sleep(for: .milliseconds(250))
        }
        report("stream")
        link.invalidate()
    }

    private func reset() { frames = 0; late = []; work = []; last = 0 }
    private func measure(_ name: String, seconds: Double) async {
        reset()
        try? await Task.sleep(for: .seconds(seconds))
        report(name)
    }
    private func report(_ name: String) {
        print("CHAT_PERF \(name): frames=\(frames) late=\(late.count) worst=\(late.max() ?? 0)ms sum=\(late.reduce(0, +))ms work=\(Int(work.reduce(0, +)))ms over8ms=\(work.count { $0 > 8 }) worstWork=\(Int(work.max() ?? 0))ms")
    }

    @objc private func tick(_ link: CADisplayLink) {
        let now = Double(clock_gettime_nsec_np(CLOCK_THREAD_CPUTIME_ID)) / 1_000_000
        if last > 0 {
            work.append(now - worked)
            frames += 1
            let ms = (link.timestamp - last) * 1000
            // One frame, at whatever rate the display runs, and half another.
            if ms > 1_500 * (link.targetTimestamp - link.timestamp) { late.append(Int(ms)) }
        }
        last = link.timestamp
        worked = now
        step?()
    }

    private static func list(in view: UIView?) -> UICollectionView? {
        guard let view else { return nil }
        if let list = view as? UICollectionView { return list }
        return view.subviews.lazy.compactMap { Self.list(in: $0) }.first
    }
}

@MainActor
@Observable
final class ChatScrollProbe {
    static let shared = ChatScrollProbe()
    @ObservationIgnored var frames: [String: CGRect] = [:]
    @ObservationIgnored private var reference: (id: String, y: CGFloat)?
    var report = "10 messages · waiting for pagination"

    func capture() {
        reference = frames.filter { $0.value.maxY > 0 && $0.value.minY < 500 }
            .min { $0.value.minY < $1.value.minY }
            .map { (id: $0.key, y: $0.value.minY) }
        report = "Loading · tracking \(reference?.id ?? "none")"
    }

    func finish(count: Int) async {
        try? await Task.sleep(for: .seconds(1))
        guard let reference, let frame = frames[reference.id] else {
            report = "\(count) messages · FAIL: reference \(reference?.id ?? "none") left viewport"
            return
        }
        let delta = frame.minY - reference.y
        report = String(format: "%d messages · %@ · Δy %.1f pt", count, reference.id, delta)
        print("CHAT_SCROLL_FIXTURE: \(report)")
    }
}
#endif
