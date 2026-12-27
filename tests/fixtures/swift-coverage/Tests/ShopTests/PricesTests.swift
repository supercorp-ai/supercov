import XCTest

@testable import Shop

final class PricesTests: XCTestCase {
    func testStaffHaveItFreeOnSundays() {
        XCTAssertTrue(Price(cents: 5).isFree(for: .staff, onSunday: true))
        XCTAssertFalse(Price(cents: 5).isFree(for: .staff, onSunday: false))
    }

    func testDiscounts() {
        XCTAssertEqual(Price(cents: 5).discount(for: .guest), 0)
        XCTAssertEqual(Price(cents: 5).discount(for: .member(years: 9)), 20)
    }

    func testShipping() {
        XCTAssertTrue(Price(cents: 5).ships(weight: 1, express: true, abroad: false))
        XCTAssertFalse(Price(cents: 5).ships(weight: 31, express: true, abroad: false))
        XCTAssertFalse(Price(cents: 5).ships(weight: 1, express: true, abroad: true))
    }

    func testTotal() {
        XCTAssertEqual(total([Price(cents: 5), Price(cents: 6)], voucher: nil), 11)
    }

    func testTaking() {
        XCTAssertEqual(tryTake(1, of: 2), "left 1")
        XCTAssertEqual(tryTake(3, of: 2), "out of stock")
    }

    func testSkipped() throws {
        throw XCTSkip("not today")
    }

    func testTill() async {
        let taken = await Till().take(5)
        XCTAssertEqual(taken, 5)
    }
}

/// What a program does that a test starts.
final class ProgramTests: XCTestCase {
    func testUsage() throws {
        #if os(macOS)
        let products = Bundle(for: Self.self).bundleURL.deletingLastPathComponent()
        #else
        let products = URL(fileURLWithPath: CommandLine.arguments[0]).deletingLastPathComponent()
        #endif
        let program = Process(), said = Pipe()
        program.executableURL = products.appendingPathComponent("shopctl")
        program.standardOutput = said
        try program.run()
        program.waitUntilExit()
        let text = String(decoding: said.fileHandleForReading.readDataToEndOfFile(), as: UTF8.self)
        XCTAssertEqual(text, "usage: shopctl <cents>...\n")
    }
}
