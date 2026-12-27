import Foundation

public enum Customer: Sendable, Equatable {
    case guest
    case member(years: Int)
    case staff
}

public struct Price: Sendable {
    public let cents: Int

    public init(cents: Int) {
        self.cents = cents
    }

    /// Two conditions, one of them read only where the first is true.
    public func isFree(for customer: Customer, onSunday: Bool) -> Bool {
        if customer == .staff && onSunday {
            return true
        }
        return cents == 0
    }

    public func discount(for customer: Customer) -> Int {
        switch customer {
        case .guest: return 0
        case .member(let years) where years > 5: return 20
        case .member: return 10
        case .staff: return 50
        }
    }

    /// `&&` and `||` together, and a negation of the two.
    public func ships(weight: Int, express: Bool, abroad: Bool) -> Bool {
        guard weight > 0 else { return false }
        return !(weight > 30 || abroad && express)
    }
}

public func total(_ prices: [Price], voucher: Int?) -> Int {
    var sum = 0
    for price in prices {
        sum += price.cents
    }
    let off = voucher ?? 0
    return sum > off ? sum - off : 0
}

public func parse(_ text: String?) -> Int? {
    guard let text, let number = Int(text), number >= 0 else {
        return nil
    }
    return number
}

public func countdown(from start: Int) -> [Int] {
    var left = start
    var seen: [Int] = []
    while left > 0 {
        seen.append(left)
        left -= 1
    }
    repeat {
        left += 1
    } while left < 2
    return seen
}

public struct OutOfStock: Error {}

public func take(_ wanted: Int, of stock: Int) throws -> Int {
    if wanted > stock {
        throw OutOfStock()
    }
    return stock - wanted
}

public func tryTake(_ wanted: Int, of stock: Int) -> String {
    do {
        let left = try take(wanted, of: stock)
        return "left \(left)"
    } catch is OutOfStock {
        return "out of stock"
    } catch {
        return "unknown"
    }
}

public func evens(_ numbers: [Int]) -> [Int] {
    numbers.filter { $0 % 2 == 0 }.map { number in
        number * 2
    }
}

public func shout(_ text: String) -> String {
    #if LOUD
    return text.uppercased()
    #else
    return text
    #endif
}

public func neverCalled() -> Int {
    let one = 1
    return one + 1
}
