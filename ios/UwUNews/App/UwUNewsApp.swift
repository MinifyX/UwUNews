import SwiftUI

@main
struct UwUNewsApp: App {
    @State private var model = AppModel()
    @Environment(\.scenePhase) private var phase

    init() {
        UwUFont.applyToBars()
    }

    var body: some Scene {
        WindowGroup {
            RootView()
                .environment(model)
                .tint(Palette.pinkSolid)
                .font(UwUFont.style(.body))
                .task {
                    await model.reload()
                    await model.refresh()
                }
        }
        .onChange(of: phase) { _, phase in
            // Back after a while: load what the server has, unless that just happened.
            if phase == .active, let last = model.lastRefresh, last.timeIntervalSinceNow < -5 * 60 {
                Task { await model.refresh() }
            }
        }
    }
}
