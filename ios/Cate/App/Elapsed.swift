import Foundation

/// How long something took, in few characters: "4s", "2m 05s", "1h 03m".
/// Nil under a second, also when the computer's clock is ahead of this one.
enum Elapsed {
    static func text(from began: Date, to end: Date) -> String? {
        let seconds = Int(end.timeIntervalSince(began))
        if seconds < 1 { return nil }
        if seconds < 60 { return "\(seconds)s" }
        let two = { (value: Int) in value < 10 ? "0\(value)" : "\(value)" }
        if seconds < 3600 { return "\(seconds / 60)m \(two(seconds % 60))s" }
        return "\(seconds / 3600)h \(two(seconds % 3600 / 60))m"
    }
}
