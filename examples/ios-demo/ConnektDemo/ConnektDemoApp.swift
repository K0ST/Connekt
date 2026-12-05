import SwiftUI

@main
struct ConnektDemoApp: App {
    @StateObject private var store = DemoStore()

    var body: some Scene {
        WindowGroup {
            RootView()
                .environmentObject(store)
                .preferredColorScheme(store.darkTheme ? .dark : .light)
        }
    }
}
