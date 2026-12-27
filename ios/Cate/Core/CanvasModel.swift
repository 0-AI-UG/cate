// A canvas as the core sends it (`MobileCanvas`): its nodes, areas, notes
// and skills. No UI framework, so a test can decode it on
// its own (`Tests/CanvasModelTests.swift`).

import CoreGraphics
import Foundation

struct CanvasModel: Decodable, Equatable, Hashable {
    struct Node: Decodable, Equatable, Hashable, Identifiable {
        let id: String
        let rect: CanvasRect
        /// The node's panels, in tree order.
        let panels: [String]
    }

    /// A titled region drawn behind the tiles (`MobileCanvasArea`); what is
    /// in it follows from where things sit.
    struct Area: Decodable, Equatable, Hashable, Identifiable {
        /// `MAX_ITEM_NAME` of the document.
        static let maxTitle = 200

        let id: String
        let title: String
        var rect: CanvasRect
        /// Its worktree's color in the active theme, `#rrggbbaa`; nil while
        /// unbound draws the plain outline.
        let color: String?
        /// The worktree it is bound to.
        let worktreeId: String?
        /// The panels in it, which its header counts.
        let panels: [String]
        /// What moves with it (`areaHoldings`).
        let holds: Holds

        struct Holds: Decodable, Equatable, Hashable {
            let nodes: [String]
            let notes: [String]
            let skills: [String]
            let areas: [String]

            var isEmpty: Bool { nodes.isEmpty && notes.isEmpty && skills.isEmpty && areas.isEmpty }
        }
    }

    /// A lower corner of an area, which a finger drags to size it.
    enum AreaCorner: CaseIterable { case left, right }

    /// A short text on the canvas (`MobileCanvasNote`).
    struct Note: Decodable, Equatable, Hashable, Identifiable {
        /// `MAX_NOTE_TEXT` of the document.
        static let maxText = 20_000

        let id: String
        let text: String
        let rect: CanvasRect
        /// Who wrote it, a person or an agent.
        let author: String?
        /// The panels it can be sent to.
        let sendTo: [String]
    }

    /// A skill of the workspace on the canvas, or a list of them
    /// (`MobileCanvasSkill`).
    struct Skill: Decodable, Equatable, Hashable, Identifiable {
        let id: String
        let names: [String]
        let rect: CanvasRect
    }

    let id: String
    let nodes: [Node]
    /// Largest first, so a nested area draws over the one around it.
    let areas: [Area]
    let notes: [Note]
    let skills: [Skill]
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

    /// The smallest an area gets, as on the desktop (`AREA_MIN`).
    static let minArea = CGSize(width: 240, height: 160)

    /// With a lower corner dragged `by` canvas units; the other sides stay.
    func dragging(_ corner: CanvasModel.AreaCorner, by: CGSize) -> CanvasRect {
        let height = max(Self.minArea.height, self.height + by.height).rounded()
        let width = max(Self.minArea.width, corner == .left ? self.width - by.width : self.width + by.width).rounded()
        return CanvasRect(CGRect(x: corner == .left ? x + self.width - width : x, y: y, width: width, height: height))
    }
}
