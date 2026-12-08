import Foundation
import WidgetKit

@_cdecl("providerdock_sync_widget_state")
public func providerdock_sync_widget_state(_ jsonPtr: UnsafePointer<CChar>) {
    let json = String(cString: jsonPtr)
    if let defaults = UserDefaults(suiteName: "group.com.agent.provider.dock") {
        defaults.set(json, forKey: "providerdock_widget_state_v1")
        defaults.synchronize()
    }
    WidgetCenter.shared.reloadAllTimelines()
}

private final class NotificationObserverHolder: @unchecked Sendable {
    var token: NSObjectProtocol?
}

private let observerHolder = NotificationObserverHolder()

@_cdecl("providerdock_start_widget_refresh_listener")
public func providerdock_start_widget_refresh_listener(_ callback: @escaping @convention(c) () -> Void) {
    if observerHolder.token != nil {
        return
    }
    observerHolder.token = DistributedNotificationCenter.default().addObserver(
        forName: Notification.Name("com.agent.provider.dock.refreshQuotas"),
        object: nil,
        queue: nil
    ) { _ in
        callback()
    }
}
