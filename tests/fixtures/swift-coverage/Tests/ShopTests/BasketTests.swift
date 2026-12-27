import Testing

@testable import Shop

extension Tag {
    @Tag static var slow: Self
}

@Suite struct BasketTests {
    @Test func adds() {
        let basket = Basket()
        #expect(basket.isEmpty)
        basket.add("apple", 2)
        #expect(basket["apple"] == 2)
    }

    @Test(.tags(.slow)) func counts() async {
        let basket = Basket()
        basket.count = 3
        #expect(basket.count == 3)
    }

    @Test(arguments: [("5", 5), ("-5", nil), (nil, nil)] as [(String?, Int?)])
    func parses(_ text: String?, _ number: Int?) {
        #expect(parse(text) == number)
    }

    @Test(.disabled("not today")) func skipped() {
        #expect(countdown(from: 1) == [])
    }
}

@Test func countsDown() {
    #expect(countdown(from: 2) == [2, 1])
    #expect(evens([1, 2]) == [4])
}

@Test func receipts() {
    #expect(receipt(for: Basket(), thanks: false) == ["items: 0"])
    #expect(shout("a") == "A")
    #expect(names(of: ["a", "b"]) == "names|a|b")
}
