import Foundation

/// A newer version Sparkle has found, until the user installs or skips it. A menu bar app has no
/// Dock icon, so Sparkle's dialog alone is easy to miss: the popover keeps a row for the
/// version, and a check Sparkle ran on its own posts one notification per version.
public struct UpdateReminder: Equatable, Sendable {
    /// What the user chose in Sparkle's dialog.
    public enum Choice: Equatable, Sendable { case install, skip, later }

    /// The version the popover offers; nil when there is nothing to offer.
    public private(set) var version: String?
    /// The last version a notification was posted for.
    private var notified: String?

    public init() {}

    /// Sparkle found `version`. Returns the version to post a notification for: only for a
    /// check Sparkle ran on its own (the user who asked already sees the dialog), once per version.
    public mutating func found(_ version: String, userInitiated: Bool) -> String? {
        self.version = version
        guard !userInitiated, notified != version else { return nil }
        notified = version
        return version
    }

    /// "Remind Me Later" keeps the row; installing or skipping ends the reminder.
    public mutating func chose(_ choice: Choice) {
        if choice != .later { version = nil }
    }

    /// A check found nothing newer than the running version.
    public mutating func upToDate() {
        version = nil
    }
}

/// The texts of an available update, and the mark its notification carries.
public enum UpdateText {
    /// "DevPulse 0.18.0 is available".
    public static func notificationTitle(version: String) -> String {
        "DevPulse \(version) is available"
    }

    public static let notificationBody = "Click to see what's new and install it."

    /// The popover's row: "Update 0.18.0 available".
    public static func row(version: String) -> String {
        "Update \(version) available"
    }

    /// The `userInfo` of an update notification; a click on it shows Sparkle's dialog.
    public static let notificationUserInfo: [String: String] = ["target": "update"]

    public static func isUpdateNotification(userInfo: [AnyHashable: Any]) -> Bool {
        userInfo["target"] as? String == "update"
    }
}
