// Host tests for Google Antigravity CLI discovery, ACP session normalization,
// MCP tool round-trips, ModelSelection isolation, and HandsetModelPickerPolicy.
import Foundation

@main
enum AntigravityHost {
    private static func expect(_ condition: @autoclosure () -> Bool, _ message: String, line: UInt = #line) {
        if !condition() {
            fputs("FAIL [line \(line)]: \(message)\n", stderr)
            exit(1)
        }
    }

    static func main() {
        testLoginParsingAndDiscovery()
        testModelNormalizationAndSelection()
        testCrossAccountBoundaryIsolation()
        testPathSandboxHardening()
        testHandsetPickerAllowsAntigravity()
        testBuilderChoiceAndReadiness()
        testLiveACPAgainstFakeServer()
        testRPCTimeoutAndStatusTimeoutCleanup()
        print("AntigravityHost: ok")
    }

    private static func testLoginParsingAndDiscovery() {
        expect(
            AntigravityLogin.installURL.absoluteString == "https://antigravity.google/docs/getting-started/?tab=cli",
            "installURL links directly to the Antigravity CLI installation instructions"
        )
        let parsed = AntigravityLogin.parseStatus("Signed in as alice@example.com (Google OAuth).\n", exitCode: 0)
        expect(parsed == AntigravityLogin.Status(signedIn: true, email: "alice@example.com"), "parses email")

        let signedOut = AntigravityLogin.parseStatus("Not signed in.", exitCode: 1)
        expect(!signedOut.signedIn && signedOut.email == nil, "non-zero exit is signed out")

        let found = AntigravityLogin.binary(
            environment: ["VIOLET_AGY_BIN": "/custom/bin/agy"],
            installed: [],
            isExecutable: { $0 == "/custom/bin/agy" }
        )
        expect(found == "/custom/bin/agy", "VIOLET_AGY_BIN override wins")

        let authSample = """
        Opening your browser to sign in with Google...
        If the browser doesn't open automatically, visit:

          https://accounts.google.com/o/oauth2/auth?client_id=abc&redirect_uri=http%3A%2F%2Flocalhost%3A12345%2Fauth%2Fcallback&state=xyz

        Waiting for sign-in to complete...
        """
        let extracted = AntigravitySignIn.extractAuthURL(from: authSample)
        expect(extracted?.host == "accounts.google.com", "extracts Google OAuth URL from agy login stdout")
    }

    private static func testModelNormalizationAndSelection() {
        let sessionResult: [String: Any] = [
            "sessionId": "s-1",
            "models": [
                "currentModelId": "gemini-4-neon-high",
                "availableModels": [
                    ["modelId": "gemini-4-neon-low", "name": "Gemini Neon (Low)"],
                    ["modelId": "gemini-4-neon-high", "name": "Gemini Neon (High)"],
                    ["modelId": "gemini-4-neon-xhigh", "name": "Gemini Neon (XHigh)"],
                    ["modelId": "gemini-pro-orchestrator-neon", "name": "Orchestrator (Neon)"],
                ],
            ],
            "configOptions": [
                [
                    "id": "model",
                    "category": "model",
                    "options": [
                        ["value": "gemini-4-neon", "name": "Gemini Neon"],
                        ["value": "gemini-pro-orchestrator-neon", "name": "Orchestrator (Neon)"],
                    ],
                ],
            ],
        ]
        let normalized = Antigravity.normalizeModels(from: sessionResult)
        let models = CatalogModel.list(normalized.catalog)
        expect(models.count == 2, "groups effort variants under base models")
        expect(models[0].id == "gemini-4-neon", "first base id")
        expect(models[0].name == "Gemini Neon", "uses config option display name")
        expect(models[0].efforts == ["low", "high", "xhigh"], "preserves known efforts in order")
        expect(models[1].id == "gemini-pro-orchestrator-neon", "standalone model without effort suffix")
        expect(models[1].efforts.isEmpty, "standalone model has no efforts")

        let defaults = UserDefaults(suiteName: "violet.test.antigravity.\(UUID().uuidString)")!
        let choices = ModelChoices(defaults: defaults)
        choices.antigravitySignedIn(ChatGPTAccount(email: "alice@example.com", workspace: nil), client: "antigravity-acp 1.6.1")
        choices.fetchAntigravityModels = { done in
            done(FetchedModels(
                account: ChatGPTAccount(email: "alice@example.com", workspace: nil),
                client: "antigravity-acp 1.6.1",
                models: models
            ))
            return {}
        }
        choices.refreshAntigravityModels(.person)
        expect(choices.antigravityCatalog?.models.count == 2, "populates Antigravity catalog")
        choices.choose(.antigravity, model: "gemini-4-neon", path: .typedChat)
        choices.choose(.antigravity, effort: "xhigh", path: .typedChat)
        expect(choices.route(.typedChat, provider: .antigravity) == ModelRoute(model: "gemini-4-neon", effort: "xhigh"), "persists Antigravity route")
        expect(choices.route(.typedChat, provider: .codex) == ModelDecision.unpicked(.typedChat, provider: .codex), "does not clobber ChatGPT route")

        let signedOutDecision = choices.decision(.antigravity) { $0.signedIn = false }
        expect(signedOutDecision.refusal?.contains("Google Antigravity") == true, "refuses when signed out")
    }

    private static func testCrossAccountBoundaryIsolation() {
        var clock = Date(timeIntervalSince1970: 1_700_000_000)
        let defaults = UserDefaults(suiteName: "violet.test.antigravity.boundary.\(UUID().uuidString)")!
        let choices = ModelChoices(defaults: defaults, now: { clock })

        let alice = ChatGPTAccount(email: "alice@gmail.com", workspace: nil)
        let bob = ChatGPTAccount(email: "bob@gmail.com", workspace: nil)
        let codexUser = ChatGPTAccount(email: "codex@example.com", workspace: nil)

        choices.signedIn(codexUser, client: "codex 1.0.0")
        choices.antigravitySignedIn(alice, client: "antigravity-acp 1.6.1")
        expect(!choices.antigravityAccountChanged, "initial Antigravity account has no boundary violation")
        let aliceTime = clock
        expect(choices.mayShare(aliceTime, provider: .antigravity), "Alice's words may be shared with Alice")

        // Switch Google account to Bob mid-chat
        clock = clock.addingTimeInterval(60)
        choices.antigravitySignedIn(bob, client: "antigravity-acp 1.6.1")
        expect(choices.antigravityAccountChanged, "switching to Bob trips Antigravity account boundary")
        expect(!choices.accountChanged, "ChatGPT account boundary stays independent")

        let blocked = choices.decision(.antigravity) { $0.signedIn = true }
        expect(!blocked.canSend && blocked.needsNewChat, "blocks sending across Google account switch until New Chat")
        expect(blocked.refusal?.contains("Google Antigravity") == true, "refusal names Google Antigravity")
        expect(!choices.mayShare(aliceTime, provider: .antigravity), "Alice's words are never shared with Bob")

        let cloudLines = choices.voiceContext([(true, "Alice secret", aliceTime)], onMac: false, provider: .antigravity)
        expect(cloudLines.isEmpty, "cloud voiceContext omits prior account's lines")
        let localLines = choices.voiceContext([(true, "Alice secret", aliceTime)], onMac: true, provider: .antigravity)
        expect(localLines.count == 1 && localLines[0]["private"] as? Bool == true, "local voiceContext keeps lines marked private")

        // New Chat advances the boundary to now
        clock = clock.addingTimeInterval(10)
        choices.newChat()
        expect(!choices.antigravityAccountChanged, "newChat clears Antigravity accountChanged")
        expect(!choices.mayShare(aliceTime, provider: .antigravity), "words before boundary stay unshareable")
        let bobTime = clock.addingTimeInterval(5)
        expect(choices.mayShare(bobTime, provider: .antigravity), "words after boundary may be shared with Bob")

        // Worker-reported account_changed refusal trips boundary
        choices.antigravityRefused(.accountChanged, route: ModelRoute(model: "gemini-4-neon", effort: "high"))
        expect(choices.antigravityAccountChanged, "worker account_changed sets boundary")

        // Pre-Antigravity `violet.models.v2` record decodes cleanly without losing ChatGPT picks
        let legacySuite = "violet.test.legacy.\(UUID().uuidString)"
        let legacyDefaults = UserDefaults(suiteName: legacySuite)!
        defer { legacyDefaults.removePersistentDomain(forName: legacySuite) }
        let legacyAccount = ChatGPTAccount(email: "codex@example.com", workspace: nil)
        let legacyJSON = """
        {"picks":{"\(legacyAccount.key)":{"model":"gpt-6.2-sol","effort":"medium"}},"rejected":{},"broRejected":[],"account":{"person":"\(legacyAccount.person)"},"chatAccount":{"person":"\(legacyAccount.person)"},"boundary":false,"legacyAdopted":true}
        """
        legacyDefaults.set(Data(legacyJSON.utf8), forKey: "violet.models.v2")
        let upgraded = ModelChoices(defaults: legacyDefaults, now: { clock }, after: { _, _ in })
        expect(upgraded.account == legacyAccount, "legacy record preserves ChatGPT account")
        expect(upgraded.pick == ModelRoute(model: "gpt-6.2-sol", effort: "medium"), "legacy record preserves ChatGPT pick")
        expect(upgraded.antigravityAccount == nil, "legacy record starts with nil Antigravity account")
    }

    private static func testPathSandboxHardening() {
        let fm = FileManager.default
        let root = fm.temporaryDirectory.appendingPathComponent("violet-sandbox-\(UUID().uuidString)")
        let workspace = root.appendingPathComponent("workspace")
        let denied = root.appendingPathComponent("Codex")
        let osRoot = root.appendingPathComponent("os-repo")
        try? fm.createDirectory(at: workspace, withIntermediateDirectories: true)
        try? fm.createDirectory(at: denied, withIntermediateDirectories: true)
        try? fm.createDirectory(at: osRoot, withIntermediateDirectories: true)
        defer { try? fm.removeItem(at: root) }

        // Create a symlink inside workspace pointing into denied directory
        let symlink = workspace.appendingPathComponent("sneaky-link")
        try? fm.createSymbolicLink(at: symlink, withDestinationURL: denied)

        func blocked(_ args: [String: Any]) -> Bool {
            Antigravity.argumentsTouchDeniedPath(
                args,
                workspace: workspace,
                additionalWriteRoots: [osRoot],
                deniedDirectories: [denied, fm.homeDirectoryForCurrentUser.appendingPathComponent(".chariot")]
            )
        }

        expect(blocked(["Path": denied.appendingPathComponent("auth.json").path]), "blocks direct denied path")
        expect(blocked(["Path": "../Codex/auth.json"]), "blocks relative .. traversal into denied dir")
        expect(blocked(["Path": "~/.chariot/token"]), "blocks tilde path into denied dir")
        expect(blocked(["Path": symlink.appendingPathComponent("auth.json").path]), "blocks symlink escape into denied dir")
        expect(blocked(["nested": ["files": ["../Codex/auth.json"]]]), "blocks nested array/dict traversal")
        expect(blocked(["CommandLine": "cat \(denied.path)/auth.json"]), "blocks shell command touching denied path")
        expect(blocked(["CommandLine": "tool --config=\(denied.path)/cfg"]), "blocks key=value flag touching denied path")

        expect(!blocked(["Path": workspace.appendingPathComponent("python/tally/main.py").path]), "allows workspace file")
        expect(!blocked(["Path": osRoot.appendingPathComponent("apps/open/home/src/main.rs").path]), "allows additionalWriteRoots")
        expect(!blocked(["CommandLine": "cargo test -p tally"]), "allows benign command without denied paths")
    }

    private static func testRPCTimeoutAndStatusTimeoutCleanup() {
        let fm = FileManager.default
        let root = fm.temporaryDirectory.appendingPathComponent("violet-agy-timeout-\(UUID().uuidString)")
        try? fm.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? fm.removeItem(at: root) }

        // Fake `agy` that hangs on `login --status` or `session/prompt`
        let hangScript = root.appendingPathComponent("hang-agy.py")
        let script = """
        #!/usr/bin/env python3
        import json, sys, time
        if sys.argv[1:3] == ["login", "--status"]:
            if "HANG_STATUS" in __import__("os").environ:
                time.sleep(30)
            print("Signed in as timeout@example.com (Google OAuth).")
            sys.exit(0)
        for line in sys.stdin:
            msg = json.loads(line)
            mid, method = msg.get("id"), msg.get("method")
            if method == "initialize":
                print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"protocolVersion":1,"agentInfo":{"name":"Hang","version":"1.0"}}}), flush=True)
            elif method == "session/new":
                print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"sessionId":"s-hang","models":{"availableModels":[],"currentModelId":"gemini-4-neon"}}}), flush=True)
            elif method == "session/prompt":
                time.sleep(30)
        """
        try! Data(script.utf8).write(to: hangScript)
        try! fm.setAttributes([.posixPermissions: 0o755], ofItemAtPath: hangScript.path)

        // 1. Bounded login --status timeout
        setenv("HANG_STATUS", "1", 1)
        var statusDone = false
        var statusSignedIn = true
        AntigravityLogin(binary: hangScript.path).checkStatus(timeout: 0.4) { st in
            statusSignedIn = st.signedIn
            statusDone = true
        }
        let statusDeadline = Date().addingTimeInterval(5)
        while !statusDone && Date() < statusDeadline {
            RunLoop.main.run(until: Date().addingTimeInterval(0.05))
        }
        unsetenv("HANG_STATUS")
        expect(statusDone && !statusSignedIn, "hung login --status times out cleanly as signed out")

        // 2. Bounded session/prompt RPC timeout + stopAll() cleanup
        let agy = Antigravity("chat", workspace: root, instructions: "", tools: [], sandbox: "read-only", effort: nil)
        agy.rpcTimeout = 5
        agy.promptTimeout = 0.4
        var turnResult: Bool? = nil
        agy.onTurnEnd = { ok in turnResult = ok }
        agy.start(login: AntigravityLogin(binary: hangScript.path), account: { _ in }, ready: { err in
            expect(err == nil, "hang server starts session cleanly: \(err ?? "")")
            agy.say("hang forever")
        })
        let turnDeadline = Date().addingTimeInterval(6)
        while turnResult == nil && Date() < turnDeadline {
            RunLoop.main.run(until: Date().addingTimeInterval(0.05))
        }
        expect(turnResult == false, "hung session/prompt fails cleanly on timeout")
        expect(agy.activeTurn == nil, "activeTurn clears after RPC timeout")
        Antigravity.stopAll()
    }

    private static func testHandsetPickerAllowsAntigravity() {
        let options: [HandsetModelPickerPolicy.Option] = [
            .init(id: "local", label: "Violet", available: true, reason: ""),
            .init(id: "bro", label: "Bro", available: false, reason: "Set up Bro"),
            .init(id: "codex", label: "ChatGPT", available: false, reason: "Sign in to ChatGPT"),
            .init(id: "antigravity", label: "Antigravity", available: true, reason: ""),
        ]
        let reqID = String(repeating: "a", count: 32)
        let err = HandsetModelPickerPolicy.validate(
            id: "antigravity",
            revision: "rev-1",
            requestID: reqID,
            currentRevision: "rev-1",
            options: options,
            busy: false,
            identityBound: true
        )
        expect(err == nil, "allows selecting available antigravity option")
    }

    private static func testBuilderChoiceAndReadiness() {
        expect(
            CloudProviderDefault.effective(preferred: nil, codexSignedIn: false, antigravitySignedIn: true) == .antigravity,
            "auto-selects Antigravity when only Antigravity is signed in"
        )
        expect(
            CloudProviderDefault.effective(preferred: .codex, codexSignedIn: false, antigravitySignedIn: true) == .antigravity,
            "falls back to signed-in Antigravity even when Codex is preferred but signed out"
        )
        expect(
            CloudProviderDefault.effective(preferred: .antigravity, codexSignedIn: true, antigravitySignedIn: true) == .antigravity,
            "honors Antigravity default when both cloud accounts are signed in"
        )
        expect(
            CloudProviderDefault.effective(preferred: .codex, codexSignedIn: true, antigravitySignedIn: true) == .codex,
            "honors ChatGPT default when both cloud accounts are signed in"
        )
        expect(
            AppBuilderChoice.select(codexSignedIn: false, antigravitySignedIn: true, defaultCloud: .codex, preferLocal: false) == .antigravity,
            "routes builds to Antigravity when only Antigravity is signed in"
        )
        expect(
            AppBuilderChoice.select(codexSignedIn: true, antigravitySignedIn: true, defaultCloud: .antigravity, preferLocal: false) == .antigravity,
            "routes builds to Antigravity when Antigravity is the default cloud provider"
        )
        expect(
            AppBuilderChoice.select(codexSignedIn: true, antigravitySignedIn: true, defaultCloud: .codex, preferLocal: true) == .local,
            "honors local preference"
        )
        let readiness = ChatSendRouter.macReadiness(for: .signIn, providerName: "Google Antigravity")
        expect(!readiness.canCompose && readiness.hint.contains("Google Antigravity"), "provider-aware readiness hint")
    }

    private static func testLiveACPAgainstFakeServer() {
        let fakePath = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .appendingPathComponent("voice/violet_voice/tests/fake_antigravity_acp.py")
        guard FileManager.default.isExecutableFile(atPath: fakePath.path) else {
            fputs("FAIL: fake_antigravity_acp.py not executable at \(fakePath.path)\n", stderr)
            exit(1)
        }
        let tmp = FileManager.default.temporaryDirectory.appendingPathComponent("violet-agy-swift-\(UUID().uuidString)")
        try? FileManager.default.createDirectory(at: tmp, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: tmp) }

        let tools: [[String: Any]] = [[
            "type": "function",
            "name": "find_apps",
            "description": "Search VioletOS apps",
            "inputSchema": ["type": "object", "properties": ["query": ["type": "string"]], "required": ["query"]],
        ]]
        let agy = Antigravity("chat", workspace: tmp, instructions: "Be brief.", tools: tools, sandbox: "read-only", effort: "low")
        agy.use(model: "gemini-4-hydrogen")

        var started = false
        var toolCalled = false
        var replyText = ""
        var turnOk: Bool? = nil

        agy.onTool = { name, args, done in
            expect(name == "find_apps", "received expected tool name")
            expect(args["query"] as? String == "chess", "received expected tool args")
            toolCalled = true
            done(["success": true, "contentItems": [["type": "inputText", "text": "{\"apps\":[\"chess\"]}"]]])
        }
        agy.onMessage = { _, text in
            replyText = text
        }
        agy.onTurnEnd = { ok in
            turnOk = ok
        }

        agy.start(login: AntigravityLogin(binary: fakePath.path), account: { signedIn in
            expect(signedIn, "fake server reports signed in")
        }, ready: { err in
            expect(err == nil, "ACP start succeeded: \(err ?? "")")
            started = true
            expect(agy.accountEmail == "tester@example.com", "captured account email")
            expect(agy.available.count == 3, "normalized 3 base models from fake server")
            agy.say("TRIGGER_TOOL")
        })

        let deadline = Date().addingTimeInterval(15)
        while turnOk == nil && Date() < deadline {
            RunLoop.main.run(until: Date().addingTimeInterval(0.05))
        }
        agy.stop()
        expect(started, "Antigravity ACP started")
        expect(toolCalled, "Loopback HTTP MCP tool round-trip succeeded")
        expect(turnOk == true, "turn completed cleanly")
        expect(replyText.contains("TOOL:{\"apps\":[\"chess\"]}"), "received MCP tool output in reply: \(replyText)")
    }
}
