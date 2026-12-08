import Foundation
import Synchronization
import Testing
@testable import DevPulseCore

private final class FakeTokens: GitHubTokenProviding {
    let calls = Mutex<[Bool]>([])
    func token(forceRefresh: Bool) async throws -> String {
        calls.withLock { $0.append(forceRefresh) }
        return forceRefresh ? "fresh-token" : "old-token"
    }
}

private final class FakeTransport: HTTPTransport {
    let statuses: Mutex<[Int]>
    let body: Data
    let requests = Mutex<[URLRequest]>([])

    init(statuses: [Int] = [200], body: Data) {
        self.statuses = Mutex(statuses)
        self.body = body
    }

    func send(_ request: URLRequest) async throws -> (Data, HTTPURLResponse) {
        requests.withLock { $0.append(request) }
        let status = statuses.withLock { $0.count > 1 ? $0.removeFirst() : ($0.first ?? 200) }
        let response = HTTPURLResponse(url: request.url!, statusCode: status, httpVersion: nil, headerFields: nil)!
        return (body, response)
    }
}

@Suite("GitHub source")
struct GitHubTests {

    private static let fixtureURL = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent()
        .appendingPathComponent("Fixtures/github-response.json")

    private static func fixture() throws -> Data { try Data(contentsOf: fixtureURL) }

    private static func fetch(team: Bool) async throws -> GitHubResult {
        let source = GitHubSource(tokens: FakeTokens(), transport: FakeTransport(body: try fixture()))
        return try await source.fetch(includeTeamRequests: team)
    }

    @Test("Maps repo, checks, review state and the Jira key")
    func mapping() async throws {
        let result = try await Self.fetch(team: false)
        #expect(result.viewerLogin == "me-synthetic")
        #expect(result.mine.map(\.number) == [101, 102, 103, 104, 105])
        #expect(result.mine.map(\.checks) == [.success, .pending, .failure, .error, .none])
        let first = result.mine[0]
        #expect(first.repo == "acme/widgets")
        #expect(first.id == "PR_widgets_101")
        #expect(first.headBranch == "feature/STORE-999-other")
        #expect(first.jiraKey == "STORE-100")  // the title wins over the branch
        #expect(first.reviewDecision == .approved)
        #expect(first.approvals == 2)
        #expect(first.pendingReviewers == 0)
        #expect(first.requestedDirectly == true)
        #expect(first.updatedAt == Date(timeIntervalSince1970: 1_795_082_400))  // 2026-11-19T10:00:00Z
        #expect(result.mine[1].jiraKey == "STORE-200")  // from the branch
        #expect(result.mine[1].pendingReviewers == 2)
        #expect(result.mine[2].jiraKey == nil)
        #expect(result.mine[2].reviewDecision == .changesRequested)
    }

    @Test("Maps the head repository, which differs for a PR from a fork")
    func headRepository() async throws {
        let mine = try await Self.fetch(team: false).mine
        #expect(mine[0].headRepo == "fork-owner/widgets")
        #expect(mine[0].repo == "acme/widgets")
        // A deleted fork comes back as null, an older answer without the field as missing.
        #expect(mine[1].headRepo == nil)
        #expect(mine[2].headRepo == nil)
    }

    @Test("Classifies the author kind")
    func authorKind() async throws {
        let comments = try await Self.fetch(team: false).mine[0].recentComments
        let kinds = Dictionary(uniqueKeysWithValues: comments.map { ($0.author, $0.authorKind) })
        #expect(kinds["alice"] == .human)
        #expect(kinds["bob"] == .human)
        #expect(kinds["ci-helper"] == .bot)
        #expect(kinds["Copilot"] == .copilot)  // a Bot whose login contains "copilot"
        #expect(kinds["copilot-fan"] == .human)  // a User is human even with "copilot" in the login
        #expect(comments.first { $0.author == "alice" }?.authorName == "Alice Example")
        #expect(comments.first { $0.author == "ci-helper" }?.authorName == nil)
    }

    @Test("Merges comments and reviews, newest first")
    func recentComments() async throws {
        let pr = try await Self.fetch(team: false).mine[0]
        #expect(pr.recentComments.map(\.id) == ["PRR_1", "IC_2", "IC_1", "IC_3", "PRR_2"])
        #expect(pr.commentCount == 5)
        #expect(pr.lastCommentAt == pr.recentComments.first?.createdAt)
        let quiet = try await Self.fetch(team: false).mine[4]
        #expect(quiet.recentComments.isEmpty && quiet.lastCommentAt == nil)
    }

    @Test("Without team requests only direct ones are returned")
    func directOnly() async throws {
        let result = try await Self.fetch(team: false)
        #expect(result.reviewRequests.map(\.number) == [201])
        #expect(result.reviewRequests[0].requestedDirectly == true)
    }

    @Test("Team-only requests are flagged and not duplicated")
    func teamRequests() async throws {
        let result = try await Self.fetch(team: true)
        #expect(result.reviewRequests.map(\.number) == [201, 202])
        #expect(result.reviewRequests.map(\.requestedDirectly) == [true, false])
    }

    @Test("Sends one GraphQL POST with the aliased searches")
    func requestShape() async throws {
        let tokens = FakeTokens()
        let transport = FakeTransport(body: try Self.fixture())
        let source = GitHubSource(tokens: tokens, transport: transport)
        _ = try await source.fetch(includeTeamRequests: true)
        let requests = transport.requests.withLock { $0 }
        #expect(requests.count == 1)
        let request = requests[0]
        #expect(request.url?.absoluteString == "https://api.github.com/graphql")
        #expect(request.httpMethod == "POST")
        #expect(request.value(forHTTPHeaderField: "Authorization") == "Bearer old-token")
        let body = try #require(request.httpBody)
        let query = try #require(
            (JSONSerialization.jsonObject(with: body) as? [String: Any])?["query"] as? String)
        #expect(query.contains("viewer"))
        #expect(query.contains("is:open is:pr author:@me archived:false"))
        #expect(query.contains("is:open is:pr user-review-requested:@me"))
        #expect(query.contains("is:open is:pr review-requested:@me"))
        #expect(query.contains("first: 50"))
        #expect(query.contains("headRepository { nameWithOwner }"))

        let noTeam = FakeTransport(body: try Self.fixture())
        _ = try await GitHubSource(tokens: tokens, transport: noTeam).fetch(includeTeamRequests: false)
        let body2 = try #require(noTeam.requests.withLock { $0 }[0].httpBody)
        let query2 = try #require(
            (JSONSerialization.jsonObject(with: body2) as? [String: Any])?["query"] as? String)
        #expect(!query2.contains("team:"))
    }

    private static func query(of request: URLRequest) throws -> String {
        let body = try #require(request.httpBody)
        return try #require((JSONSerialization.jsonObject(with: body) as? [String: Any])?["query"] as? String)
    }

    @Test("Tracked repositories narrow the searches and filter the answer")
    func trackedRepositories() async throws {
        let transport = FakeTransport(body: try Self.fixture())
        let source = GitHubSource(tokens: FakeTokens(), transport: transport)
        let result = try await source.fetch(includeTeamRequests: true, repos: ["ACME/gizmos", "bad repo"])
        #expect(result.mine.isEmpty)
        #expect(result.reviewRequests.map(\.number) == [201, 202])
        let query = try Self.query(of: try #require(transport.requests.withLock { $0.first }))
        #expect(query.contains(#"is:open is:pr author:@me archived:false repo:ACME/gizmos""#))
        #expect(query.contains(#"is:open is:pr user-review-requested:@me repo:ACME/gizmos""#))
        #expect(query.contains(#"is:open is:pr review-requested:@me repo:ACME/gizmos""#))
        #expect(!query.contains("bad repo"))
    }

    @Test("A repository list too long for one search only filters the answer")
    func manyTrackedRepositories() async throws {
        let repos = ["acme/widgets"] + (1...20).map { "some-organisation/repository-\($0)" }
        let transport = FakeTransport(body: try Self.fixture())
        let source = GitHubSource(tokens: FakeTokens(), transport: transport)
        let result = try await source.fetch(includeTeamRequests: true, repos: repos)
        #expect(result.mine.map(\.number) == [101, 102, 103, 104, 105])
        #expect(result.reviewRequests.isEmpty)
        let query = try Self.query(of: try #require(transport.requests.withLock { $0.first }))
        #expect(!query.contains("repo:"))
        #expect(GitHubQuery.terms("is:pr", repos: []) == "is:pr")
        #expect(GitHubQuery.terms("is:pr", repos: ["a/b", "c/d"]) == "is:pr repo:a/b repo:c/d")
        #expect(GitHubQuery.terms("is:pr", repos: repos) == "is:pr")
    }

    private static let repositoryPage = """
        { "data": { "viewer": {
            "repositoriesContributedTo": { "nodes": [
                { "nameWithOwner": "other/lib", "isPrivate": false, "isArchived": false, "pushedAt": "2026-11-01T10:00:00Z" },
                { "nameWithOwner": "acme/store", "isPrivate": true, "isArchived": false, "pushedAt": "2026-11-20T10:00:00Z" } ] },
            "repositories": { "pageInfo": { "hasNextPage": %@, "endCursor": "c1" }, "nodes": [
                { "nameWithOwner": "Acme/Store", "isPrivate": true, "isArchived": false, "pushedAt": "2026-11-20T10:00:00Z" },
                { "nameWithOwner": "acme/old", "isPrivate": false, "isArchived": true, "pushedAt": "2020-01-01T00:00:00Z" },
                { "nameWithOwner": "acme/api", "isPrivate": true, "isArchived": false, "pushedAt": "2026-11-20T10:00:00Z" },
                null ] } } } }
        """

    @Test("Lists the repositories to track: each once, newest push first")
    func repositoryList() async throws {
        let transport = FakeTransport(body: Data(String(format: Self.repositoryPage, "false").utf8))
        let repos = try await GitHubSource(tokens: FakeTokens(), transport: transport).fetchRepositories()
        #expect(repos.map(\.nameWithOwner) == ["acme/api", "acme/store", "other/lib", "acme/old"])
        #expect(repos.map(\.isPrivate) == [true, true, false, false])
        #expect(repos.map(\.isArchived) == [false, false, false, true])
        let requests = transport.requests.withLock { $0 }
        #expect(requests.count == 1)
        let query = try Self.query(of: requests[0])
        #expect(query.contains("affiliations: [OWNER, COLLABORATOR, ORGANIZATION_MEMBER]"))
        #expect(query.contains("repositoriesContributedTo"))
    }

    @Test("Follows the repository pages up to the limit; only the first asks for contributions")
    func repositoryPages() async throws {
        let transport = FakeTransport(body: Data(String(format: Self.repositoryPage, "true").utf8))
        let repos = try await GitHubSource(tokens: FakeTokens(), transport: transport).fetchRepositories()
        #expect(repos.count == 4)
        let requests = transport.requests.withLock { $0 }
        #expect(requests.count == GitHubQuery.maxRepositoryPages)
        let second = try #require(JSONSerialization.jsonObject(with: requests[1].httpBody ?? Data()) as? [String: Any])
        #expect((second["variables"] as? [String: Any])?["after"] as? String == "c1")
        #expect(!(second["query"] as? String ?? "").contains("repositoriesContributedTo"))
    }

    @Test("A repository list retries a 401 once and throws GraphQL errors without data")
    func repositoryListFailures() async throws {
        let rejected = FakeTransport(statuses: [401, 401], body: Data())
        let tokens = FakeTokens()
        await #expect(throws: GitHubError.unauthorized) {
            try await GitHubSource(tokens: tokens, transport: rejected).fetchRepositories()
        }
        #expect(tokens.calls.withLock { $0 } == [false, true])
        let failing = FakeTransport(body: Data(#"{"errors":[{"message":"Bad credentials"}]}"#.utf8))
        await #expect(throws: GitHubError.graphQL(["Bad credentials"])) {
            try await GitHubSource(tokens: FakeTokens(), transport: failing).fetchRepositories()
        }
    }

    private static let store7 = PullRequestRef(repo: "acme/store", number: 7)
    private static let api8 = PullRequestRef(repo: "acme/api", number: 8)
    private static let gone9 = PullRequestRef(repo: "acme/gone", number: 9)

    /// A batch answer: p0 found (acme/store#7), p1 a repo without that PR, p2 a repo I cannot see.
    private static func lookupBody(state: String = "OPEN", draft: Bool = false) -> Data {
        Data("""
            { "data": {
                "p0": { "pullRequest": { "number": 7, "title": "Faster checkout", "state": "\(state)",
                                         "isDraft": \(draft), "url": "https://github.com/acme/store/pull/7" } },
                "p1": { "pullRequest": null },
                "p2": null },
              "errors": [ { "type": "NOT_FOUND", "path": ["p1", "pullRequest"], "message": "Could not resolve to a PullRequest" },
                          { "type": "NOT_FOUND", "path": ["p2"], "message": "Could not resolve to a Repository" } ] }
            """.utf8)
    }

    @Test("Looks PRs up in several repositories with one GraphQL request")
    func pullRequestLookup() async throws {
        let transport = FakeTransport(body: Self.lookupBody())
        let source = GitHubSource(tokens: FakeTokens(), transport: transport)
        let lookup = try await source.fetchPullRequests([Self.store7, Self.api8, Self.gone9])
        #expect(lookup.found == [Self.store7: PullRequestSummary(
            repo: "acme/store", number: 7, title: "Faster checkout", state: .open,
            url: "https://github.com/acme/store/pull/7")])
        #expect(lookup.missing == [Self.api8, Self.gone9])
        let requests = transport.requests.withLock { $0 }
        #expect(requests.count == 1)
        let request = try #require(requests.first)
        #expect(request.url == GitHubQuery.endpoint)
        #expect(request.httpMethod == "POST")
        // The repositories and numbers travel as variables, never inside the query text.
        let body = try #require(JSONSerialization.jsonObject(with: request.httpBody ?? Data()) as? [String: Any])
        let query = try #require(body["query"] as? String)
        #expect(!query.contains("acme"))
        #expect(query.contains("p2: repository(owner: $o2, name: $n2)"))
        let variables = try #require(body["variables"] as? [String: Any])
        #expect(variables["o1"] as? String == "acme")
        #expect(variables["n1"] as? String == "api")
        #expect(variables["k1"] as? Int == 8)
    }

    @Test("Maps draft, merged and closed PRs")
    func pullRequestStates() async throws {
        func state(_ body: Data) async throws -> PullRequestSummary.State? {
            try await GitHubSource(tokens: FakeTokens(), transport: FakeTransport(body: body))
                .fetchPullRequests([Self.store7]).found[Self.store7]?.state
        }
        #expect(try await state(Self.lookupBody(draft: true)) == .draft)
        #expect(try await state(Self.lookupBody(state: "MERGED")) == .merged)
        #expect(try await state(Self.lookupBody(state: "CLOSED")) == .closed)
    }

    @Test("A 401 retries once with a fresh token; other failures throw")
    func pullRequestLookupFailures() async throws {
        let tokens = FakeTokens()
        let transport = FakeTransport(statuses: [401, 200], body: Self.lookupBody())
        let retried = try await GitHubSource(tokens: tokens, transport: transport).fetchPullRequests([Self.store7])
        #expect(retried.found[Self.store7]?.title == "Faster checkout")
        #expect(tokens.calls.withLock { $0 } == [false, true])
        let failing = GitHubSource(tokens: FakeTokens(), transport: FakeTransport(statuses: [500], body: Data()))
        await #expect(throws: GitHubError.http(500)) { try await failing.fetchPullRequests([Self.store7]) }
        let noData = Data(#"{ "errors": [ { "message": "API rate limit exceeded" } ] }"#.utf8)
        let limited = GitHubSource(tokens: FakeTokens(), transport: FakeTransport(body: noData))
        await #expect(throws: GitHubError.graphQL(["API rate limit exceeded"])) {
            try await limited.fetchPullRequests([Self.store7])
        }
    }

    @Test("A repository GitHub refuses, or another error, is neither found nor missing")
    func pullRequestLookupForbidden() async throws {
        let body = Data("""
            { "data": { "p0": null, "p1": null, "p2": { "pullRequest": null } },
              "errors": [ { "type": "FORBIDDEN", "path": ["p0"], "message": "SAML enforcement" },
                          { "path": ["p1"], "message": "Something went wrong" },
                          { "type": "NOT_FOUND", "path": ["p2", "pullRequest"], "message": "Could not resolve" } ] }
            """.utf8)
        let lookup = try await GitHubSource(tokens: FakeTokens(), transport: FakeTransport(body: body))
            .fetchPullRequests([Self.store7, Self.api8, Self.gone9])
        #expect(lookup.found.isEmpty)
        #expect(lookup.missing == [Self.gone9])
    }

    @Test("A number GraphQL cannot hold is missing without being sent")
    func pullRequestLookupHugeNumber() async throws {
        let transport = FakeTransport(body: Self.lookupBody())
        let huge = PullRequestRef(repo: "acme/store", number: Int(Int32.max) + 1)
        let lookup = try await GitHubSource(tokens: FakeTokens(), transport: transport).fetchPullRequests([huge])
        #expect(lookup.missing == [huge])
        #expect(transport.requests.withLock { $0.isEmpty })
    }

    @Test("Searches a ticket's PRs in the repositories with one GraphQL request")
    func pullRequestSearch() async throws {
        let body = Data("""
            { "data": { "search": { "nodes": [
                { "number": 5, "title": "STORE-7 checkout", "state": "OPEN", "isDraft": true,
                  "url": "https://github.com/acme/store/pull/5", "headRefName": "feature/STORE-7",
                  "repository": { "nameWithOwner": "acme/store" } },
                { } ] } } }
            """.utf8)
        let transport = FakeTransport(body: body)
        let source = GitHubSource(tokens: FakeTokens(), transport: transport)
        let found = try await source.searchPullRequests(PullRequestSearch(key: "STORE-7", repos: ["acme/store", "acme/api"]))
        #expect(found == [PullRequestSummary(
            repo: "acme/store", number: 5, title: "STORE-7 checkout", state: .draft,
            url: "https://github.com/acme/store/pull/5", headBranch: "feature/STORE-7")])
        let request = try #require(transport.requests.withLock { $0.first })
        let json = try #require(JSONSerialization.jsonObject(with: request.httpBody ?? Data()) as? [String: Any])
        let query = try #require(json["query"] as? String)
        #expect(!query.contains("acme") && !query.contains("STORE"))
        let variables = try #require(json["variables"] as? [String: Any])
        #expect(variables["q"] as? String == #""STORE-7" in:title,body is:pr repo:acme/store repo:acme/api"#)
    }

    @Test("A search retries a 401 once and throws GraphQL errors without data")
    func pullRequestSearchFailures() async throws {
        let search = PullRequestSearch(key: "STORE-7", repos: ["acme/store"])
        let empty = Data(#"{ "data": { "search": { "nodes": [] } } }"#.utf8)
        let tokens = FakeTokens()
        let retried = GitHubSource(tokens: tokens, transport: FakeTransport(statuses: [401, 200], body: empty))
        #expect(try await retried.searchPullRequests(search).isEmpty)
        #expect(tokens.calls.withLock { $0 } == [false, true])
        let noData = Data(#"{ "data": null, "errors": [ { "message": "API rate limit exceeded" } ] }"#.utf8)
        let limited = GitHubSource(tokens: FakeTokens(), transport: FakeTransport(body: noData))
        await #expect(throws: GitHubError.graphQL(["API rate limit exceeded"])) { try await limited.searchPullRequests(search) }
    }

    @Test("Searches PR titles for words in the repositories")
    func pullRequestTextSearch() async throws {
        let body = Data(#"{ "data": { "search": { "nodes": [ { "number": 4, "title": "Invoice PDF", "state": "MERGED", "isDraft": false, "url": "https://github.com/acme/store/pull/4", "headRefName": "b", "repository": { "nameWithOwner": "acme/store" } } ] } } }"#.utf8)
        let transport = FakeTransport(body: body)
        let source = GitHubSource(tokens: FakeTokens(), transport: transport)
        let found = try await source.searchPullRequests(words: ["invoice", "pdf"], repos: ["acme/store", "bad repo"])
        #expect(found.map(\.title) == ["Invoice PDF"])
        let request = try #require(transport.requests.withLock { $0.first })
        let json = try #require(JSONSerialization.jsonObject(with: request.httpBody ?? Data()) as? [String: Any])
        let variables = try #require(json["variables"] as? [String: Any])
        #expect(variables["q"] as? String == "invoice pdf in:title is:pr repo:acme/store")
        #expect(try await source.searchPullRequests(words: [], repos: ["acme/store"]).isEmpty)
        #expect(try await source.searchPullRequests(words: ["x"], repos: []).isEmpty)
        #expect(transport.requests.withLock { $0.count } == 1)
    }

    @Test("A search with a bad key or no usable repository sends nothing")
    func pullRequestSearchInvalid() async throws {
        let transport = FakeTransport(body: Data())
        let source = GitHubSource(tokens: FakeTokens(), transport: transport)
        #expect(try await source.searchPullRequests(PullRequestSearch(key: "store 7", repos: ["acme/store"])).isEmpty)
        #expect(try await source.searchPullRequests(PullRequestSearch(key: "STORE-7", repos: [])).isEmpty)
        #expect(try await source.searchPullRequests(PullRequestSearch(key: "STORE-7", repos: ["a b/c"])).isEmpty)
        #expect(transport.requests.withLock { $0.isEmpty })
    }

    @Test("Aliases the answer leaves out are neither found nor missing")
    func pullRequestLookupPartial() async throws {
        let body = Data(#"{ "data": { } }"#.utf8)
        let lookup = try await GitHubSource(tokens: FakeTokens(), transport: FakeTransport(body: body))
            .fetchPullRequests([Self.store7])
        #expect(lookup.found.isEmpty)
        #expect(lookup.missing.isEmpty)
    }

    @Test("A repo that is not owner/name is missing without a request; no refs, no request")
    func pullRequestInvalidRepo() async throws {
        let transport = FakeTransport(body: Self.lookupBody())
        let source = GitHubSource(tokens: FakeTokens(), transport: transport)
        let refs = ["store", "a/b/c", "../x", "a b/c", "a/b?x=1"].map { PullRequestRef(repo: $0, number: 7) }
        let lookup = try await source.fetchPullRequests(refs)
        #expect(lookup.missing == Set(refs))
        #expect(try await source.fetchPullRequests([]) == PullRequestLookup())
        #expect(transport.requests.withLock { $0.isEmpty })
    }

    @Test("A 401 refreshes the token once and retries")
    func tokenRefresh() async throws {
        let tokens = FakeTokens()
        let transport = FakeTransport(statuses: [401, 200], body: try Self.fixture())
        let result = try await GitHubSource(tokens: tokens, transport: transport).fetch(includeTeamRequests: false)
        #expect(result.mine.count == 5)
        #expect(tokens.calls.withLock { $0 } == [false, true])
        let auth = transport.requests.withLock { $0 }.map { $0.value(forHTTPHeaderField: "Authorization") }
        #expect(auth == ["Bearer old-token", "Bearer fresh-token"])
    }

    @Test("A second 401 throws unauthorized")
    func secondUnauthorized() async throws {
        let tokens = FakeTokens()
        let transport = FakeTransport(statuses: [401], body: Data())
        await #expect(throws: GitHubError.unauthorized) {
            try await GitHubSource(tokens: tokens, transport: transport).fetch(includeTeamRequests: false)
        }
        #expect(tokens.calls.withLock { $0 } == [false, true])
        #expect(transport.requests.withLock { $0 }.count == 2)
    }

    @Test("Other HTTP statuses and bad bodies become errors")
    func otherErrors() async throws {
        await #expect(throws: GitHubError.http(502)) {
            try await GitHubSource(tokens: FakeTokens(), transport: FakeTransport(statuses: [502], body: Data()))
                .fetch(includeTeamRequests: false)
        }
        await #expect {
            try await GitHubSource(tokens: FakeTokens(), transport: FakeTransport(body: Data("{}".utf8)))
                .fetch(includeTeamRequests: false)
        } throws: { error in
            if case GitHubError.decoding = error { return true }
            return false
        }
    }

    @Test("GraphQL errors without data throw with the messages")
    func graphQLErrors() async throws {
        let body = Data(#"{"errors":[{"type":"RATE_LIMITED","message":"API rate limit exceeded"}]}"#.utf8)
        await #expect(throws: GitHubError.graphQL(["API rate limit exceeded"])) {
            try await GitHubSource(tokens: FakeTokens(), transport: FakeTransport(body: body))
                .fetch(includeTeamRequests: false)
        }
    }

    @Test("Partial data with errors is returned with warnings")
    func partialData() async throws {
        var json = try #require(JSONSerialization.jsonObject(with: try Self.fixture()) as? [String: Any])
        json["errors"] = [["message": "Resource not accessible"]]
        let body = try JSONSerialization.data(withJSONObject: json)
        let result = try await GitHubSource(tokens: FakeTokens(), transport: FakeTransport(body: body))
            .fetch(includeTeamRequests: false)
        #expect(result.mine.count == 5)
        #expect(result.warnings == ["Resource not accessible"])
        #expect(try await Self.fetch(team: false).warnings.isEmpty)
    }
}

@Suite("gh token provider")
struct GhCLITokenProviderTests {

    private func script(_ body: String) throws -> URL {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let url = dir.appendingPathComponent("gh")
        try "#!/bin/sh\n\(body)\n".write(to: url, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: url.path)
        return url
    }

    @Test("Returns the trimmed token")
    func token() async throws {
        let gh = try script("echo synthetic-token")
        let provider = GhCLITokenProvider(executable: gh)
        #expect(try await provider.token(forceRefresh: false) == "synthetic-token")
    }

    @Test("A hanging gh is terminated at the deadline")
    func timeout() async throws {
        let gh = try script("exec sleep 30")
        let provider = GhCLITokenProvider(executable: gh, timeout: 0.2)
        let started = ContinuousClock.now
        await #expect(throws: GitHubError.ghTimedOut) {
            try await provider.token(forceRefresh: true)
        }
        #expect(ContinuousClock.now - started < .seconds(5))
    }

    @Test("A failing gh means not logged in")
    func notLoggedIn() async throws {
        let gh = try script("exit 1")
        await #expect(throws: GitHubError.notLoggedIn) {
            try await GhCLITokenProvider(executable: gh).token(forceRefresh: false)
        }
    }

    /// A `gh` that counts its runs in a file next to it.
    private func countingScript() throws -> (gh: URL, runs: () -> Int) {
        let gh = try script("echo run >> \"$(dirname \"$0\")/runs\"\necho synthetic-token")
        let log = gh.deletingLastPathComponent().appendingPathComponent("runs")
        return (gh, { ((try? String(contentsOf: log, encoding: .utf8)) ?? "").split(separator: "\n").count })
    }

    @Test("The token is read once and reused by later fetches")
    func tokenCached() async throws {
        let (gh, runs) = try countingScript()
        let source = GitHubSource(
            tokens: GhCLITokenProvider(executable: gh),
            transport: FakeTransport(body: try Data(contentsOf: Self.fixtureURL)))
        _ = try await source.fetch(includeTeamRequests: false)
        _ = try await source.fetch(includeTeamRequests: false)
        #expect(runs() == 1)
    }

    @Test("A 401 reads the token again")
    func unauthorizedRereads() async throws {
        let (gh, runs) = try countingScript()
        let source = GitHubSource(
            tokens: GhCLITokenProvider(executable: gh),
            transport: FakeTransport(statuses: [200, 401, 200], body: try Data(contentsOf: Self.fixtureURL)))
        _ = try await source.fetch(includeTeamRequests: false)
        _ = try await source.fetch(includeTeamRequests: false)
        #expect(runs() == 2)
    }

    @Test("A failed read is not cached")
    func failureNotCached() async throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let flag = dir.appendingPathComponent("logged-in")
        let gh = try script("[ -f '\(flag.path)' ] || exit 1\necho synthetic-token")
        let provider = GhCLITokenProvider(executable: gh)
        await #expect(throws: GitHubError.notLoggedIn) { try await provider.token(forceRefresh: false) }
        try Data().write(to: flag)
        #expect(try await provider.token(forceRefresh: false) == "synthetic-token")
    }

    private static let fixtureURL = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent()
        .appendingPathComponent("Fixtures/github-response.json")
}
