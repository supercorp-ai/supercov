import Shop

let words = CommandLine.arguments.dropFirst()
if words.isEmpty {
    print("usage: shopctl <cents>...")
} else {
    print(total(words.compactMap { parse($0) }.map(Price.init(cents:)), voucher: nil))
}
