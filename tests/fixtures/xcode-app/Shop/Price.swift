import Foundation

enum Price {
    static func label(_ count: Int, member: Bool) -> String {
        #if os(iOS)
        let mark = "€"
        #else
        let mark = "$"
        #endif
        if count > 2 && member {
            return "\(count) \(mark)"
        }
        return "full price"
    }

    static func neverCalled() -> Int {
        1
    }

    /// What the bundle's own text says.
    static func motto() -> String {
        guard let file = Bundle.main.url(forResource: "motto", withExtension: "txt"),
              let text = try? String(contentsOf: file, encoding: .utf8)
        else {
            return ""
        }
        return text.trimmingCharacters(in: .newlines)
    }
}
