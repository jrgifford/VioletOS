// Compile alongside CodexLogin.swift and run the resulting host executable.
//
// ChatGPT sign-in in the browser against a fake Codex app server (fake_codex_app_server.py): the
// browser is a closure that records the page it is asked to open and, where a test says so, "finishes"
// the sign-in by fetching that page as a browser would. What this establishes: Violet's side of the
// protocol (which requests it sends, in which order, how often it opens the browser, what it says for
// each ending, that nothing goes through `codex login` or Terminal). What it does not: that OpenAI's
// real page, the real callback on port 1455 or the user's browser behave as the fake does.
import Foundation

@main
enum CodexLoginHostTest {
    static let fake = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
        .appendingPathComponent("fake_codex_app_server.py")
    static let fm = FileManager.default

    final class Browser {
        var opened: [URL] = []
        var works = true
        /// what the "user" does in the browser once the page is open
        var then: ((URL) -> Void)?
        func open(_ url: URL) -> Bool {
            guard works else { return false }
            opened.append(url)
            if let then { DispatchQueue.global().async { then(url) } }
            return true
        }
    }

    static func main() throws {
        precondition(fm.isExecutableFile(atPath: fake.path), "fake app server is not executable")
        let root = fm.temporaryDirectory.appendingPathComponent("Violet Agent's sign-in test \(UUID())")
        defer { try? fm.removeItem(at: root) }

        // the Codex home Violet keeps, and its environment for Codex
        let home = root.appendingPathComponent("Codex profile")
        let login = CodexLogin(home: home, binary: fake.path)
        try login.prepare()
        precondition(login.environment["CODEX_HOME"] == home.path)
        precondition(login.environment["CODEX_SQLITE_HOME"] == nil)

        // Node for the ChatGPT bridge: VIOLET_NODE_BIN, then the app's own, then an installed one, in order
        let app = root.appendingPathComponent("Violet Agent.app")
        let own = app.appendingPathComponent("Contents/Helpers/node").path
        let brew = root.appendingPathComponent("brew/node").path, local = root.appendingPathComponent("local/node").path
        let plain = root.appendingPathComponent("not a program").path
        func program(_ path: String, mode: Int = 0o755) throws {
            try fm.createDirectory(atPath: (path as NSString).deletingLastPathComponent, withIntermediateDirectories: true)
            precondition(fm.createFile(atPath: path, contents: Data("#!/bin/sh\n".utf8), attributes: [.posixPermissions: mode]))
        }
        precondition(CodexLogin.node(environment: [:], bundle: app, installed: []) == nil)
        try program(local)
        try program(plain, mode: 0o644)
        precondition(CodexLogin.node(environment: [:], bundle: app, installed: [brew, local]) == local)
        try program(brew)
        precondition(CodexLogin.node(environment: [:], bundle: app, installed: [brew, local]) == brew)
        try program(own)
        precondition(CodexLogin.node(environment: [:], bundle: app, installed: [brew, local]) == own)
        precondition(CodexLogin.node(environment: ["VIOLET_NODE_BIN": brew], bundle: app, installed: []) == brew)
        for ignored in [plain, "node", root.appendingPathComponent("missing/node").path] {
            precondition(CodexLogin.node(environment: ["VIOLET_NODE_BIN": ignored], bundle: app, installed: []) == own)
        }

        // fresh: one click opens the browser once; finishing there signs in
        do {
            let b = Browser()
            b.then = { visit($0) }
            let outcome = run(login, b)
            precondition(outcome == .signedIn(already: false), "fresh sign-in: \(outcome)")
            precondition(b.opened.count == 1)
            precondition(b.opened[0].host == "127.0.0.1" && b.opened[0].query?.contains("state=") == true,
                         "the browser gets the whole sign-in page")
            precondition(signedIn(home))
            precondition(calls(home) == ["initialize", "account/read", "account/login/start", "account/read"], "\(calls(home))")
        }

        // already connected: no sign-in, no browser, the saved session is not touched
        do {
            let auth = home.appendingPathComponent("auth.json")
            let before = try Data(contentsOf: auth)
            let saved = try fm.attributesOfItem(atPath: auth.path)[.modificationDate] as? Date
            clearCalls(home)
            let b = Browser()
            let outcome = run(login, b)
            precondition(outcome == .signedIn(already: true), "already connected: \(outcome)")
            precondition(b.opened.isEmpty)
            precondition(calls(home) == ["initialize", "account/read"], "\(calls(home))")
            let after = try Data(contentsOf: auth)
            let touched = try fm.attributesOfItem(atPath: auth.path)[.modificationDate] as? Date
            precondition(after == before && touched == saved)
        }

        // cancel, then retry in a fresh profile
        let fresh = root.appendingPathComponent("Fresh profile")
        let second = CodexLogin(home: fresh, binary: fake.path)
        do {
            let b = Browser()
            var signIn: ChatGPTSignIn?
            let outcome = run(second, b) { s in
                signIn = s
                s.onBrowserOpened = { DispatchQueue.main.async { signIn?.cancel() } }
            }
            precondition(outcome == .canceled, "cancel: \(outcome)")
            precondition(b.opened.count == 1)
            wait { calls(fresh).contains("account/login/cancel") }
            precondition(calls(fresh).contains("account/login/cancel"))
            // the page the browser had now leads nowhere, and nothing was saved
            precondition(status(of: b.opened[0]) != 200)
            precondition(!signedIn(fresh))
        }
        do {
            let b = Browser()
            b.then = { visit($0) }
            let outcome = run(second, b)
            precondition(outcome == .signedIn(already: false), "retry: \(outcome)")
            precondition(b.opened.count == 1)
            precondition(signedIn(fresh))
        }

        // refused in the browser, another sign-in holding the port, no browser, Codex gone, too slow
        let third = CodexLogin(home: root.appendingPathComponent("Third profile"), binary: fake.path)
        do {
            let b = Browser()
            b.then = { visit(URL(string: $0.absoluteString.replacingOccurrences(of: "/fake-auth/", with: "/fake-deny/"))!) }
            precondition(run(third, b) == .failed(ChatGPTSignIn.Failure.didNotFinish))
            precondition(!signedIn(third.home))
        }
        do {
            try Data().write(to: third.home.appendingPathComponent("fake-port-busy"))
            let b = Browser()
            precondition(run(third, b) == .failed(ChatGPTSignIn.Failure.busy))
            precondition(b.opened.isEmpty)
            try fm.removeItem(at: third.home.appendingPathComponent("fake-port-busy"))
        }
        do {
            clearCalls(third.home)
            let b = Browser()
            b.works = false
            precondition(run(third, b) == .failed(ChatGPTSignIn.Failure.browser))
            wait { calls(third.home).contains("account/login/cancel") }
            precondition(calls(third.home).contains("account/login/cancel"), "a browser that won't open ends the login")
        }
        do {
            let gone = CodexLogin(home: third.home, binary: "/usr/bin/false")
            let outcome = run(gone, Browser())
            precondition(outcome == .failed(ChatGPTSignIn.Failure.stopped) || outcome == .failed(ChatGPTSignIn.Failure.start), "\(outcome)")
            let missing = CodexLogin(home: third.home, binary: root.appendingPathComponent("no codex").path)
            precondition(run(missing, Browser()) == .failed(ChatGPTSignIn.Failure.start))
        }
        do {
            let b = Browser()
            // Long enough for the fake server (a Python program) to start and open the page
            // while the other tests run beside this one: at 1 s a busy machine timed out
            // before the browser was opened.
            precondition(run(third, b, timeout: 5) == .failed(ChatGPTSignIn.Failure.timedOut))
            precondition(b.opened.count == 1)
            precondition(!signedIn(third.home))
        }

        // a Codex home with a real session in it is never touched by the fake
        do {
            let real = root.appendingPathComponent("Real profile")
            try fm.createDirectory(at: real, withIntermediateDirectories: true)
            let session = Data(#"{"tokens":"not the fake's"}"#.utf8)
            try session.write(to: real.appendingPathComponent("auth.json"))
            let outcome = run(CodexLogin(home: real, binary: fake.path), Browser())
            precondition(outcome == .failed(ChatGPTSignIn.Failure.stopped), "\(outcome)")
            let kept = try Data(contentsOf: real.appendingPathComponent("auth.json"))
            precondition(kept == session)
        }

        // Codex's own words never reach the person; nothing ever ran `codex login` (the Terminal flow)
        precondition(ChatGPTSignIn.plain("Port 127.0.0.1:1455 is already in use") == ChatGPTSignIn.Failure.busy)
        precondition(ChatGPTSignIn.plain("token exchange failed: secret") == ChatGPTSignIn.Failure.start)
        for h in [home, fresh, third.home] {
            precondition(!calls(h).contains { $0.hasPrefix("argv:") }, "the fake was asked for something other than app-server")
        }
        print("CodexLoginHost: browser sign-in, already connected, cancel, retry and failures pass")
    }

    static func run(_ login: CodexLogin, _ browser: Browser, timeout: TimeInterval = 20,
                    configure: (ChatGPTSignIn) -> Void = { _ in }) -> ChatGPTSignIn.Outcome {
        let s = ChatGPTSignIn(login: login, timeout: timeout, openBrowser: browser.open)
        configure(s)
        var result: ChatGPTSignIn.Outcome?
        var ended = 0
        s.start { result = $0; ended += 1 }
        wait(30) { result != nil }
        // once only, and the sign-in is over
        RunLoop.main.run(until: Date().addingTimeInterval(0.2))
        precondition(ended == 1 && !s.active)
        return result ?? .failed("no answer")
    }

    static func wait(_ seconds: TimeInterval = 5, until done: () -> Bool) {
        let end = Date().addingTimeInterval(seconds)
        while !done(), Date() < end { RunLoop.main.run(until: Date().addingTimeInterval(0.02)) }
    }

    static func visit(_ url: URL) { _ = status(of: url) }

    static func status(of url: URL) -> Int {
        let done = DispatchSemaphore(value: 0)
        var code = 0
        URLSession.shared.dataTask(with: url) { _, r, _ in
            code = (r as? HTTPURLResponse)?.statusCode ?? 0
            done.signal()
        }.resume()
        _ = done.wait(timeout: .now() + 5)
        return code
    }

    static func signedIn(_ home: URL) -> Bool { fm.fileExists(atPath: home.appendingPathComponent("auth.json").path) }

    static func calls(_ home: URL) -> [String] {
        ((try? String(contentsOf: home.appendingPathComponent("fake-calls.log"), encoding: .utf8)) ?? "")
            .split(separator: "\n").map(String.init)
    }

    static func clearCalls(_ home: URL) {
        try? fm.removeItem(at: home.appendingPathComponent("fake-calls.log"))
    }
}
