// The signed-in Codex app server (`codex app-server`, JSON-RPC over stdio), one
// thread per run of the app, in the app workspace. The builder writes and
// builds apps there with the workspace-write sandbox and no approvals.
import Foundation

final class Codex: CloudAgentSession {
    var onDelta: (String, String) -> Void = { _, _ in }       // item id, text
    var onMessage: (String, String) -> Void = { _, _ in }     // item id, full text
    var onActivity: (String) -> Void = { _ in }               // "thinking", "building", "idle"
    var onTool: (String, [String: Any], @escaping ([String: Any]) -> Void) -> Void = { _, _, done in done(["success": false, "contentItems": []]) }
    var onLog: (String) -> Void = { _ in }
    /// What the thread is doing: a command it runs or a file it changes.
    var onProgress: (String) -> Void = { _ in }
    /// A turn ended (true when it completed rather than failed or was interrupted).
    var onTurnEnd: (Bool) -> Void = { _ in }
    /// OpenAI answered with another model than the one asked: from, to.
    var onReroute: (String, String) -> Void = { _, _ in }
    /// Codex's own word for why the last turn failed (`codexErrorInfo`); nil when it did not fail.
    private(set) var turnFailure: (info: Any?, message: String)?

    private var process: Process?
    private var stdin: FileHandle?
    private var buffer = Data()
    private var nextID = 1
    private var pending: [Int: ([String: Any]?, String?) -> Void] = [:]
    private(set) var thread: String?
    private(set) var activeTurn: String?
    /// the model it starts on; changing it takes effect from the next turn (`use(model:)`)
    private(set) var model = "gpt-6.2-sol"
    /// the models the account offers, as model/list gives them (id, displayName, description, supportedReasoningEfforts)
    private(set) var available: [[String: Any]] = []
    var onModels: ([[String: Any]]) -> Void = { _ in }
    /// a chat sends its model with every turn, so a change in the picker applies to the next answer in the same thread
    var modelPerTurn = false
    /// the ChatGPT account signed in, as account/read gives it
    private(set) var accountEmail: String?
    /// the ChatGPT workspace, when this Codex names it
    private(set) var accountWorkspace: String?
    /// this Codex's version, as `initialize` gives it
    private(set) var clientVersion: String?
    private var tier = "ultrafast"
    private let workspace: URL
    private let instructions: String
    private let tools: [[String: Any]]
    var onStop: () -> Void = {}
    /// A question asked with `ask`: its last message, and who hears the answer.
    private var asking: (id: UUID, reply: String?, done: (String?, String?) -> Void)?
    private var isAppAnswerer: Bool { label == "apps" }
    private var isBuilder: Bool { label == "builder" }
    private static let builderPermissions = "violet_phone_builder"

    private var builderWriteRoots: [URL] {
        var seen: Set<String> = [workspace.standardizedFileURL.path]
        var out: [URL] = [workspace]
        for root in additionalWriteRoots {
            let std = root.standardizedFileURL.path
            if seen.insert(std).inserted {
                out.append(root)
            }
        }
        return out
    }

    private var permissionArguments: [String] {
        if isAppAnswerer { return AppQuestionPermissions.arguments }
        guard isBuilder else { return [] }
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.withoutEscapingSlashes]
        let cliHome = FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent(".chariot").path
        func path(_ value: String) -> String { String(decoding: try! encoder.encode(value), as: UTF8.self) }
        let denied = ([cliHome] + deniedDirectories.map(\.path)).map { "\(path($0)) = \"deny\"" }
        // The narrower workspace grant carves this phone (and any writable OS workspace) out of denied paths.
        // The denial also covers phones paired after this thread starts.
        let writeRules = builderWriteRoots.map { "\(path($0.path)) = \"write\"" }
        let rules = (denied + writeRules).joined(separator: ", ")
        let profile = "permissions.\(Self.builderPermissions)={ extends = \":workspace\", filesystem = { \(rules) }, network = { enabled = false } }"
        return ["--strict-config", "-c", "default_permissions=\"\(Self.builderPermissions)\"", "-c", profile]
    }
    private let sandbox: String
    /// how hard it thinks: low, medium, high, xhigh or max (nil: the model has no levels); a change applies from the next turn
    var effort: String?
    let label: String
    var architecture: String?
    var deniedDirectories: [URL] = []
    var additionalWriteRoots: [URL] = []

    /// false: the standard tier, for answers that should take their time rather than come at once
    private var fast = true

    init(_ label: String, workspace: URL, instructions: String, tools: [[String: Any]], sandbox: String = "workspace-write", effort: String? = "low", fast: Bool = true) {
        self.fast = fast
        self.label = label
        self.workspace = workspace
        self.instructions = instructions
        self.tools = tools
        self.sandbox = sandbox
        self.effort = effort
    }

    /// the service tier for a model: ultrafast when wanted and offered, else priority, else the standard one
    private func tier(for entry: [String: Any]?) -> String {
        let tiers = ((entry?["serviceTiers"] as? [[String: Any]]) ?? []).compactMap { $0["id"] as? String }
        return fast && tiers.contains("ultrafast") ? "ultrafast" : tiers.contains("priority") ? "priority" : "default"
    }

    /// Answers with another of the account's models from the next turn on (the thread and what was said stay).
    func use(model id: String) {
        guard let entry = available.first(where: { $0["id"] as? String == id }) else {
            model = id
            // never the last model's faster tier for a model this Codex does not list
            if modelPerTurn { tier = "default" }
            return
        }
        model = id
        tier = tier(for: entry)
    }

    static func binary() -> String? {
        let fm = FileManager.default
        let environment = ProcessInfo.processInfo.environment
        let installed = ["/opt/homebrew/bin/codex", "/usr/local/bin/codex", NSHomeDirectory() + "/.local/bin/codex"]
        let onPath = (environment["PATH"] ?? "").split(separator: ":").map { "\($0)/codex" }
        let override = environment["PIXEL_CODEX_BIN"].map { [$0] } ?? []
        return (override + installed + onPath).first { $0.hasPrefix("/") && fm.isExecutableFile(atPath: $0) }
    }

    private static func bundledBinary() -> String? {
        #if arch(arm64)
        let architecture = "aarch64"
        #else
        let architecture = "x86_64"
        #endif
        let helper = Bundle.main.bundleURL.appendingPathComponent("Contents/Helpers/codex-" + architecture)
        if FileManager.default.isExecutableFile(atPath: helper.path) { return helper.path }
        if let executable = Bundle.main.url(forResource: "codex-" + architecture, withExtension: nil),
           FileManager.default.isExecutableFile(atPath: executable.path) { return executable.path }
        return nil
    }

    static func cloudBinary() -> String? {
        return binary() ?? bundledBinary()
    }

    private static let launchQueue = DispatchQueue(label: "violet.codex.launch", qos: .userInitiated)
    private var stopped = false

    /// `accountOnly` ends at the sign-in check; `listOnly` ends with every page of the account's models in `available`.
    func start(login: CodexLogin, accountOnly: Bool = false, listOnly: Bool = false, account: @escaping (Bool) -> Void, ready: @escaping (String?) -> Void) {
        stopped = false
        let p = Process()
        p.executableURL = URL(fileURLWithPath: login.binary)
        p.arguments = ["app-server"] + permissionArguments
        p.currentDirectoryURL = workspace
        var env = AgentSetupTool.withoutChariot(login.environment)
        if let architecture { env["VIOLET_ARCH"] = architecture }
        p.environment = env
        let inPipe = Pipe(), outPipe = Pipe()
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
                guard let self else { return }
                self.onStop()
                self.onLog("Codex (\(self.label)) stopped")
                self.thread = nil
                self.activeTurn = nil
                let pending = self.pending
                self.pending.removeAll()
                for reply in pending.values { reply(nil, "Codex stopped") }
                let asked = self.asking
                self.asking = nil
                asked?.done(nil, "Codex stopped")
            }
        }
        Self.launchQueue.async { [weak self] in
            do {
                try p.run()
            } catch {
                DispatchQueue.main.async {
                    guard let self, !self.stopped else { return }
                    ready("Could not start Codex: \(error.localizedDescription)")
                }
                return
            }
            DispatchQueue.main.async {
                guard let self, !self.stopped else {
                    p.terminationHandler = nil
                    if p.isRunning { p.terminate() }
                    return
                }
                self.process = p
                self.stdin = inPipe.fileHandleForWriting
                self.call("initialize", ["clientInfo": ["name": "violet-agent", "version": "1.0"], "capabilities": ["experimentalApi": true]]) { [weak self] hello, err in
                    guard let self else { return }
                    self.clientVersion = hello?["userAgent"] as? String
                    if let err { return ready(err) }
                    self.write(["method": "initialized", "params": [String: Any]()])
                    let handleAccount: ([String: Any]?, String?) -> Void = { [weak self] r, err in
                        guard let self else { return }
                        if let err {
                            account(false)
                            return ready("Could not check ChatGPT sign-in: \(err)")
                        }
                        let signedIn = (r?["account"] as? [String: Any])?["type"] as? String == "chatgpt"
                        self.accountEmail = signedIn ? (r?["account"] as? [String: Any])?["email"] as? String : nil
                        self.accountWorkspace = signedIn ? (r?["workspaceRouting"] as? [String: Any])?["chatgptAccountId"] as? String : nil
                        account(signedIn)
                        if accountOnly { return ready(nil) }
                        guard signedIn else { return ready("Builder is waiting for ChatGPT sign-in") }
                        if listOnly || self.modelPerTurn {
                            return self.listModels { models in
                                guard models != nil || !listOnly else { return ready("Could not list the models.") }
                                self.available = models ?? []
                                if listOnly { return ready(nil) }
                                // the person's model goes with every turn as it is: never another in its place
                                self.use(model: self.model)
                                self.newThread(ready)
                            }
                        }
                        self.call("model/list", [:]) { r, error in
                            if self.isAppAnswerer, let error { return ready(error) }
                            let models = ((r?["data"] as? [[String: Any]]) ?? []).filter { $0["hidden"] as? Bool != true }
                            self.available = models
                            let chosen = models.first { $0["id"] as? String == self.model } ?? models.first { $0["isDefault"] as? Bool == true }
                            if let m = chosen?["id"] as? String { self.model = m }
                            self.tier = self.tier(for: chosen)
                            self.onModels(models)
                            if self.isAppAnswerer { ready(nil) } else { self.newThread(ready) }
                        }
                    }
                    // Check local/stored session first without forcing concurrent OAuth refresh storms;
                    // only request refreshToken=true if no signed-in account is currently present.
                    self.call("account/read", ["refreshToken": false]) { [weak self] r, err in
                        guard let self else { return }
                        let signedIn = err == nil && (r?["account"] as? [String: Any])?["type"] as? String == "chatgpt"
                        if signedIn {
                            handleAccount(r, nil)
                        } else {
                            self.call("account/read", ["refreshToken": true], handleAccount)
                        }
                    }
                }
            }
        }
    }

    /// Every page of the account's models, or nil when any of them failed.
    private func listModels(after cursor: String? = nil, _ got: [[String: Any]] = [], page: Int = 1, _ done: @escaping ([[String: Any]]?) -> Void) {
        call("model/list", cursor.map { ["cursor": $0] } ?? [:]) { [weak self] r, err in
            guard let self, err == nil, let data = r?["data"] as? [[String: Any]] else { return done(nil) }
            let all = got + data
            guard let next = r?["nextCursor"] as? String else { return done(all.filter { $0["hidden"] as? Bool != true }) }
            guard page < 20 else { return done(nil) }
            self.listModels(after: next, all, page: page + 1, done)
        }
    }

    func newThread(_ ready: @escaping (String?) -> Void) {
        let expectedRoots = builderWriteRoots.map(\.path)
        var params: [String: Any] = [
            "cwd": workspace.path, "approvalPolicy": "never", "sandbox": sandbox,
            "model": model, "serviceTier": tier, "developerInstructions": instructions, "dynamicTools": tools,
        ]
        if modelPerTurn, !available.isEmpty, !available.contains(where: { $0["id"] as? String == model }) {
            // opening a thread asks no model anything: a removed choice is refused at its turn, not here
            params["model"] = available.first { $0["isDefault"] as? Bool == true }?["id"] ?? available[0]["id"]
        }
        if isBuilder {
            params["ephemeral"] = true
            params.removeValue(forKey: "sandbox")
            params["permissions"] = Self.builderPermissions
            params["runtimeWorkspaceRoots"] = expectedRoots
        }
        call("thread/start", params) { [weak self] r, err in
            guard let self else { return }
            if let err { return ready(err) }
            if self.isBuilder {
                let actualRoots = r?["runtimeWorkspaceRoots"] as? [String] ?? []
                guard let active = r?["activePermissionProfile"] as? [String: Any],
                      active["id"] as? String == Self.builderPermissions,
                      Set(actualRoots) == Set(expectedRoots) else {
                    return ready("Codex did not activate the phone builder permissions.")
                }
            }
            self.thread = (r?["thread"] as? [String: Any])?["id"] as? String
            self.onLog("Codex \(self.label): \(self.model), \(self.tier), \(self.sandbox)")
            ready(self.thread == nil ? "Codex did not start a thread" : nil)
        }
    }

    /// One question on a fresh ephemeral thread (phone apps' requests,
    /// AppModel.swift): the final message, or an error. `schema` constrains
    /// the final message (the turn's outputSchema). One at a time.
    func ask(_ input: [[String: Any]], schema: [String: Any]?, done: @escaping (String?, String?) -> Void) -> () -> Void {
        let request = UUID()
        asking = (request, nil, done)
        thread = nil
        activeTurn = nil
        call("config/read", ["cwd": workspace.path, "includeLayers": false]) { [weak self] r, _ in
            guard let self, self.asking?.id == request else { return }
            guard let config = r?["config"] as? [String: Any], AppQuestionPermissions.verified(config) else {
                return self.finishQuestion(error: AppQuestionPermissions.failure)
            }
            var params = AppQuestionPermissions.execution
            params["cwd"] = self.workspace.path
            params["approvalPolicy"] = "never"
            params["ephemeral"] = true
            params["model"] = self.model
            params["serviceTier"] = self.tier
            params["developerInstructions"] = self.instructions
            params["dynamicTools"] = []
            params["selectedCapabilityRoots"] = []
            self.call("thread/start", params) { [weak self] r, err in
                guard let self, self.asking?.id == request else { return }
                if let err { return self.finishQuestion(error: err) }
                guard let id = (r?["thread"] as? [String: Any])?["id"] as? String,
                      (r?["activePermissionProfile"] as? [String: Any])?["id"] as? String == AppQuestionPermissions.id,
                      r?["runtimeWorkspaceRoots"] as? [String] == [] else {
                    return self.finishQuestion(error: AppQuestionPermissions.failure)
                }
                self.thread = id
                var turn = AppQuestionPermissions.execution
                turn["threadId"] = id
                turn["input"] = input
                turn["effort"] = self.effort
                turn["serviceTierForTurn"] = self.tier
                turn["outputSchema"] = schema
                self.call("turn/start", turn) { [weak self] r, err in
                    guard let self else { return }
                    let turnID = (r?["turn"] as? [String: Any])?["id"] as? String
                    guard self.asking?.id == request else {
                        // Cancellation can arrive before the server assigns the turn ID.
                        if let turnID { self.call("turn/interrupt", ["threadId": id, "turnId": turnID]) { _, _ in } }
                        return
                    }
                    if let err { self.finishQuestion(error: err) } else { self.activeTurn = turnID }
                }
            }
        }
        return { [weak self] in
            guard let self, self.asking?.id == request else { return }
            self.interrupt()
            self.asking = nil
            self.thread = nil
            self.activeTurn = nil
        }
    }

    private func finishQuestion(error: String?) {
        guard let asked = asking else { return }
        asking = nil
        thread = nil
        activeTurn = nil
        asked.done(error == nil ? asked.reply : nil, error)
    }

    /// A user turn, or more input for the turn in progress. `refused`: that turn took no more, so the caller, who
    /// keeps account of its turns, sends the words again; without it they start a turn of their own here.
    func say(_ text: String, refused: (() -> Void)? = nil) {
        guard let thread else { return }
        let input: [[String: Any]] = [["type": "text", "text": text]]
        if let turn = activeTurn {
            call("turn/steer", ["threadId": thread, "expectedTurnId": turn, "input": input]) { [weak self] _, err in
                guard err != nil, let self else { return }
                if let refused { refused() } else { self.startTurn(input) }
            }
        } else {
            startTurn(input)
        }
    }

    private func startTurn(_ input: [[String: Any]]) {
        guard let thread else { return }
        onActivity("thinking")
        turnFailure = nil
        var params: [String: Any] = ["threadId": thread, "input": input, "serviceTierForTurn": tier]
        // a level left out would keep the last turn's: a model without levels is asked with its own default
        params["effort"] = effort ?? available.first { $0["id"] as? String == model }?["defaultReasoningEffort"] as? String
        if modelPerTurn {
            params["model"] = model
            onLog("Codex \(label): requested \(model), \(effort ?? "no level"), \(tier)")
        }
        if isBuilder { params["permissions"] = Self.builderPermissions }
        call("turn/start", params) { [weak self] r, err in
            if let err {
                self?.onLog("Codex \(self?.label ?? "") turn failed\(self?.modelPerTurn == true ? "" : ": " + err)")
                self?.turnFailure = (self?.refusal, err)
                self?.onActivity("idle")
                self?.onTurnEnd(false)
                return
            }
            if let id = (r?["turn"] as? [String: Any])?["id"] as? String { self?.activeTurn = id }
        }
    }

    func interrupt() {
        guard let thread, let turn = activeTurn else { return }
        call("turn/interrupt", ["threadId": thread, "turnId": turn]) { _, _ in }
    }

    // MARK: JSON-RPC

    private func write(_ o: [String: Any]) {
        guard let d = try? JSONSerialization.data(withJSONObject: o) else { return }
        stdin?.write(d + Data("\n".utf8))
    }

    private func call(_ method: String, _ params: [String: Any], _ done: @escaping ([String: Any]?, String?) -> Void) {
        let id = nextID
        nextID += 1
        pending[id] = done
        write(["id": id, "method": method, "params": params])
    }

    /// `codexErrorInfo` of the reply being handled, when it is an error
    private var refusal: Any?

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
            let done = pending.removeValue(forKey: id)
            let err = (e["error"] as? [String: Any])?["message"] as? String
            refusal = ((e["error"] as? [String: Any])?["data"] as? [String: Any])?["codexErrorInfo"]
            done?(e["result"] as? [String: Any], err)
            return
        }
        let p = e["params"] as? [String: Any] ?? [:]
        if let id = e["id"] {
            // A request from the server: tool calls are ours; anything else is refused.
            if !isAppAnswerer, method == "item/tool/call", let tool = p["tool"] as? String {
                onTool(tool, p["arguments"] as? [String: Any] ?? [:]) { [weak self] result in
                    self?.write(["id": id, "result": result])
                }
            } else {
                write(["id": id, "error": ["code": -32000, "message": "Violet Agent does not approve requests"]])
            }
            return
        }
        if isAppAnswerer {
            guard asking != nil, let thread, p["threadId"] as? String == thread else { return }
        } else if let t = p["threadId"] as? String, t != thread { return }
        switch method {
        case "item/agentMessage/delta":
            if let item = p["itemId"] as? String, let delta = p["delta"] as? String { onDelta(item, delta) }
        case "item/started":
            guard let item = p["item"] as? [String: Any] else { break }
            switch item["type"] as? String {
            case "commandExecution":
                onActivity("building")
                onProgress("running " + String((item["command"] as? String ?? "a command").prefix(120)))
            case "fileChange":
                let paths = ((item["changes"] as? [[String: Any]]) ?? []).compactMap { $0["path"] as? String }
                onProgress("editing " + (paths.map { URL(fileURLWithPath: $0).lastPathComponent }.joined(separator: ", ")))
            case "mcpToolCall", "dynamicToolCall":
                onProgress("calling " + (item["tool"] as? String ?? "a tool"))
            default:
                break
            }
        case "item/completed":
            if let item = p["item"] as? [String: Any], item["type"] as? String == "agentMessage",
               let id = item["id"] as? String, let text = item["text"] as? String {
                onMessage(id, text)
                if asking != nil { asking?.reply = text }
            }
        case "turn/started":
            if let t = (p["turn"] as? [String: Any])?["id"] as? String { activeTurn = t }
        case "model/rerouted":
            guard let from = p["fromModel"] as? String, let to = p["toModel"] as? String else { break }
            onLog("Codex \(label): rerouted from \(from) to \(to)")
            onReroute(from, to)
        case "thread/settings/updated":
            if modelPerTurn, let set = p["threadSettings"] as? [String: Any], let model = set["model"] as? String {
                onLog("Codex \(label): accepted \(model), \(set["effort"] as? String ?? "no level")")
            }
        case "error":
            if p["willRetry"] as? Bool != true, let error = p["error"] as? [String: Any] {
                turnFailure = (error["codexErrorInfo"], error["message"] as? String ?? "")
            }
        case "turn/completed":
            activeTurn = nil
            onActivity("idle")
            let turn = p["turn"] as? [String: Any]
            let status = turn?["status"] as? String ?? "completed"
            if status != "failed" { turnFailure = nil }
            else if let error = turn?["error"] as? [String: Any] {
                turnFailure = (error["codexErrorInfo"], error["message"] as? String ?? "")
            } else if turnFailure == nil { turnFailure = (nil, "") }
            if asking != nil {
                finishQuestion(error: status == "completed" ? nil : "The turn \(status).")
                return
            }
            onTurnEnd(status == "completed")
        default:
            break
        }
    }

    func stop() {
        stopped = true
        if let process, process.isRunning { process.terminate() }
    }
}
