import SwiftUI

@main
struct ShopApp: App {
    var body: some Scene {
        WindowGroup {
            Text(Price.label(3, member: false))
        }
    }
}
