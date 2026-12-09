import SwiftUI

@main
struct ConnektDemoApp: App {
    var body: some Scene {
        WindowGroup {
            #if DEBUG
            if let pairing = PairLabView.fromLaunchEnvironment() {
                pairing
            } else if let lab = FileLabView.fromLaunchEnvironment() {
                lab
            } else {
                DemoContent()
            }
            #else
            DemoContent()
            #endif
        }
    }
}

private struct DemoContent: View {
    @StateObject private var store = DemoStore()

    var body: some View {
        RootView()
            .environmentObject(store)
            .preferredColorScheme(store.darkTheme ? .dark : .light)
    }
}
