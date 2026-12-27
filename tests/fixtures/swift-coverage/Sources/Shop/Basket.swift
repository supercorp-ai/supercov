public final class Basket {
    private var items: [String: Int] = [:]
    public private(set) var changes = 0

    public init() {}

    public var isEmpty: Bool { items.isEmpty }

    public var count: Int {
        get { items.values.reduce(0, +) }
        set {
            changes += 1
            items = ["anything": newValue]
        }
    }

    public subscript(name: String) -> Int {
        items[name] ?? 0
    }

    public func add(_ name: String, _ number: Int = 1) {
        defer { changes += 1 }
        items[name, default: 0] += number
    }
}

@resultBuilder
public enum Lines {
    public static func buildBlock(_ parts: [String]...) -> [String] { parts.flatMap { $0 } }
    public static func buildExpression(_ line: String) -> [String] { [line] }
    public static func buildOptional(_ part: [String]?) -> [String] { part ?? [] }
}

@Lines
public func receipt(for basket: Basket, thanks: Bool) -> [String] {
    "items: \(basket.count)"
    if thanks {
        "thank you"
    }
}

public actor Till {
    private var taken = 0

    public init() {}

    public func take(_ cents: Int) async -> Int {
        if cents > 0 {
            taken += cents
        }
        return taken
    }
}

/// A builder that is given to a function: no name says that it is one, and
/// the compiler refuses the probes of the loop in it.
@resultBuilder
public enum Rows {
    public static func buildBlock(_ parts: [String]...) -> [String] { parts.flatMap { $0 } }
    public static func buildExpression(_ row: String) -> [String] { [row] }
    public static func buildArray(_ parts: [[String]]) -> [String] { parts.flatMap { $0 } }
}

public func table(@Rows _ rows: () -> [String]) -> String {
    rows().joined(separator: "|")
}

public func names(of baskets: [String]) -> String {
    table {
        "names"
        for name in baskets {
            name
        }
    }
}
