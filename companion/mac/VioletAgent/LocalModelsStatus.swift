// Local model inventory and live runtime status for Violet Agent (macOS).
// Pure Foundation data layer: collects real checkpoint/repo names and per-model
// runtime states across voice (Inkling 2 Mini, Silero VAD, Nemotron ASR, Parakeet
// TDT, Smart-Turn v3, Phonon TTS, or Bro/Pixel Voice), Local Inkling App Builder,
// Phone App LLM, Violet Shield (CoreML), Locomo Music (ACE-Step 1.5 GGUF), and
// macOS on-device dictation.
import Foundation

enum LocalModelRole: String, CaseIterable, Codable, Sendable {
    case voiceLLM = "Voice LLM"
    case vad = "VAD"
    case stt = "STT"
    case turnDetection = "Turn Detection"
    case tts = "TTS"
    case dictation = "Dictation"
    case appBuilder = "App Builder"
    case appLLM = "Phone App LLM"
    case shield = "Violet Shield"
    case music = "Locomo Music"

    var label: String { rawValue }
}

enum LocalModelCategory: String, CaseIterable, Codable, Sendable, Identifiable {
    case broVoice = "Voice"
    case music = "Music"
    case localVoice = "Local Voice"
    case appBuilding = "App Builder"
    case safetyAndSystem = "Safety & System"

    var id: String { rawValue }
    var title: String {
        switch self {
        case .broVoice: return "OpenAI Voice"
        case .localVoice: return "Local Voice and Chat"
        default: return rawValue
        }
    }

    var purpose: String {
        switch self {
        case .broVoice:
            return "Live conversation via Bro"
        case .music:
            return "Locomo track generation"
        case .localVoice:
            return "Offline Inkling voice stack"
        case .appBuilding:
            return "Offline app builder & phone AI"
        case .safetyAndSystem:
            return "Shield & dictation"
        }
    }
}

struct LocalModelCategoryGroup: Identifiable, Equatable, Sendable {
    let category: LocalModelCategory
    let entries: [LocalModelEntry]

    var id: String { category.id }
    var runningCount: Int { entries.filter { $0.state == .running }.count }
    var loadedCount: Int { entries.filter(\.isLoaded).count }
    var hasActivity: Bool {
        entries.contains {
            $0.state == .running || $0.state == .starting || $0.state == .downloading || $0.isLoaded
        }
    }

    var badgeText: String {
        let downloading = entries.filter { $0.state == .downloading }.count
        if downloading > 0 { return "\(downloading) downloading" }
        let starting = entries.filter { $0.state == .starting }.count
        if starting > 0 { return "\(starting) starting" }
        if runningCount > 0 { return "\(runningCount) running" }
        if loadedCount > 0 { return "\(loadedCount) loaded" }
        return "\(entries.count) not in use"
    }
}

enum LocalModelState: String, CaseIterable, Codable, Sendable {
    case running
    case ready
    case starting
    case downloading
    case paused
    case unavailable
    case off

    var label: String {
        switch self {
        case .running: return "Running"
        case .ready: return "Ready"
        case .starting: return "Starting"
        case .downloading: return "Downloading"
        case .paused: return "Paused"
        case .unavailable: return "Unavailable"
        case .off: return "Off"
        }
    }

    var isRunning: Bool { self == .running }
    var isOnline: Bool { self == .running || self == .ready }

    /// Ranking used when merging shared Mac models across multiple paired phones.
    var mergePriority: Int {
        switch self {
        case .running: return 6
        case .downloading: return 5
        case .starting: return 4
        case .ready: return 3
        case .paused: return 2
        case .unavailable: return 1
        case .off: return 0
        }
    }
}

enum LocalModelAction: String, CaseIterable, Codable, Sendable {
    case installVoiceModels
    case startVoiceModels
    case installLocomo
    case installInkling
    case importInkling
    case openInklingFolder
    case retryInkling

    var label: String {
        switch self {
        case .installVoiceModels: return "Install"
        case .startVoiceModels: return "Start"
        case .installLocomo: return "Install"
        case .installInkling: return "Install"
        case .importInkling: return "Import…"
        case .openInklingFolder: return "Open Folder"
        case .retryInkling: return "Retry"
        }
    }
}

struct LocalModelEntry: Identifiable, Equatable, Codable, Sendable {
    let id: String
    let name: String
    let identifier: String
    let role: LocalModelRole
    let backend: String
    let state: LocalModelState
    let isLoaded: Bool
    let activeTask: String?
    let detail: String?
    let submodels: [String]
    let action: LocalModelAction?
    let secondaryAction: LocalModelAction?

    var category: LocalModelCategory {
        if id == "bro-voice" {
            return .broVoice
        }
        switch role {
        case .voiceLLM, .vad, .stt, .turnDetection, .tts:
            return .localVoice
        case .appBuilder, .appLLM:
            return .appBuilding
        case .music:
            return .music
        case .shield, .dictation:
            return .safetyAndSystem
        }
    }

    init(
        id: String,
        name: String,
        identifier: String,
        role: LocalModelRole,
        backend: String,
        state: LocalModelState,
        isLoaded: Bool,
        activeTask: String? = nil,
        detail: String? = nil,
        submodels: [String] = [],
        action: LocalModelAction? = nil,
        secondaryAction: LocalModelAction? = nil
    ) {
        self.id = id
        self.name = name
        self.identifier = identifier
        self.role = role
        self.backend = backend
        self.state = state
        self.isLoaded = isLoaded
        self.activeTask = activeTask
        self.detail = detail
        self.submodels = submodels
        self.action = action
        self.secondaryAction = secondaryAction
    }
}

struct LocalModelsSummary: Equatable, Sendable {
    let entries: [LocalModelEntry]

    var runningModels: [LocalModelEntry] { entries.filter { $0.state == .running } }
    var loadedModels: [LocalModelEntry] { entries.filter(\.isLoaded) }
    var readyModels: [LocalModelEntry] { entries.filter { $0.state == .ready } }
    var startingModels: [LocalModelEntry] { entries.filter { $0.state == .starting } }
    var downloadingModels: [LocalModelEntry] { entries.filter { $0.state == .downloading } }

    var runningCount: Int { runningModels.count }
    var loadedCount: Int { loadedModels.count }
    var readyCount: Int { readyModels.count }
    var startingCount: Int { startingModels.count }
    var downloadingCount: Int { downloadingModels.count }

    /// Groups models by what they are used for, floating active/loaded categories above unused ones.
    var groupedByPurpose: [LocalModelCategoryGroup] {
        var buckets: [LocalModelCategory: [LocalModelEntry]] = [:]
        for entry in entries {
            buckets[entry.category, default: []].append(entry)
        }
        let allGroups = LocalModelCategory.allCases.compactMap { category -> LocalModelCategoryGroup? in
            guard let items = buckets[category], !items.isEmpty else { return nil }
            return LocalModelCategoryGroup(category: category, entries: items)
        }
        let active = allGroups.filter(\.hasActivity)
        let inactive = allGroups.filter { !$0.hasActivity }
        return active + inactive
    }

    /// Concise glanceable status for footers and overview bars.
    var shortLabel: String {
        if downloadingCount > 0 {
            return downloadingCount == 1 ? "1 local model downloading" : "\(downloadingCount) local models downloading"
        }
        if runningCount > 0 && loadedCount > runningCount {
            return "\(runningCount) running · \(loadedCount) loaded"
        }
        if runningCount > 0 {
            return runningCount == 1 ? "1 local model running" : "\(runningCount) local models running"
        }
        if startingCount > 0 {
            return startingCount == 1 ? "1 local model starting" : "\(startingCount) local models starting"
        }
        if loadedCount > 0 {
            return loadedCount == 1 ? "1 local model loaded" : "\(loadedCount) local models loaded"
        }
        if readyCount > 0 {
            return readyCount == 1 ? "1 local model ready" : "\(readyCount) local models ready"
        }
        return "No local models running"
    }

    /// Compact comma-separated names of actively running (or loaded) models.
    var runningNamesSummary: String? {
        let active = !runningModels.isEmpty ? runningModels : loadedModels
        guard !active.isEmpty else { return nil }
        let names = active.map(\.name)
        if names.count <= 3 { return names.joined(separator: ", ") }
        return names.prefix(3).joined(separator: ", ") + " +\(names.count - 3)"
    }
}

// MARK: - Telemetry Input Snapshots

struct InklingRuntimeSnapshot: Equatable, Sendable {
    var port: Int = 8080
    var starting: Bool = false
    var ready: Bool = false
    var attachedExternal: Bool = false
    var servedModels: [String] = []
    var configuredModelID: String = "flint"
    var checkpointLabel: String? = nil
    var checkpointInstalled: Bool = false
    var runtimeInstalled: Bool = false
    var hasDraft: Bool = false
    var contextLength: Int = 32768
    var loopPasses: Int = 3
    var lastError: String? = nil
}

struct VoiceSpeechRuntimeSnapshot: Equatable, Sendable {
    var environmentInstalled: Bool = false
    var modelsDownloaded: Bool = false
    var downloading: Bool = false
    var downloadTitle: String? = nil
    var downloadBytes: Int? = nil
    var downloadTotalBytes: Int? = nil
    var speechEnabled: Bool = true
    var modelSetupEnabled: Bool = true
    var setupError: String? = nil
    var startupError: String? = nil
    var voiceStarting: Bool = false
    var voiceReady: Bool = false
    var daemonRunning: Bool = false
    var workerRunning: Bool = false
    var online: Bool = false
    var activity: String = "idle"
    var hearingSpeech: Bool = false
    var activeVoice: String? = nil
    var ttsRepo: String = "gradium/phonon-31m-en"
    var startupDetail: String? = nil
    var loadSeconds: [String: Double] = [:]
}

struct BroRuntimeSnapshot: Equatable, Sendable {
    var selected: Bool = false
    var hasPairToken: Bool = false
    var endpoint: String = "wss://127.0.0.1:9443/violet/voice"
    var connecting: Bool = false
    var connected: Bool = false
    var ready: Bool = false
    var muted: Bool = false
    var speaking: Bool = false
    var modelLabel: String = "Bro"
    var activity: String = "idle"
    var error: String? = nil
}

/// User-selectable default cloud agent for app builds, Mac chat, and phone app Q&A.
enum CloudProviderDefault: String, Codable, CaseIterable, Equatable, Sendable {
    case codex, antigravity

    static let preferenceKey = "models.defaultCloudProvider"

    var displayName: String { self == .antigravity ? "Google Antigravity" : "ChatGPT" }

    static func saved(in defaults: UserDefaults = AgentIsolation.defaults) -> Self? {
        defaults.string(forKey: preferenceKey).flatMap(Self.init(rawValue:))
    }

    /// Resolves the active default cloud provider: respects the saved preference when signed in,
    /// otherwise falls back to whichever cloud account IS signed in (never forcing an unconnected ChatGPT).
    static func effective(preferred: Self?, codexSignedIn: Bool, antigravitySignedIn: Bool) -> Self {
        if let preferred {
            if preferred == .antigravity && antigravitySignedIn { return .antigravity }
            if preferred == .codex && codexSignedIn { return .codex }
        }
        if antigravitySignedIn && !codexSignedIn { return .antigravity }
        if codexSignedIn && !antigravitySignedIn { return .codex }
        return preferred ?? .codex
    }
}

enum AppBuilderChoice {
    case local, codex, antigravity

    static let preferenceKey = "models.useLocalAppBuilder"

    static func select(signedIn: Bool, preferLocal: Bool) -> Self {
        signedIn && !preferLocal ? .codex : .local
    }

    static func select(
        codexSignedIn: Bool,
        antigravitySignedIn: Bool,
        defaultCloud: CloudProviderDefault,
        preferLocal: Bool
    ) -> Self {
        guard !preferLocal, codexSignedIn || antigravitySignedIn else { return .local }
        return CloudProviderDefault.effective(
            preferred: defaultCloud,
            codexSignedIn: codexSignedIn,
            antigravitySignedIn: antigravitySignedIn
        ) == .antigravity ? .antigravity : .codex
    }
}

struct LocalBuilderRuntimeSnapshot: Equatable, Sendable {
    var workerRunning: Bool = false
    var ready: Bool = false
    var building: Bool = false
    var choice: AppBuilderChoice = .local
    var port: Int = 8080
    var modelID: String = "flint"
    var progressDetail: String? = nil
    var nanoReady: Bool = false
    var nanoUnavailable: Bool = false
}

enum AppModelBackendSnapshot: Equatable, Sendable {
    case none
    case localChat(port: Int)
    case codex
    case antigravity
}

struct AppModelRuntimeSnapshot: Equatable, Sendable {
    var enabled: Bool = true
    var backend: AppModelBackendSnapshot = .none
    var activeApp: String? = nil
    var queuedCount: Int = 0
    var modelLabel: String? = nil
}

struct ShieldTelemetrySnapshot: Equatable, Sendable {
    var modelState: String = "off"
    var computeUnits: String = ""
    var linkUp: Bool = false
    var windowsScored: Int = 0
    var lastLatencyMs: Double = 0
    var shieldsSent: Int = 0
}

struct LocomoManifestFile: Codable, Equatable, Sendable {
    let fileName: String
    let role: String
    let quantization: String?
    let bytes: Int64?
}

struct LocomoRuntimeSnapshot: Equatable, Sendable {
    var appInstalled: Bool = false
    var appRunning: Bool = false
    var installing: Bool = false
    var generating: Bool = false
    var queuedJobs: Int = 0
    var activeStation: String? = nil
    var statusMessage: String? = nil
    var repository: String? = nil
    var files: [LocomoManifestFile] = []
    var setupReady: Bool = false
    var setupRunning: Bool = false
    var setupPhase: String? = nil
    var setupMessage: String? = nil
    var downloadedBytes: Int64? = nil
    var downloadTotalBytes: Int64? = nil
}

struct DictationRuntimeSnapshot: Equatable, Sendable {
    var active: Bool = false
    var authorized: Bool = false
    var available: Bool = false
    var supportsOnDevice: Bool = false
}

struct LocalModelsInput: Equatable, Sendable {
    var voiceBackendIsBro: Bool = false
    var inkling = InklingRuntimeSnapshot()
    var speech = VoiceSpeechRuntimeSnapshot()
    var bro = BroRuntimeSnapshot()
    var builder = LocalBuilderRuntimeSnapshot()
    var appModel = AppModelRuntimeSnapshot()
    var shield = ShieldTelemetrySnapshot()
    var locomo = LocomoRuntimeSnapshot()
    var dictation = DictationRuntimeSnapshot()
}

// MARK: - Disk & Metadata Probes

enum InklingAssetProbe {
    struct ConfigMetadata: Equatable, Sendable {
        var nameOrPath: String?
        var modelType: String?
        var architecture: String?

        var displayIdentifier: String? {
            if let name = nameOrPath?.trimmingCharacters(in: .whitespacesAndNewlines), !name.isEmpty {
                return name
            }
            if let arch = architecture?.trimmingCharacters(in: .whitespacesAndNewlines), !arch.isEmpty {
                return arch
            }
            if let type = modelType?.trimmingCharacters(in: .whitespacesAndNewlines), !type.isEmpty {
                return type
            }
            return nil
        }
    }

    struct Inspection: Equatable, Sendable {
        var checkpointLabel: String?
        var checkpointInstalled: Bool
        var runtimeInstalled: Bool
        var hasDraft: Bool
        var contextLength: Int
        var loopPasses: Int
        var configuredModelID: String
    }

    static func parseConfig(_ data: Data) -> ConfigMetadata? {
        guard let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else { return nil }
        let nameOrPath = obj["_name_or_path"] as? String
        let modelType = obj["model_type"] as? String
        let architecture = (obj["architectures"] as? [String])?.first
        return ConfigMetadata(nameOrPath: nameOrPath, modelType: modelType, architecture: architecture)
    }

    static let runtimeDirectoryName = "nanoattention-0.3.76"

    static func assetsDirectory(appSupport: URL? = nil) -> URL {
        if appSupport == nil, let explicit = AgentIsolation.requestedSupportDirectory {
            return explicit.appendingPathComponent("Inkling", isDirectory: true)
        }
        let base = appSupport ?? FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        return base.appendingPathComponent("Violet Agent/Inkling", isDirectory: true)
    }

    static func needsRuntimeUpgrade(
        appSupport: URL? = nil,
        environment: [String: String] = ProcessInfo.processInfo.environment
    ) -> Bool {
        let customAssets = ["VIOLET_NANO_ADAPTER", "VIOLET_NANO_BINARY", "VIOLET_INKLING_SNAPSHOT"]
        guard customAssets.allSatisfy({ environment[$0] == nil }) else { return false }
        let assets = assetsDirectory(appSupport: appSupport)
        let fm = FileManager.default
        // An existing managed checkpoint lets the installer reuse the model weights.
        return fm.isReadableFile(atPath: assets.appendingPathComponent("checkpoint/config.json").path)
            && !fm.fileExists(atPath: assets.appendingPathComponent(runtimeDirectoryName).path)
    }

    static func inspect(
        appSupport: URL? = nil,
        environment: [String: String] = ProcessInfo.processInfo.environment
    ) -> Inspection {
        let fm = FileManager.default
        let assets = assetsDirectory(appSupport: appSupport)
        let runtime = assets.appendingPathComponent(runtimeDirectoryName, isDirectory: true)
        let adapterPath = environment["VIOLET_NANO_ADAPTER"] ?? runtime.appendingPathComponent("tools/inkling_adapter.py").path
        let binaryPath = environment["VIOLET_NANO_BINARY"] ?? runtime.appendingPathComponent("nano").path
        let checkpointPath = environment["VIOLET_INKLING_SNAPSHOT"] ?? assets.appendingPathComponent("checkpoint").path
        let configURL = URL(fileURLWithPath: checkpointPath).appendingPathComponent("config.json")
        let checkpointInstalled = fm.isReadableFile(atPath: configURL.path)
        let runtimeInstalled = fm.isReadableFile(atPath: adapterPath) && fm.isExecutableFile(atPath: binaryPath)

        var checkpointLabel: String? = nil
        if checkpointInstalled, let data = try? Data(contentsOf: configURL), let meta = parseConfig(data) {
            checkpointLabel = meta.displayIdentifier
        }
        if checkpointLabel == nil, let custom = environment["VIOLET_INKLING_SNAPSHOT"], !custom.isEmpty {
            let folder = URL(fileURLWithPath: custom).lastPathComponent
            if !folder.isEmpty && folder != "checkpoint" { checkpointLabel = folder }
        }

        let installedDraft = assets.appendingPathComponent("draft", isDirectory: true)
        let draftEnv = environment["VIOLET_DFLASH_SNAPSHOT"]
        let hasDraft: Bool
        if let draftEnv, !draftEnv.isEmpty {
            hasDraft = fm.fileExists(atPath: draftEnv)
        } else {
            hasDraft = fm.isReadableFile(atPath: installedDraft.appendingPathComponent("model.safetensors").path)
        }

        let contextLength = Int(environment["VIOLET_INKLING_CONTEXT"] ?? "32768") ?? 32768
        let loopPasses = Int(environment["VIOLET_INKLING_LOOP_PASSES"] ?? "3") ?? 3
        let modelID = environment["VIOLET_NANO_MODEL"] ?? "flint"

        return Inspection(
            checkpointLabel: checkpointLabel,
            checkpointInstalled: checkpointInstalled,
            runtimeInstalled: runtimeInstalled,
            hasDraft: hasDraft,
            contextLength: contextLength,
            loopPasses: loopPasses,
            configuredModelID: modelID
        )
    }
}

enum InklingAssetInstaller {
    struct ImportResult: Equatable, Sendable {
        let importedComponents: [String]
        let inspection: InklingAssetProbe.Inspection

        var isComplete: Bool {
            inspection.checkpointInstalled && inspection.runtimeInstalled
        }

        var summary: String {
            let list = importedComponents.joined(separator: ", ")
            if isComplete {
                return "Imported \(list). Ready to start Inkling 2 Mini."
            }
            var missing: [String] = []
            if !inspection.checkpointInstalled { missing.append("checkpoint") }
            if !inspection.runtimeInstalled { missing.append(InklingAssetProbe.runtimeDirectoryName) }
            return "Imported \(list). Still missing: \(missing.joined(separator: ", "))."
        }
    }

    enum ImportError: LocalizedError, Equatable {
        case unrecognizedFolder
        case copyFailed(String)

        var errorDescription: String? {
            switch self {
            case .unrecognizedFolder:
                return "Select an Inkling folder containing checkpoint/config.json, \(InklingAssetProbe.runtimeDirectoryName)/nano, or draft/model.safetensors."
            case .copyFailed(let message):
                return "Could not import Inkling assets: \(message)"
            }
        }
    }

    /// Copies a user-selected Inkling bundle, checkpoint, nanoattention runtime, or draft
    /// directory into `<appSupport>/Violet Agent/Inkling/`.
    static func install(
        from source: URL,
        appSupport: URL? = nil,
        environment: [String: String] = ProcessInfo.processInfo.environment
    ) throws -> ImportResult {
        let fm = FileManager.default
        let assets = InklingAssetProbe.assetsDirectory(appSupport: appSupport)
        try fm.createDirectory(at: assets, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])

        var plan: [(label: String, src: URL, dst: URL)] = []

        let subCheckpoint = source.appendingPathComponent("checkpoint", isDirectory: true)
        if fm.isReadableFile(atPath: subCheckpoint.appendingPathComponent("config.json").path) {
            plan.append(("checkpoint", subCheckpoint, assets.appendingPathComponent("checkpoint", isDirectory: true)))
        }
        let runtimeDir = InklingAssetProbe.runtimeDirectoryName
        let subRuntime = source.appendingPathComponent(runtimeDir, isDirectory: true)
        if fm.isExecutableFile(atPath: subRuntime.appendingPathComponent("nano").path),
           fm.isReadableFile(atPath: subRuntime.appendingPathComponent("tools/inkling_adapter.py").path) {
            plan.append((runtimeDir, subRuntime, assets.appendingPathComponent(runtimeDir, isDirectory: true)))
        }
        let subDraft = source.appendingPathComponent("draft", isDirectory: true)
        if fm.isReadableFile(atPath: subDraft.appendingPathComponent("model.safetensors").path) {
            plan.append(("draft", subDraft, assets.appendingPathComponent("draft", isDirectory: true)))
        }

        if plan.isEmpty {
            if fm.isReadableFile(atPath: source.appendingPathComponent("config.json").path) {
                plan.append(("checkpoint", source, assets.appendingPathComponent("checkpoint", isDirectory: true)))
            } else if fm.isExecutableFile(atPath: source.appendingPathComponent("nano").path),
                      fm.isReadableFile(atPath: source.appendingPathComponent("tools/inkling_adapter.py").path) {
                plan.append((runtimeDir, source, assets.appendingPathComponent(runtimeDir, isDirectory: true)))
            } else if fm.isReadableFile(atPath: source.appendingPathComponent("model.safetensors").path) {
                plan.append(("draft", source, assets.appendingPathComponent("draft", isDirectory: true)))
            }
        }

        guard !plan.isEmpty else { throw ImportError.unrecognizedFolder }

        var imported: [String] = []
        for item in plan {
            let srcPath = item.src.resolvingSymlinksInPath().standardizedFileURL.path
            let dstPath = item.dst.resolvingSymlinksInPath().standardizedFileURL.path
            if srcPath != dstPath {
                do {
                    if fm.fileExists(atPath: item.dst.path) {
                        try fm.removeItem(at: item.dst)
                    }
                    try fm.copyItem(at: item.src, to: item.dst)
                } catch {
                    throw ImportError.copyFailed(error.localizedDescription)
                }
            }
            imported.append(item.label)
        }

        let inspection = InklingAssetProbe.inspect(appSupport: appSupport, environment: environment)
        return ImportResult(importedComponents: imported, inspection: inspection)
    }
}

enum LocomoRuntimeProbe {
    struct SetupState: Decodable, Equatable, Sendable {
        let phase: String?
        let ready: Bool?
        let running: Bool?
        let message: String?
        let downloadedBytes: Int64?
        let downloadTotalBytes: Int64?
    }

    struct Manifest: Equatable, Sendable {
        let repository: String
        let revision: String?
        let files: [LocomoManifestFile]

        var totalBytes: Int64 {
            files.compactMap(\.bytes).reduce(0, +)
        }
    }

    private struct ManifestDocument: Decodable {
        struct Models: Decodable {
            let repository: String
            let revision: String?
            let files: [LocomoManifestFile]
        }
        let models: Models
    }

    static func parseSetupState(_ data: Data) -> SetupState? {
        try? JSONDecoder().decode(SetupState.self, from: data)
    }

    static func parseManifest(_ data: Data) -> Manifest? {
        guard let doc = try? JSONDecoder().decode(ManifestDocument.self, from: data) else { return nil }
        return Manifest(repository: doc.models.repository, revision: doc.models.revision, files: doc.models.files)
    }

    static func inspect(
        appSupport: URL? = nil,
        appInstalled: Bool,
        appRunning: Bool,
        installing: Bool,
        generating: Bool,
        queuedJobs: Int = 0,
        activeStation: String? = nil,
        statusMessage: String? = nil
    ) -> LocomoRuntimeSnapshot {
        let fm = FileManager.default
        let base = appSupport ?? fm.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        let runtimeDir = base.appendingPathComponent("com.locomomusic.mac/runtime-cpp-q8", isDirectory: true)
        let setupData = try? Data(contentsOf: runtimeDir.appendingPathComponent("setup-state.json"))
        let manifestData = try? Data(contentsOf: runtimeDir.appendingPathComponent("runtime-manifest.json"))
        let setup = setupData.flatMap(parseSetupState)
        let manifest = manifestData.flatMap(parseManifest)

        return LocomoRuntimeSnapshot(
            appInstalled: appInstalled,
            appRunning: appRunning,
            installing: installing,
            generating: generating,
            queuedJobs: queuedJobs,
            activeStation: activeStation,
            statusMessage: statusMessage,
            repository: manifest?.repository,
            files: manifest?.files ?? [],
            setupReady: setup?.ready == true,
            setupRunning: setup?.running == true,
            setupPhase: setup?.phase,
            setupMessage: setup?.message,
            downloadedBytes: setup?.downloadedBytes,
            downloadTotalBytes: setup?.downloadTotalBytes
        )
    }
}

// MARK: - Pure Inventory Builder & Merger

enum LocalModelInventory {
    static let vadRepo = "mlx-community/silero-vad"
    static let streamASRRepo = "mlx-community/nemotron-3.5-asr-streaming-0.6b"
    static let finalASRRepo = "mlx-community/parakeet-tdt-0.6b-v3"
    static let turnRepo = "mlx-community/smart-turn-v3"
    static let defaultTTSRepo = "gradium/phonon-31m-en"
    static let voicesRepo = "gradium/phonon-voices"

    static func build(_ input: LocalModelsInput) -> [LocalModelEntry] {
        var entries: [LocalModelEntry] = []
        let broActive = input.voiceBackendIsBro && input.bro.hasPairToken

        if broActive {
            entries.append(broEntry(input.bro))
        }

        entries.append(inklingEntry(input))
        entries.append(contentsOf: voiceSpeechEntries(input))

        if !broActive && input.bro.hasPairToken {
            entries.append(broEntry(input.bro))
        }

        entries.append(localBuilderEntry(input))
        entries.append(appModelEntry(input))
        entries.append(shieldEntry(input.shield))
        entries.append(locomoEntry(input.locomo))
        entries.append(dictationEntry(input.dictation))

        return entries
    }

    /// Merges per-phone inventories into a single Mac-wide view (shared processes appear once,
    /// taking the highest-activity state and loaded status).
    static func mergeHost(_ inventories: [[LocalModelEntry]]) -> [LocalModelEntry] {
        var order: [String] = []
        var merged: [String: LocalModelEntry] = [:]
        for list in inventories {
            for entry in list {
                if let existing = merged[entry.id] {
                    merged[entry.id] = pickStronger(existing, entry)
                } else {
                    order.append(entry.id)
                    merged[entry.id] = entry
                }
            }
        }
        return order.compactMap { merged[$0] }
    }

    private static func pickStronger(_ a: LocalModelEntry, _ b: LocalModelEntry) -> LocalModelEntry {
        if b.state.mergePriority != a.state.mergePriority {
            return b.state.mergePriority > a.state.mergePriority ? b : a
        }
        if b.isLoaded != a.isLoaded {
            return b.isLoaded ? b : a
        }
        if (b.activeTask != nil) != (a.activeTask != nil) {
            return b.activeTask != nil ? b : a
        }
        return a
    }

    // MARK: - Individual Model Entries

    private static func inklingEntry(_ input: LocalModelsInput) -> LocalModelEntry {
        let nano = input.inkling
        let speech = input.speech
        let modelID = nano.servedModels.first ?? nano.configuredModelID
        let displayName = nano.hasDraft ? "Inkling 2 Mini + DFlash2" : "Inkling 2 Mini"
        let identifier: String = {
            if let label = nano.checkpointLabel, !label.isEmpty, label != modelID {
                return "\(label) (\(modelID))"
            }
            return modelID
        }()
        let backend = nano.hasDraft ? "nanoattention · DFlash2" : "nanoattention"

        var submodels: [String] = []
        if let label = nano.checkpointLabel, !label.isEmpty {
            submodels.append("Checkpoint: \(label)")
        }
        if nano.hasDraft {
            submodels.append("Speculative draft: DFlash2")
        }

        let broActive = input.voiceBackendIsBro && input.bro.hasPairToken
        let isThinking = !broActive && speech.voiceReady && speech.activity == "thinking"
        let isLocalBuilding = input.builder.building && input.builder.choice == .local
        let isAnsweringApp: Bool = {
            if case .localChat = input.appModel.backend, input.appModel.activeApp != nil { return true }
            return false
        }()

        let activeTask: String? = {
            guard nano.ready else { return nil }
            if isLocalBuilding { return input.builder.progressDetail ?? "Building app" }
            if isAnsweringApp, let app = input.appModel.activeApp { return "Answering \(app)" }
            if isThinking { return "Thinking" }
            return nil
        }()

        let state: LocalModelState
        let isLoaded: Bool
        let detail: String?

        if nano.ready {
            state = .running
            isLoaded = true
            var parts = ["127.0.0.1:\(nano.port)"]
            if nano.attachedExternal {
                parts.append("external server")
            } else {
                parts.append("ctx \(nano.contextLength)")
                parts.append("\(nano.loopPasses) loop passes")
            }
            if let sec = speech.loadSeconds["inkling"], sec > 0 {
                parts.append(String(format: "checked %.1fs", sec))
            }
            detail = parts.joined(separator: " · ")
        } else if nano.starting {
            state = .starting
            isLoaded = false
            detail = "Starting on 127.0.0.1:\(nano.port)…"
        } else if !speech.speechEnabled && !broActive {
            state = .paused
            isLoaded = false
            detail = nano.checkpointInstalled ? "Local inference paused" : "Checkpoint not installed"
        } else if let err = nano.lastError ?? speech.startupError, !err.isEmpty, !broActive {
            state = .unavailable
            isLoaded = false
            detail = err
        } else if broActive {
            state = .off
            isLoaded = false
            detail = nano.checkpointInstalled ? "Standby (Bro voice selected)" : "Not active"
        } else if !nano.checkpointInstalled || !nano.runtimeInstalled {
            state = .unavailable
            isLoaded = false
            detail = "Inkling runtime or checkpoint missing"
        } else {
            state = .off
            isLoaded = false
            detail = "Installed · not started"
        }

        let action: LocalModelAction?
        let secondaryAction: LocalModelAction?
        if nano.ready || nano.starting {
            action = nil
            secondaryAction = nil
        } else if !nano.checkpointInstalled || !nano.runtimeInstalled {
            action = .installInkling
            secondaryAction = nil
        } else if speech.speechEnabled && !broActive {
            action = .retryInkling
            secondaryAction = .openInklingFolder
        } else {
            action = nil
            secondaryAction = .openInklingFolder
        }

        return LocalModelEntry(
            id: "inkling-llm",
            name: displayName,
            identifier: identifier,
            role: .voiceLLM,
            backend: backend,
            state: state,
            isLoaded: isLoaded,
            activeTask: activeTask,
            detail: detail,
            submodels: submodels,
            action: action,
            secondaryAction: secondaryAction
        )
    }

    private static func voiceSpeechEntries(_ input: LocalModelsInput) -> [LocalModelEntry] {
        let s = input.speech
        let broActive = input.voiceBackendIsBro && input.bro.hasPairToken
        let downloadingTarget = downloadTargetID(for: s.downloadTitle)
        let progressText = byteRangeString(bytes: s.downloadBytes, totalBytes: s.downloadTotalBytes)
        let stage = startupStage(for: s.startupDetail)
        let hearing = s.voiceReady && !broActive && (s.hearingSpeech || s.activity == "hearing")
        let speaking = s.voiceReady && !broActive && s.activity == "speaking"
        let voiceLabel = s.activeVoice ?? "zoey"

        func resolveSpeechState(
            id: String,
            isListenerComponent: Bool,
            activelyRunning: Bool,
            activeTaskText: String?,
            loadedDetail: String
        ) -> (LocalModelState, Bool, String?, String?) {
            if broActive {
                return (.off, false, nil, s.modelsDownloaded ? "Downloaded · Bro selected" : "Off (Bro selected)")
            }
            if s.downloading {
                if downloadingTarget == id {
                    let detail = progressText ?? s.downloadTitle ?? "Downloading…"
                    return (.downloading, false, "Downloading", detail)
                }
                return (.off, false, nil, "Queued for download")
            }
            if s.voiceReady {
                if activelyRunning {
                    return (.running, true, activeTaskText, loadedDetail)
                }
                return (.ready, true, nil, loadedDetail)
            }
            if s.voiceStarting {
                if isListenerComponent {
                    if stage == .loadingListener || stage == .startingRuntime {
                        return (.starting, false, "Loading", s.startupDetail ?? "Loading listener models…")
                    }
                    if stage == .loadingVoice || stage == .checkingInkling || stage == .startingConductor {
                        return (.ready, true, nil, "Loaded · waiting for voice server")
                    }
                } else {
                    if stage == .loadingVoice {
                        return (.starting, false, "Loading \(voiceLabel)", s.startupDetail ?? "Loading voice…")
                    }
                    if stage == .checkingInkling || stage == .startingConductor {
                        return (.ready, true, nil, "Loaded (\(voiceLabel)) · waiting for Inkling")
                    }
                }
                return (.starting, false, nil, s.startupDetail ?? "Starting…")
            }
            if let err = s.setupError ?? s.startupError, !err.isEmpty {
                return (.unavailable, false, nil, err)
            }
            if !s.speechEnabled {
                return (.paused, false, nil, s.modelsDownloaded ? "Downloaded · inference paused" : "Model setup paused")
            }
            if s.modelsDownloaded {
                return (.off, false, nil, "Downloaded · not running")
            }
            return (.off, false, nil, s.modelSetupEnabled ? "Not downloaded yet" : "Model setup disabled")
        }

        let listenerLoadSuffix = s.loadSeconds["listener"].map { String(format: " · loaded %.1fs", $0) } ?? ""
        let speakerLoadSuffix = s.loadSeconds["speaker"].map { String(format: " · loaded %.1fs", $0) } ?? ""

        let vadState = resolveSpeechState(
            id: "voice-vad",
            isListenerComponent: true,
            activelyRunning: hearing,
            activeTaskText: "Speech detected",
            loadedDetail: (s.online ? "32 ms frames @ 16 kHz" : "Loaded · phone offline") + listenerLoadSuffix
        )
        let streamASRState = resolveSpeechState(
            id: "voice-asr-stream",
            isListenerComponent: true,
            activelyRunning: hearing,
            activeTaskText: "Streaming ASR",
            loadedDetail: "Shared MLX speech daemon" + listenerLoadSuffix
        )
        let finalASRState = resolveSpeechState(
            id: "voice-asr-final",
            isListenerComponent: true,
            activelyRunning: hearing,
            activeTaskText: "Transcribing",
            loadedDetail: "Final utterance ASR · MLX" + listenerLoadSuffix
        )
        let turnState = resolveSpeechState(
            id: "voice-turn",
            isListenerComponent: true,
            activelyRunning: hearing,
            activeTaskText: "Checking turn end",
            loadedDetail: "Endpoint detector · MLX" + listenerLoadSuffix
        )
        let ttsState = resolveSpeechState(
            id: "voice-tts",
            isListenerComponent: false,
            activelyRunning: speaking,
            activeTaskText: "Speaking (\(voiceLabel))",
            loadedDetail: "Voice: \(voiceLabel) · 24 kHz MLX" + speakerLoadSuffix
        )

        let speechAction: LocalModelAction?
        if broActive || s.downloading || s.voiceReady || s.voiceStarting {
            speechAction = nil
        } else if (!s.modelsDownloaded || s.setupError != nil) && s.modelSetupEnabled {
            speechAction = .installVoiceModels
        } else if s.modelsDownloaded && s.speechEnabled {
            speechAction = .startVoiceModels
        } else {
            speechAction = nil
        }

        return [
            LocalModelEntry(
                id: "voice-vad",
                name: "Silero VAD",
                identifier: vadRepo,
                role: .vad,
                backend: "NumPy · CPU",
                state: vadState.0,
                isLoaded: vadState.1,
                activeTask: vadState.2,
                detail: vadState.3,
                action: speechAction
            ),
            LocalModelEntry(
                id: "voice-asr-stream",
                name: "Nemotron Streaming ASR",
                identifier: streamASRRepo,
                role: .stt,
                backend: "MLX",
                state: streamASRState.0,
                isLoaded: streamASRState.1,
                activeTask: streamASRState.2,
                detail: streamASRState.3,
                action: speechAction
            ),
            LocalModelEntry(
                id: "voice-asr-final",
                name: "Parakeet TDT 0.6B v3",
                identifier: finalASRRepo,
                role: .stt,
                backend: "MLX",
                state: finalASRState.0,
                isLoaded: finalASRState.1,
                activeTask: finalASRState.2,
                detail: finalASRState.3,
                action: speechAction
            ),
            LocalModelEntry(
                id: "voice-turn",
                name: "Smart-Turn v3",
                identifier: turnRepo,
                role: .turnDetection,
                backend: "MLX",
                state: turnState.0,
                isLoaded: turnState.1,
                activeTask: turnState.2,
                detail: turnState.3,
                action: speechAction
            ),
            LocalModelEntry(
                id: "voice-tts",
                name: "Phonon 31M TTS",
                identifier: s.ttsRepo,
                role: .tts,
                backend: "MLX",
                state: ttsState.0,
                isLoaded: ttsState.1,
                activeTask: ttsState.2,
                detail: ttsState.3,
                submodels: ["\(voicesRepo) (\(voiceLabel))"],
                action: speechAction
            ),
        ]
    }

    private static func broEntry(_ bro: BroRuntimeSnapshot) -> LocalModelEntry {
        let modelName = bro.modelLabel.isEmpty ? "Bro" : bro.modelLabel
        let state: LocalModelState
        let isLoaded: Bool
        let activeTask: String?
        let detail: String?

        if !bro.selected {
            state = .off
            isLoaded = false
            activeTask = nil
            detail = "Configured at \(bro.endpoint)"
        } else if let err = bro.error, !err.isEmpty {
            state = .unavailable
            isLoaded = false
            activeTask = nil
            detail = err
        } else if bro.connecting {
            state = .starting
            isLoaded = false
            activeTask = "Connecting"
            detail = bro.endpoint
        } else if bro.connected {
            if bro.muted {
                state = .paused
                isLoaded = true
                activeTask = "Muted"
                detail = "\(bro.endpoint) · session open"
            } else {
                state = .running
                isLoaded = true
                activeTask = bro.speaking ? "Speaking" : (bro.activity == "thinking" ? "Thinking" : "Listening")
                detail = bro.endpoint
            }
        } else if bro.ready {
            state = .ready
            isLoaded = false
            activeTask = nil
            detail = "Standby · \(bro.endpoint)"
        } else {
            state = .off
            isLoaded = false
            activeTask = nil
            detail = bro.endpoint
        }

        return LocalModelEntry(
            id: "bro-voice",
            name: "Bro (Pixel Voice)",
            identifier: modelName,
            role: .voiceLLM,
            backend: "pixel-voice bridge",
            state: state,
            isLoaded: isLoaded,
            activeTask: activeTask,
            detail: detail
        )
    }

    private static func localBuilderEntry(_ input: LocalModelsInput) -> LocalModelEntry {
        let b = input.builder
        let state: LocalModelState
        let isLoaded: Bool
        let activeTask: String?
        let detail: String?

        if b.choice == .codex || b.choice == .antigravity {
            state = .off
            isLoaded = false
            activeTask = nil
            detail = b.choice == .antigravity ? "Inactive · builds routed to Google Antigravity" : "Inactive · builds routed to ChatGPT"
        } else if b.building {
            state = .running
            isLoaded = true
            activeTask = b.progressDetail ?? "Building app"
            detail = "violet_builder on 127.0.0.1:\(b.port)"
        } else if b.ready && b.workerRunning {
            state = .ready
            isLoaded = true
            activeTask = nil
            detail = "Warm worker on 127.0.0.1:\(b.port)"
        } else if b.workerRunning {
            state = .starting
            isLoaded = false
            activeTask = "Starting builder"
            detail = "violet_builder on 127.0.0.1:\(b.port)"
        } else if b.nanoReady || (input.inkling.checkpointInstalled && input.inkling.runtimeInstalled && !b.nanoUnavailable) {
            state = .ready
            isLoaded = false
            activeTask = nil
            detail = "On-demand via Inkling 2 Mini (port \(b.port))"
        } else if b.nanoUnavailable {
            state = .unavailable
            isLoaded = false
            activeTask = nil
            detail = "Needs Inkling 2 Mini server"
        } else {
            state = .off
            isLoaded = false
            activeTask = nil
            detail = "Waiting for Inkling 2 Mini"
        }

        let action: LocalModelAction?
        if state == .unavailable {
            if !input.inkling.checkpointInstalled || !input.inkling.runtimeInstalled {
                action = .installInkling
            } else if !input.inkling.ready && !input.inkling.starting {
                action = .retryInkling
            } else {
                action = nil
            }
        } else {
            action = nil
        }

        return LocalModelEntry(
            id: "local-builder",
            name: "Local App Builder",
            identifier: "violet_builder (\(b.modelID))",
            role: .appBuilder,
            backend: "nanoattention · stdio",
            state: state,
            isLoaded: isLoaded,
            activeTask: activeTask,
            detail: detail,
            action: action
        )
    }

    private static func appModelEntry(_ input: LocalModelsInput) -> LocalModelEntry {
        let m = input.appModel
        let identifier: String
        let backend: String
        switch m.backend {
        case .localChat(let port):
            identifier = m.modelLabel ?? "Inkling 2 Mini (\(input.inkling.configuredModelID))"
            backend = "Local HTTP · 127.0.0.1:\(port)"
        case .codex:
            identifier = m.modelLabel ?? "ChatGPT (Codex)"
            backend = "Codex CLI (cloud)"
        case .antigravity:
            identifier = m.modelLabel ?? "Google Antigravity"
            backend = "Antigravity CLI (cloud)"
        case .none:
            identifier = "Inkling 2 Mini (local)"
            backend = "App LLM service"
        }

        let state: LocalModelState
        let isLoaded: Bool
        let activeTask: String?
        let detail: String?

        if !m.enabled {
            state = .paused
            isLoaded = false
            activeTask = nil
            detail = "Disabled for this phone"
        } else if let app = m.activeApp {
            state = .running
            isLoaded = (m.backend != .none)
            activeTask = "Answering \(app)"
            detail = m.queuedCount > 1 ? "\(m.queuedCount - 1) queued" : "Handling /dev/violet/agent request"
        } else {
            switch m.backend {
            case .localChat(let port):
                state = .ready
                isLoaded = input.inkling.ready
                activeTask = nil
                detail = "Ready for phone llm apps (port \(port))"
            case .codex:
                state = .ready
                isLoaded = false
                activeTask = nil
                detail = "Routed to ChatGPT (Codex)"
            case .antigravity:
                state = .ready
                isLoaded = false
                activeTask = nil
                detail = "Routed to Google Antigravity"
            case .none:
                state = .unavailable
                isLoaded = false
                activeTask = nil
                detail = "Waiting for builder model"
            }
        }

        return LocalModelEntry(
            id: "phone-app-llm",
            name: "Phone App Model",
            identifier: identifier,
            role: .appLLM,
            backend: backend,
            state: state,
            isLoaded: isLoaded,
            activeTask: activeTask,
            detail: detail
        )
    }

    private static func shieldEntry(_ s: ShieldTelemetrySnapshot) -> LocalModelEntry {
        let lower = s.modelState.lowercased()
        let compute = s.computeUnits.isEmpty ? "CoreML" : "CoreML · \(s.computeUnits)"
        let submodels = ["VioletShieldEmbedder.mlpackage", "VioletShieldHead.mlpackage"]

        if lower == "off" || lower.isEmpty {
            return LocalModelEntry(
                id: "violet-shield",
                name: "Violet Shield",
                identifier: "EmbeddingGemma 2 (270M, int8) + hybrid head",
                role: .shield,
                backend: "CoreML",
                state: .off,
                isLoaded: false,
                activeTask: nil,
                detail: "Off (enable in phone Settings › Phone Link)",
                submodels: submodels
            )
        }
        if lower == "loading" {
            return LocalModelEntry(
                id: "violet-shield",
                name: "Violet Shield",
                identifier: "EmbeddingGemma 2 (270M, int8) + hybrid head",
                role: .shield,
                backend: compute,
                state: .starting,
                isLoaded: false,
                activeTask: "Loading CoreML model",
                detail: "Warming up embedder and classifier head",
                submodels: submodels
            )
        }
        if lower.hasPrefix("model unavailable") {
            return LocalModelEntry(
                id: "violet-shield",
                name: "Violet Shield",
                identifier: "EmbeddingGemma 2 (270M, int8) + hybrid head",
                role: .shield,
                backend: "CoreML (Tier 0 fallback)",
                state: .unavailable,
                isLoaded: false,
                activeTask: s.linkUp ? "Tier 0 rules active" : nil,
                detail: s.modelState,
                submodels: submodels
            )
        }

        var parts: [String] = []
        if !s.computeUnits.isEmpty { parts.append(s.computeUnits) }
        if s.windowsScored > 0 {
            parts.append("\(s.windowsScored) \(s.windowsScored == 1 ? "window" : "windows")")
            if s.lastLatencyMs > 0 {
                parts.append(String(format: "%.0f ms", s.lastLatencyMs))
            }
        } else {
            parts.append(s.linkUp ? "monitoring" : "waiting for phone")
        }
        if s.shieldsSent > 0 {
            parts.append("\(s.shieldsSent) \(s.shieldsSent == 1 ? "warning" : "warnings")")
        }

        let activeTask: String? = s.linkUp
            ? (s.lastLatencyMs > 0 ? String(format: "Monitoring (%.0f ms)", s.lastLatencyMs) : "Monitoring")
            : nil

        return LocalModelEntry(
            id: "violet-shield",
            name: "Violet Shield",
            identifier: s.modelState,
            role: .shield,
            backend: compute,
            state: s.linkUp ? .running : .ready,
            isLoaded: true,
            activeTask: activeTask,
            detail: parts.joined(separator: " · "),
            submodels: submodels
        )
    }

    private static func locomoEntry(_ l: LocomoRuntimeSnapshot) -> LocalModelEntry {
        let repo = l.repository ?? "Serveurperso/ACE-Step-1.5-GGUF"
        let submodels = l.files.map { file in
            if let q = file.quantization, !q.isEmpty {
                return "\(file.fileName) (\(file.role), \(q))"
            }
            return "\(file.fileName) (\(file.role))"
        }
        let totalBytes = l.files.compactMap(\.bytes).reduce(0, +)
        let sizeText = totalBytes > 0 ? ByteCountFormatter.string(fromByteCount: totalBytes, countStyle: .file) : nil

        let state: LocalModelState
        let isLoaded: Bool
        let activeTask: String?
        let detail: String?

        if l.generating || l.setupRunning {
            state = .running
            isLoaded = true
            if let station = l.activeStation, !station.isEmpty {
                activeTask = "Generating \(station)"
            } else {
                activeTask = "Generating song"
            }
            var parts: [String] = []
            if let msg = l.statusMessage, !msg.isEmpty { parts.append(msg) }
            if l.queuedJobs > 0 { parts.append("\(l.queuedJobs) queued") }
            if let sizeText { parts.append(sizeText) }
            detail = parts.isEmpty ? "Local C++ Q8 music runtime" : parts.joined(separator: " · ")
        } else if l.installing || (l.setupPhase != nil && l.setupPhase != "ready" && l.setupPhase != "error" && l.setupPhase != "failed" && !l.setupReady) {
            state = .downloading
            isLoaded = false
            activeTask = "Preparing models"
            if let done = l.downloadedBytes, let total = l.downloadTotalBytes, total > 0 {
                detail = byteRangeString(bytes: Int(min(done, Int64(Int.max))), totalBytes: Int(min(total, Int64(Int.max))))
            } else {
                detail = l.setupMessage ?? l.statusMessage ?? "Downloading music models…"
            }
        } else if l.setupPhase == "error" || l.setupPhase == "failed" {
            state = .unavailable
            isLoaded = false
            activeTask = nil
            detail = l.setupMessage ?? "Locomo model setup failed"
        } else if l.appInstalled {
            state = .ready
            isLoaded = l.appRunning
            activeTask = l.appRunning ? "Locomo open" : nil
            var parts: [String] = []
            if !l.files.isEmpty { parts.append("\(l.files.count) GGUF models") }
            if let sizeText { parts.append(sizeText) }
            parts.append(l.appRunning ? "app running" : "on-demand")
            detail = parts.joined(separator: " · ")
        } else if !l.files.isEmpty || l.setupReady {
            state = .off
            isLoaded = l.appRunning
            activeTask = nil
            let suffix = sizeText.map { " (\($0))" } ?? ""
            detail = "Installed on Mac\(suffix) · plugin not enabled"
        } else {
            state = .off
            isLoaded = false
            activeTask = nil
            detail = "Optional plugin · not installed"
        }

        let action: LocalModelAction?
        if !l.appInstalled && !l.installing && !l.generating && !l.setupRunning {
            action = .installLocomo
        } else if (l.setupPhase == "error" || l.setupPhase == "failed") && !l.installing {
            action = .installLocomo
        } else {
            action = nil
        }

        return LocalModelEntry(
            id: "locomo-music",
            name: "Locomo Music",
            identifier: repo,
            role: .music,
            backend: "C++ Q8 (GGUF)",
            state: state,
            isLoaded: isLoaded,
            activeTask: activeTask,
            detail: detail,
            submodels: submodels,
            action: action
        )
    }

    private static func dictationEntry(_ d: DictationRuntimeSnapshot) -> LocalModelEntry {
        let state: LocalModelState
        let isLoaded: Bool
        let activeTask: String?
        let detail: String?

        if d.active {
            state = .running
            isLoaded = true
            activeTask = "Dictating"
            detail = "16 kHz PCM phone field dictation"
        } else if d.authorized && d.available && d.supportsOnDevice {
            state = .ready
            isLoaded = false
            activeTask = nil
            detail = "On-demand for phone text fields"
        } else if !d.authorized {
            state = .off
            isLoaded = false
            activeTask = nil
            detail = "Authorizes on first dictation"
        } else {
            state = .unavailable
            isLoaded = false
            activeTask = nil
            detail = "On-device speech recognition unavailable"
        }

        return LocalModelEntry(
            id: "handset-dictation",
            name: "On-Device Dictation",
            identifier: "Apple Speech (SFSpeechRecognizer)",
            role: .dictation,
            backend: "macOS On-Device",
            state: state,
            isLoaded: isLoaded,
            activeTask: activeTask,
            detail: detail
        )
    }

    // MARK: - Stage & Download Matchers

    enum VoiceStartupStage: Equatable, Sendable {
        case startingRuntime
        case loadingListener
        case loadingVoice
        case checkingInkling
        case startingConductor
        case unknown
    }

    static func downloadTargetID(for title: String?) -> String? {
        guard let lower = title?.lowercased(), !lower.isEmpty else { return nil }
        if lower.contains("speech detection") || lower.contains("silero") || lower.contains("vad") {
            return "voice-vad"
        }
        if lower.contains("conversation timing") || lower.contains("smart-turn") || lower.contains("turn") {
            return "voice-turn"
        }
        if lower.contains("speech recognition") || lower.contains("nemotron") {
            return "voice-asr-stream"
        }
        if lower.contains("transcription") || lower.contains("parakeet") {
            return "voice-asr-final"
        }
        if lower.contains("voice") || lower.contains("phonon") || lower.contains("tts") {
            return "voice-tts"
        }
        return nil
    }

    static func startupStage(for detail: String?) -> VoiceStartupStage {
        guard let lower = detail?.lowercased(), !lower.isEmpty else { return .unknown }
        if lower.contains("speech detection") || lower.contains("transcription") || lower.contains("listener") {
            return .loadingListener
        }
        if lower.contains("loading voice") || lower.contains("speaker") || lower.contains("phonon") {
            return .loadingVoice
        }
        if lower.contains("inkling") {
            return .checkingInkling
        }
        if lower.contains("conversation engine") || lower.contains("conductor") {
            return .startingConductor
        }
        if lower.contains("runtime") || lower.contains("loading voice models") {
            return .startingRuntime
        }
        return .unknown
    }

    static func byteRangeString(bytes: Int?, totalBytes: Int?) -> String? {
        guard let bytes, let totalBytes, totalBytes > 0 else { return nil }
        let current = ByteCountFormatter.string(fromByteCount: Int64(min(bytes, totalBytes)), countStyle: .file)
        let total = ByteCountFormatter.string(fromByteCount: Int64(totalBytes), countStyle: .file)
        return "\(current) of \(total)"
    }
}
