import Testing
import XCTest

@testable import Shop

final class LabelTests: XCTestCase {
    func testMembersPayLess() {
        XCTAssertTrue(Price.label(3, member: true).hasPrefix("3 "))
    }

    func testMotto() {
        XCTAssertEqual(Price.motto(), "Buy two")
    }

    func testSkipped() throws {
        throw XCTSkip("not today")
    }
}

extension Tag {
    @Tag static var slow: Self
}

@Suite struct Labels {
    @Test(.tags(.slow)) func few() {
        #expect(Price.label(1, member: true) == "full price")
    }

    @Test(arguments: [3, 4]) func guests(_ count: Int) async {
        #expect(Price.label(count, member: false) == "full price")
    }
}
