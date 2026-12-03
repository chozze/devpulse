import Foundation
import Testing
@testable import DevPulseCore

@Suite("UpdateReminder")
struct UpdateReminderTests {

    @Test func aScheduledFindRemindsAndNotifiesOnce() {
        var reminder = UpdateReminder()
        #expect(reminder.found("0.18.0", userInitiated: false) == "0.18.0")
        #expect(reminder.version == "0.18.0")
        // Sparkle finds it again later in the same run: the row stays, no second notification.
        #expect(reminder.found("0.18.0", userInitiated: false) == nil)
        #expect(reminder.version == "0.18.0")
    }

    @Test func aNewerVersionNotifiesAgain() {
        var reminder = UpdateReminder()
        _ = reminder.found("0.18.0", userInitiated: false)
        #expect(reminder.found("0.19.0", userInitiated: false) == "0.19.0")
        #expect(reminder.version == "0.19.0")
    }

    @Test func aUserInitiatedFindRemindsWithoutNotifying() {
        var reminder = UpdateReminder()
        // The user sees the dialog already; the row stays if they choose "Remind Me Later".
        #expect(reminder.found("0.18.0", userInitiated: true) == nil)
        #expect(reminder.version == "0.18.0")
    }

    @Test func remindLaterKeepsTheRow() {
        var reminder = UpdateReminder()
        _ = reminder.found("0.18.0", userInitiated: false)
        reminder.chose(.later)
        #expect(reminder.version == "0.18.0")
    }

    @Test(arguments: [UpdateReminder.Choice.install, .skip])
    func installingOrSkippingEndsTheReminder(choice: UpdateReminder.Choice) {
        var reminder = UpdateReminder()
        _ = reminder.found("0.18.0", userInitiated: false)
        reminder.chose(choice)
        #expect(reminder.version == nil)
    }

    @Test func upToDateEndsTheReminder() {
        var reminder = UpdateReminder()
        _ = reminder.found("0.18.0", userInitiated: false)
        reminder.upToDate()
        #expect(reminder.version == nil)
    }

    @Test func aSkippedVersionFoundAgainByTheUserNotifiesNothing() {
        var reminder = UpdateReminder()
        _ = reminder.found("0.18.0", userInitiated: false)
        reminder.chose(.skip)
        #expect(reminder.found("0.18.0", userInitiated: true) == nil)
        #expect(reminder.version == "0.18.0")
    }

    @Test func texts() {
        #expect(UpdateText.notificationTitle(version: "0.18.0") == "DevPulse 0.18.0 is available")
        #expect(UpdateText.notificationBody == "Click to see what's new and install it.")
        #expect(UpdateText.row(version: "0.18.0") == "Update 0.18.0 available")
    }

    @Test func notificationUserInfoRoundTrips() {
        #expect(UpdateText.isUpdateNotification(userInfo: UpdateText.notificationUserInfo))
        #expect(!UpdateText.isUpdateNotification(userInfo: ["target": "url", "url": "https://example.com"]))
        #expect(!UpdateText.isUpdateNotification(userInfo: [:]))
        // A click on an update notification is not an open target.
        #expect(OpenTarget(userInfo: UpdateText.notificationUserInfo) == nil)
    }
}
