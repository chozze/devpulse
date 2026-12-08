import AppKit
import DevPulseCore
import SwiftUI
import UserNotifications

/// The raw value names the tab for the demo's `-DevPulseDemoOpen settings:<tab>`.
enum SettingsTab: String, Hashable {
    case general, github, jira, notifications, updates
}

/// The Settings window (spec §5.4): one tab per area.
struct SettingsView: View {
    @Bindable var model: AppModel

    var body: some View {
        TabView(selection: $model.settingsTab) {
            Tab("General", systemImage: "gearshape", value: .general) { GeneralSettingsView(model: model) }
            Tab("GitHub", systemImage: "chevron.left.forwardslash.chevron.right", value: .github) {
                GitHubSettingsView(model: model)
            }
            Tab("Jira", systemImage: "ticket", value: .jira) { JiraSettingsView(model: model) }
            Tab("Notifications", systemImage: "bell.badge", value: .notifications) {
                NotificationSettingsView(model: model)
            }
            Tab("Updates", systemImage: "arrow.triangle.2.circlepath", value: SettingsTab.updates) {
                UpdateSettingsView(updates: model.updates)
            }
        }
        .frame(width: 520)
        .scenePadding(.top)
        .background(WindowReader { model.settingsPresenter.windowAppeared($0) })
    }
}

// MARK: General

private struct GeneralSettingsView: View {
    @Bindable var model: AppModel

    var body: some View {
        Form {
            Section {
                LabeledContent("Refresh GitHub and Jira every") {
                    // The value right by the arrows that change it.
                    HStack(spacing: 6) {
                        Text("\(refreshMinutes.wrappedValue) min").monospacedDigit()
                        Stepper("Refresh GitHub and Jira every", value: refreshMinutes, in: 1...30)
                            .labelsHidden()
                            .accessibilityValue("\(refreshMinutes.wrappedValue) min")
                            // The first control of the window took the focus and its ring.
                            .focusEffectDisabled()
                    }
                }
                Toggle("Launch at login", isOn: Binding(
                    get: { model.launchesAtLogin }, set: { model.setLaunchAtLogin($0) }))
                if model.loginItemNeedsApproval {
                    Text("Approve DevPulse in System Settings › General › Login Items.")
                        .font(.caption).foregroundStyle(.secondary)
                }
                if let error = model.loginItemError {
                    Text(error).font(.caption).foregroundStyle(.red)
                }
            }
            Section {
                Picker("Appearance", selection: $model.settings.appearance) {
                    ForEach(AppAppearance.allCases, id: \.self) { Text($0.title).tag($0) }
                }
                .pickerStyle(.segmented)
            }
            Section {
                LabeledContent("Quick launcher shortcut") {
                    HotkeyRecorder(hotkey: $model.settings.hotkey)
                }
                if let error = model.hotkeyError {
                    Text(error).font(.caption).foregroundStyle(.red)
                }
            }
            Section {
                LabeledContent("Command line tool") { commandLineTool }
                if let blocker = model.cliInstallBlocker {
                    Text(blocker).font(.caption).foregroundStyle(.secondary)
                } else if let error = model.cliInstallError {
                    Text(error).font(.caption).foregroundStyle(.red)
                }
            } footer: {
                Text("Puts `devpulse` on your PATH for the terminal dashboard.")
                    .font(.caption).foregroundStyle(.secondary)
            }
        }
        .formStyle(.grouped)
        .onAppear {
            model.updateLaunchAtLoginStatus()
            model.updateCLIStatus()
        }
    }

    @ViewBuilder
    private var commandLineTool: some View {
        let canInstall = model.cliInstallBlocker == nil
        switch model.cliStatus {
        case .installed:
            Text("Installed at \(CLIInstall.linkPath)").foregroundStyle(.secondary)
        case .pointsElsewhere(let path):
            HStack {
                Text("\(CLIInstall.linkPath) points to \(path)").foregroundStyle(.secondary)
                Button("Replace", action: model.installCommandLineTool).disabled(!canInstall)
            }
        case .notInstalled:
            Button("Install", action: model.installCommandLineTool).disabled(!canInstall)
        }
    }

    private var refreshMinutes: Binding<Int> {
        Binding(
            get: { Int((model.settings.refreshInterval / 60).rounded()) },
            set: { model.settings.refreshInterval = TimeInterval($0 * 60) })
    }
}

// MARK: GitHub

private struct GitHubSettingsView: View {
    @Bindable var model: AppModel
    /// The repository list as typed; parsed into the settings on every change, but shown as
    /// typed so a trailing comma or space survives until the next key is typed.
    @State private var repos = ""
    /// Whether only the ticked repositories are tracked. Kept apart from the settings, where an
    /// empty list means all repositories, so the list stays open before the first tick.
    @State private var tracksSelected = false

    var body: some View {
        Form {
            Section {
                LabeledContent("Status") { status }
                if model.snapshot.sources.github.state != .ok {
                    Text("DevPulse uses the GitHub CLI. Run `gh auth login` in a terminal, then check again.")
                        .font(.caption).foregroundStyle(.secondary)
                    Button("Check Again", action: model.refreshAll)
                        .disabled(model.isRefreshing)
                }
            }
            Section {
                Toggle("Include team review requests", isOn: $model.settings.includeTeamReviewRequests)
            } footer: {
                Text("Also list pull requests that ask one of your teams for a review.")
                    .font(.caption).foregroundStyle(.secondary)
            }
            Section {
                TextField("Repositories", text: $repos, prompt: Text(placeholderRepos))
                    .onChange(of: repos) { model.settings.githubRepos = AppSettings.parseRepos(repos) }
            } footer: {
                Text("Repositories (owner/name), separated by commas, in which the quick launcher looks up a bare number and `gh <number>`. Empty means the repositories of your pull requests.")
                    .font(.caption).foregroundStyle(.secondary)
            }
            Section {
                Picker("Show pull requests from", selection: $tracksSelected) {
                    Text("All repositories").tag(false)
                    Text("Selected repositories").tag(true)
                }
                .pickerStyle(.radioGroup)
                .onChange(of: tracksSelected) { if !tracksSelected { model.settings.trackedRepos = [] } }
                if tracksSelected {
                    TrackedRepositoriesPicker(model: model)
                }
            } footer: {
                Text(tracksSelected && model.settings.trackedRepos.isEmpty
                     ? "Tick at least one repository; until then the pull requests of all repositories are shown."
                     : "Your pull requests and review requests in other repositories are not shown and do not notify.")
                    .font(.caption).foregroundStyle(.secondary)
            }
        }
        .formStyle(.grouped)
        // The window takes each tab's height; the repository list needs room.
        .frame(height: tracksSelected ? 680 : nil)
        .onAppear {
            repos = AppSettings.reposText(model.settings.githubRepos)
            tracksSelected = !model.settings.trackedRepos.isEmpty
        }
    }

    @ViewBuilder
    private var status: some View {
        let github = model.snapshot.sources.github
        switch github.state {
        case .ok:
            Label(model.githubLogin.map { "Signed in as \($0)" } ?? "Connected", systemImage: "checkmark.circle.fill")
                .foregroundStyle(.green)
        case .error:
            Text(github.message ?? "Error").foregroundStyle(.red)
        case .fetching:
            Text("Checking…").foregroundStyle(.secondary)
        case .disabled:
            Text("Off").foregroundStyle(.secondary)
        case .unconfigured:
            Text("Not configured").foregroundStyle(.secondary)
        }
    }

    /// What an empty list stands for: the repositories of my PRs.
    private var placeholderRepos: String {
        let fromPullRequests = AppSettings.reposByFrequency(model.snapshot.myPullRequests)
        return fromPullRequests.isEmpty ? "owner/name, owner/other" : AppSettings.reposText(fromPullRequests)
    }
}

/// The repositories GitHub lists for me, each with a checkbox: a ticked one is tracked. The
/// filter field also takes an `owner/name` GitHub did not list (anyone's public repository).
private struct TrackedRepositoriesPicker: View {
    @Bindable var model: AppModel
    @State private var repositories: [RepositorySummary]?
    @State private var error: String?
    @State private var isLoading = false
    @State private var filter = ""
    @State private var showsArchived = false

    var body: some View {
        TextField("Filter", text: $filter, prompt: Text("Filter, or type owner/name to add one"))
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 6) {
                if let typed = typedRepository {
                    Toggle(isOn: binding(for: typed)) { Text("Add \(typed)") }
                }
                ForEach(rows) { repository in
                    Toggle(isOn: binding(for: repository.nameWithOwner)) { label(for: repository) }
                }
                if let placeholder {
                    Text(placeholder).foregroundStyle(.secondary)
                }
            }
            .toggleStyle(.checkbox)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.vertical, 4)
        }
        .frame(height: 220)
        HStack {
            Text("\(model.settings.trackedRepos.count) selected").foregroundStyle(.secondary)
            Spacer()
            Toggle("Show archived", isOn: $showsArchived).toggleStyle(.checkbox)
            if isLoading { ProgressView().controlSize(.small) }
            Button("Reload") { Task { await load() } }.disabled(isLoading)
        }
        .task { if repositories == nil { await load() } }
    }

    /// The tracked repositories GitHub did not list first, then GitHub's list; archived ones
    /// only when asked for or tracked; all narrowed by the filter.
    private var rows: [RepositorySummary] {
        let listed = repositories ?? []
        let known = Set(listed.map { $0.nameWithOwner.lowercased() })
        let unlisted = model.settings.trackedRepos
            .filter { !known.contains($0.lowercased()) }
            .map { RepositorySummary(nameWithOwner: $0, isPrivate: false, isArchived: false, pushedAt: nil) }
        let query = filter.trimmingCharacters(in: .whitespaces).lowercased()
        return (unlisted + listed).filter { repository in
            (showsArchived || !repository.isArchived || isTracked(repository.nameWithOwner))
                && (query.isEmpty || repository.nameWithOwner.lowercased().contains(query))
        }
    }

    /// A complete `owner/name` in the filter that is neither listed nor tracked yet.
    private var typedRepository: String? {
        let typed = filter.trimmingCharacters(in: .whitespaces)
        guard AppSettings.isRepo(typed), !isTracked(typed),
              !(repositories ?? []).contains(where: { $0.nameWithOwner.caseInsensitiveCompare(typed) == .orderedSame })
        else { return nil }
        return typed
    }

    private var placeholder: String? {
        if repositories == nil {
            return error.map { "Could not load the repositories: \($0)" } ?? "Loading the repositories from GitHub…"
        }
        return rows.isEmpty && typedRepository == nil ? "No repository matches." : nil
    }

    private func label(for repository: RepositorySummary) -> some View {
        HStack(spacing: 6) {
            Text(repository.nameWithOwner)
            if repository.isPrivate {
                Image(systemName: "lock").foregroundStyle(.secondary).help("Private")
            }
            if repository.isArchived {
                Text("archived").font(.caption).foregroundStyle(.secondary)
            }
        }
    }

    private func isTracked(_ name: String) -> Bool {
        model.settings.trackedRepos.contains { $0.caseInsensitiveCompare(name) == .orderedSame }
    }

    private func binding(for name: String) -> Binding<Bool> {
        Binding(
            get: { isTracked(name) },
            set: { on in
                var tracked = model.settings.trackedRepos.filter { $0.caseInsensitiveCompare(name) != .orderedSame }
                if on { tracked.append(name) }
                model.settings.trackedRepos = tracked
            })
    }

    private func load() async {
        isLoading = true
        defer { isLoading = false }
        do {
            repositories = try await model.repositories()
            error = nil
        } catch {
            self.error = error.localizedDescription
        }
    }
}

// MARK: Jira

private struct JiraSettingsView: View {
    @Bindable var model: AppModel
    @State private var site = ""
    @State private var email = ""
    @State private var token = ""
    @State private var hasStoredToken = false
    @State private var result: Result<String, any Error>?
    @State private var isTesting = false
    /// The project list as typed; parsed into the settings on every change, but shown as typed
    /// so a trailing comma or space survives until the next key is typed.
    @State private var projects = ""
    /// The watched statuses as typed; applied on Return or when the field loses focus, since
    /// each change refetches and a half-typed status would make Jira refuse the search.
    @State private var statuses = ""
    @FocusState private var statusesFocused: Bool

    var body: some View {
        Form {
            Section {
                TextField("Site", text: $site, prompt: Text("acme.atlassian.net"))
                TextField("E-mail", text: $email, prompt: Text("you@acme.com"))
                    .textContentType(.username)
                SecureField("API token", text: $token,
                            prompt: Text(hasStoredToken ? "Saved in Keychain — leave empty to keep" : "Paste your API token"))
            } footer: {
                VStack(alignment: .leading, spacing: 4) {
                    Link("Create an API token at id.atlassian.com",
                         destination: URL(string: "https://id.atlassian.com/manage-profile/security/api-tokens")!)
                    Text("The token is stored in your login Keychain, never in the settings file.")
                        .foregroundStyle(.secondary)
                }
                .font(.caption)
            }
            Section {
                HStack {
                    resultLine
                    Spacer()
                    if isTesting { ProgressView().controlSize(.small) }
                    Button("Test Connection", action: test).disabled(isTesting)
                    Button("Save", action: save).keyboardShortcut(.defaultAction)
                }
            }
            Section {
                TextField("Projects", text: $projects,
                          prompt: Text(placeholderProjects))
                    .onChange(of: projects) { model.settings.jiraProjects = AppSettings.parseProjects(projects) }
            } footer: {
                Text("Project keys, separated by commas, in which the quick launcher looks up a bare number and `jira <number>`. Empty means the projects of your tickets.")
                    .font(.caption).foregroundStyle(.secondary)
            }
            Section {
                Toggle("Show tickets I created", isOn: $model.settings.showsCreatedTickets)
                TextField("In status", text: $statuses, prompt: Text("In Review"))
                    .focused($statusesFocused)
                    .onSubmit(applyStatuses)
                    .onChange(of: statusesFocused) { if !statusesFocused { applyStatuses() } }
                    .onDisappear(perform: applyStatuses)
                    .disabled(!model.settings.showsCreatedTickets)
            } footer: {
                Text("Tickets you reported that are in one of these statuses, whoever works on them, in their own section of the menu bar window and the terminal dashboard. Status names as Jira shows them, separated by commas.")
                    .font(.caption).foregroundStyle(.secondary)
            }
        }
        .formStyle(.grouped)
        // Taller than the other tabs: the window takes each tab's height, and this one has the
        // most sections.
        .frame(height: 530)
        .onAppear(perform: load)
    }

    @ViewBuilder
    private var resultLine: some View {
        switch result {
        case .success(let text):
            Label(text, systemImage: "checkmark.circle.fill").foregroundStyle(.green)
        case .failure(let error):
            Text(error.localizedDescription).foregroundStyle(.red)
        case nil:
            EmptyView()
        }
    }

    /// What an empty list stands for: the projects of my tickets.
    private var placeholderProjects: String {
        let fromTickets = AppSettings.projectsByFrequency(model.snapshot.tickets)
        return fromTickets.isEmpty ? "KEY, OTHER" : AppSettings.projectsText(fromTickets)
    }

    private func load() {
        projects = AppSettings.projectsText(model.settings.jiraProjects)
        statuses = AppSettings.statusesText(model.settings.createdTicketStatuses)
        site = model.settings.jiraSite?.absoluteString ?? ""
        email = model.settings.jiraEmail ?? ""
        hasStoredToken = model.storedJiraToken(for: model.settings.jiraEmail)
    }

    /// An emptied field keeps the statuses; the switch turns the view off.
    private func applyStatuses() {
        let parsed = AppSettings.parseStatuses(statuses)
        if !parsed.isEmpty, parsed != model.settings.createdTicketStatuses {
            model.settings.createdTicketStatuses = parsed
        }
        statuses = AppSettings.statusesText(model.settings.createdTicketStatuses)
    }

    private func save() {
        // Save does not take the focus, so the field's own apply would not run before `load()`.
        applyStatuses()
        do {
            try model.saveJira(site: site, email: email, token: token)
            token = ""
            load()
            result = .success("Saved")
        } catch {
            result = .failure(error)
        }
    }

    private func test() {
        isTesting = true
        result = nil
        Task {
            do {
                let count = try await model.testJira(site: site, email: email, token: token)
                result = .success("Connected — \(count) open ticket\(count == 1 ? "" : "s")")
            } catch {
                result = .failure(error)
            }
            isTesting = false
        }
    }
}

// MARK: Notifications

private struct NotificationSettingsView: View {
    @Bindable var model: AppModel

    var body: some View {
        Form {
            if model.notifier.authorization == .denied {
                Section {
                    HStack {
                        Text("Notifications are turned off for DevPulse in System Settings.")
                            .foregroundStyle(.secondary)
                        Spacer()
                        Button("Open System Settings") {
                            NSWorkspace.shared.open(URL(string: "x-apple.systempreferences:com.apple.Notifications-Settings.extension")!)
                        }
                    }
                }
            }
            ForEach(Source.allCases, id: \.self) { source in
                Section {
                    ForEach(NotificationTrigger.allCases.filter { $0.source == source }, id: \.self) { trigger in
                        Toggle(trigger.label, isOn: binding(for: trigger))
                            .disabled(!isEnabled(source))
                            .help(trigger == .teamReviewRequest && !model.settings.includeTeamReviewRequests
                                  ? "Needs “Include team review requests” in GitHub" : "")
                    }
                } header: {
                    Toggle(isOn: binding(for: source)) {
                        Text(source.label).font(.headline)
                    }
                }
            }
        }
        .formStyle(.grouped)
        .task { await model.notifier.updateAuthorization() }
    }

    /// The source's notification master switch; the source stays fetched and shown either way.
    private func isEnabled(_ source: Source) -> Bool { model.settings.notificationsEnabled[source] ?? true }

    private func binding(for source: Source) -> Binding<Bool> {
        Binding(get: { isEnabled(source) }, set: { model.settings.notificationsEnabled[source] = $0 })
    }

    private func binding(for trigger: NotificationTrigger) -> Binding<Bool> {
        Binding(
            get: { model.settings.triggers[trigger] ?? trigger.defaultEnabled },
            set: { model.settings.triggers[trigger] = $0 })
    }
}

private extension Source {
    var label: String {
        switch self {
        case .github: "GitHub"
        case .jira: "Jira"
        case .claude: "Claude Code"
        }
    }
}

private extension NotificationTrigger {
    var label: String {
        switch self {
        case .directReviewRequest: "Review requested from you"
        case .teamReviewRequest: "Review requested from one of your teams"
        case .prHumanComment: "New comment or review by a person"
        case .prCopilotComment: "New comment or review by Copilot"
        case .prBotComment: "New comment by another bot (CI, Sonar, Dependabot…)"
        case .ciFinished: "CI finished (passed, failed or errored)"
        case .jiraHumanComment: "New comment by a person"
        case .jiraAutomationComment: "New comment by Jira automation or an app"
        case .jiraCreatedTicketStatus: "A ticket you created reached a watched status"
        case .claudeWaiting: "A session is waiting for your input"
        case .claudeFinished: "A session finished its work"
        }
    }
}

// MARK: Updates

private struct UpdateSettingsView: View {
    @Bindable var updates: UpdateService

    var body: some View {
        Form {
            Section {
                Toggle("Check for updates automatically", isOn: $updates.automaticallyChecks)
                LabeledContent("DevPulse \(version)") {
                    Button("Check Now", action: updates.checkNow)
                        .disabled(!updates.canCheck)
                }
            } footer: {
                Text("DevPulse asks at every launch whether a newer version exists and installs it only after you agree.")
                    .font(.caption).foregroundStyle(.secondary)
            }
        }
        .formStyle(.grouped)
    }

    private var version: String {
        Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? ""
    }
}
