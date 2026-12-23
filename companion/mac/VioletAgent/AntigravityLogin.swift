import Foundation

/// Google Antigravity CLI (`agy`) discovery, status check, and sign-in lifecycle.
struct AntigravityLogin: Equatable {
    static let installURL = URL(string: "https://antigravity.google/docs/getting-started/?tab=cli")!
    let binary: String
    private static let searchPaths = [NSHomeDirectory() + "/.local/bin/agy", "/opt/homebrew/bin/agy", "/usr/local/bin/agy"]
    private static let extraPath = NSHomeDirectory() + "/.local/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin"

    struct Status: Equatable { let signedIn: Bool; let email: String? }

    var environment: [String: String] {
        var env = ProcessInfo.processInfo.environment
        env["PATH"] = [Self.extraPath, env["PATH"]].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: ":")
        for key in ["SSH_CLIENT", "SSH_TTY", "SSH_CONNECTION", "BROWSER"] { env.removeValue(forKey: key) }
        return env
    }

    static func binary(
        environment: [String: String] = ProcessInfo.processInfo.environment,
        bundle: URL = Bundle.main.bundleURL,
        installed: [String] = searchPaths,
        isExecutable: (String) -> Bool = { FileManager.default.isExecutableFile(atPath: $0) }
    ) -> String? {
        let override = environment["VIOLET_AGY_BIN"].map { [$0] } ?? []
        let bundled = [bundle.appendingPathComponent("Contents/Helpers/agy").path]
        let onPath = (environment["PATH"] ?? "").split(separator: ":").map { "\($0)/agy" }
        return (override + bundled + installed + onPath).first { $0.hasPrefix("/") && isExecutable($0) }
    }

    static func parseStatus(_ output: String, exitCode: Int32 = 0) -> Status {
        guard exitCode == 0 else { return Status(signedIn: false, email: nil) }
        let trimmed = output.trimmingCharacters(in: .whitespacesAndNewlines)
        if let range = trimmed.range(of: #"(?i)signed\s+in\s+as\s+([^\s(]+)"#, options: .regularExpression),
           let email = trimmed[range].split(whereSeparator: \.isWhitespace).last.map(String.init), !email.isEmpty {
            return Status(signedIn: true, email: email)
        }
        return Status(signedIn: trimmed.range(of: #"(?i)signed\s+in"#, options: .regularExpression) != nil, email: nil)
    }

    /// SIGTERM followed by SIGKILL if the child does not exit within `graceSeconds`.
    static func terminateProcess(_ process: Process, graceSeconds: TimeInterval = 2.0) {
        guard process.isRunning else { return }
        let pid = process.processIdentifier
        process.terminate()
        DispatchQueue.global(qos: .utility).asyncAfter(deadline: .now() + graceSeconds) {
            if process.isRunning, pid > 0 { _ = kill(pid, SIGKILL) }
        }
    }

    func checkStatus(timeout: TimeInterval = 15, completion: @escaping (Status) -> Void) {
        let bin = binary, env = environment
        DispatchQueue.global(qos: .userInitiated).async {
            let p = Process()
            p.executableURL = URL(fileURLWithPath: bin)
            p.arguments = ["login", "--status"]
            p.environment = env
            let out = Pipe()
            p.standardOutput = out
            p.standardError = FileHandle.nullDevice
            let killer = DispatchWorkItem { Self.terminateProcess(p, graceSeconds: 0.5) }
            DispatchQueue.global(qos: .utility).asyncAfter(deadline: .now() + timeout, execute: killer)
            do {
                try p.run()
                let data = out.fileHandleForReading.readDataToEndOfFile()
                p.waitUntilExit()
                killer.cancel()
                var st = Self.parseStatus(String(data: data, encoding: .utf8) ?? "", exitCode: p.terminationStatus)
                if !st.signedIn, let key = env["GEMINI_API_KEY"], !key.isEmpty { st = Status(signedIn: true, email: "gemini-api-key") }
                DispatchQueue.main.async { completion(st) }
            } catch {
                killer.cancel()
                DispatchQueue.main.async { completion(Status(signedIn: false, email: nil)) }
            }
        }
    }

    func logout(completion: (() -> Void)? = nil) {
        let bin = binary, env = environment
        DispatchQueue.global(qos: .userInitiated).async {
            let p = Process()
            p.executableURL = URL(fileURLWithPath: bin)
            p.arguments = ["logout"]
            p.environment = env
            p.standardOutput = FileHandle.nullDevice
            p.standardError = FileHandle.nullDevice
            try? p.run()
            p.waitUntilExit()
            DispatchQueue.main.async { completion?() }
        }
    }
}

/// Google Antigravity sign-in in the default browser via `agy login`.
/// Captures the OAuth URL from stdout and opens it explicitly via `openBrowser`.
final class AntigravitySignIn {
    enum Outcome: Equatable { case signedIn(already: Bool, email: String?), canceled, failed(String) }
    enum Failure {
        static let didNotFinish = "Google Antigravity sign-in didn’t finish. Try again."
        static let browser = "Couldn’t open your browser. Try again."
        static let start = "Couldn’t start Google Antigravity sign-in. Make sure `agy` is installed and try again."
        static let stopped = "Sign-in stopped before it finished. Try again."
        static let timedOut = "Sign-in took too long. Try again."
    }
    static let handoff = "Finish signing in to Google Antigravity in your browser, then come back here."

    let login: AntigravityLogin
    private let timeout: TimeInterval
    private let openBrowser: (URL) -> Bool
    var onBrowserOpened: () -> Void = {}

    private var process: Process?
    private var stdinPipe: Pipe?
    private var outBuffer = Data()
    private var openedURL = false
    private var completion: ((Outcome) -> Void)?
    private var deadline: DispatchWorkItem?
    private var canceled = false

    init(login: AntigravityLogin, timeout: TimeInterval = 15 * 60, openBrowser: @escaping (URL) -> Bool = { _ in true }) {
        self.login = login; self.timeout = timeout; self.openBrowser = openBrowser
    }

    var active: Bool { completion != nil }

    static func extractAuthURL(from text: String) -> URL? {
        guard let range = text.range(of: #"https?://[^\s]+"#, options: .regularExpression) else { return nil }
        let raw = String(text[range]).trimmingCharacters(in: CharacterSet(charactersIn: ".,;)>\"'"))
        guard let url = URL(string: raw), ["https", "http"].contains(url.scheme?.lowercased() ?? "") else { return nil }
        return url
    }

    func start(_ completion: @escaping (Outcome) -> Void) {
        precondition(self.completion == nil, "one sign-in at a time")
        self.completion = completion; canceled = false; openedURL = false; outBuffer.removeAll()
        login.checkStatus { [weak self] st in
            guard let self, self.active else { return }
            if st.signedIn { return self.finish(.signedIn(already: true, email: st.email)) }
            self.launchBrowserLogin()
        }
    }

    func cancel() { guard active else { return }; canceled = true; finish(.canceled) }

    private func launchBrowserLogin() {
        let p = Process()
        p.executableURL = URL(fileURLWithPath: login.binary)
        p.arguments = ["login"]
        var env = login.environment
        env["BROWSER"] = "/usr/bin/true"
        p.environment = env
        let inPipe = Pipe(), outPipe = Pipe()
        p.standardInput = inPipe; p.standardOutput = outPipe; p.standardError = outPipe
        outPipe.fileHandleForReading.readabilityHandler = { [weak self] h in
            let d = h.availableData
            if d.isEmpty { h.readabilityHandler = nil; return }
            DispatchQueue.main.async { self?.handleOutput(d) }
        }
        p.terminationHandler = { [weak self] proc in
            DispatchQueue.main.async {
                outPipe.fileHandleForReading.readabilityHandler = nil
                guard let self, self.process === proc else { return }
                self.process = nil; self.stdinPipe = nil
                if self.canceled { return }
                guard proc.terminationStatus == 0 else { return self.finish(.failed(Failure.didNotFinish)) }
                self.login.checkStatus { [weak self] st in
                    guard let self, self.active else { return }
                    self.finish(st.signedIn ? .signedIn(already: false, email: st.email) : .failed(Failure.didNotFinish))
                }
            }
        }
        do { try p.run() } catch { outPipe.fileHandleForReading.readabilityHandler = nil; return finish(.failed(Failure.start)) }
        process = p; stdinPipe = inPipe
        let timer = DispatchWorkItem { [weak self] in self?.finish(.failed(Failure.timedOut)) }
        deadline = timer
        DispatchQueue.main.asyncAfter(deadline: .now() + timeout, execute: timer)
    }

    private func handleOutput(_ chunk: Data) {
        guard active, !openedURL else { return }
        outBuffer.append(chunk)
        guard let text = String(data: outBuffer, encoding: .utf8), let url = Self.extractAuthURL(from: text) else { return }
        openedURL = true
        guard openBrowser(url) else { return finish(.failed(Failure.browser)) }
        onBrowserOpened()
    }

    private func finish(_ outcome: Outcome) {
        guard let completion else { return }
        self.completion = nil; deadline?.cancel(); deadline = nil; stdinPipe = nil
        if let p = process { process = nil; AntigravityLogin.terminateProcess(p) }
        completion(outcome)
    }
}
