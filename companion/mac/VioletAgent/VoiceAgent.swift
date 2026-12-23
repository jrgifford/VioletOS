// Violet's local voice server (companion/mac/voice/violet_voice/host.py):
// runs VAD, streaming ASR, Smart-Turn, and Phonon TTS on MLX, and routes turns
// to Local Inkling 2 Mini (default) or Local Inkling + Codex CLI (when signed in).
import AppKit
import Foundation

/// The companion owns one speech model process. A worker's stdin/stdout pipes
/// and its private model socket connection end independently of other phones.
private final class SpeechDaemon {
    static let shared = SpeechDaemon()
    private var process: Process?
    private var socket: URL?
    private var lifetime: Pipe?
    private var observer: NSObjectProtocol?
    var processID: pid_t? {
        guard let process, process.isRunning else { return nil }
        return process.processIdentifier
    }
    var isRunning: Bool { process?.isRunning == true }

    func endpoint(repo: URL, python: URL) throws -> URL {
        if process?.isRunning == true, let socket { return socket }
        // Darwin's sockaddr_un.sun_path is 104 bytes, shorter than many
        // Application Support and TMPDIR paths. Use a private directory.
        let directory = URL(fileURLWithPath: "/tmp").appendingPathComponent("violet-voice-" + UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false,
                                               attributes: [.posixPermissions: 0o700])
        let socket = directory.appendingPathComponent("models.sock")
        let parentPipe = Pipe()
        let child = Process()
        child.executableURL = python
        child.arguments = ["-m", "violet_voice.model_daemon", socket.path]
        child.currentDirectoryURL = repo.appendingPathComponent("companion/mac/voice")
        var environment = ProcessInfo.processInfo.environment
        environment["HF_HUB_OFFLINE"] = "1"
        environment["PYTHONDONTWRITEBYTECODE"] = "1"
        child.environment = environment
        child.standardInput = parentPipe
        child.standardOutput = FileHandle.nullDevice
        child.terminationHandler = { [weak self] process in
            DispatchQueue.main.async {
                if self?.process === process {
                    self?.process = nil
                    self?.lifetime = nil
                }
                try? FileManager.default.removeItem(at: directory)
            }
        }
        do { try child.run() } catch {
            try? FileManager.default.removeItem(at: directory)
            throw error
        }
        process = child
        lifetime = parentPipe
        self.socket = socket
        if observer == nil {
            observer = NotificationCenter.default.addObserver(
                forName: NSApplication.willTerminateNotification, object: nil, queue: .main
            ) { [weak self] _ in self?.lifetime?.fileHandleForWriting.closeFile() }
        }
        return socket
    }
}

final class VoiceAgent: VoiceBackend {
    var onBus: ([String: Any]) -> Void = { _ in }
    var onControl: ([String: Any]) -> Void = { _ in }
    var onPCM: (UInt32, Data) -> Void = { _, _ in }
    var onCall: (Int, String, [String: Any]) -> Void = { _, _, _ in }
    var onBuild: (Int, String) -> Void = { _, _ in }
    var onBuildUpdate: (Int, String) -> Void = { _, _ in }
    var onBuildCancel: (Int) -> Void = { _ in }
    var onFailed: (String) -> Void = { _ in }
    var onStateChange: () -> Void = {}

    static var speechDaemonPID: pid_t? { SpeechDaemon.shared.processID }
    static var speechDaemonRunning: Bool { SpeechDaemon.shared.isRunning }
    var isRunning: Bool { process?.isRunning == true }
    var configuredTTSRepo: String { ProcessInfo.processInfo.environment["VIOLET_TTS"] ?? LocalModelInventory.defaultTTSRepo }
    private(set) var activeVoice: String?
    private(set) var loadSeconds: [String: Double] = [:]
    private(set) var startupDetail: String?
    private(set) var hearingSpeech = false

    private var process: Process?
    private var input: FileHandle?
    private var buffer = Data()
    private let queue = DispatchQueue(label: "violet-voice-in")

    private(set) var ready = false

    /// Python environment for the voice server (MLX, VAD/ASR/TTS models):
    /// VOICE_ENV, Application Support/Violet Agent/voice-env, build/voice-env, or legacy build/rose-env.
    static func environment(repo: URL, support: URL? = nil) -> URL? {
        var candidates: [URL] = []
        let env = ProcessInfo.processInfo.environment
        if let custom = env["VOICE_ENV"] ?? env["ROSE_ENV"] {
            candidates.append(URL(fileURLWithPath: custom))
        }
        if let support {
            candidates.append(support.appendingPathComponent("voice-env"))
        }
        if let appSupport = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first {
            candidates.append(appSupport.appendingPathComponent("Violet Agent/voice-env"))
        }
        candidates.append(repo.appendingPathComponent("build/voice-env"))
        candidates.append(repo.appendingPathComponent("build/rose-env"))
        return candidates.first { FileManager.default.isExecutableFile(atPath: $0.appendingPathComponent("bin/python").path) }
    }

    func start(
        repo: URL,
        support: URL? = nil,
        workspace: URL,
        profile: URL,
        name: String,
        voice: String?,
        log: URL,
        login: CodexLogin?,
        antigravityLogin: AntigravityLogin? = nil,
        assistant: AgentBackendKind,
        nanoPort: Int,
        emulatorTools: Bool = false,
        accountSince: Date? = nil
    ) -> Bool {
        guard let env = VoiceAgent.environment(repo: repo, support: support) else {
            onFailed("Download voice models to run Violet on this Mac.")
            return false
        }
        let p = Process()
        p.executableURL = env.appendingPathComponent("bin/python")
        let socket: URL
        do { socket = try SpeechDaemon.shared.endpoint(repo: repo, python: env.appendingPathComponent("bin/python")) }
        catch {
            onFailed("Could not start shared voice models: \(error.localizedDescription)")
            return false
        }
        let assistantArg: String = {
            switch assistant {
            case .codex: return "codex"
            case .antigravity: return "antigravity"
            default: return login == nil ? "local" : "hybrid"
            }
        }()
        let isLocalOnly = assistant != .antigravity && login == nil
        var args = [
            repo.appendingPathComponent("companion/mac/voice/violet_voice/host.py").path,
            "--profile", profile.path,
            "--model-socket", socket.path,
            "--name", name,
            "--assistant", assistantArg,
            "--conversation-context-required",
        ]
        if let voice { args += ["--voice", voice] }
        if isLocalOnly { args.append("--local-only") }
        if emulatorTools { args.append("--emulator-tools") }
        // for a journal that has not seen a ChatGPT account yet: what is older was said under another one
        if let accountSince { args += ["--account-since", String(accountSince.timeIntervalSince1970)] }
        args += ["--nano-port", String(nanoPort)]
        p.arguments = args

        var environment = assistant == .antigravity
            ? (antigravityLogin?.environment ?? ProcessInfo.processInfo.environment)
            : (login?.environment ?? ProcessInfo.processInfo.environment)
        if assistant == .antigravity, let antigravityLogin {
            environment.removeValue(forKey: "VIOLET_LOCAL_ONLY")
            environment["VIOLET_AGY_BIN"] = antigravityLogin.binary
            if let node = CodexLogin.node(environment: environment) { environment["VIOLET_NODE_BIN"] = node }
        } else if let login {
            environment.removeValue(forKey: "VIOLET_LOCAL_ONLY")
            environment["VIOLET_CODEX_BIN"] = login.binary
            if let node = CodexLogin.node(environment: environment) { environment["VIOLET_NODE_BIN"] = node }
            environment["VIOLET_CODEX_WRAPPER"] = repo.appendingPathComponent("companion/mac/voice/codex.sh").path
        } else {
            environment["VIOLET_LOCAL_ONLY"] = "1"
        }
        if emulatorTools {
            environment["VIOLET_EMULATOR_CAPABILITY"] = "1"
        } else {
            environment.removeValue(forKey: "VIOLET_EMULATOR_CAPABILITY")
        }
        environment["VIOLET_NANO_PORT"] = String(nanoPort)
        environment["VIOLET_GH_BIN"] = AgentSetupTool.githubCLI
        environment["PYTHONUNBUFFERED"] = "1"
        environment["HF_HUB_OFFLINE"] = "1"
        environment["PYTHONDONTWRITEBYTECODE"] = "1"
        environment["VIOLET_WORKSPACE"] = workspace.path
        p.environment = environment

        let inPipe = Pipe(), outPipe = Pipe()
        p.standardInput = inPipe
        p.standardOutput = outPipe
        FileManager.default.createFile(atPath: log.path, contents: nil)
        p.standardError = (try? FileHandle(forWritingTo: log)) ?? FileHandle.nullDevice
        outPipe.fileHandleForReading.readabilityHandler = { [weak self] h in
            let d = h.availableData
            DispatchQueue.main.async { self?.received(d) }
        }
        p.terminationHandler = { [weak self] proc in
            DispatchQueue.main.async {
                self?.ready = false
                self?.hearingSpeech = false
                self?.onStateChange()
                self?.onFailed("Voice server stopped (status \(proc.terminationStatus)); see voice.log")
            }
        }
        do { try p.run() } catch {
            onFailed("Could not start voice server: \(error.localizedDescription)")
            return false
        }
        process = p
        input = inPipe.fileHandleForWriting
        activeVoice = voice ?? "zoey"
        loadSeconds = [:]
        startupDetail = "Starting the local voice runtime"
        hearingSpeech = false
        onStateChange()
        return true
    }

    private func frame(_ kind: UInt8, _ data: Data) {
        var head = Data([kind])
        var n = UInt32(data.count).bigEndian
        head.append(Data(bytes: &n, count: 4))
        let h = input
        queue.async { try? h?.write(contentsOf: head + data) }
    }

    private func command(_ c: [String: Any]) {
        guard let d = try? JSONSerialization.data(withJSONObject: c) else { return }
        frame(1, d)
    }

    /// The phone's microphone is quiet (speech a metre away peaks near -35 dBFS),
    /// and VAD/ASR expect a headset-like level: follow the recent peak and raise
    /// speech to about -12 dBFS, at most 20x.
    private var recentPeak: Float = 0.01
    private var gain: Float = 8

    func feed(_ pcm: Data) {
        guard ready else { return }
        var out = Data(count: pcm.count)
        var peak: Float = 0
        let g = gain
        pcm.withUnsafeBytes { raw in
            out.withUnsafeMutableBytes { dst in
                let s = raw.bindMemory(to: Int16.self), d = dst.bindMemory(to: Int16.self)
                for i in 0..<s.count {
                    let v = Float(Int16(littleEndian: s[i]))
                    peak = max(peak, abs(v) / 32768)
                    d[i] = Int16(max(-32767, min(32767, v * g))).littleEndian
                }
            }
        }
        // Zero-filled silence (the phone's gate is shut) says nothing about the room: hold the gain.
        if peak > 0 { recentPeak = max(peak, recentPeak * 0.97) }
        gain = min(20, 0.25 / max(recentPeak, 0.0125))
        frame(3, out)
    }

    func phone(online: Bool) { command(["cmd": "phone", "online": online]) }
    func setListening(_ listening: Bool, explicitToggle: Bool, endSession: Bool) {}
    func setSpeakMacReplies(_ enabled: Bool) { command(["cmd": "speak_mac_replies", "on": enabled]) }
    func client(_ msg: [String: Any]) { command(["cmd": "client", "msg": msg]) }
    func text(_ t: String, origin: TurnOrigin) { command(["cmd": "text", "text": t, "origin": origin.rawValue]) }
    /// Replaces provider context with the current device's active chat only.
    func setConversation(_ lines: [[String: Any]]) {
        command(["cmd": "conversation", "lines": lines])
    }
    /// The model and thinking of every ChatGPT turn from here on; only ChatGPT mode takes it.
    func setChatModel(_ route: ModelRoute) {
        guard input != nil, route != chatModel else { return }
        chatModel = route
        chatModelSeq += 1
        command(["cmd": "chat_model", "model": route.model, "effort": route.effort ?? NSNull(), "seq": chatModelSeq])
    }
    /// the number of the last choice sent; its `chat_model` event says the worker has it
    private(set) var chatModelSeq = 0
    private var chatModel: ModelRoute?
    func interrupt() { command(["cmd": "interrupt"]) }
    func instructionSettings() { command(["cmd": "instructions"]) }
    func rename(_ name: String) { command(["cmd": "rename", "name": name]) }
    func answer(_ id: Int, _ result: [String: Any]) { command(["cmd": "answer", "id": id, "result": result]) }
    func buildProgress(_ task: Int, _ detail: String) { command(["cmd": "build_progress", "task": task, "detail": detail]) }
    func announceSlowBuild(_ task: Int, text: String) {
        command(["cmd": "slow_build", "task": task, "text": text])
    }
    func buildDone(_ task: Int, status: String, result: String) {
        command(["cmd": "build_done", "task": task, "status": status, "result": result])
    }

    private func received(_ d: Data) {
        buffer.append(d)
        while buffer.count >= 5 {
            let b = [UInt8](buffer.prefix(5))
            let n = Int(b[1]) << 24 | Int(b[2]) << 16 | Int(b[3]) << 8 | Int(b[4])
            guard buffer.count >= 5 + n else { return }
            let body = buffer.subdata(in: buffer.startIndex + 5 ..< buffer.startIndex + 5 + n)
            buffer.removeSubrange(buffer.startIndex ..< buffer.startIndex + 5 + n)
            if b[0] == 2, body.count >= 4 {
                let seg = body.prefix(4).withUnsafeBytes { $0.loadUnaligned(as: UInt32.self) }
                onPCM(UInt32(littleEndian: seg), body.dropFirst(4))
            } else if b[0] == 1, let e = try? JSONSerialization.jsonObject(with: body) as? [String: Any] {
                event(e)
            }
        }
    }

    private func event(_ e: [String: Any]) {
        switch e["ev"] as? String {
        case "bus":
            guard let m = e["msg"] as? [String: Any] else { return }
            switch m["kind"] as? String {
            case "ready":
                ready = true
                startupDetail = nil
                hearingSpeech = false
                if let loads = m["load_s"] as? [String: Any] {
                    var parsed: [String: Double] = [:]
                    for (k, v) in loads {
                        if let d = v as? Double { parsed[k] = d }
                        else if let n = v as? NSNumber { parsed[k] = n.doubleValue }
                    }
                    loadSeconds = parsed
                }
                onStateChange()
            case "status":
                if m["state"] as? String == "loading", let detail = m["detail"] as? String {
                    startupDetail = detail
                    onStateChange()
                }
            case "voice":
                if let voice = m["voice"] as? String, !voice.isEmpty {
                    activeVoice = voice
                    onStateChange()
                }
            case "speech_start":
                if !hearingSpeech {
                    hearingSpeech = true
                    onStateChange()
                }
            case "partial":
                let hasText = !(m["text"] as? String ?? "").isEmpty
                if hasText != hearingSpeech {
                    hearingSpeech = hasText
                    onStateChange()
                }
            case "turn_end", "user_turn", "barge":
                if hearingSpeech {
                    hearingSpeech = false
                    onStateChange()
                }
            default:
                break
            }
            onBus(m)
        case "control":
            if let m = e["msg"] as? [String: Any] { onControl(m) }
        case "call":
            onCall(e["id"] as? Int ?? 0, e["name"] as? String ?? "", e["args"] as? [String: Any] ?? [:])
        case "build":
            onBuild(e["task"] as? Int ?? 0, e["request"] as? String ?? "")
        case "build_update":
            onBuildUpdate(e["task"] as? Int ?? 0, e["instruction"] as? String ?? "")
        case "build_cancel":
            onBuildCancel(e["task"] as? Int ?? 0)
        default:
            break
        }
    }

    func terminate() {
        if process?.isRunning == true { process?.terminate() }
        input = nil
        ready = false
        hearingSpeech = false
        onStateChange()
    }

    deinit { terminate() }
}
