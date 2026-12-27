// Run: swiftc ios/Cate/Core/CanvasModel.swift ios/Tests/CanvasModelTests.swift -o /tmp/cate-canvas-tests && /tmp/cate-canvas-tests
import CoreGraphics
import Foundation

@main
enum CanvasModelTests {
    static func decode(_ json: String) -> CanvasModel {
        try! JSONDecoder().decode(CanvasModel.self, from: Data(json.utf8))
    }

    static func main() {
        let node = #"{"id": "n1", "rect": {"x": 0, "y": 0, "width": 400, "height": 300}, "panels": ["p1"]}"#
        let canvas = decode(#"""
        {"id": "c1", "nodes": [\#(node)],
         "areas": [
           {"id": "a1", "title": "Backend", "rect": {"x": -40, "y": -40, "width": 1200, "height": 800},
            "color": "#22c55eff", "worktreeId": "w1", "panels": ["p1"],
            "holds": {"nodes": ["n1"], "notes": ["t1"], "skills": ["s1"], "areas": []}},
           {"id": "a2", "title": "New area", "rect": {"x": 2000, "y": 0, "width": 600, "height": 400},
            "color": null, "worktreeId": null, "panels": [], "holds": {"nodes": [], "notes": [], "skills": [], "areas": []}}],
         "notes": [
           {"id": "t1", "text": "Use the v2 API", "rect": {"x": 100, "y": 500, "width": 240, "height": 160},
            "author": "Sam's iPhone", "sendTo": ["p1"]},
           {"id": "t2", "text": "", "rect": {"x": 0, "y": 0, "width": 240, "height": 160},
            "author": null, "sendTo": []}],
         "skills": [
           {"id": "s1", "names": ["pdf"], "rect": {"x": 100, "y": 700, "width": 200, "height": 40}}]}
        """#)
        precondition(canvas.areas.map(\.id) == ["a1", "a2"])
        let area = canvas.areas[0]
        precondition(area.title == "Backend" && area.color == "#22c55eff")
        precondition(area.worktreeId == "w1" && area.panels == ["p1"])
        precondition(area.holds.nodes == ["n1"] && area.holds.notes == ["t1"] && area.holds.skills == ["s1"] && area.holds.areas.isEmpty)
        precondition(area.rect.rect == CGRect(x: -40, y: -40, width: 1200, height: 800))
        let start = CanvasRect(CGRect(x: 100, y: 50, width: 600, height: 400))
        precondition(start.dragging(.right, by: CGSize(width: 50, height: -20)).rect == CGRect(x: 100, y: 50, width: 650, height: 380))
        precondition(start.dragging(.left, by: CGSize(width: 50, height: 30)).rect == CGRect(x: 150, y: 50, width: 550, height: 430))
        // At its smallest, the side not dragged stays where it is.
        precondition(start.dragging(.left, by: CGSize(width: 5000, height: -5000)).rect == CGRect(x: 460, y: 50, width: 240, height: 160))
        precondition(canvas.areas[1].color == nil && canvas.areas[1].worktreeId == nil)
        let note = canvas.notes[0]
        precondition(note.text == "Use the v2 API" && note.author == "Sam's iPhone")
        precondition(note.sendTo == ["p1"] && note.rect.rect.width == 240)
        precondition(canvas.notes[1].author == nil && canvas.notes[1].sendTo.isEmpty)
        precondition(canvas.skills.map(\.names) == [["pdf"]] && canvas.skills[0].rect.rect.height == 40)
        print("Canvas model tests passed")
    }
}
