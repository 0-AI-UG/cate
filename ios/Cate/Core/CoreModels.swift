// The core's state and results, mirrored from `src/shells/mobile/contract.ts`.

import SwiftUI

struct CoreState: Decodable, Equatable {
    /// This client's id, as browser sessions name it.
    var clientId = ""
    /// The computers this phone is connected with.
    var machines: [Computer] = []
    /// The workspaces of every computer, open or not.
    var workspaces: [WorkspaceState] = []
    /// A workspace that must be trusted before it runs anything; nil when
    /// nothing asks.
    var trustPrompt: TrustPrompt?
    /// Where a tapped web link opens on this device: `ask`, `cate` or
    /// `external`.
    var linkOpenTarget = "ask"
    /// A tapped web link waiting for where it opens; nil when nothing asks.
    var linkPrompt: LinkPrompt?
    /// A panel another one opens, waiting for its spot; nil when nothing asks.
    var spotRequest: SpotRequest?
    /// The threads of every connected workspace that match `search`.
    var threads: [AgentThread] = []
    /// One warning for every agent that reports no status; nil when none.
    var unreportedAgents: UnreportedAgents?
    var search = SearchState()
    /// The active theme; nil only before the core's first state.
    var theme: CoreTheme?
    /// The context modes a panel can take, in menu order, with their names.
    var contextModes: [ContextMode] = []
}

/// A context mode and its name (`MobileContextMode`).
struct ContextMode: Decodable, Equatable {
    let mode: String
    let label: String
}

/// Agents whose status does not reach Cate, across connected workspaces
/// (`MobileUnreportedAgents`): the home shows one warning for all.
struct UnreportedAgents: Decodable, Equatable {
    let count: Int
    /// The first workspace with one: where to fix it.
    let workspaceId: String
}

/// A thread (`MobileThread`): a panel that waits on the person, an agent
/// whose turn is over or that asks something, or a command that finished.
struct AgentThread: Decodable, Equatable, Hashable, Identifiable {
    /// Unique across workspaces, stable while the panel lives.
    let key: String
    let workspaceId: String
    let workspaceName: String
    let machineName: String
    let panelId: String
    let panelType: String
    /// The panel's title, else its agent's session title.
    let title: String
    /// Nil for a terminal whose command finished.
    let agentId: String?
    let agentName: String?
    /// The label of the checkout its panel is in; nil for none.
    let worktree: String?
    /// What the agent asked for while it waits on the person.
    let attention: String?
    /// When its agent's phase last changed, epoch ms; nil for a command.
    let since: Double?
    let changedLines: ChangedLines?
    var id: String { key }
}

/// Lines an agent changed (`ChangedLines`).
struct ChangedLines: Decodable, Equatable, Hashable {
    let additions: Int
    let deletions: Int
}

/// The home's search (`MobileSearch`), matched in the core.
struct SearchState: Decodable, Equatable {
    /// The query, trimmed; empty matches everything.
    var query = ""
    /// The workspaces whose name matches, in their order.
    var workspaceIds: [String] = []
}

/// The active theme (`MobileTheme`). Every color is `#rrggbbaa`; views read
/// it through `Palette` (Theme.swift).
struct CoreTheme: Codable, Equatable {
    let id: String
    let name: String
    /// `dark` or `light`.
    let appearance: String
    /// The app color tokens by name: `surface-0`, `canvas-bg`,
    /// `text-primary`, `focus-blue`, ...
    let colors: [String: String]
    /// The terminal palette: `background`, `foreground`, `cursor`,
    /// `selectionBackground`.
    let terminal: [String: String]
    /// The terminal's 16 ANSI colors in order; empty when the theme has none.
    let ansi: [String]
}

/// A computer this phone is connected with (`MobileMachine`).
struct Computer: Decodable, Equatable, Identifiable {
    let id: String
    let name: String
    let connection: Connection
    /// Keep-awake there; nil while not connected.
    let power: PowerState?
    /// This phone's pushes from it; nil until registered.
    let push: PushStatus?
}

/// The folders in a folder of a computer (`machines.folders`).
struct FolderListing: Decodable {
    /// Absolute.
    let path: String
    let dirs: [String]
}

/// What to ask before removing a workspace or forgetting a computer, worded by
/// the core as every client words it.
struct WorkspaceWarning: Decodable, Equatable {
    let message: String
    let detail: String
}

/// Where a tapped web link opens (`linkPrompt`).
struct LinkPrompt: Decodable, Equatable {
    let url: String
}

/// A new panel that asks for its spot (`MobileSpotRequest`).
struct SpotRequest: Decodable, Hashable, Identifiable {
    let id: String
    let workspaceId: String
    let canvasPanelId: String
    let panelType: String
    let label: String
    let icon: String
    /// The panel opening it, which it goes beside.
    let sourcePanelId: String?
}

/// A trust question (`trustPrompt`).
struct TrustPrompt: Decodable, Equatable {
    let workspaceId: String
    /// What the question names: the workspace's folder or name.
    let label: String
}

/// A workspace as the core pushes it (`MobileWorkspace`).
struct WorkspaceState: Decodable, Equatable {
    let id: String
    /// The id of its computer.
    let machine: String
    let name: String
    /// Its folder there.
    let root: String
    /// Open on its computer, on this phone or anywhere.
    let open: Bool
    /// `closed` while it is not open on this phone.
    let connection: Connection
    let panels: [Panel]?
    let worktrees: [Worktree]
    let relations: [Relation]
    let agents: [Agent]
    let others: [OtherClient]
}

/// A workspace. Each part is observed on its own, and changes only
/// when the core's push changed it: an agent's status redraws the views
/// that show agents, not every view of the workspace.
@MainActor
@Observable
final class Workspace: Identifiable {
    let id: String
    /// The id of its computer.
    let machine: String
    private(set) var name: String
    /// Its folder on the computer.
    let root: String
    /// Open on its computer, on this phone or anywhere.
    private(set) var open: Bool
    private(set) var connection: Connection
    /// Nil until the document arrives from the runtime.
    private(set) var panels: [Panel]?
    /// Its ready checkouts, the main one first; empty unless two or more.
    private(set) var worktrees: [Worktree]
    /// Empty while not connected.
    private(set) var relations: [Relation]
    /// Empty while not connected.
    private(set) var agents: [Agent]
    /// The other clients in the workspace; empty while not connected.
    private(set) var others: [OtherClient]

    init(_ state: WorkspaceState) {
        id = state.id
        machine = state.machine
        name = state.name
        root = state.root
        open = state.open
        connection = state.connection
        panels = state.panels
        worktrees = state.worktrees
        relations = state.relations
        agents = state.agents
        others = state.others
    }

    /// Takes the parts that changed.
    func update(_ state: WorkspaceState) {
        if name != state.name { name = state.name }
        if open != state.open { open = state.open }
        if connection != state.connection { connection = state.connection }
        if panels != state.panels { panels = state.panels }
        if worktrees != state.worktrees { worktrees = state.worktrees }
        if relations != state.relations { relations = state.relations }
        if agents != state.agents { agents = state.agents }
        if others != state.others { others = state.others }
    }
}

/// The computers and workspaces as the app remembers them between launches:
/// listed at once while the core starts.
struct RememberedList: Codable, Equatable {
    struct Machine: Codable, Equatable {
        let id: String
        let name: String
    }
    struct Item: Codable, Equatable {
        let id: String
        let machine: String
        let name: String
        let root: String
    }
    var machines: [Machine] = []
    var workspaces: [Item] = []

    init() {}

    init(_ state: CoreState) {
        machines = state.machines.map { Machine(id: $0.id, name: $0.name) }
        workspaces = state.workspaces.map { Item(id: $0.id, machine: $0.machine, name: $0.name, root: $0.root) }
    }

    private func connection(_ kind: Connection.Kind, _ text: String) -> Connection {
        Connection(kind: kind, title: text, text: text, actions: [], updating: false, usable: false)
    }

    var computers: [Computer] {
        machines.map { Computer(id: $0.id, name: $0.name, connection: connection(.connecting, "Connecting"), power: nil, push: nil) }
    }

    var workspaceStates: [WorkspaceState] {
        workspaces.map {
            WorkspaceState(
                id: $0.id, machine: $0.machine, name: $0.name, root: $0.root, open: false, connection: connection(.closed, "Not open"),
                panels: nil, worktrees: [], relations: [], agents: [], others: []
            )
        }
    }
}

/// Another client in a workspace (`MobileOtherClient`).
struct OtherClient: Decodable, Equatable, Hashable, Identifiable {
    let clientId: String
    let name: String
    let attentive: Bool
    var id: String { clientId }

    /// The device name's initials, for its avatar.
    var initials: String {
        let words = name.split(whereSeparator: { $0 == " " || $0 == "-" || $0 == "'" || $0 == "’" })
        let letters = words.prefix(2).compactMap { $0.first.map { String($0).uppercased() } }.joined()
        return letters.isEmpty ? "?" : letters
    }
}

/// An agent a panel hosts (`MobileAgent`).
struct Agent: Decodable, Equatable {
    let panelId: String
    let title: String
    let agentName: String?
    /// The agent whose logo marks its panel (a CLI standing in for its
    /// terminal); nil shows the panel's own icon.
    let logo: String?
    /// What the agent means for the person, as the core decides it:
    /// `running`, `attention` (its turn is over), `blocked` (a permission or
    /// a question), `unknown` (no hooks report) or `finished`; nil while
    /// none was observed.
    let phase: String?
    let present: Bool
    /// What the agent asked for while it waits on the person.
    let attention: String?
    /// The checkout it works in; nil for the workspace root.
    let checkout: String?
    /// Lines it changed from this panel; nil while there are none.
    let changedLines: ChangedLines?
    /// Why its status does not reach Cate; nil when its hooks work.
    let hooks: AgentHooks?

    /// Blocked on the person: a permission or a question.
    var needsYou: Bool { phase == "blocked" }
    var working: Bool { phase == "running" }
    /// Its turn is over or it is blocked: waiting on the person.
    var waiting: Bool { phase == "attention" || phase == "blocked" }
    var name: String { agentName ?? "Agent" }
}

/// Why an agent's status does not reach Cate (`MobileAgent.hooks`).
struct AgentHooks: Decodable, Equatable, Hashable {
    /// `off`, `outside` or `unconfirmed`.
    let issue: String
    /// The status line's short label: `Hooks off`, `Hooks need approval`.
    let label: String
    /// What it means, in a sentence.
    let text: String
}

/// The runtime's `power` state.
struct PowerState: Decodable, Equatable, Hashable {
    let requested: Bool
    /// Epoch ms when the request lapses; nil while unlimited or off.
    let endsAt: Double?
    let busy: Bool
    let holding: Bool
}

/// The runtime's `push` status for this phone.
struct PushStatus: Decodable, Equatable, Hashable {
    let registered: Bool
    /// `cateConnectOff`, `serviceUnavailable` or nil.
    let blocked: String?
    /// The last push to this phone did not get through.
    let failing: Bool?
}

struct Connection: Decodable, Equatable, Hashable {
    enum Kind: String, Decodable {
        case connecting, connected, offline, incompatible, stopped, refused, closed
    }
    /// What the app offers for the state, main action first.
    enum Action: String, Decodable {
        case updateRuntime, retry, pair
    }
    let kind: Kind
    /// A short heading; empty when connected.
    let title: String
    let text: String
    let actions: [Action]
    /// Its computer is being updated to this app's version.
    let updating: Bool
    /// The shared core decides availability, including runtime updates.
    let usable: Bool
}

struct Panel: Decodable, Equatable, Identifiable, Hashable {
    let id: String
    let type: String
    let typeLabel: String
    /// The panel type's icon name.
    let icon: String
    let title: String
    /// The canvas the panel sits on; nil for a panel in a window dock.
    let onCanvas: String?
    /// Canvas panels: the canvas they show.
    let canvas: CanvasModel?
    let relatable: Bool
    /// It takes prompts (a terminal): what flows to it goes with them as
    /// context.
    let execution: Bool
    /// `auto`, `once`, `always` or `off`: when its prompts take the context
    /// that flows to it.
    let contextMode: String
    /// `contextMode` as every client names it: Auto, Next, Always, Off.
    let contextModeLabel: String
    /// The panels, notes and skills whose context flows to it, through areas too.
    let connected: [Connected]
    /// What it shows, in a few words: a terminal's directory, an editor's
    /// file, a browser's URL.
    let detail: String?
    /// The checkout it belongs to (one of its workspace's `worktrees`).
    let worktreeId: String?
    /// It can be moved to another checkout (`panel.setWorktree`).
    let switchesWorktree: Bool

}

/// A checkout of the workspace's repository (`MobileWorktree`).
struct Worktree: Decodable, Equatable, Hashable, Identifiable {
    let id: String
    /// Its label, else its folder's name; the main checkout is `main`.
    let label: String
    /// Its color in the active theme, `#rrggbbaa`; nil when it names
    /// nothing in the theme.
    let color: String?
    let isPrimary: Bool

    /// `color` as a color: the outline of its panels' tiles.
    var tint: Color? { color.flatMap(Color.init(hex:)) }
}

/// Where a relation can start or end (`RelationEnd`): a panel, a note, a
/// skill, or the `in` or `out` port of an area.
struct RelationEnd: Decodable, Equatable, Hashable {
    let kind: String
    let id: String
    let port: String?

    static func panel(_ id: String) -> RelationEnd { RelationEnd(kind: "panel", id: id, port: nil) }
    static func note(_ id: String) -> RelationEnd { RelationEnd(kind: "note", id: id, port: nil) }
    static func skill(_ id: String) -> RelationEnd { RelationEnd(kind: "skill", id: id, port: nil) }
    static func area(_ id: String, port: String) -> RelationEnd { RelationEnd(kind: "area", id: id, port: port) }

    /// As the core takes it.
    var params: [String: Any] {
        var out: [String: Any] = ["kind": kind, "id": id]
        if let port { out["port"] = port }
        return out
    }
}

/// Something whose context flows to a panel (`MobileConnected`).
struct Connected: Decodable, Equatable, Hashable, Identifiable {
    let end: RelationEnd
    /// The panel's title, the note's first line, or the skill's name.
    let title: String
    /// It has a line of its own to the panel, which can disconnect it.
    let direct: Bool
    /// Its line brings a list's other skills too: disconnecting drops them all.
    let shared: Bool

    /// A list of skills is one end with several titles.
    var id: [AnyHashable] { [end, title] }
}

/// A relation (`MobileRelation`).
struct Relation: Decodable, Equatable, Hashable, Identifiable {
    let id: String
    let curve: RelationCurve?
}

/// A relation's curve (`MobileRelationCurve`), exactly as the desktop draws
/// it, in canvas units: from `start` through cubic segments, its chip at
/// `midpoint`, its direction by `arrow`.
struct RelationCurve: Decodable, Equatable, Hashable {
    let canvasId: String
    /// The node, note, skill or area it starts and ends at.
    let fromId: String
    let toId: String
    let start: CanvasPoint
    let segments: [Segment]
    let midpoint: CanvasPoint
    /// The arrowhead at the end, where its context goes: tip, then the back
    /// corners.
    let arrow: [CanvasPoint]

    struct Segment: Decodable, Equatable, Hashable {
        let c1: CanvasPoint
        let c2: CanvasPoint
        let end: CanvasPoint
    }
}

/// A point in canvas units, as the core sends it (`{x, y}`).
struct CanvasPoint: Decodable, Equatable, Hashable {
    let x: CGFloat
    let y: CGFloat

    var point: CGPoint { CGPoint(x: x, y: y) }
}


/// A panel type people can pick (`MobilePanelChoice`).
struct PanelChoice: Decodable, Identifiable, Hashable {
    let type: String
    let label: String
    let icon: String
    /// It can be placed on a canvas.
    let canvas: Bool
    var id: String { type }
}

/// Where a new panel goes (`MobilePlacement`): on the canvas a canvas panel
/// shows, at the `spot` the person picked, else centred near `point` (canvas
/// coordinates), else where there is room. No placement is the dock.
struct Placement: Hashable {
    let canvasPanelId: String
    var point: CGPoint?
    /// A spot from the core's plan (`canvas.plan`), handed back as it came.
    var spot: Spot?
    /// The person took the area suggested around the spot.
    var takeArea = false

    var params: [String: Any] {
        var params: [String: Any] = ["canvasPanelId": canvasPanelId]
        if let point { params["point"] = ["x": point.x, "y": point.y] }
        if let spot, let data = try? JSONEncoder().encode(spot), let object = try? JSONSerialization.jsonObject(with: data) { params["spot"] = object }
        if takeArea { params["takeArea"] = true }
        return params
    }
}

/// A spot something new can take (`MobileSpot`).
struct Spot: Codable, Hashable {
    let rect: CanvasRect
    /// How full areas grow to hold it.
    var grows: AreaGrowth?
    /// The area suggested around it.
    var area: CanvasRect?
}

/// The areas that grow for a spot, from the inside out (`RegionGrowth`).
struct AreaGrowth: Codable, Hashable {
    struct Region: Codable, Hashable {
        struct Point: Codable, Hashable { let x: Double; let y: Double }
        struct Size: Codable, Hashable { let width: Double; let height: Double }
        let origin: Point
        let size: Size
        var rect: CGRect { CGRect(x: origin.x, y: origin.y, width: size.width, height: size.height) }
    }
    struct Grown: Codable, Hashable { let region: Region; let to: Region }
    let region: Region
    let to: Region
    var around: [Grown]?

    var grown: [CGRect] { [to.rect] + (around ?? []).map(\.to.rect) }
}

/// How something new gets its spot (`MobilePlacementPlan`): straight to
/// `place`, or a pick among `pick`, best first.
struct PlacementPlan: Decodable {
    let place: Spot?
    let pick: [Spot]?
}

/// A file or folder on the runtime's machine (`MobileFileEntry`).
struct FileEntry: Decodable, Identifiable, Hashable {
    let name: String
    let path: String
    let isDirectory: Bool
    var id: String { path }
}

/// The answer to a panel op (`MobileOpResult`); `result` is the op's own.
struct OpReply<Result: Decodable>: Decodable {
    let ok: Bool
    let result: Result?
    let message: String?
    /// The rpc error code, `dirty` for an op that would lose unsaved work.
    let code: String?
}

extension OpReply: Sendable where Result: Sendable {}

/// Any JSON value, for op results the app ignores.
struct AnyJSON: Decodable, Sendable {
    init(from decoder: Decoder) throws {}
}

/// The answer to an agent action (`MobileActionResult`).
struct ActionResult: Decodable {
    let ok: Bool
    let message: String?
}

/// `agents.start`'s answer.
struct StartedAgent: Decodable {
    let ok: Bool
    let panelId: String?
    let message: String?
}

/// A queued or failed prompt taken back (`agents.withdraw`).
struct QueuedPrompt: Decodable {
    let prompt: String
    let attachments: [String]
}

/// A prompt on its way that a chat shows on its own (`MobileOutgoingPrompt`):
/// queued, or failed with why.
struct OutgoingPrompt: Decodable, Hashable, Sendable, Identifiable {
    let id: String
    let text: String
    let message: String?
    /// The agent is interrupted for it: it is about to go.
    var now: Bool? = nil
}

/// What an edit tool changed in one file (`AgentFileEdit`): its lines, each
/// after `+`, `-` or a space, `@@` before another place; `cut`: only the start.
struct FileEdit: Codable, Hashable, Sendable {
    let path: String
    let additions: Int
    let deletions: Int
    let diff: String
    var cut: Bool? = nil
}

/// A tool call an agent completed, as its hooks reported it.
struct AgentStep: Codable, Hashable, Sendable {
    /// The CLI's id for the call.
    var id: String? = nil
    /// The tool's name as the CLI calls it.
    let tool: String
    /// What it worked on (a command, a path), one line.
    let subject: String?
    /// The file it made or looked at, for `agents.preview`.
    var file: String? = nil
    let at: String
    /// `running`, `done`, `failed` or `stopped`; nil for a kept chat's step
    /// that ran when it was last seen.
    var state: String? = nil
    /// The turn does not wait for it.
    var background: Bool? = nil
    /// What it is for, in the agent's words.
    var description: String? = nil
    /// All of it when `subject` is only its start: a whole command.
    var detail: String? = nil
    /// The end of what came of it.
    var output: String? = nil
    /// What an edit tool changed, by file.
    var edits: [FileEdit]? = nil
    var endedAt: String? = nil

    var running: Bool { state == "running" }
}

/// An agent the chat's agent started; its own chat opens by its id.
struct Subagent: Codable, Hashable, Identifiable, Sendable {
    let id: String
    let title: String
    let kind: String?
    /// Nil for a kept chat's agent that worked when it was last seen.
    var finished: Bool?
    /// The tool it runs now, on one line.
    var doing: String? = nil
}

/// A file's preview (`agents.preview`): an image whole, the start of a text.
struct ChatFileData: Decodable, Sendable {
    let type: String
    let data: String
}

/// A chat's item as the core lays it out (`MobileChatItem`): the person's
/// prompt (`sent` false while the conversation does not show it yet), the
/// agent's reply, or the steps it took (a ghost for steps from before the
/// runtime kept them). Ids stay while the chat grows.
struct ChatItemData: Codable, Hashable, Sendable {
    let kind: String
    let id: String
    let text: String?
    let sent: Bool?
    let steps: [AgentStep]?
    let ghost: Bool?
    var createdAt: String? = nil
    /// Files it carries, for `agents.preview`.
    var files: [String]? = nil
    var subagents: [Subagent]? = nil
}

/// The turn in progress: `starting`, `sending` or `working`.
struct ChatTurn: Decodable, Hashable, Sendable {
    let state: String
}

/// What happens in the chat at this moment (`MobileChatNow`), the same for
/// every CLI: `starting`, `sending`, `thinking`, `tool`, `compacting`,
/// `background`, `asking`, `failed` or `interrupted`.
struct ChatNow: Decodable, Hashable, Sendable {
    let kind: String
    let text: String
    /// Since when a tool or the background work runs (ISO).
    var since: String? = nil

    /// Something works; else it waits for the person, or says how it ended.
    var busy: Bool { !["asking", "failed", "interrupted"].contains(kind) }
}

/// What an agent asks, to answer in the chat (`agents.answer`).
struct ChatAsk: Decodable, Hashable, Sendable {
    struct Option: Decodable, Hashable, Sendable {
        let label: String
        var description: String? = nil
    }
    struct Question: Decodable, Hashable, Sendable {
        let question: String
        var header: String? = nil
        /// None when it is answered in the person's own words.
        let options: [Option]
        /// Several options may be picked.
        var multiple: Bool? = nil
        /// The person's own words are an answer too.
        var own: Bool? = nil
    }
    enum Content: Hashable, Sendable {
        /// The whole command, or the tool and what it works on.
        case permission(request: String, detail: String?)
        /// Markdown.
        case plan(String)
        case questions([Question], detail: String?)
    }

    let id: String
    let content: Content
    /// All that is allowed from now on by allowing it always; nil when it
    /// cannot be.
    var always: String? = nil
}

extension ChatAsk {
    private enum Key: String, CodingKey { case id, kind, request, detail, always, plan, questions }

    init(from decoder: Decoder) throws {
        let values = try decoder.container(keyedBy: Key.self)
        let detail = try values.decodeIfPresent(String.self, forKey: .detail)
        id = try values.decode(String.self, forKey: .id)
        always = try values.decodeIfPresent(String.self, forKey: .always)
        switch try values.decode(String.self, forKey: .kind) {
        case "permission": content = .permission(request: try values.decode(String.self, forKey: .request), detail: detail)
        case "plan": content = .plan(try values.decode(String.self, forKey: .plan))
        case "questions": content = .questions(try values.decode([Question].self, forKey: .questions), detail: detail)
        case let kind: throw DecodingError.dataCorruptedError(forKey: .kind, in: values, debugDescription: "No ask \(kind)")
        }
    }
}

/// The person's answer to a `ChatAsk` (`AgentAnswer`).
enum ChatAnswer: Hashable, Sendable {
    case allow(always: Bool)
    case deny
    case revise(String)
    case answers([[String]])

    var params: [String: Any] {
        switch self {
        case let .allow(always): always ? ["kind": "allow", "always": true] : ["kind": "allow"]
        case .deny: ["kind": "deny"]
        case let .revise(text): ["kind": "revise", "text": text]
        case let .answers(answers): ["kind": "answers", "answers": answers]
        }
    }
}

/// What changed in a followed agent chat (`agents.watch`'s `chat` event):
/// its state, and its items from index `from` on.
struct ChatEvent: Decodable, Sendable {
    let kind: String
    let generation: Int
    let from: Int
    /// Items are the latest only: there are earlier ones (`agents.more`).
    let earlier: Bool
    /// The conversation was read.
    let loaded: Bool
    /// Nil while the panel hosts no agent.
    let status: String?
    let canReceivePrompt: Bool
    /// Prompts the runtime sends in order once the agent can take one.
    let queued: [OutgoingPrompt]
    /// Typed and not taken: may still be in the terminal's input; they hold
    /// the queue.
    let failed: [OutgoingPrompt]
    /// Nil between turns.
    let turn: ChatTurn?
    var now: ChatNow? = nil
    /// Nil when it asks nothing, or something only its terminal can answer.
    var ask: ChatAsk? = nil
    let items: [ChatItemData]
}

/// A file a search found (`files.search`).
struct FileMatch: Decodable, Hashable, Identifiable {
    let name: String
    let path: String
    let relativePath: String
    let isDirectory: Bool
    var id: String { path }
}

/// A stored attachment (`agents.attach`).
struct AttachResult: Decodable {
    let ok: Bool
    let path: String?
    let message: String?
}

/// An agent CLI a new agent can run (`MobileAgentChoice`).
struct AgentChoice: Decodable, Hashable, Identifiable {
    let agentId: String
    let displayName: String
    /// Its Cate hooks are on in the workspace.
    let ready: Bool
    var id: String { agentId }
}

/// A notification from a connected workspace (`MobileNotification`).
struct CoreNotification: Decodable {
    let id: String
    let workspaceId: String
    let panelId: String?
    let kind: String
    let title: String
    let body: String
    let askId: String?
}

struct AddFolderResult: Decodable {
    let ok: Bool
    let workspaceId: String?
    let message: String?
    var overlap: Overlap?

    /// The open workspace the folder overlaps: stop it, or open it instead
    /// when the folder lies inside it.
    struct Overlap: Decodable {
        let workspaceId: String
        let name: String
        let inside: Bool
        let message: String
        let detail: String
    }
}

/// The device whose size a PTY has (`TerminalHolder`).
struct TerminalHolder: Equatable {
    let name: String
    let isPhone: Bool
}

/// What a terminal view is told (`MobileTerminalEvent`).
enum TerminalEvent {
    /// The PTY's grid, which the view draws: before the screen and on every
    /// change.
    case size(cols: Int, rows: Int)
    /// The device whose size the PTY has while it is not this view's, or nil.
    case held(by: TerminalHolder?)
    /// Whether the screen is laid out as it stays: before, nothing of it shows.
    case settled(Bool)
    /// Clear the screen; the serialized screen follows as output.
    case reset
    /// Bytes for the terminal; UTF-8 may split between chunks.
    case output(Data)
    /// The panel's PTY state, with the text to show when it is not running.
    case state(status: String, text: String?)
}

/// What a view the app opened is told besides its snapshot
/// (`MobileViewEvent`).
enum ViewEvent {
    case load(tabId: String, url: String)
    case text(String, version: Int)
    case change(from: Int, to: Int, delta: [TextDelta])
    case error(String)

    private struct Envelope: Decodable {
        let kind: String
        let tabId: String?
        let url: String?
        let text: String?
        let version: Int?
        let from: Int?
        let to: Int?
        let delta: [TextDelta]?
        let message: String?
    }

    /// Nil for a snapshot, which the view decodes into its own type.
    static func decode(_ data: Data) -> ViewEvent? {
        guard let event = try? JSONDecoder().decode(Envelope.self, from: data) else { return nil }
        switch event.kind {
        case "load": return .load(tabId: event.tabId ?? "", url: event.url ?? "")
        case "text": return .text(event.text ?? "", version: event.version ?? 0)
        case "change":
            guard let from = event.from, let to = event.to, let delta = event.delta else { return nil }
            return .change(from: from, to: to, delta: delta)
        case "error": return .error(event.message ?? "")
        default: return nil
        }
    }
}

/// One step of a text change (`MobileTextDelta`), in UTF-16 units.
enum TextDelta: Decodable, Equatable {
    case retain(Int)
    case insert(String)
    case delete(Int)

    private enum Keys: String, CodingKey { case retain, insert, delete }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: Keys.self)
        if let text = try container.decodeIfPresent(String.self, forKey: .insert) {
            self = .insert(text)
        } else if let count = try container.decodeIfPresent(Int.self, forKey: .retain) {
            self = .retain(count)
        } else {
            self = .delete(try container.decode(Int.self, forKey: .delete))
        }
    }

    /// The steps stay within a text of `length` units.
    static func fits(_ delta: [TextDelta], length: Int) -> Bool {
        var index = 0
        var length = length
        for step in delta {
            switch step {
            case .retain(let count): index += count
            case .insert(let inserted):
                let added = (inserted as NSString).length
                index += added
                length += added
            case .delete(let count): length -= count
            }
            if index > length { return false }
        }
        return true
    }

    /// `text` after the steps; nil when they do not fit it.
    static func apply(_ delta: [TextDelta], to text: String) -> String? {
        let out = NSMutableString(string: text)
        var index = 0
        for step in delta {
            switch step {
            case .retain(let count):
                index += count
                if index > out.length { return nil }
            case .insert(let inserted):
                out.insert(inserted, at: index)
                index += (inserted as NSString).length
            case .delete(let count):
                if index + count > out.length { return nil }
                out.deleteCharacters(in: NSRange(location: index, length: count))
            }
        }
        return out as String
    }
}

/// A buffer's whole text (`buffer.text`).
struct BufferText: Decodable {
    let text: String
    let version: Int
}

struct SnapshotEvent<Snapshot: Decodable>: Decodable {
    let kind: String
    let snapshot: Snapshot
}

