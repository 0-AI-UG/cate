// A canvas as the core sends it (`MobileCanvas`): its nodes, its areas and
// its notes (architecture 9.3). No UI framework, so a test can decode it on
// its own (`Tests/CanvasModelTests.swift`).

import CoreGraphics
import Foundation

struct CanvasModel: Decodable, Equatable, Hashable {
    struct Node: Decodable, Equatable, Hashable, Identifiable {
        struct Rect: Decodable, Equatable, Hashable {
            let x: Double
            let y: Double
            let width: Double
            let height: Double

            var rect: CGRect { CGRect(x: x, y: y, width: width, height: height) }
        }
        let id: String
        let rect: Rect
        /// The node's panels, in tree order.
        let panels: [String]
    }

    /// A titled region drawn behind the tiles (`MobileCanvasArea`); what is
    /// in it follows from where things sit.
    struct Area: Decodable, Equatable, Hashable, Identifiable {
        let id: String
        let title: String
        let rect: CanvasRect
        /// Its color in the active theme, `#rrggbbaa` (its worktree's while
        /// bound); nil draws the plain outline.
        let color: String?
        /// Its own palette key; nil for none.
        let colorKey: String?
        /// The worktree it is bound to.
        let worktreeId: String?
        /// The panels in it, which its header counts.
        let panels: [String]
    }

    /// A short text on the canvas (`MobileCanvasNote`).
    struct Note: Decodable, Equatable, Hashable, Identifiable {
        let id: String
        let text: String
        let rect: CanvasRect
        /// Its color in the active theme, `#rrggbbaa`; nil for the default.
        let color: String?
        let colorKey: String?
        /// Who wrote it, a person or an agent.
        let author: String?
        /// The panels it can be sent to.
        let sendTo: [String]
    }

    let id: String
    let nodes: [Node]
    /// Largest first, so a nested area draws over the one around it.
    let areas: [Area]
    let notes: [Note]

    private enum CodingKeys: String, CodingKey { case id, nodes, areas, notes }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        id = try container.decode(String.self, forKey: .id)
        nodes = try container.decode([Node].self, forKey: .nodes)
        // A core from before areas and notes sends neither.
        areas = try container.decodeIfPresent([Area].self, forKey: .areas) ?? []
        notes = try container.decodeIfPresent([Note].self, forKey: .notes) ?? []
    }
}

/// A rect in canvas coordinates (`MobileCanvasRect`).
struct CanvasRect: Codable, Hashable {
    let x: Double
    let y: Double
    let width: Double
    let height: Double

    init(_ rect: CGRect) {
        x = rect.minX
        y = rect.minY
        width = rect.width
        height = rect.height
    }

    var rect: CGRect { CGRect(x: x, y: y, width: width, height: height) }
}
