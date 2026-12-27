// Why a call into the core failed, in its own words. WebKit reports any
// rejected promise as "A JavaScript exception occurred" and keeps what was
// thrown beside it.

import Foundation

struct CoreFailure: LocalizedError {
    let message: String
    var errorDescription: String? { message }

    init(_ error: Error) {
        let thrown = (error as NSError).userInfo["WKJavaScriptExceptionMessage"] as? String
        message = thrown.map(Self.words).flatMap { $0.isEmpty ? nil : $0 } ?? error.localizedDescription
    }

    /// Without the error's class: "RpcError: Not there" says "Not there".
    private static func words(_ thrown: String) -> String {
        thrown.replacing(#/^(?:Uncaught )?[A-Za-z]*Error: /#, with: "").trimmingCharacters(in: .whitespacesAndNewlines)
    }
}
