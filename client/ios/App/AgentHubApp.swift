import AgentHubKit
import SwiftUI

@main
struct AgentHubApp: App {
    @UIApplicationDelegateAdaptor(AppDelegate.self) private var appDelegate

    var body: some Scene {
        WindowGroup {
            switch appDelegate.launch {
            case .success(let hub):
                RootView().environment(hub)
            case .failure(let error):
                ContentUnavailableView("AgentHub cannot start", systemImage: "exclamationmark.octagon",
                                       description: Text(error.localizedDescription))
            }
        }
    }
}

@MainActor
final class AppDelegate: NSObject, UIApplicationDelegate {
    /// The app group and keychain group come from the signed entitlements; without them nothing works, and the
    /// window says why.
    let launch: Result<Hub, SharedSettingsError>

    override init() {
        launch = Result { () throws(SharedSettingsError) -> Hub in Hub(settings: try SharedSettings()) }
        super.init()
    }

    func application(_ application: UIApplication, didFinishLaunchingWithOptions options: [UIApplication.LaunchOptionsKey: Any]?) -> Bool {
        guard case .success(let hub) = launch else { return true }
        PushRegistrar.shared.start(settings: hub.settings) { payload in hub.pendingRoute = payload.route }
        BackgroundRefresh.register { hub }
        Task { await hub.start() }
        return true
    }

    func application(_ application: UIApplication, didRegisterForRemoteNotificationsWithDeviceToken deviceToken: Data) {
        PushRegistrar.shared.registered(deviceToken: deviceToken)
    }

    func application(_ application: UIApplication, didFailToRegisterForRemoteNotificationsWithError error: Error) {
        Log.app.error("APNs registration failed: \(error.localizedDescription, privacy: .public)")
    }
}
