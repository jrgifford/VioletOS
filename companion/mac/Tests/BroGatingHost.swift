// Compile alongside VioletAgent/LocalModelsStatus.swift, VioletAgent/VoiceBackend.swift, and VioletAgent/BroAgent.swift.
import Foundation

@main
enum BroGatingHost {
    private static func fail(_ message: String) -> Never {
        fputs("FAIL: \(message)\n", stderr)
        exit(1)
    }

    private static func assertTrue(_ cond: @autoclosure () -> Bool, _ message: String) {
        if !cond() { fail(message) }
    }

    private static func assertEqual<T: Equatable>(_ actual: T, _ expected: T, _ message: String) {
        if actual != expected {
            fail("\(message) (expected \(expected), got \(actual))")
        }
    }

    static func main() throws {
        try testTokenPathAndPairTokenValidation()
        try testBackendKindGating()
        try testLiveModelChoicesAndPickAction()
        testVoiceSessionHandoff()
        testTalkingBeforeTheModelCanBeUsed()
        testPhoneTasksEndWithTheirWorker()
        print("BroGatingHost: ok")
    }

    /// The phone's microphone was turned on while the model chosen could not be used: nothing is opened then, and
    /// once it can be used the talk goes on without another tap.
    private static func testTalkingBeforeTheModelCanBeUsed() {
        let bro = ListeningBackend(), session = VoiceSession(), pcm = Data([1, 0, 2, 0])
        session.setListening(true, explicitToggle: true, endSession: false, allowed: false, on: bro)
        session.restore(on: bro, online: true)
        session.setListening(true, explicitToggle: false, endSession: false, on: bro)
        assertTrue(bro.controls.isEmpty, "a refused model opens no session")
        session.feed(pcm, to: bro)
        session.feed(pcm, to: bro)
        assertEqual(bro.controls, [[true, true, false]], "the first words that may go open it, once")
        assertEqual(bro.input, pcm + pcm, "and all of them are heard")
        // turned off meanwhile, nothing opens
        let off = ListeningBackend(), other = VoiceSession()
        other.setListening(true, explicitToggle: true, endSession: false, allowed: false, on: off)
        other.setListening(false, explicitToggle: true, endSession: true, on: off)
        other.feed(pcm, to: off)
        assertEqual(off.controls, [[false, true, true]], "the microphone was turned off again")
        assertTrue(off.input.isEmpty, "so nothing is heard")
    }

    private static func testPhoneTasksEndWithTheirWorker() {
        let tasks: [Int: [String: Any]] = [1: ["status": "running", "kind": "phone"], 2: ["status": "running", "kind": "build"],
                                           3: ["status": "done", "kind": "phone"]]
        assertTrue(PhoneTasks.running(tasks), "a phone task runs")
        let after = PhoneTasks.ended(tasks)
        assertTrue(!PhoneTasks.running(after), "its worker is gone, so nothing refuses another assistant")
        assertEqual((1...3).map { after[$0]?["status"] as? String }, ["cancelled", "running", "done"], "a build goes on, and what ended stays")
    }

    private static func testVoiceSessionHandoff() {
        let first = ListeningBackend(), replacement = ListeningBackend(), preview = ListeningBackend()
        let session = VoiceSession()
        let otherDevice = VoiceSession()
        let pcm = Data([1, 0, 2, 0])
        session.feed(pcm, to: replacement)
        assertTrue(replacement.input.isEmpty, "an idle device must ignore late PCM")
        session.restore(on: replacement, online: true)
        assertTrue(replacement.controls.isEmpty, "a fresh backend must stay in standby")
        session.setListening(true, explicitToggle: false, endSession: false, on: first)
        session.restore(on: replacement, online: true)
        assertTrue(replacement.controls.isEmpty, "a hello must not grant permission to start voice")
        session.setListening(true, explicitToggle: true, endSession: false, on: first)
        session.setListening(false, explicitToggle: false, endSession: true, on: first)
        for _ in 0..<4 { session.restore(on: replacement, online: true) }
        session.feed(pcm, to: replacement)
        assertEqual(replacement.input, pcm, "an active call must forward its microphone")
        replacement.input.removeAll()
        assertEqual(replacement.controls.count, 4, "every replacement must inherit the active call")
        assertTrue(replacement.controls.allSatisfy { $0 == [true, true, false] }, "handoff must explicitly wake the replacement")
        otherDevice.restore(on: preview, online: true)
        otherDevice.end()
        otherDevice.feed(pcm, to: preview)
        assertTrue(preview.input.isEmpty, "another device must not inherit microphone input")
        assertTrue(preview.controls.isEmpty, "another handset or Preview must not inherit the call")
        replacement.controls.removeAll()
        session.setListening(false, explicitToggle: true, endSession: false, on: first)
        session.restore(on: replacement, online: true)
        assertEqual(replacement.controls, [[false, true, false]], "handoff must preserve mute")
        session.feed(pcm, to: replacement)
        assertTrue(replacement.input.isEmpty, "muted PCM must not reach the replacement, including local speech")
        replacement.controls.removeAll()
        session.setListening(false, explicitToggle: true, endSession: true, on: first)
        session.restore(on: replacement, online: true)
        assertTrue(replacement.controls.isEmpty, "an ended call must stay ended")
        session.feed(pcm, to: replacement)
        assertTrue(replacement.input.isEmpty, "ended calls must ignore late PCM")
        session.setListening(true, explicitToggle: true, endSession: false, on: first)
        session.restore(on: replacement, online: false)
        assertTrue(replacement.controls.isEmpty, "an offline phone must not open a call")
        session.end()
        session.restore(on: replacement, online: true)
        session.feed(pcm, to: replacement)
        assertTrue(replacement.input.isEmpty, "reconnecting must not pass microphone input until explicitly resumed")
        assertTrue(replacement.controls.isEmpty, "disconnect must revoke the previous call intent")

        // Exercise Bro's actual standby contract. A nonexistent private token
        // proves whether connect was attempted without making any network request.
        let oldToken = ProcessInfo.processInfo.environment["BRO_PAIR_TOKEN_PATH"]
        setenv("BRO_PAIR_TOKEN_PATH", "/tmp/violet-no-token-\(UUID().uuidString)", 1)
        defer {
            if let oldToken { setenv("BRO_PAIR_TOKEN_PATH", oldToken, 1) }
            else { unsetenv("BRO_PAIR_TOKEN_PATH") }
        }
        let bro = BroAgent(buildReceipt: FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString))
        var failures = 0
        bro.onFailed = { _ in failures += 1 }
        assertTrue(bro.start(), "Bro must enter standby successfully")
        session.restore(on: bro, online: true)
        assertEqual(failures, 0, "an idle handoff must not attempt connection")
        session.setListening(false, explicitToggle: true, endSession: false, on: first)
        session.restore(on: bro, online: true)
        assertTrue(bro.telemetrySnapshot(selected: true, activity: "listening").muted, "real Bro must inherit mute")
        assertEqual(failures, 0, "a muted handoff must not open its microphone or connect")
        session.setListening(true, explicitToggle: true, endSession: false, on: first)
        session.restore(on: bro, online: true)
        assertEqual(failures, 1, "active handoff must attempt to wake the real Bro backend")
        bro.terminate()
    }

    private static func testTokenPathAndPairTokenValidation() throws {
        let fm = FileManager.default
        let root = fm.temporaryDirectory.appendingPathComponent("violet-bro-gating-\(UUID().uuidString)", isDirectory: true)
        try fm.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? fm.removeItem(at: root) }

        // Empty or whitespace BRO_PAIR_TOKEN_PATH must resolve to nil and return false (never "/" or ~/.config fallback).
        assertTrue(BroAgent.resolvedTokenPath(environment: ["BRO_PAIR_TOKEN_PATH": ""]) == nil,
                   "empty BRO_PAIR_TOKEN_PATH must resolve to nil")
        assertTrue(BroAgent.resolvedTokenPath(environment: ["BRO_PAIR_TOKEN_PATH": "   \n\t "]) == nil,
                   "whitespace BRO_PAIR_TOKEN_PATH must resolve to nil")
        assertTrue(!BroAgent.hasPairToken(environment: ["BRO_PAIR_TOKEN_PATH": ""]),
                   "empty BRO_PAIR_TOKEN_PATH must not report a pair token")
        assertTrue(!BroAgent.hasPairToken(environment: ["BRO_PAIR_TOKEN_PATH": "   \t\n"]),
                   "whitespace BRO_PAIR_TOKEN_PATH must not report a pair token")

        // Tilde expansion.
        let tildeURL = BroAgent.resolvedTokenPath(environment: ["BRO_PAIR_TOKEN_PATH": "~/.config/test-bro-token"])
        assertEqual(tildeURL?.path, NSHomeDirectory() + "/.config/test-bro-token", "tilde path should expand")

        // Nonexistent file.
        let missingPath = root.appendingPathComponent("missing-pair-token")
        assertTrue(!BroAgent.hasPairToken(environment: ["BRO_PAIR_TOKEN_PATH": missingPath.path]),
                   "missing token file must return false")

        // Directory instead of regular file.
        let dirPath = root.appendingPathComponent("token-dir", isDirectory: true)
        try fm.createDirectory(at: dirPath, withIntermediateDirectories: true)
        assertTrue(!BroAgent.hasPairToken(environment: ["BRO_PAIR_TOKEN_PATH": dirPath.path]),
                   "directory at BRO_PAIR_TOKEN_PATH must return false")

        // Empty file & whitespace-only file.
        let emptyFile = root.appendingPathComponent("empty-token")
        try Data().write(to: emptyFile)
        assertTrue(!BroAgent.hasPairToken(environment: ["BRO_PAIR_TOKEN_PATH": emptyFile.path]),
                   "0-byte token file must return false")

        let wsFile = root.appendingPathComponent("whitespace-token")
        try Data("   \n\t  \n".utf8).write(to: wsFile)
        assertTrue(!BroAgent.hasPairToken(environment: ["BRO_PAIR_TOKEN_PATH": wsFile.path]),
                   "whitespace-only token file must return false")

        // Oversized file (> 65,536 bytes).
        let hugeFile = root.appendingPathComponent("huge-token")
        try Data(repeating: 0x61, count: 65_537).write(to: hugeFile)
        assertTrue(!BroAgent.hasPairToken(environment: ["BRO_PAIR_TOKEN_PATH": hugeFile.path]),
                   "oversized token file must return false")

        // Broken symlink.
        let brokenLink = root.appendingPathComponent("broken-link")
        try fm.createSymbolicLink(at: brokenLink, withDestinationURL: missingPath)
        assertTrue(!BroAgent.hasPairToken(environment: ["BRO_PAIR_TOKEN_PATH": brokenLink.path]),
                   "broken symlink must return false")

        // Valid regular file (with surrounding whitespace/newline) and valid symlink.
        let validFile = root.appendingPathComponent("valid-token")
        try Data("  bro-pair-secret-123 \n".utf8).write(to: validFile)
        assertEqual(BroAgent.readPairToken(at: validFile), "bro-pair-secret-123",
                    "valid token file should trim whitespace and return token")
        assertTrue(BroAgent.hasPairToken(environment: ["BRO_PAIR_TOKEN_PATH": validFile.path]),
                   "valid token file must return true")

        let validLink = root.appendingPathComponent("valid-link")
        try fm.createSymbolicLink(at: validLink, withDestinationURL: validFile)
        assertEqual(BroAgent.readPairToken(at: validLink), "bro-pair-secret-123",
                    "valid symlink should resolve and return trimmed token")
        assertTrue(BroAgent.hasPairToken(environment: ["BRO_PAIR_TOKEN_PATH": validLink.path]),
                   "valid symlink must return true")

        // Dynamic creation and deletion against process environment & live BroAgent telemetrySnapshot.
        let prevEnv = ProcessInfo.processInfo.environment["BRO_PAIR_TOKEN_PATH"]
        defer {
            if let prevEnv {
                setenv("BRO_PAIR_TOKEN_PATH", prevEnv, 1)
            } else {
                unsetenv("BRO_PAIR_TOKEN_PATH")
            }
        }

        let dynamicPath = root.appendingPathComponent("dynamic-token")
        let receiptPath = root.appendingPathComponent("bro-build-receipt.json")
        setenv("BRO_PAIR_TOKEN_PATH", dynamicPath.path, 1)

        // Instantiate BroAgent while the token file does NOT exist.
        let bro = BroAgent(buildReceipt: receiptPath)
        assertTrue(!BroAgent.hasPairToken(), "hasPairToken() must be false before dynamic file creation")
        assertTrue(!bro.telemetrySnapshot(selected: false, activity: "idle").hasPairToken,
                   "telemetrySnapshot must report false before token creation")

        // Create the token file after BroAgent was initialized.
        try Data("dynamic-secret\n".utf8).write(to: dynamicPath)
        assertTrue(BroAgent.hasPairToken(), "hasPairToken() must update dynamically on token creation")
        assertTrue(bro.telemetrySnapshot(selected: true, activity: "idle").hasPairToken,
                   "telemetrySnapshot must dynamically detect newly created token")

        // Delete the token file at runtime.
        try fm.removeItem(at: dynamicPath)
        assertTrue(!BroAgent.hasPairToken(), "hasPairToken() must update dynamically on token deletion")
        assertTrue(!bro.telemetrySnapshot(selected: true, activity: "idle").hasPairToken,
                   "telemetrySnapshot must dynamically detect token deletion")
    }

    private static func testBackendKindGating() throws {
        assertEqual(AgentBackendKind.availableCases(hasBroPairToken: false), [.local, .codex, .antigravity],
                    "availableCases without token must exclude .bro")
        assertEqual(AgentBackendKind.availableCases(hasBroPairToken: true), [.local, .codex, .antigravity, .bro],
                    "availableCases with token must include .local and .bro")

        assertEqual(AgentBackendKind.availableCases(hasBroPairToken: false, chosen: .bro), [.local, .codex, .antigravity, .bro],
                    "a chosen Bro stays listed without its token")
        assertTrue(!AgentBackendKind.bro.canUse(hasBroPairToken: false), "Bro needs its token")
        assertTrue(AgentBackendKind.bro.canUse(hasBroPairToken: true), "and nothing else")
        assertTrue(AgentBackendKind.codex.canUse(hasBroPairToken: false) && AgentBackendKind.local.canUse(hasBroPairToken: false) && AgentBackendKind.antigravity.canUse(hasBroPairToken: false),
                   "the others need no token")

        // The saved choice is read as it is: a missing pairing never turns Bro into another assistant.
        assertEqual(AgentBackendKind.resolved(fromStored: "bro"), .bro, "stored 'bro' stays .bro")
        assertEqual(AgentBackendKind.resolved(fromStored: "codex"), .codex, "stored 'codex' stays .codex")
        assertEqual(AgentBackendKind.resolved(fromStored: "antigravity"), .antigravity, "stored 'antigravity' stays .antigravity")
        for stored in [nil, "", "local", "rose", "unknown"] {
            assertEqual(AgentBackendKind.resolved(fromStored: stored), .local, "stored '\(stored ?? "<nil>")' is .local")
        }
    }

    private static func testLiveModelChoicesAndPickAction() throws {
        // Signing in makes ChatGPT available without changing the owner's selection.
        // The same explicit selection survives signed-out, signed-in and token changes.
        for signedIn in [false, true] {
            for token in [false, true] {
                for backend in [AgentBackendKind.local, .codex, .antigravity, .bro] {
                    let choices = AgentModelChoices.liveChoices(backendKind: backend, signedIn: signedIn,
                                                               hasBroPairToken: token)
                    assertEqual(choices.map(\.id), token || backend == .bro ? ["local", "codex", "antigravity", "bro"] : ["local", "codex", "antigravity"],
                                "Only Bro requires a pair token, unless it is the choice")
                    assertEqual(choices.filter(\.unavailable).map(\.id), backend == .bro && !token ? ["bro"] : [],
                                "A chosen Bro without its token is shown unavailable")
                    assertEqual(choices.filter(\.selected).map(\.id), [backend.rawValue],
                                "Selection must depend on intent, never account sign-in")
                }
            }
        }

        for kind in [AgentBackendKind.local, .codex, .antigravity, .bro] {
            assertEqual(AgentModelChoices.pickActionBackend(for: kind.rawValue), kind, "A row names its own backend")
        }

        // Verify default-parameter behavior with process environment.
        let fm = FileManager.default
        let root = fm.temporaryDirectory.appendingPathComponent("violet-bro-env-choices-\(UUID().uuidString)", isDirectory: true)
        try fm.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? fm.removeItem(at: root) }

        let prevEnv = ProcessInfo.processInfo.environment["BRO_PAIR_TOKEN_PATH"]
        defer {
            if let prevEnv {
                setenv("BRO_PAIR_TOKEN_PATH", prevEnv, 1)
            } else {
                unsetenv("BRO_PAIR_TOKEN_PATH")
            }
        }

        setenv("BRO_PAIR_TOKEN_PATH", "", 1)
        assertEqual(AgentBackendKind.availableCases(), [.local, .codex, .antigravity], "default availableCases hides Bro when env empty")
        assertEqual(AgentModelChoices.liveChoices(backendKind: .local, signedIn: false).map(\.id), ["local", "codex", "antigravity"],
                    "default liveChoices hides Bro when env empty")

        let tokenFile = root.appendingPathComponent("pair-token")
        try Data("token-xyz\n".utf8).write(to: tokenFile)
        setenv("BRO_PAIR_TOKEN_PATH", tokenFile.path, 1)
        assertEqual(AgentBackendKind.availableCases(), [.local, .codex, .antigravity, .bro], "default availableCases shows Bro when token valid")
        assertEqual(AgentModelChoices.liveChoices(backendKind: .bro, signedIn: false).map(\.id), ["local", "codex", "antigravity", "bro"],
                    "default liveChoices shows Bro when token valid")
    }
}

private final class ListeningBackend: VoiceBackend {
    var onBus: ([String: Any]) -> Void = { _ in }
    var onControl: ([String: Any]) -> Void = { _ in }
    var onPCM: (UInt32, Data) -> Void = { _, _ in }
    var onCall: (Int, String, [String: Any]) -> Void = { _, _, _ in }
    var onBuild: (Int, String) -> Void = { _, _ in }
    var onBuildUpdate: (Int, String) -> Void = { _, _ in }
    var onBuildCancel: (Int) -> Void = { _ in }
    var onFailed: (String) -> Void = { _ in }
    var ready = true
    var controls: [[Bool]] = []
    var input = Data()
    func setListening(_ listening: Bool, explicitToggle: Bool, endSession: Bool) {
        controls.append([listening, explicitToggle, endSession])
    }
    func feed(_ pcm: Data) { input.append(pcm) }
    func phone(online: Bool) {}
    func setSpeakMacReplies(_ enabled: Bool) {}
    func client(_ msg: [String: Any]) {}
    func text(_ t: String, origin: TurnOrigin) {}
    func interrupt() {}
    func rename(_ name: String) {}
    func answer(_ id: Int, _ result: [String: Any]) {}
    func buildProgress(_ task: Int, _ detail: String) {}
    func buildDone(_ task: Int, status: String, result: String) {}
    func terminate() {}
}
