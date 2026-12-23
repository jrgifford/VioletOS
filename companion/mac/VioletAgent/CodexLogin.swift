import Foundation

/// Common runtime interface shared by cloud agent sessions (`Codex` and `Antigravity`).
protocol CloudAgentSession: AnyObject {
    var onDelta: (String, String) -> Void { get set }
    var onMessage: (String, String) -> Void { get set }
    var onActivity: (String) -> Void { get set }
    var onTool: (String, [String: Any], @escaping ([String: Any]) -> Void) -> Void { get set }
    var onLog: (String) -> Void { get set }
    var onProgress: (String) -> Void { get set }
    var onTurnEnd: (Bool) -> Void { get set }
    var onStop: () -> Void { get set }
    var thread: String? { get }
    var activeTurn: String? { get }
    var turnFailure: (info: Any?, message: String)? { get }
    var model: String { get }
    var effort: String? { get set }
    var modelPerTurn: Bool { get set }
    var accountEmail: String? { get }
    var clientVersion: String? { get }
    var architecture: String? { get set }
    var deniedDirectories: [URL] { get set }
    var additionalWriteRoots: [URL] { get set }
    func use(model id: String)
    func say(_ text: String, refused: (() -> Void)?)
    func ask(_ input: [[String: Any]], schema: [String: Any]?, done: @escaping (String?, String?) -> Void) -> () -> Void
    func interrupt()
    func stop()
}

/// The companion uses one Codex login across phone profiles. The voice server supplies its own
/// permission profile, which can conflict with the user's regular Codex settings.
struct CodexLogin {
    let home: URL
    let binary: String

    private static let path = "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin"

    var environment: [String: String] {
        var environment = ProcessInfo.processInfo.environment
        environment["CODEX_HOME"] = home.path
        environment.removeValue(forKey: "CODEX_SQLITE_HOME")
        environment["PATH"] = [Self.path, environment["PATH"]].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: ":")
        return environment
    }

    func prepare() throws {
        try FileManager.default.createDirectory(at: home, withIntermediateDirectories: true,
                                                attributes: [.posixPermissions: 0o700])
    }

    /// Node for the voice server's ChatGPT bridge: VIOLET_NODE_BIN, then the app's own, then a developer's install.
    static func node(environment: [String: String] = ProcessInfo.processInfo.environment,
                     bundle: URL = Bundle.main.bundleURL,
                     installed: [String] = ["/opt/homebrew/bin/node", "/usr/local/bin/node",
                                            NSHomeDirectory() + "/.local/bin/node"]) -> String? {
        let own = bundle.appendingPathComponent("Contents/Helpers/node").path
        return ([environment["VIOLET_NODE_BIN"]].compactMap { $0 } + [own] + installed)
            .first { $0.hasPrefix("/") && FileManager.default.isExecutableFile(atPath: $0) }
    }
}

/// ChatGPT sign-in in the user's browser, with no Terminal: the Codex app server's own account API
/// (`account/login/start` with type `chatgpt`, `account/login/completed`, `account/login/cancel`).
/// The app server listens for the browser's callback on this Mac and keeps the tokens in the login's
/// Codex home, as `codex login` does. A Mac that is already signed in is left as it is.
///
/// The sign-in URL carries OAuth state, so it goes to `openBrowser` and nowhere else; Codex's own
/// error text is neither shown nor logged, only the plain sentences in `Failure`.
final class ChatGPTSignIn {
    enum Outcome: Equatable {
        /// signed in; `already` when the Mac was signed in before and no browser opened
        case signedIn(already: Bool)
        case canceled
        case failed(String)
    }

    /// What a person reads when sign-in ends without signing in.
    enum Failure {
        static let didNotFinish = "ChatGPT sign-in didn’t finish. Try again."
        static let browser = "Couldn’t open your browser. Try again."
        static let busy = "Another ChatGPT sign-in is already open on this Mac. Finish or close it, then try again."
        static let stopped = "Sign-in stopped before it finished. Try again."
        static let start = "Couldn’t start ChatGPT sign-in. Try again."
        static let timedOut = "Sign-in took too long. Try again."
    }

    /// What the app shows while the browser has the sign-in.
    static let handoff = "Finish signing in to ChatGPT in your browser, then come back here."

    let login: CodexLogin
    private let openBrowser: (URL) -> Bool
    private let timeout: TimeInterval
    /// the browser was opened with the sign-in page (once per sign-in)
    var onBrowserOpened: () -> Void = {}

    private var process: Process?
    private var stdin: FileHandle?
    private var buffer = Data()
    private var nextID = 1
    private var pending: [Int: ([String: Any]?, String?) -> Void] = [:]
    private var loginID: String?
    private var completion: ((Outcome) -> Void)?
    private var deadline: DispatchWorkItem?

    init(login: CodexLogin, timeout: TimeInterval = 15 * 60, openBrowser: @escaping (URL) -> Bool) {
        self.login = login
        self.timeout = timeout
        self.openBrowser = openBrowser
    }

    var active: Bool { completion != nil }

    /// Starts the sign-in; `completion` is called once, on the main queue.
    func start(_ completion: @escaping (Outcome) -> Void) {
        precondition(self.completion == nil, "one sign-in at a time")
        self.completion = completion
        do { try login.prepare() } catch { return finish(.failed(Failure.start)) }
        let p = Process()
        p.executableURL = URL(fileURLWithPath: login.binary)
        p.arguments = ["app-server"]
        p.environment = login.environment
        let inPipe = Pipe(), outPipe = Pipe()
        // a helper that has died answers a write with an error, not a signal that would end Violet
        _ = fcntl(inPipe.fileHandleForWriting.fileDescriptor, F_SETNOSIGPIPE, 1)
        p.standardInput = inPipe
        p.standardOutput = outPipe
        p.standardError = FileHandle.nullDevice
        outPipe.fileHandleForReading.readabilityHandler = { [weak self] h in
            let d = h.availableData
            if d.isEmpty { h.readabilityHandler = nil; return }
            DispatchQueue.main.async { self?.received(d) }
        }
        p.terminationHandler = { [weak self] _ in
            DispatchQueue.main.async {
                guard let self, self.process === p else { return }
                self.process = nil
                self.finish(.failed(Failure.stopped))
            }
        }
        do { try p.run() } catch { return finish(.failed(Failure.start)) }
        process = p
        stdin = inPipe.fileHandleForWriting
        let timer = DispatchWorkItem { [weak self] in self?.end(.failed(Failure.timedOut)) }
        deadline = timer
        DispatchQueue.main.asyncAfter(deadline: .now() + timeout, execute: timer)

        call("initialize", ["clientInfo": ["name": "violet-agent", "version": "1.0"]]) { [weak self] _, err in
            guard let self, self.active else { return }
            if err != nil { return self.finish(.failed(Failure.start)) }
            self.write(["method": "initialized", "params": [String: Any]()])
            // an existing ChatGPT session stays as it is: no new sign-in, no browser
            self.call("account/read", ["refreshToken": false]) { r, _ in
                guard self.active else { return }
                if Self.isChatGPT(r) { return self.finish(.signedIn(already: true)) }
                self.beginBrowserLogin()
            }
        }
    }

    /// Stops a sign-in that is open; the browser page then has nothing to return to.
    func cancel() { end(.canceled) }

    /// Ends the sign-in with `outcome`, telling Codex to close the browser login first when one is open.
    private func end(_ outcome: Outcome) {
        guard active else { return }
        guard let id = loginID, let p = process else { return finish(outcome) }
        loginID = nil
        process = nil
        call("account/login/cancel", ["loginId": id]) { _, _ in if p.isRunning { p.terminate() } }
        // the app server ends anyway if it does not answer
        DispatchQueue.main.asyncAfter(deadline: .now() + 2) { if p.isRunning { p.terminate() } }
        finish(outcome, keepPipe: true)
    }

    private func beginBrowserLogin() {
        call("account/login/start", ["type": "chatgpt"]) { [weak self] r, err in
            guard let self, self.active else { return }
            if let err { return self.finish(.failed(Self.plain(err))) }
            guard r?["type"] as? String == "chatgpt", let id = r?["loginId"] as? String,
                  let link = r?["authUrl"] as? String, let url = URL(string: link),
                  ["https", "http"].contains(url.scheme?.lowercased() ?? "") else {
                return self.finish(.failed(Failure.start))
            }
            self.loginID = id
            guard self.openBrowser(url) else { return self.end(.failed(Failure.browser)) }
            self.onBrowserOpened()
        }
    }

    private func loginCompleted(_ p: [String: Any]) {
        guard let ours = loginID else { return }
        if let id = p["loginId"] as? String, id != ours { return }
        loginID = nil
        guard p["success"] as? Bool == true else {
            let error = (p["error"] as? String ?? "").lowercased()
            return finish(error.contains("cancel") ? .canceled : .failed(Failure.didNotFinish))
        }
        // the tokens are saved: check that this Codex home now holds a ChatGPT account
        call("account/read", ["refreshToken": false]) { [weak self] r, _ in
            guard let self, self.active else { return }
            self.finish(Self.isChatGPT(r) ? .signedIn(already: false) : .failed(Failure.didNotFinish))
        }
    }

    /// `keepPipe`: a cancel is still on its way to Codex, which then ends.
    private func finish(_ outcome: Outcome, keepPipe: Bool = false) {
        guard let completion else { return }
        self.completion = nil
        deadline?.cancel()
        deadline = nil
        loginID = nil
        pending = pending.filter { _ in keepPipe }
        if let p = process {
            process = nil
            if p.isRunning { p.terminate() }
        }
        if !keepPipe { stdin = nil }
        completion(outcome)
    }

    static func isChatGPT(_ r: [String: Any]?) -> Bool {
        (r?["account"] as? [String: Any])?["type"] as? String == "chatgpt"
    }

    /// Codex's error for a failed start, as one plain sentence (never its own text, which may carry details).
    static func plain(_ error: String) -> String {
        let e = error.lowercased()
        if e.contains("in use") || e.contains("address") || e.contains("bind") { return Failure.busy }
        return Failure.start
    }

    // MARK: JSON-RPC

    private func write(_ o: [String: Any]) {
        guard let d = try? JSONSerialization.data(withJSONObject: o) else { return }
        try? stdin?.write(contentsOf: d + Data("\n".utf8))
    }

    private func call(_ method: String, _ params: [String: Any], _ done: @escaping ([String: Any]?, String?) -> Void) {
        let id = nextID
        nextID += 1
        pending[id] = done
        write(["id": id, "method": method, "params": params])
    }

    private func received(_ d: Data) {
        buffer.append(d)
        while let nl = buffer.firstIndex(of: 0x0a) {
            let line = buffer[buffer.startIndex..<nl]
            buffer.removeSubrange(buffer.startIndex...nl)
            guard let o = try? JSONSerialization.jsonObject(with: line) as? [String: Any] else { continue }
            handle(o)
        }
    }

    private func handle(_ e: [String: Any]) {
        let method = e["method"] as? String
        if let id = e["id"] as? Int, method == nil {
            let err = (e["error"] as? [String: Any])?["message"] as? String
            pending.removeValue(forKey: id)?(e["result"] as? [String: Any], err)
            return
        }
        if let id = e["id"] {
            write(["id": id, "error": ["code": -32000, "message": "Violet Agent does not approve requests"]])
            return
        }
        if method == "account/login/completed" { loginCompleted(e["params"] as? [String: Any] ?? [:]) }
    }
}
