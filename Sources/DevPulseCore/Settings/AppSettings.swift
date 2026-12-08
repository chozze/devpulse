import Foundation

public enum Source: String, Codable, Sendable, CaseIterable {
    case github, jira, claude
}

public enum NotificationTrigger: String, Codable, Sendable, CaseIterable {
    case directReviewRequest, teamReviewRequest
    case prHumanComment, prCopilotComment, prBotComment, ciFinished
    case jiraHumanComment, jiraAutomationComment
    /// A ticket I created reached one of `createdTicketStatuses`.
    case jiraCreatedTicketStatus
    case claudeWaiting, claudeFinished

    public var source: Source {
        switch self {
        case .directReviewRequest, .teamReviewRequest, .prHumanComment, .prCopilotComment, .prBotComment, .ciFinished:
            .github
        case .jiraHumanComment, .jiraAutomationComment, .jiraCreatedTicketStatus:
            .jira
        case .claudeWaiting, .claudeFinished:
            .claude
        }
    }

    /// The defaults of spec §2.2.
    public var defaultEnabled: Bool {
        switch self {
        case .teamReviewRequest, .prBotComment, .jiraAutomationComment: false
        default: true
        }
    }
}

/// Modifier keys of the global hotkey, independent of AppKit/Carbon.
public struct HotkeyModifiers: OptionSet, Codable, Sendable, Hashable {
    public let rawValue: Int
    public init(rawValue: Int) { self.rawValue = rawValue }

    public static let command = HotkeyModifiers(rawValue: 1 << 0)
    public static let option = HotkeyModifiers(rawValue: 1 << 1)
    public static let control = HotkeyModifiers(rawValue: 1 << 2)
    public static let shift = HotkeyModifiers(rawValue: 1 << 3)
}

public struct Hotkey: Codable, Sendable, Equatable {
    /// Virtual key code (49 = space).
    public var keyCode: Int
    public var modifiers: HotkeyModifiers

    public init(keyCode: Int, modifiers: HotkeyModifiers) {
        self.keyCode = keyCode
        self.modifiers = modifiers
    }
}

/// The app's appearance: as the system has it, or always light or dark.
public enum AppAppearance: String, Codable, Sendable, CaseIterable {
    case system, light, dark

    public var title: String {
        switch self {
        case .system: "System"
        case .light: "Light"
        case .dark: "Dark"
        }
    }

    /// An unknown value (a newer version's) follows the system.
    public init(from decoder: any Decoder) throws {
        self = AppAppearance(rawValue: try decoder.singleValueContainer().decode(String.self)) ?? .system
    }
}

public struct AppSettings: Codable, Sendable, Equatable {
    public static let intervalRange: ClosedRange<TimeInterval> = 60...1800
    private static let defaultsKey = "devpulse.settings"

    /// Seconds between fetches; always within `intervalRange`.
    public var refreshInterval: TimeInterval {
        didSet { refreshInterval = Self.clamp(refreshInterval) }
    }
    /// Whether a source is fetched and shown at all.
    public var sourceEnabled: [Source: Bool]
    /// The master switch of a source's notifications (Settings › Notifications); off keeps the
    /// source fetched and shown, it only stops posting.
    public var notificationsEnabled: [Source: Bool]
    public var triggers: [NotificationTrigger: Bool]
    public var includeTeamReviewRequests: Bool
    /// The repositories (`owner/name`) the launcher looks a bare number and `gh <number>` up
    /// in, at most `maxGitHubRepos`; the first one's row stays when the PR does not exist.
    /// Empty means the repositories of my PRs, most PRs first.
    public var githubRepos: [String] {
        didSet { githubRepos = Self.cleanRepos(githubRepos) }
    }
    /// The repositories (`owner/name`) whose pull requests and review requests are shown and
    /// notified, at most `maxTrackedRepos`. Empty means all of them.
    public var trackedRepos: [String] {
        didSet { trackedRepos = Self.cleanRepos(trackedRepos, limit: Self.maxTrackedRepos) }
    }
    /// The Jira projects (keys like `STORE`) the launcher looks a bare number and
    /// `jira <number>` up in, at most `maxJiraProjects`; the first one's row stays when the
    /// ticket does not exist. Empty means the projects of my tickets, most tickets first.
    public var jiraProjects: [String] {
        didSet { jiraProjects = Self.cleanProjects(jiraProjects) }
    }
    public var jiraSite: URL?
    public var jiraEmail: String?
    /// Whether the popover and the terminal show the tickets I created that are in one of
    /// `createdTicketStatuses` (Settings › Jira).
    public var showsCreatedTickets: Bool
    /// Status names as Jira shows them (`In Review`), at most `maxCreatedTicketStatuses`; kept
    /// while `showsCreatedTickets` is off.
    public var createdTicketStatuses: [String] {
        didSet { createdTicketStatuses = Self.cleanStatuses(createdTicketStatuses) }
    }
    public var hotkey: Hotkey
    public var launchAtLogin: Bool
    public var appearance: AppAppearance

    public init(
        refreshInterval: TimeInterval = 120,
        sourceEnabled: [Source: Bool] = Dictionary(uniqueKeysWithValues: Source.allCases.map { ($0, true) }),
        notificationsEnabled: [Source: Bool] = Dictionary(uniqueKeysWithValues: Source.allCases.map { ($0, true) }),
        triggers: [NotificationTrigger: Bool] = Dictionary(
            uniqueKeysWithValues: NotificationTrigger.allCases.map { ($0, $0.defaultEnabled) }),
        includeTeamReviewRequests: Bool = false,
        githubRepos: [String] = [],
        trackedRepos: [String] = [],
        jiraProjects: [String] = [],
        jiraSite: URL? = nil,
        jiraEmail: String? = nil,
        showsCreatedTickets: Bool = true,
        createdTicketStatuses: [String] = ["In Review"],
        hotkey: Hotkey = Hotkey(keyCode: 49, modifiers: [.option]),
        launchAtLogin: Bool = true,
        appearance: AppAppearance = .system
    ) {
        self.refreshInterval = Self.clamp(refreshInterval)
        self.sourceEnabled = sourceEnabled
        self.notificationsEnabled = notificationsEnabled
        self.triggers = triggers
        self.includeTeamReviewRequests = includeTeamReviewRequests
        self.githubRepos = Self.cleanRepos(githubRepos)
        self.trackedRepos = Self.cleanRepos(trackedRepos, limit: Self.maxTrackedRepos)
        self.jiraProjects = Self.cleanProjects(jiraProjects)
        self.jiraSite = jiraSite
        self.jiraEmail = jiraEmail
        self.showsCreatedTickets = showsCreatedTickets
        self.createdTicketStatuses = Self.cleanStatuses(createdTicketStatuses)
        self.hotkey = hotkey
        self.launchAtLogin = launchAtLogin
        self.appearance = appearance
    }

    private static func clamp(_ interval: TimeInterval) -> TimeInterval {
        min(max(interval, intervalRange.lowerBound), intervalRange.upperBound)
    }

    // Missing keys (older or hand-edited settings) fall back to the defaults.
    private enum CodingKeys: String, CodingKey {
        case refreshInterval, sourceEnabled, notificationsEnabled, triggers, includeTeamReviewRequests
        case githubRepos, trackedRepos, jiraProjects, jiraSite, jiraEmail, hotkey, launchAtLogin, appearance
        case showsCreatedTickets, createdTicketStatuses
        /// Before 0.10 there was one project; it becomes the only entry of `jiraProjects`.
        case defaultJiraProject
        /// Before 0.11 there was one repository; it becomes the only entry of `githubRepos`.
        case defaultRepo
    }

    public func encode(to encoder: any Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(refreshInterval, forKey: .refreshInterval)
        try c.encode(sourceEnabled, forKey: .sourceEnabled)
        try c.encode(notificationsEnabled, forKey: .notificationsEnabled)
        try c.encode(triggers, forKey: .triggers)
        try c.encode(includeTeamReviewRequests, forKey: .includeTeamReviewRequests)
        try c.encode(githubRepos, forKey: .githubRepos)
        try c.encode(trackedRepos, forKey: .trackedRepos)
        try c.encode(jiraProjects, forKey: .jiraProjects)
        try c.encodeIfPresent(jiraSite, forKey: .jiraSite)
        try c.encodeIfPresent(jiraEmail, forKey: .jiraEmail)
        try c.encode(showsCreatedTickets, forKey: .showsCreatedTickets)
        try c.encode(createdTicketStatuses, forKey: .createdTicketStatuses)
        try c.encode(hotkey, forKey: .hotkey)
        try c.encode(launchAtLogin, forKey: .launchAtLogin)
        try c.encode(appearance, forKey: .appearance)
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let d = AppSettings()
        self.init(
            refreshInterval: try c.decodeIfPresent(TimeInterval.self, forKey: .refreshInterval) ?? d.refreshInterval,
            sourceEnabled: d.sourceEnabled.merging(
                try c.decodeIfPresent([Source: Bool].self, forKey: .sourceEnabled) ?? [:]) { $1 },
            notificationsEnabled: d.notificationsEnabled.merging(
                try c.decodeIfPresent([Source: Bool].self, forKey: .notificationsEnabled) ?? [:]) { $1 },
            triggers: d.triggers.merging(
                try c.decodeIfPresent([NotificationTrigger: Bool].self, forKey: .triggers) ?? [:]) { $1 },
            includeTeamReviewRequests: try c.decodeIfPresent(Bool.self, forKey: .includeTeamReviewRequests)
                ?? d.includeTeamReviewRequests,
            githubRepos: try c.decodeIfPresent([String].self, forKey: .githubRepos)
                ?? (try c.decodeIfPresent(String.self, forKey: .defaultRepo)).map { [$0] } ?? [],
            trackedRepos: try c.decodeIfPresent([String].self, forKey: .trackedRepos) ?? [],
            jiraProjects: try c.decodeIfPresent([String].self, forKey: .jiraProjects)
                ?? (try c.decodeIfPresent(String.self, forKey: .defaultJiraProject)).map { [$0] } ?? [],
            jiraSite: try c.decodeIfPresent(URL.self, forKey: .jiraSite),
            jiraEmail: try c.decodeIfPresent(String.self, forKey: .jiraEmail),
            showsCreatedTickets: try c.decodeIfPresent(Bool.self, forKey: .showsCreatedTickets) ?? d.showsCreatedTickets,
            createdTicketStatuses: try c.decodeIfPresent([String].self, forKey: .createdTicketStatuses)
                ?? d.createdTicketStatuses,
            hotkey: try c.decodeIfPresent(Hotkey.self, forKey: .hotkey) ?? d.hotkey,
            launchAtLogin: try c.decodeIfPresent(Bool.self, forKey: .launchAtLogin) ?? d.launchAtLogin,
            appearance: try c.decodeIfPresent(AppAppearance.self, forKey: .appearance) ?? d.appearance)
    }

    public static func load(from defaults: UserDefaults) -> AppSettings {
        guard let data = defaults.data(forKey: defaultsKey),
              let settings = try? JSONDecoder().decode(AppSettings.self, from: data)
        else { return AppSettings() }
        return settings
    }

    public func save(to defaults: UserDefaults) {
        guard let data = try? JSONEncoder().encode(self) else { return }
        defaults.set(data, forKey: Self.defaultsKey)
    }

    /// Whether going from `old` to these settings changes what the sources fetch (a switched
    /// source, team review requests, the tracked repositories, the Jira site or e-mail, the
    /// created tickets' statuses), so the shell refetches right away.
    public func requiresRefetch(comparedTo old: AppSettings) -> Bool {
        sourceEnabled != old.sourceEnabled || includeTeamReviewRequests != old.includeTeamReviewRequests
            || trackedRepos != old.trackedRepos
            || jiraSite != old.jiraSite || jiraEmail != old.jiraEmail
            || watchedCreatedTicketStatuses != old.watchedCreatedTicketStatuses
    }

    /// The statuses whose tickets I created are fetched; empty when that view is off.
    public var watchedCreatedTicketStatuses: [String] {
        showsCreatedTickets ? createdTicketStatuses : []
    }

    // MARK: Created tickets' statuses

    /// Each status is one more term of one JQL search; a short list is plenty.
    public static let maxCreatedTicketStatuses = 10

    /// The statuses in what was typed in Settings, e.g. `In Review, QA`: separated by commas
    /// (a status name can have spaces), inner spaces collapsed, each once without regard to case.
    public static func parseStatuses(_ text: String) -> [String] {
        cleanStatuses(text.split(separator: ",").map(String.init))
    }

    /// The statuses as Settings shows them: `In Review, QA`.
    public static func statusesText(_ statuses: [String]) -> String {
        statuses.joined(separator: ", ")
    }

    private static func cleanStatuses(_ statuses: [String]) -> [String] {
        var seen = Set<String>()
        let cleaned = statuses
            .map { $0.split(whereSeparator: \.isWhitespace).joined(separator: " ") }
            .filter { !$0.isEmpty && seen.insert($0.lowercased()).inserted }
        return Array(cleaned.prefix(maxCreatedTicketStatuses))
    }

    // MARK: Defaults pre-fill

    /// Every repository (`owner/name`) of these PRs, the one with the most PRs first (ties
    /// alphabetically), at most `maxGitHubRepos`.
    public static func reposByFrequency(_ prs: [PullRequest]) -> [String] {
        let counts = prs.map(\.repo).reduce(into: [String: Int]()) { $0[$1, default: 0] += 1 }
        let sorted = counts.sorted { ($0.value, $1.key) > ($1.value, $0.key) }.map(\.key)
        return Array(sorted.prefix(maxGitHubRepos))
    }

    // MARK: GitHub repositories

    /// All repositories are asked about in one GitHub request; the list stays short anyway.
    public static let maxGitHubRepos = 10

    /// The tracked repositories filter the PRs GitHub returns; a long list only costs the
    /// filter, but Settings lists them all.
    public static let maxTrackedRepos = 100

    /// The repositories in what was typed in Settings: `owner/name` or a GitHub URL, separated
    /// by commas or spaces, each once (without regard to case), invalid ones left out.
    public static func parseRepos(_ text: String) -> [String] {
        cleanRepos(text.split { $0 == "," || $0.isWhitespace }.map(String.init))
    }

    /// The repositories as Settings shows them: `acme/store, acme/api`.
    public static func reposText(_ repos: [String]) -> String {
        repos.joined(separator: ", ")
    }

    /// Whether this is a plain `owner/name`, safe to put into a GitHub URL or query.
    public static func isRepo(_ text: String) -> Bool {
        text.wholeMatch(of: /[A-Za-z0-9_-]+\/[A-Za-z0-9_.-]+/) != nil && !text.contains("..")
    }

    private static func cleanRepos(_ repos: [String], limit: Int = AppSettings.maxGitHubRepos) -> [String] {
        var seen = Set<String>()
        let cleaned = repos
            .map { raw -> String in
                var repo = raw.trimmingCharacters(in: .whitespaces)
                // A pasted address: the repository is the first two steps of its path
                // (`…/acme/store/pull/12`, `git@github.com:acme/store.git`).
                let hosts = ["https://", "http://", "www.", "github.com/", "git@github.com:"]
                var isAddress = false
                for prefix in hosts where repo.lowercased().hasPrefix(prefix) {
                    repo = String(repo.dropFirst(prefix.count))
                    isAddress = true
                }
                if isAddress {
                    let steps = repo.split(separator: "/", omittingEmptySubsequences: true)
                    repo = steps.prefix(2).joined(separator: "/")
                }
                if repo.hasSuffix(".git") { repo.removeLast(4) }
                return repo
            }
            .filter { isRepo($0) && seen.insert($0.lowercased()).inserted }
        return Array(cleaned.prefix(limit))
    }

    /// Every Jira project of these tickets, the one with the most tickets first (ties
    /// alphabetically), at most `maxJiraProjects`.
    public static func projectsByFrequency(_ tickets: [Ticket]) -> [String] {
        let counts = tickets.map { JiraKey.project(of: $0.key) }.reduce(into: [String: Int]()) { $0[$1, default: 0] += 1 }
        let sorted = counts.sorted { ($0.value, $1.key) > ($1.value, $0.key) }.map(\.key)
        return Array(sorted.prefix(maxJiraProjects))
    }

    // MARK: Jira projects

    /// A bare number costs one lookup per project, so the list stays short.
    public static let maxJiraProjects = 10

    /// The project keys in what was typed in Settings, e.g. `store, WA  ops`: separated by
    /// commas or spaces, upper-cased, each once, invalid ones left out.
    public static func parseProjects(_ text: String) -> [String] {
        cleanProjects(text.split { $0 == "," || $0.isWhitespace }.map(String.init))
    }

    /// The projects as Settings shows them: `STORE, WA`.
    public static func projectsText(_ projects: [String]) -> String {
        projects.joined(separator: ", ")
    }

    private static func cleanProjects(_ projects: [String]) -> [String] {
        var seen = Set<String>()
        let keys = projects
            .map { $0.trimmingCharacters(in: .whitespaces).uppercased() }
            .filter { $0.wholeMatch(of: /[A-Z][A-Z0-9_]*/) != nil && seen.insert($0).inserted }
        return Array(keys.prefix(maxJiraProjects))
    }

}
