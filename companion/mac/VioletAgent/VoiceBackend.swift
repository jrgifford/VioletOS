// Common interface implemented by VoiceAgent (local speech + Inkling / optional Codex CLI)
// and BroAgent (pixel-voice / OpenAI Live over loopback WebSocket).
import Foundation
import AVFoundation
import Speech

/// Receives only PCM explicitly tagged for the phone's editable dictation field.
final class HandsetDictation {
    var onStateChange: (() -> Void)?
    var isActive: Bool { id != nil }
    private var id: UInt32?
    private var task: SFSpeechRecognitionTask?
    private var request: SFSpeechAudioBufferRecognitionRequest?
    private var heard = ""
    private var ending = false
    private let format = AVAudioFormat(commonFormat: .pcmFormatInt16, sampleRate: 16000, channels: 1, interleaved: false)!

    func statusSnapshot() -> DictationRuntimeSnapshot {
        let auth = SFSpeechRecognizer.authorizationStatus()
        guard auth == .authorized else {
            return DictationRuntimeSnapshot(active: isActive, authorized: false, available: false, supportsOnDevice: false)
        }
        let recognizer = SFSpeechRecognizer()
        return DictationRuntimeSnapshot(
            active: isActive,
            authorized: true,
            available: recognizer?.isAvailable == true,
            supportsOnDevice: recognizer?.supportsOnDeviceRecognition == true
        )
    }

    func cancel() {
        let wasActive = id != nil
        id = nil
        task?.cancel()
        task = nil
        request = nil
        heard = ""
        ending = false
        if wasActive { onStateChange?() }
    }

    func cancel(_ token: UInt32) {
        if id == token { cancel() }
    }

    func begin(_ token: UInt32, reply: @escaping ([String: Any]) -> Void) {
        cancel()
        id = token
        onStateChange?()
        func finish(_ error: String? = nil) {
            guard self.id == token else { return }
            var packet: [String: Any] = ["t": "dictation", "id": token, "final": true, "text": self.heard]
            if let error { packet["error"] = error }
            self.cancel()
            reply(packet)
        }
        SFSpeechRecognizer.requestAuthorization { status in
            DispatchQueue.main.async {
                guard self.id == token, !self.ending else { return }
                guard status == .authorized, let recognizer = SFSpeechRecognizer(),
                      recognizer.isAvailable, recognizer.supportsOnDeviceRecognition else {
                    finish("On-device dictation is unavailable on this Mac")
                    return
                }
                let request = SFSpeechAudioBufferRecognitionRequest()
                request.requiresOnDeviceRecognition = true
                request.shouldReportPartialResults = true
                self.request = request
                self.task = recognizer.recognitionTask(with: request) { result, error in
                    DispatchQueue.main.async {
                        guard self.id == token else { return }
                        if let result { self.heard = result.bestTranscription.formattedString }
                        if result?.isFinal == true || error != nil {
                            finish(error == nil || !self.heard.isEmpty ? nil : "Couldn’t transcribe this recording")
                        } else {
                            reply(["t": "dictation", "id": token, "text": self.heard])
                        }
                    }
                }
                reply(["t": "dictation", "id": token, "ready": true])
            }
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + 90) { finish() }
    }

    func append(_ token: UInt32, pcm: Data) {
        guard id == token, !ending, let request, !pcm.isEmpty,
              let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: UInt32(pcm.count / 2)),
              let dest = buffer.int16ChannelData?.pointee else { return }
        buffer.frameLength = buffer.frameCapacity
        pcm.copyBytes(to: UnsafeMutableRawBufferPointer(start: dest, count: Int(buffer.frameLength) * 2))
        request.append(buffer)
    }

    func end(_ token: UInt32, reply: @escaping ([String: Any]) -> Void) {
        guard id == token, !ending else { return }
        ending = true
        request?.endAudio()
        // Some local recognizers wait for silence after endAudio.
        DispatchQueue.main.asyncAfter(deadline: .now() + 2) {
            guard self.id == token else { return }
            let text = self.heard
            self.cancel()
            reply(["t": "dictation", "id": token, "final": true, "text": text])
        }
    }
}

/// One mind the agent can use: a name and one plain line (as ChatGPT's picker sets them out, read with REA).
struct ModelChoice: Identifiable, Equatable {
    let id: String
    let name: String
    let line: String
    var selected = false
    /// kept as the choice, but it cannot answer now
    var unavailable = false
}

enum AgentBackendKind: String, Codable, CaseIterable, Identifiable {
    case local
    case codex
    case antigravity
    case bro

    var id: String { rawValue }
    var label: String {
        switch self {
        case .local: return "Violet (Local Inkling)"
        case .codex: return "ChatGPT"
        case .antigravity: return "Google Antigravity"
        case .bro: return "Bro (Pixel Voice)"
        }
    }

    static func parse(_ raw: String?) -> AgentBackendKind? {
        switch raw {
        case "local", "rose": return .local
        case "codex": return .codex
        case "antigravity", "agy": return .antigravity
        case "bro": return .bro
        default: return nil
        }
    }

    /// Returns the backends exposed in UI pickers given Bro pair-token availability. Bro stays listed while it is
    /// the choice, so a pairing that went missing never looks like another choice.
    static func availableCases(hasBroPairToken: Bool = BroAgent.hasPairToken(), chosen: AgentBackendKind? = nil) -> [AgentBackendKind] {
        hasBroPairToken || chosen == .bro ? [.local, .codex, .antigravity, .bro] : [.local, .codex, .antigravity]
    }

    /// Whether it can be switched to now: Bro needs this Mac's pair token.
    func canUse(hasBroPairToken: Bool = BroAgent.hasPairToken()) -> Bool { self != .bro || hasBroPairToken }

    /// The saved choice as it is. Bro without its pairing stays Bro, shown as unavailable.
    static func resolved(fromStored raw: String?) -> AgentBackendKind { parse(raw) ?? .local }
}

/// Pure model-picker choices and selection mapping for live paired conversations.
enum AgentModelChoices {
    /// Builds the composer model choices, omitting `"bro"` when no pair token exists and it is not the choice.
    static func liveChoices(
        backendKind: AgentBackendKind,
        signedIn: Bool,
        antigravitySignedIn: Bool = false,
        hasBroPairToken: Bool = BroAgent.hasPairToken()
    ) -> [ModelChoice] {
        var choices = [
            ModelChoice(
                id: "local",
                name: "Violet",
                line: signedIn ? "Starts on this Mac. Asks GPT-6.1 Terra when needed." : "On this Mac. Private, no account.",
                selected: backendKind == .local
            ),
            ModelChoice(
                id: "codex",
                name: "ChatGPT",
                line: signedIn ? "Answers on your ChatGPT plan." : "Sign in to use ChatGPT.",
                selected: backendKind == .codex
            ),
            ModelChoice(
                id: "antigravity",
                name: "Antigravity",
                line: antigravitySignedIn ? "Answers on your Google Antigravity account." : "Sign in to use Google Antigravity.",
                selected: backendKind == .antigravity
            ),
        ]
        if hasBroPairToken || backendKind == .bro {
            choices.append(
                ModelChoice(
                    id: "bro",
                    name: "Bro",
                    line: hasBroPairToken ? "The Pixel Voice server on this Mac." : "Set up Bro again.",
                    selected: backendKind == .bro,
                    unavailable: !hasBroPairToken
                )
            )
        }
        return choices
    }

    /// The backend a composer choice names. HostModel says no to one that cannot be used; nothing stands in for it.
    static func pickActionBackend(for choiceID: String) -> AgentBackendKind { AgentBackendKind.parse(choiceID) ?? .local }
}

enum TurnOrigin: String {
    /// Typed in Violet Agent for Mac (or Mac CLI `--say`).
    case macText = "mac_text"
    /// Spoken or typed on the paired VioletOS phone.
    case phone = "phone"
    /// Typed in the handset composer, with a durable request receipt.
    case phoneText = "phone_text"
}

/// The device owns the user's voice session, independently of the selected assistant.
/// A hello or reconnect is not permission to open a new cloud voice session.
final class VoiceSession {
    private enum State { case off, listening, muted }
    private var state: State = .off
    /// The phone talks, but its backend was not asked to listen: the model chosen could not be used then.
    private var unheard = false

    /// `allowed`: the model chosen can be used. When not, the phone's wish is kept for when it can.
    func setListening(_ listening: Bool, explicitToggle: Bool, endSession: Bool, allowed: Bool = true, on backend: VoiceBackend) {
        if explicitToggle {
            state = listening ? .listening : (endSession ? .off : .muted)
            unheard = listening && !allowed
        }
        if !unheard { backend.setListening(listening, explicitToggle: explicitToggle, endSession: endSession) }
    }

    func end() { state = .off }

    /// Local speech consumes every PCM frame it receives, so mute/end must gate
    /// input here as well as stopping the handset's microphone. Called only while the model chosen can be used.
    func feed(_ pcm: Data, to backend: VoiceBackend) {
        guard state == .listening else { return }
        if unheard {
            unheard = false
            backend.setListening(true, explicitToggle: true, endSession: false)
        }
        backend.feed(pcm)
    }

    /// Called once after a replacement backend starts, never from its ready event:
    /// Bro emits further ready events when it connects, mutes or unmutes.
    func restore(on backend: VoiceBackend, online: Bool) {
        // one whose model could not be used listens from the first words that may go to it
        guard online, !unheard else { return }
        switch state {
        case .off: break
        case .listening: backend.setListening(true, explicitToggle: true, endSession: false)
        case .muted: backend.setListening(false, explicitToggle: true, endSession: false)
        }
    }
}

/// The tasks a worker runs on the phone, as it reports them. Builds are the Mac's own and outlive it.
enum PhoneTasks {
    static func running(_ tasks: [Int: [String: Any]]) -> Bool { tasks.values.contains(where: isRunning) }
    /// They end with the worker that ran them: its word that they did never comes.
    static func ended(_ tasks: [Int: [String: Any]]) -> [Int: [String: Any]] {
        tasks.mapValues { isRunning($0) ? $0.merging(["status": "cancelled"]) { $1 } : $0 }
    }
    private static func isRunning(_ task: [String: Any]) -> Bool {
        task["status"] as? String == "running" && task["kind"] as? String != "build"
    }
}

protocol VoiceBackend: AnyObject {
    var onBus: ([String: Any]) -> Void { get set }
    var onControl: ([String: Any]) -> Void { get set }
    var onPCM: (UInt32, Data) -> Void { get set }
    var onCall: (Int, String, [String: Any]) -> Void { get set }
    var onBuild: (Int, String) -> Void { get set }
    var onBuildUpdate: (Int, String) -> Void { get set }
    var onBuildCancel: (Int) -> Void { get set }
    var onFailed: (String) -> Void { get set }
    var ready: Bool { get }

    func feed(_ pcm: Data)
    func phone(online: Bool)
    func setListening(_ listening: Bool, explicitToggle: Bool, endSession: Bool)
    func setSpeakMacReplies(_ enabled: Bool)
    func client(_ msg: [String: Any])
    func text(_ t: String, origin: TurnOrigin)
    func interrupt()
    func rename(_ name: String)
    func answer(_ id: Int, _ result: [String: Any])
    func buildProgress(_ task: Int, _ detail: String)
    func buildDone(_ task: Int, status: String, result: String)
    func terminate()
}
