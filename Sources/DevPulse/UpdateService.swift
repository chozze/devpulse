import AppKit
import DevPulseCore
import Foundation
import Observation
import os
import Sparkle

/// Auto-update on Sparkle: the feed and the EdDSA public key come from
/// Info.plist (`SUFeedURL`, `SUPublicEDKey`). Every launch asks the feed
/// for a newer version; Sparkle's standard dialog offers it and installs
/// only after the user agrees. The dialog floats above other apps, a check
/// Sparkle ran on its own posts a notification, and the popover keeps a row
/// until the user installs or skips the version (`availableVersion`).
/// `devpulse upgrade` installs without a dialog (`runHeadless`).
@MainActor
@Observable
final class UpdateService {

    @ObservationIgnored private let updater: SPUUpdater
    @ObservationIgnored private let userDriver: RoutingUserDriver
    /// The standard driver and the updater hold their delegates weakly.
    @ObservationIgnored private let reminders = ScheduledUpdateReminders()
    @ObservationIgnored private let choices = UpdateChoices()
    @ObservationIgnored private var reminder = UpdateReminder()
    /// The version the popover offers, until it is installed or skipped.
    private(set) var availableVersion: String?
    /// Posts the notification for a version a check Sparkle ran on its own found. A version
    /// found before the app set it waits here.
    @ObservationIgnored var onNotify: ((String) -> Void)? {
        didSet {
            guard let onNotify, let pending = pendingNotice else { return }
            pendingNotice = nil
            onNotify(pending)
        }
    }
    @ObservationIgnored private var pendingNotice: String?
    /// Why Sparkle did not start (e.g. a broken feed setting); `runHeadless` reports it.
    @ObservationIgnored private var startError: String?
    /// Sparkle's `canCheckForUpdates`.
    private var sparkleCanCheck = false
    /// A `devpulse upgrade` runs or waits for Sparkle.
    private(set) var isUpgrading = false
    /// "Check for Updates…" is enabled: Sparkle can check, and no headless run would swallow it.
    var canCheck: Bool { sparkleCanCheck && !isUpgrading }
    /// Settings › Updates; Sparkle keeps the value in its own defaults.
    var automaticallyChecks: Bool {
        didSet { updater.automaticallyChecksForUpdates = automaticallyChecks }
    }
    @ObservationIgnored private var canCheckObservation: NSKeyValueObservation?
    @ObservationIgnored private let log = Logger(subsystem: "io.jp4.devpulse", category: "updates")

    /// `disabledReason` (the demo) keeps Sparkle from starting, so it neither checks at launch
    /// nor on its schedule; `runHeadless` reports the reason.
    init(disabledReason: String? = nil) {
        let standard = SPUStandardUserDriver(hostBundle: .main, delegate: reminders)
        userDriver = RoutingUserDriver(standard: standard)
        updater = SPUUpdater(hostBundle: .main, applicationBundle: .main,
                             userDriver: userDriver, delegate: choices)
        automaticallyChecks = updater.automaticallyChecksForUpdates
        reminders.onFound = { [weak self] version, userInitiated in
            guard let self else { return }
            let notify = self.reminder.found(version, userInitiated: userInitiated)
            self.availableVersion = self.reminder.version
            guard let notify else { return }
            if let onNotify = self.onNotify { onNotify(notify) } else { self.pendingNotice = notify }
        }
        choices.onChoice = { [weak self] choice in
            guard let self else { return }
            self.reminder.chose(choice)
            self.availableVersion = self.reminder.version
        }
        choices.onUpToDate = { [weak self] in
            guard let self else { return }
            self.reminder.upToDate()
            self.availableVersion = self.reminder.version
        }
        userDriver.onStartCheck = { [weak self] in self?.updater.checkForUpdates() }
        userDriver.onActiveChange = { [weak self] in self?.isUpgrading = $0 }
        if let disabledReason {
            startError = disabledReason
        } else {
            do {
                try updater.start()
            } catch {
                startError = error.localizedDescription
                log.error("Sparkle not started: \(error.localizedDescription, privacy: .public)")
            }
        }
        sparkleCanCheck = updater.canCheckForUpdates
        canCheckObservation = updater.observe(\.canCheckForUpdates, options: [.new]) { [weak self] _, _ in
            Task { @MainActor in
                guard let self else { return }
                self.sparkleCanCheck = self.updater.canCheckForUpdates
                // A `devpulse upgrade` waiting for Sparkle's own check starts once it is done.
                self.userDriver.handle(.sparkleChanged(self.sparkleState))
            }
        }
        // "At launch", not Sparkle's daily schedule: ask now when enabled.
        if startError == nil, updater.automaticallyChecksForUpdates {
            updater.checkForUpdatesInBackground()
        }
    }

    private var sparkleState: HeadlessSession.SparkleState {
        .init(canCheck: updater.canCheckForUpdates, sessionInProgress: updater.sessionInProgress)
    }

    /// "Check for Updates…": always shows a result, also "you're up to date".
    func checkNow() {
        updater.checkForUpdates()
    }

    #if DEBUG
    /// `-DevPulseDemoUpdate <version>`: the popover's row in a demo, which never checks.
    func showDemoReminder(version: String) {
        availableVersion = version
    }
    #endif

    /// The popover's row and the notification: brings the open dialog to the front, or checks
    /// again when the user chose "Remind Me Later".
    func showAvailableUpdate() {
        updater.checkForUpdates()
    }

    /// `devpulse upgrade`: checks, downloads, installs and relaunches without a dialog,
    /// reporting each phase (the caller broadcasts them to every client). A request while one
    /// runs joins it; one during Sparkle's own silent check waits for it; a dialog the user
    /// already sees is never taken over (see `HeadlessSession`).
    func runHeadless(report: @escaping (UpgradePhase, Double?, String?) -> Void) {
        userDriver.onReport = { report($0.phase, $0.progress, $0.message) }
        if let startError, !userDriver.isActive {
            return report(.failed, nil, startError)
        }
        userDriver.handle(.request(sparkleState))
    }
}

/// Sparkle's gentle reminders for an app without a Dock icon. Sparkle opens the dialog for a
/// check it ran on its own, but macOS may not let a menu bar app come forward, which leaves the
/// dialog behind other apps' windows: it is raised above them and kept there. `onFound` feeds
/// the popover's row and the notification.
@MainActor
private final class ScheduledUpdateReminders: NSObject, @preconcurrency SPUStandardUserDriverDelegate {
    var onFound: ((String, Bool) -> Void)?

    var supportsGentleScheduledUpdateReminders: Bool { true }

    func standardUserDriverWillHandleShowingUpdate(_ handleShowingUpdate: Bool,
                                                   forUpdate update: SUAppcastItem,
                                                   state: SPUUserUpdateState) {
        onFound?(update.displayVersionString, state.userInitiated)
        guard handleShowingUpdate else { return }
        if !state.userInitiated { NSApp.activate() }
        // Sparkle shows the dialog right after this call.
        DispatchQueue.main.async { Self.raiseUpdateDialog() }
    }

    /// Floats Sparkle's update dialog above other apps, whether or not DevPulse is active.
    private static func raiseUpdateDialog() {
        let alert = NSApp.windows.first {
            $0.isVisible && $0.windowController.map { NSStringFromClass(type(of: $0)) } == "SUUpdateAlert"
        }
        guard let alert else { return }
        alert.level = .floating
        alert.orderFrontRegardless()
    }
}

/// The user's answer in Sparkle's dialog, and a check that found nothing newer.
@MainActor
private final class UpdateChoices: NSObject, SPUUpdaterDelegate {
    var onChoice: ((UpdateReminder.Choice) -> Void)?
    var onUpToDate: (() -> Void)?

    func updater(_ updater: SPUUpdater, userDidMake choice: SPUUserUpdateChoice,
                 forUpdate updateItem: SUAppcastItem, state: SPUUserUpdateState) {
        let mapped: UpdateReminder.Choice = switch choice {
        case .install: .install
        case .skip: .skip
        default: .later
        }
        onChoice?(mapped)
    }

    func updaterDidNotFindUpdate(_ updater: SPUUpdater) {
        onUpToDate?()
    }
}
