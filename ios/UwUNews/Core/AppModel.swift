import Foundation
import Observation
import UIKit
import UwUNewsCore

/// The app password for the server's picture proxy, so list pictures (URLSession) load with it.
enum ServerCredential {
    static func install(_ account: Account?) {
        guard let account, let url = URL(string: account.server), let host = url.host() else { return }
        let space = URLProtectionSpace(
            host: host, port: url.port ?? 443, protocol: "https",
            realm: "UwUMail", authenticationMethod: NSURLAuthenticationMethodHTTPBasic
        )
        let credential = URLCredential(user: account.username, password: account.password, persistence: .forSession)
        URLCredentialStorage.shared.setDefaultCredential(credential, for: space)
    }
}

/// The app's state: the Rust engine and what the screens show of it.
///
/// The engine blocks (SQLite and HTTP), so every call runs off the main actor
/// and the results come back here.
@MainActor
@Observable
final class AppModel {
    private(set) var sources: [FeedSource] = []
    private(set) var collections: [FeedCollection] = []
    private(set) var counts = Counts(unread: 0, starred: 0, today: 0)
    private(set) var refreshing = false
    private(set) var lastRefresh: Date?
    /// Bumped whenever articles may have changed, so lists reload.
    private(set) var revision = 0
    /// Signed in at a UwUMail server, and whether it has News switched on.
    private(set) var status: Status = .signedOut
    private(set) var account: Account?
    var toast: Toast?

    let engine: Engine?
    let startupError: String?

    init() {
        switch Self.shared {
        case let .success(engine):
            self.engine = engine
            startupError = nil
        case let .failure(error):
            engine = nil
            startupError = error.localizedDescription
        }
    }

    /// One engine per process, for the screens and the background task alike.
    nonisolated static let shared: Result<Engine, Error> = Result {
        try Engine(dataDir: dataDirectory().path, deviceName: deviceName, secrets: KeychainSecrets())
    }

    /// What the app password is named after, in the portal under Sicherheit.
    nonisolated static let deviceName = "iPhone"

    nonisolated static func dataDirectory() throws -> URL {
        let dir = try FileManager.default.url(
            for: .applicationSupportDirectory, in: .userDomainMask, appropriateFor: nil, create: true
        ).appending(path: "UwUNews", directoryHint: .isDirectory)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        return dir
    }

    // MARK: Reading

    func reload() async {
        guard let engine else { return }
        account = engine.account()
        if account == nil {
            status = .signedOut
        } else if status == .signedOut {
            // Until the server answers, the copy is what there is.
            status = .ready
        }
        ServerCredential.install(account)
        let result = await Self.off {
            (try engine.sources(), try engine.collections(), try engine.counts())
        }
        switch result {
        case let .success((sources, collections, counts)):
            self.sources = sources
            self.collections = collections
            self.counts = counts
        case let .failure(error):
            show(error)
        }
    }

    func articles(_ query: ArticleQuery) async -> [Article] {
        guard let engine else { return [] }
        switch await Self.off({ try engine.articles(query: query) }) {
        case let .success(list): return list
        case let .failure(error):
            show(error)
            return []
        }
    }

    func detail(_ key: String) async -> ArticleDetail? {
        guard let engine else { return nil }
        return try? await Self.off { try engine.article(key: key) }.get()
    }

    func source(_ id: String) -> FeedSource? { sources.first { $0.id == id } }
    func collection(_ id: String) -> FeedCollection? { collections.first { $0.id == id } }

    // MARK: Marks

    func setRead(_ keys: [String], _ read: Bool) async {
        await change { try $0.setRead(keys: keys, read: read) }
    }

    func setStarred(_ key: String, _ starred: Bool) async {
        await change { try $0.setStarred(key: key, starred: starred) }
    }

    func markAllRead(_ scope: Scope) async {
        await change { _ = try $0.markAllRead(scope: scope) }
    }

    // MARK: Sources and collections

    func preview(_ input: String) async -> Result<[FeedPreview], Error> {
        guard let engine else { return .failure(EngineMissing()) }
        return await Self.off { try engine.preview(input: input) }
    }

    @discardableResult
    func addSource(_ input: String, notify: Bool, collectionIds: [String]) async -> FeedSource? {
        guard let engine else { return nil }
        let result = await Self.off {
            try engine.addSource(input: input, notify: notify, collectionIds: collectionIds)
        }
        switch result {
        case let .success(source):
            await reload()
            revision += 1
            return source
        case let .failure(error):
            show(error)
            return nil
        }
    }

    func updateSource(_ id: String, title: String, notify: Bool) async {
        await change { try $0.updateSource(id: id, title: title, notify: notify) }
    }

    func deleteSource(_ id: String) async {
        await change { try $0.deleteSource(id: id) }
    }

    func save(_ collection: FeedCollection) async {
        await change { _ = try $0.saveCollection(collection: collection) }
    }

    func deleteCollection(_ id: String) async {
        await change { try $0.deleteCollection(id: id) }
    }

    func moveCollections(_ ids: [String]) async {
        await change { try $0.orderCollections(ids: ids) }
    }

    // MARK: Loading

    /// Loads what changed on the server since last time. The server fetches the feeds; this
    /// only copies its state.
    func refresh() async {
        guard let engine, !refreshing else { return }
        refreshing = true
        defer { refreshing = false }
        switch await Self.off({ try engine.refresh() }) {
        case let .success(status):
            self.status = status
            lastRefresh = .now
        case let .failure(error):
            // Offline: the copy stays readable.
            show(error)
        }
        await reload()
        revision += 1
    }

    // MARK: Account

    /// Asks the server for the browser sign-in.
    func beginSignIn(server: String, address: String) async -> Result<SignIn, Error> {
        guard let engine else { return .failure(EngineMissing()) }
        return await Self.off { try engine.beginSignIn(server: server, address: address) }
    }

    /// The browser's answer: makes the app password and loads News.
    func finishSignIn(_ callback: URL) async -> Error? {
        guard let engine else { return EngineMissing() }
        switch await Self.off({ try engine.finishSignIn(callbackUrl: callback.absoluteString) }) {
        case let .success(status):
            self.status = status
            lastRefresh = .now
            await reload()
            revision += 1
            return nil
        case let .failure(error):
            return error
        }
    }

    func signOut() async {
        guard let engine else { return }
        if case let .failure(error) = await Self.off({ try engine.signOut() }) { show(error) }
        status = .signedOut
        await reload()
        revision += 1
    }

    // MARK: OPML

    func importOpml(_ data: Data) async {
        guard let engine else { return }
        switch await Self.off({ try engine.importOpml(data: data) }) {
        case let .success(count):
            await reload()
            toast = Toast(
                title: String(localized: "\(Int(count)) Quellen importiert"),
                detail: String(localized: "Der Server holt die Artikel in der nächsten Minute"),
                tone: .success
            )
        case let .failure(error):
            show(error)
        }
    }

    func exportOpml() async -> String? {
        guard let engine else { return nil }
        return try? await Self.off { try engine.exportOpml() }.get()
    }

    // MARK: Plumbing

    private func change(_ work: @escaping @Sendable (Engine) throws -> Void) async {
        guard let engine else { return }
        if case let .failure(error) = await Self.off({ try work(engine) }) {
            show(error)
        }
        await reload()
        revision += 1
    }

    func show(_ error: Error) {
        toast = Toast(title: String(localized: "Das hat nicht geklappt"), detail: error.readable, tone: .danger)
    }

    /// Engine calls block on SQLite and the network. They run on their own threads so
    /// Swift's small cooperative pool stays free.
    private nonisolated static let blocking = DispatchQueue(label: "app.uwunews.engine", qos: .userInitiated, attributes: .concurrent)

    nonisolated static func off<T: Sendable>(_ work: @escaping @Sendable () throws -> T) async -> Result<T, Error> {
        await withCheckedContinuation { continuation in
            blocking.async { continuation.resume(returning: Result { try work() }) }
        }
    }

    nonisolated static func offValue<T: Sendable>(_ work: @escaping @Sendable () -> T) async -> T {
        await withCheckedContinuation { continuation in
            blocking.async { continuation.resume(returning: work()) }
        }
    }
}

struct EngineMissing: LocalizedError {
    var errorDescription: String? { String(localized: "Der Speicher der App ließ sich nicht öffnen.") }
}

struct Toast: Identifiable, Equatable {
    enum Tone { case info, success, danger }
    let id = UUID()
    var title: String
    var detail: String?
    var tone: Tone = .info
}

extension Error {
    /// What the engine says, without UniFFI's type name around it.
    var readable: String {
        if let error = self as? NewsError {
            switch error {
            case let .Network(message): return String(localized: "Keine Verbindung: \(message)")
            case let .NotAFeed(message): return String(localized: "Unter dieser Adresse ist kein Feed. \(message)")
            case let .Invalid(message): return message
            case let .Storage(message): return String(localized: "Speicherfehler: \(message)")
            case let .Server(message): return String(localized: "Der Server meldet: \(message)")
            case let .SignIn(message): return message
            case let .SignedOut(message): return message
            case .NotEnabled: return String(localized: "News ist auf diesem Server nicht eingeschaltet.")
            case .Cancelled: return String(localized: "Abgebrochen.")
            }
        }
        return localizedDescription
    }
}

extension Scope {
    var isStarred: Bool {
        if case .starred = self { return true }
        return false
    }
}
