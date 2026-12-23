// Google Antigravity ACP client (`agy acp --stdio`, JSON-RPC 2.0 over stdio) with an
// authenticated loopback HTTP MCP server for Violet's dynamic chat and builder tools.
import Foundation
import Network
import Security

/// Authenticated loopback-only HTTP MCP server exposing Violet's dynamic tools to `agy acp`.
private final class LoopbackMCPServer {
    private let queue = DispatchQueue(label: "violet.antigravity.mcp", qos: .userInitiated)
    private let tools: [[String: Any]]
    private let token: String
    private let onTool: (String, [String: Any], @escaping ([String: Any]) -> Void) -> Void
    private var listener: NWListener?
    private(set) var port: UInt16 = 0
    private static let maxBodyBytes = 8 * 1024 * 1024, maxHeaderBytes = 64 * 1024, requestTimeout: TimeInterval = 10

    init(tools: [[String: Any]], onTool: @escaping (String, [String: Any], @escaping ([String: Any]) -> Void) -> Void) {
        self.tools = tools; self.onTool = onTool
        var bytes = [UInt8](repeating: 0, count: 24)
        _ = SecRandomCopyBytes(kSecRandomDefault, bytes.count, &bytes)
        token = bytes.map { String(format: "%02x", $0) }.joined()
    }

    var config: [String: Any]? {
        guard port > 0 else { return nil }
        return ["type": "http", "name": "violet", "url": "http://127.0.0.1:\(port)/mcp",
                "headers": [["name": "Authorization", "value": "Bearer \(token)"]]]
    }

    func start(ready: @escaping (Bool) -> Void) {
        guard !tools.isEmpty else { return ready(true) }
        do {
            let params = NWParameters.tcp
            params.requiredLocalEndpoint = NWEndpoint.hostPort(host: .ipv4(.loopback), port: .any)
            let listener = try NWListener(using: params)
            self.listener = listener
            var settled = false
            listener.stateUpdateHandler = { [weak self] state in
                guard !settled else { return }
                switch state {
                case .ready:
                    settled = true; self?.port = listener.port?.rawValue ?? 0
                    DispatchQueue.main.async { ready((self?.port ?? 0) > 0) }
                case .failed, .cancelled:
                    settled = true; DispatchQueue.main.async { ready(false) }
                default: break
                }
            }
            listener.newConnectionHandler = { [weak self] conn in self?.accept(conn) }
            listener.start(queue: queue)
        } catch { ready(false) }
    }

    func stop() { listener?.cancel(); listener = nil; port = 0 }

    private func accept(_ conn: NWConnection) {
        conn.start(queue: queue)
        let deadline = DispatchWorkItem { conn.cancel() }
        queue.asyncAfter(deadline: .now() + Self.requestTimeout, execute: deadline)
        readHTTP(conn, buffer: Data(), deadline: deadline)
    }

    private func readHTTP(_ conn: NWConnection, buffer: Data, deadline: DispatchWorkItem) {
        conn.receive(minimumIncompleteLength: 1, maximumLength: 65536) { [weak self] data, _, done, err in
            guard let self else { deadline.cancel(); conn.cancel(); return }
            var acc = buffer
            if let data { acc.append(data) }
            if let sep = acc.range(of: Data("\r\n\r\n".utf8)) {
                let header = String(decoding: acc[..<sep.lowerBound], as: UTF8.self)
                let len = Self.header(header, "content-length").flatMap(Int.init) ?? 0
                if len < 0 || len > Self.maxBodyBytes { deadline.cancel(); return self.sendHTTP(conn, 413) }
                if acc.count - sep.upperBound >= len {
                    deadline.cancel()
                    return self.handleHTTP(conn, header, acc.subdata(in: sep.upperBound ..< (sep.upperBound + len)))
                }
            } else if acc.count > Self.maxHeaderBytes {
                deadline.cancel(); return self.sendHTTP(conn, 413)
            }
            if done || err != nil { deadline.cancel(); conn.cancel(); return }
            self.readHTTP(conn, buffer: acc, deadline: deadline)
        }
    }

    private static func header(_ text: String, _ name: String) -> String? {
        let lower = name.lowercased()
        for line in text.split(separator: "\r\n").dropFirst() {
            if let c = line.firstIndex(of: ":"), line[..<c].trimmingCharacters(in: .whitespaces).lowercased() == lower {
                return line[line.index(after: c)...].trimmingCharacters(in: .whitespaces)
            }
        }
        return nil
    }

    private static func safeEqual(_ a: String, _ b: String) -> Bool {
        let ab = Array(a.utf8), bb = Array(b.utf8)
        guard ab.count == bb.count else { return false }
        return zip(ab, bb).reduce(UInt8(0)) { $0 | ($1.0 ^ $1.1) } == 0
    }

    private func sendHTTP(_ conn: NWConnection, _ status: Int, body: Data? = nil) {
        let text = [200: "OK", 202: "Accepted", 401: "Unauthorized", 404: "Not Found", 413: "Payload Too Large"][status] ?? "Bad Request"
        var head = "HTTP/1.1 \(status) \(text)\r\nConnection: close\r\n"
        head += body != nil ? "Content-Type: application/json\r\nContent-Length: \(body!.count)\r\n\r\n" : "Content-Length: 0\r\n\r\n"
        var out = Data(head.utf8)
        if let body { out.append(body) }
        conn.send(content: out, completion: .contentProcessed { _ in conn.cancel() })
    }

    private func handleHTTP(_ conn: NWConnection, _ header: String, _ body: Data) {
        guard (header.split(separator: "\r\n").first ?? "").hasPrefix("POST /mcp ") else { return sendHTTP(conn, 404) }
        guard let auth = Self.header(header, "authorization"), Self.safeEqual(auth, "Bearer \(token)") else { return sendHTTP(conn, 401) }
        guard let json = try? JSONSerialization.jsonObject(with: body) as? [String: Any], let method = json["method"] as? String else { return sendHTTP(conn, 400) }
        if method.hasPrefix("notifications/") { return sendHTTP(conn, 202) }
        let id = json["id"] ?? NSNull(), params = json["params"] as? [String: Any] ?? [:]
        func reply(_ result: [String: Any]) {
            let data = (try? JSONSerialization.data(withJSONObject: ["jsonrpc": "2.0", "id": id, "result": result])) ?? Data("{}".utf8)
            self.sendHTTP(conn, 200, body: data)
        }
        switch method {
        case "initialize":
            reply(["protocolVersion": "2024-11-05", "capabilities": ["tools": [String: Any]()], "serverInfo": ["name": "violet", "version": "1.0.0"]])
        case "tools/list":
            reply(["tools": tools.compactMap { t -> [String: Any]? in
                guard let name = t["name"] as? String else { return nil }
                return ["name": name, "description": t["description"] as? String ?? "",
                        "inputSchema": t["inputSchema"] as? [String: Any] ?? ["type": "object", "properties": [String: Any]()]]
            }])
        case "tools/call":
            guard let name = params["name"] as? String, tools.contains(where: { $0["name"] as? String == name }) else {
                return reply(["content": [["type": "text", "text": "{\"status\":\"error\",\"reason\":\"unknown_tool\"}"]], "isError": true])
            }
            DispatchQueue.main.async {
                self.onTool(name, params["arguments"] as? [String: Any] ?? [:]) { res in
                    self.queue.async { reply(Self.convertResult(res)) }
                }
            }
        default: reply([:])
        }
    }

    private static func convertResult(_ result: [String: Any]) -> [String: Any] {
        var content: [[String: Any]] = []
        for item in result["contentItems"] as? [[String: Any]] ?? [] {
            if item["type"] as? String == "inputText", let text = item["text"] as? String {
                content.append(["type": "text", "text": text])
            } else if item["type"] as? String == "inputImage", let url = item["imageUrl"] as? String,
                      url.hasPrefix("data:"), let comma = url.firstIndex(of: ",") {
                let mime = String(url[url.index(url.startIndex, offsetBy: 5) ..< comma]).split(separator: ";").first.map(String.init) ?? "image/png"
                content.append(["type": "image", "mimeType": mime, "data": String(url[url.index(after: comma)...])])
            }
        }
        if content.isEmpty { content.append(["type": "text", "text": (result["success"] as? Bool) != false ? "{\"status\":\"ok\"}" : "{\"status\":\"error\"}"]) }
        return ["content": content, "isError": (result["success"] as? Bool) == false]
    }
}

/// Google Antigravity ACP session client conforming to `CloudAgentSession`.
final class Antigravity: CloudAgentSession {
    var onDelta: (String, String) -> Void = { _, _ in }
    var onMessage: (String, String) -> Void = { _, _ in }
    var onActivity: (String) -> Void = { _ in }
    var onTool: (String, [String: Any], @escaping ([String: Any]) -> Void) -> Void = { _, _, done in done(["success": false, "contentItems": []]) }
    var onLog: (String) -> Void = { _ in }
    var onProgress: (String) -> Void = { _ in }
    var onTurnEnd: (Bool) -> Void = { _ in }
    var onModels: ([[String: Any]]) -> Void = { _ in }
    var onStop: () -> Void = {}

    private(set) var turnFailure: (info: Any?, message: String)?
    private(set) var thread: String?
    private(set) var activeTurn: String?
    private(set) var model = "gemini-4-neon"
    var effort: String?
    private(set) var available: [[String: Any]] = []
    var modelPerTurn = false
    private(set) var accountEmail: String?
    private(set) var clientVersion: String?
    var architecture: String?
    var deniedDirectories: [URL] = []
    var additionalWriteRoots: [URL] = []
    var rpcTimeout: TimeInterval = 30
    var promptTimeout: TimeInterval = 300
    let label: String

    private var process: Process?
    private var stdin: FileHandle?
    private var mcpServer: LoopbackMCPServer?
    private var buffer = Data()
    private var nextID = 1
    private var pending: [Int: (done: ([String: Any]?, String?) -> Void, timer: DispatchWorkItem)] = [:]
    private var activeMessageID = "step-1"
    private var turnBuffer = ""
    private var currentModelId: String?
    private var modelVariants: [String: (standalone: String?, efforts: [String: String])] = [:]
    private var rawModelIDs: Set<String> = []
    private let workspace: URL
    private let instructions: String
    private let tools: [[String: Any]]
    private let sandbox: String
    private var asking: (id: UUID, reply: String?, done: (String?, String?) -> Void)?
    private var stopped = false
    private var isAppAnswerer: Bool { label == "apps" }
    private var isBuilder: Bool { label == "builder" }

    private static let launchQueue = DispatchQueue(label: "violet.antigravity.launch", qos: .userInitiated)
    private static let effortOrder = ["low", "medium", "high", "xhigh", "max"]
    private static let liveLock = NSLock()
    private static let liveInstances = NSHashTable<Antigravity>.weakObjects()

    static func stopAll() {
        liveLock.lock(); let all = liveInstances.allObjects; liveLock.unlock()
        all.forEach { $0.stop() }
    }

    init(_ label: String, workspace: URL, instructions: String, tools: [[String: Any]], sandbox: String = "workspace-write", effort: String? = "low") {
        self.label = label; self.workspace = workspace; self.instructions = instructions; self.tools = tools; self.sandbox = sandbox; self.effort = effort
        Self.liveLock.lock(); Self.liveInstances.add(self); Self.liveLock.unlock()
    }

    deinit { stop() }

    static func cloudBinary() -> String? { AntigravityLogin.binary() }
    func use(model id: String) { model = id }

    static func normalizeModels(from sessionResult: [String: Any]) -> (catalog: [[String: Any]], variants: [String: (standalone: String?, efforts: [String: String])], rawIDs: Set<String>) {
        let availableModels = (sessionResult["models"] as? [String: Any])?["availableModels"] as? [[String: Any]] ?? []
        let configOptions = sessionResult["configOptions"] as? [[String: Any]] ?? []
        let modelOption = configOptions.first { ($0["id"] as? String) == "model" || ($0["category"] as? String) == "model" }
        let modelNames = Dictionary(((modelOption?["options"] as? [[String: Any]]) ?? []).compactMap { o -> (String, String)? in
            (o["value"] as? String).map { ($0, o["name"] as? String ?? $0) }
        }, uniquingKeysWith: { a, _ in a })

        var order: [String] = [], names: [String: String] = [:], variants: [String: (standalone: String?, efforts: [String: String])] = [:], rawIDs = Set<String>()
        for entry in availableModels {
            guard let fullId = entry["modelId"] as? String, !fullId.isEmpty else { continue }
            rawIDs.insert(fullId)
            let suffix = effortOrder.first { fullId.hasSuffix("-\($0)") }
            let base = suffix.map { String(fullId.dropLast($0.count + 1)) } ?? fullId
            if variants[base] == nil { order.append(base); variants[base] = (nil, [:]) }
            if let suffix { variants[base]?.efforts[suffix] = fullId } else { variants[base]?.standalone = fullId }
            if names[base] == nil {
                var display = modelNames[base] ?? (entry["name"] as? String ?? base)
                for tag in [" (Low)", " (Medium)", " (High)", " (XHigh)", " (Extra)", " (Max)"] where display.hasSuffix(tag) {
                    display = String(display.dropLast(tag.count))
                }
                names[base] = display
            }
        }
        let catalog: [[String: Any]] = order.map { base in
            let efforts = effortOrder.filter { variants[base]?.efforts[$0] != nil }
            let def = efforts.contains("high") ? "high" : (efforts.contains("medium") ? "medium" : efforts.first)
            var d: [String: Any] = ["id": base, "displayName": names[base] ?? base, "description": "", "hidden": false,
                                    "inputModalities": ["text", "image"], "supportedReasoningEfforts": efforts.map { ["reasoningEffort": $0] }]
            if let def { d["defaultReasoningEffort"] = def }
            return d
        }
        return (catalog, variants, rawIDs)
    }

    func start(login: AntigravityLogin, accountOnly: Bool = false, listOnly: Bool = false, account: @escaping (Bool) -> Void, ready: @escaping (String?) -> Void) {
        stopped = false
        login.checkStatus { [weak self] st in
            guard let self, !self.stopped else { return }
            self.accountEmail = st.signedIn ? st.email : nil
            account(st.signedIn)
            if accountOnly { return ready(nil) }
            guard st.signedIn else { return ready("Waiting for Google Antigravity sign-in") }
            self.launchACP(login: login, listOnly: listOnly, ready: ready)
        }
    }

    private func launchACP(login: AntigravityLogin, listOnly: Bool, ready: @escaping (String?) -> Void) {
        let server: LoopbackMCPServer? = (!listOnly && !isAppAnswerer && !tools.isEmpty)
            ? LoopbackMCPServer(tools: tools) { [weak self] n, a, d in self?.onTool(n, a, d) } : nil
        mcpServer = server
        let startProc = { [weak self] (mcpOk: Bool) in
            guard let self, !self.stopped else { return }
            if server != nil && !mcpOk { return ready("Could not start the local tool bridge for Antigravity.") }
            let p = Process()
            p.executableURL = URL(fileURLWithPath: login.binary)
            var args = ["acp", "--stdio"]
            if self.sandbox == "workspace-write" || self.isBuilder { args.append("--sandbox") }
            if self.isAppAnswerer || self.label == "writer" { args.append("--include-default-customizations=false") }
            p.arguments = args
            p.currentDirectoryURL = self.workspace
            var env = login.environment
            if let architecture = self.architecture { env["VIOLET_ARCH"] = architecture }
            p.environment = env
            let inPipe = Pipe(), outPipe = Pipe()
            _ = fcntl(inPipe.fileHandleForWriting.fileDescriptor, F_SETNOSIGPIPE, 1)
            p.standardInput = inPipe; p.standardOutput = outPipe; p.standardError = FileHandle.nullDevice
            outPipe.fileHandleForReading.readabilityHandler = { [weak self] h in
                let d = h.availableData
                if d.isEmpty { h.readabilityHandler = nil; return }
                DispatchQueue.main.async { self?.received(d) }
            }
            p.terminationHandler = { [weak self] _ in
                DispatchQueue.main.async {
                    guard let self else { return }
                    self.mcpServer?.stop(); self.mcpServer = nil; self.thread = nil; self.activeTurn = nil
                    let pend = self.pending; self.pending.removeAll()
                    pend.values.forEach { $0.timer.cancel(); $0.done(nil, "Antigravity stopped") }
                    let asked = self.asking; self.asking = nil; asked?.done(nil, "Antigravity stopped")
                    if !self.stopped { self.onStop(); self.onLog("Antigravity (\(self.label)) stopped") }
                }
            }
            Self.launchQueue.async { [weak self] in
                do { try p.run() } catch {
                    DispatchQueue.main.async { guard let self, !self.stopped else { return }; ready("Could not start Antigravity: \(error.localizedDescription)") }
                    return
                }
                DispatchQueue.main.async {
                    guard let self, !self.stopped else { p.terminationHandler = nil; AntigravityLogin.terminateProcess(p); return }
                    self.process = p; self.stdin = inPipe.fileHandleForWriting
                    self.initializeSession(listOnly: listOnly, ready: ready)
                }
            }
        }
        if let server { server.start(ready: startProc) } else { startProc(true) }
    }

    private func initializeSession(listOnly: Bool, ready: @escaping (String?) -> Void) {
        call("initialize", ["protocolVersion": 1, "clientCapabilities": [String: Any](), "clientInfo": ["name": "violet-agent", "version": "1.0.0"]]) { [weak self] hello, err in
            guard let self else { return }
            if let err { return ready(err) }
            let ver = (hello?["agentInfo"] as? [String: Any])?["version"] as? String
            self.clientVersion = ver.map { "antigravity-acp \($0)" } ?? "antigravity-acp"
            var params: [String: Any] = ["cwd": self.workspace.path, "mcpServers": self.mcpServer?.config.map { [$0] } ?? []]
            if !self.instructions.isEmpty { params["_meta"] = ["antigravity": ["systemPrompt": ["append": self.instructions]]] }
            self.call("session/new", params) { [weak self] r, err in
                guard let self else { return }
                if let err { return ready(err) }
                guard let sid = r?["sessionId"] as? String, !sid.isEmpty else { return ready("Antigravity did not start a session.") }
                self.thread = sid
                self.currentModelId = (r?["models"] as? [String: Any])?["currentModelId"] as? String
                let norm = Self.normalizeModels(from: r ?? [:])
                self.available = norm.catalog; self.modelVariants = norm.variants; self.rawModelIDs = norm.rawIDs
                self.onModels(self.available)
                self.onLog("Antigravity \(self.label): \(self.model) (\(self.available.count) models)")
                if listOnly || self.isAppAnswerer { return ready(nil) }
                if self.isBuilder {
                    self.call("session/set_config_option", ["sessionId": sid, "configId": "mode", "value": "accept-edits"]) { _, _ in ready(nil) }
                } else { ready(nil) }
            }
        }
    }

    private func resolvedModelID() -> String? {
        if rawModelIDs.contains(model) { return effort.flatMap { modelVariants[model]?.efforts[$0] } ?? model }
        if let e = modelVariants[model] { return effort.flatMap { e.efforts[$0] } ?? e.standalone ?? e.efforts["high"] ?? e.efforts["medium"] ?? e.efforts.values.first }
        return effort.map { "\(model)-\($0)" } ?? model
    }

    func say(_ text: String, refused: (() -> Void)? = nil) {
        guard let sid = thread else { return }
        if activeTurn != nil { refused?(); return }
        onActivity("thinking"); turnFailure = nil; turnBuffer = ""
        let turnID = UUID().uuidString; activeTurn = turnID; activeMessageID = turnID
        let sendPrompt = { [weak self] in
            guard let self, self.activeTurn == turnID, let sid = self.thread else { return }
            self.call("session/prompt", ["sessionId": sid, "prompt": [["type": "text", "text": text]]], timeout: self.promptTimeout) { [weak self] r, err in
                guard let self, self.activeTurn == turnID else { return }
                self.activeTurn = nil; self.onActivity("idle")
                if let err {
                    self.turnFailure = (Self.classifyError(err), err)
                    self.onLog("Antigravity \(self.label) turn failed: \(err)")
                    return self.onTurnEnd(false)
                }
                if !self.turnBuffer.isEmpty { self.onMessage(self.activeMessageID, self.turnBuffer) }
                self.onTurnEnd((r?["stopReason"] as? String) != "cancelled")
            }
        }
        if let target = resolvedModelID(), target != currentModelId {
            call("session/set_model", ["sessionId": sid, "modelId": target]) { [weak self] _, err in
                guard let self, self.activeTurn == turnID else { return }
                if let err { self.activeTurn = nil; self.turnFailure = (Self.classifyError(err), err); self.onActivity("idle"); return self.onTurnEnd(false) }
                self.currentModelId = target; sendPrompt()
            }
        } else { sendPrompt() }
    }

    func ask(_ input: [[String: Any]], schema: [String: Any]?, done: @escaping (String?, String?) -> Void) -> () -> Void {
        let req = UUID(); asking = (req, nil, done); turnBuffer = ""
        let blocks: [[String: Any]] = input.compactMap { item in
            if item["type"] as? String == "text", let t = item["text"] as? String { return ["type": "text", "text": t] }
            if item["type"] as? String == "image", let u = item["url"] as? String, u.hasPrefix("data:"), let c = u.firstIndex(of: ",") {
                let mime = String(u[u.index(u.startIndex, offsetBy: 5) ..< c]).split(separator: ";").first.map(String.init) ?? "image/jpeg"
                return ["type": "image", "mimeType": mime, "data": String(u[u.index(after: c)...])]
            }
            return nil
        }
        var params: [String: Any] = ["cwd": workspace.path, "mcpServers": []]
        if !instructions.isEmpty { params["_meta"] = ["antigravity": ["systemPrompt": ["append": instructions]]] }
        call("session/new", params) { [weak self] r, err in
            guard let self, self.asking?.id == req else { return }
            if let err { return self.finishQuestion(error: err) }
            guard let sid = r?["sessionId"] as? String else { return self.finishQuestion(error: "Antigravity did not start a session.") }
            self.thread = sid; self.activeTurn = req.uuidString
            self.call("session/prompt", ["sessionId": sid, "prompt": blocks], timeout: self.promptTimeout) { [weak self] _, err in
                guard let self, self.asking?.id == req else { return }
                if let err { return self.finishQuestion(error: err) }
                self.asking?.reply = self.turnBuffer; self.finishQuestion(error: nil)
            }
        }
        return { [weak self] in guard let self, self.asking?.id == req else { return }; self.interrupt(); self.asking = nil; self.activeTurn = nil }
    }

    private func finishQuestion(error: String?) {
        guard let asked = asking else { return }
        asking = nil; activeTurn = nil
        asked.done(error == nil ? asked.reply : nil, error)
    }

    func interrupt() {
        guard let sid = thread, activeTurn != nil else { return }
        write(["jsonrpc": "2.0", "method": "session/cancel", "params": ["sessionId": sid]])
    }

    func stop() {
        stopped = true; mcpServer?.stop(); mcpServer = nil; stdin = nil
        let orphaned = pending; pending.removeAll()
        orphaned.values.forEach { $0.timer.cancel(); $0.done(nil, "Antigravity stopped") }
        let asked = asking; asking = nil; asked?.done(nil, "Antigravity stopped")
        if let p = process { process = nil; AntigravityLogin.terminateProcess(p) }
        thread = nil; activeTurn = nil
    }

    static func classifyError(_ message: String) -> String {
        let l = message.lowercased()
        if l.contains("unauthenticated") || l.contains("not signed in") || l.contains("login") || l.contains("auth") { return "antigravity_login_required" }
        if l.contains("model") && (l.contains("not found") || l.contains("unavailable") || l.contains("unsupported")) { return "model_unavailable" }
        if l.contains("quota") || l.contains("usage limit") || l.contains("credit") { return "usage_limit" }
        if l.contains("rate limit") || l.contains("429") || l.contains("too many requests") { return "rate_limit" }
        if l.contains("overloaded") || l.contains("503") { return "overloaded" }
        if l.contains("context") && (l.contains("length") || l.contains("limit") || l.contains("exceeded")) { return "chat_too_long" }
        return "turn_failed"
    }

    private func write(_ o: [String: Any]) {
        guard let d = try? JSONSerialization.data(withJSONObject: o) else { return }
        try? stdin?.write(contentsOf: d + Data("\n".utf8))
    }

    private func call(_ method: String, _ params: [String: Any], timeout: TimeInterval? = nil, _ done: @escaping ([String: Any]?, String?) -> Void) {
        let id = nextID; nextID += 1
        let timer = DispatchWorkItem { [weak self] in
            guard let self, let e = self.pending.removeValue(forKey: id) else { return }
            e.done(nil, "Antigravity request timed out (\(method))")
        }
        pending[id] = (done, timer)
        DispatchQueue.main.asyncAfter(deadline: .now() + (timeout ?? rpcTimeout), execute: timer)
        write(["jsonrpc": "2.0", "id": id, "method": method, "params": params])
    }

    private func received(_ d: Data) {
        buffer.append(d)
        while let nl = buffer.firstIndex(of: 0x0a) {
            let line = buffer[buffer.startIndex ..< nl]
            buffer.removeSubrange(buffer.startIndex ... nl)
            if let o = try? JSONSerialization.jsonObject(with: line) as? [String: Any] { handle(o) }
        }
    }

    private func handle(_ e: [String: Any]) {
        let method = e["method"] as? String
        if let id = e["id"] as? Int, method == nil {
            let entry = pending.removeValue(forKey: id); entry?.timer.cancel()
            entry?.done(e["result"] as? [String: Any], (e["error"] as? [String: Any])?["message"] as? String)
            return
        }
        let p = e["params"] as? [String: Any] ?? [:]
        if let id = e["id"] {
            if method == "session/request_permission" { handlePermission(id: id, params: p) }
            else { write(["jsonrpc": "2.0", "id": id, "error": ["code": -32000, "message": "Unsupported client request"]]) }
            return
        }
        if method == "session/update" { handleUpdate(p) }
    }

    private func handlePermission(id: Any, params: [String: Any]) {
        let tc = params["toolCall"] as? [String: Any] ?? [:]
        let args = (tc["args"] as? [String: Any]) ?? (tc["rawInput"] as? [String: Any]) ?? [:]
        let opts = params["options"] as? [[String: Any]] ?? []
        let isVioletMcp = (tc["name"] as? String) == "call_mcp_tool" && (args["ServerName"] as? String) == "violet"
        let allowed = !isAppAnswerer && (isVioletMcp || ((isBuilder || sandbox == "workspace-write")
            && !Self.argumentsTouchDeniedPath(args, workspace: workspace, additionalWriteRoots: additionalWriteRoots, deniedDirectories: deniedDirectories)))
        let chosen = allowed
            ? (opts.first { ($0["kind"] as? String) == "allow_once" || ($0["kind"] as? String) == "allow_always" } ?? opts.first)
            : opts.first { ($0["kind"] as? String) == "reject_once" || ($0["kind"] as? String) == "reject_always" }
        let outcome: [String: Any] = (chosen?["optionId"] as? String).map { ["outcome": "selected", "optionId": $0] } ?? ["outcome": "cancelled"]
        write(["jsonrpc": "2.0", "id": id, "result": ["outcome": outcome]])
    }

    /// Recursively checks nested arguments, `~`, `..`, shell tokens, and symlinks (resolved at deepest existing ancestor) against `deniedDirectories`.
    static func argumentsTouchDeniedPath(_ value: Any, workspace: URL, additionalWriteRoots: [URL], deniedDirectories: [URL]) -> Bool {
        guard !deniedDirectories.isEmpty else { return false }
        let allowed = ([workspace] + additionalWriteRoots).flatMap { [$0.standardizedFileURL.path, $0.resolvingSymlinksInPath().standardizedFileURL.path] }
        let denied = deniedDirectories.flatMap { [$0.standardizedFileURL.path, $0.resolvingSymlinksInPath().standardizedFileURL.path] }
        func under(_ p: String, _ root: String) -> Bool { p == root || p.hasPrefix(root + "/") }
        func resolveAncestors(_ url: URL) -> String {
            var cur = url.standardizedFileURL, tail: [String] = []
            while !FileManager.default.fileExists(atPath: cur.path) {
                let parent = cur.deletingLastPathComponent(); if parent.path == cur.path { break }
                tail.append(cur.lastPathComponent); cur = parent
            }
            var res = cur.resolvingSymlinksInPath().standardizedFileURL
            for part in tail.reversed() { res.appendPathComponent(part) }
            return res.standardizedFileURL.path
        }
        func isDenied(_ raw: String) -> Bool {
            let exp = (raw as NSString).expandingTildeInPath
            let url: URL
            if exp.hasPrefix("/") { url = URL(fileURLWithPath: exp) }
            else if raw.contains("/") || raw == ".." { url = workspace.appendingPathComponent(exp) }
            else { return false }
            return [url.standardizedFileURL.path, resolveAncestors(url)].contains { c in
                !allowed.contains { under(c, $0) } && denied.contains { under(c, $0) }
            }
        }
        func inspect(_ node: Any) -> Bool {
            if let s = node as? String {
                if isDenied(s) { return true }
                let trim = CharacterSet(charactersIn: "\"'`;,()[]{}")
                for tok in s.split(whereSeparator: \.isWhitespace) {
                    let c = String(tok).trimmingCharacters(in: trim)
                    if isDenied(c) { return true }
                    if let eq = c.firstIndex(of: "="), isDenied(String(c[c.index(after: eq)...]).trimmingCharacters(in: trim)) { return true }
                }
                return false
            }
            if let d = node as? [String: Any] { return d.values.contains(where: inspect) }
            if let a = node as? [Any] { return a.contains(where: inspect) }
            return false
        }
        return inspect(value)
    }

    private func handleUpdate(_ params: [String: Any]) {
        if let sid = params["sessionId"] as? String, sid != thread { return }
        guard let u = params["update"] as? [String: Any], let kind = u["sessionUpdate"] as? String else { return }
        if kind == "agent_message_chunk", let c = u["content"] as? [String: Any], c["type"] as? String == "text", let delta = c["text"] as? String, !delta.isEmpty {
            activeMessageID = (u["messageId"] as? String) ?? activeMessageID
            turnBuffer += delta
            onDelta(activeMessageID, delta)
        } else if kind == "tool_call" || kind == "tool_call_update" {
            if let title = u["title"] as? String, !title.isEmpty { onProgress(title) }
            if isBuilder { onActivity("building") }
        }
    }
}
