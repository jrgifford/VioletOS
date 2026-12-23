// First-run setup, apart from how it is drawn: which models the user chose (on this Mac, ChatGPT, or both), whether
// this Mac can run the local ones, who counts as an existing user, what the sidebar says about the local download,
// and the one new chat a newly paired phone gets. Foundation only, so Tests/OnboardingHost.swift checks all of it.
// OnboardingView.swift draws it and runs what it decides.
import Foundation
import CoreGraphics

// MARK: the choice

/// The models the user chose at first run. No choice (nil, wherever it is optional) is someone who was here before
/// onboarding existed: nothing new is asked of them and nothing is gated.
enum ModelPath: String, Codable, CaseIterable, Sendable {
    case local
    /// Cloud-only (raw value kept as "chatgpt" so existing `onboarding.json` files decode cleanly).
    case chatGPT = "chatgpt"
    case both

    var wantsLocal: Bool { self == .local || self == .both }
    var wantsCloud: Bool { self == .chatGPT || self == .both }
    var wantsChatGPT: Bool { wantsCloud }
}

/// What is kept between launches, in `<support>/onboarding.json` (so each profile has its own).
struct OnboardingRecord: Codable, Equatable {
    var version = 1
    /// setup was finished (or was never needed)
    var done = false
    var path: ModelPath?
    /// chosen cloud provider when `path` uses a cloud account (nil on older records: ChatGPT)
    var cloudProvider: CloudProviderDefault?
    /// the user cancelled the local download: it is not taken up again by itself
    var localPaused = false
    /// how much of "the local models are here" the user has seen in the sidebar: 1 installed, 2 chat ready
    var acknowledged = 0
    /// a newly paired phone that is still owed its one new chat
    var pendingChat: String?
    /// phones that already had theirs
    var greeted: [String] = []

    init() {}

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        version = try c.decodeIfPresent(Int.self, forKey: .version) ?? 1
        done = try c.decodeIfPresent(Bool.self, forKey: .done) ?? false
        path = (try? c.decodeIfPresent(ModelPath.self, forKey: .path)) ?? nil
        cloudProvider = (try? c.decodeIfPresent(CloudProviderDefault.self, forKey: .cloudProvider)) ?? nil
        localPaused = try c.decodeIfPresent(Bool.self, forKey: .localPaused) ?? false
        acknowledged = try c.decodeIfPresent(Int.self, forKey: .acknowledged) ?? 0
        pendingChat = try c.decodeIfPresent(String.self, forKey: .pendingChat)
        greeted = try c.decodeIfPresent([String].self, forKey: .greeted) ?? []
    }

    /// someone who was here before onboarding: done, nothing chosen, nothing to announce
    static var existingUser: OnboardingRecord {
        var r = OnboardingRecord()
        r.done = true
        r.acknowledged = 2
        return r
    }
}

/// Reads and writes the record. No file (nil) keeps it in memory only: fixtures and automation write nothing.
struct OnboardingStore {
    let file: URL?

    func load() -> OnboardingRecord? {
        guard let file, let data = try? Data(contentsOf: file) else { return nil }
        return try? JSONDecoder().decode(OnboardingRecord.self, from: data)
    }

    func save(_ record: OnboardingRecord) {
        guard let file else { return }
        try? FileManager.default.createDirectory(at: file.deletingLastPathComponent(), withIntermediateDirectories: true)
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
        try? encoder.encode(record).write(to: file, options: .atomic)
    }
}

// MARK: who has been here before

/// Signs that this Mac was used with Violet before onboarding existed. The Keychain identity and the support folder
/// are not among them (both are made on the very first launch), nor are installed models (profiles share them).
struct ExistingSignals: Equatable {
    var savedPhones = 0
    var macChat = false
    var phoneFolders = false
    var chatGPTSignedIn = false

    var existing: Bool { savedPhones > 0 || macChat || phoneFolders || chatGPTSignedIn }

    static func gather(support: URL, codexHome: URL, savedPhones: Int) -> ExistingSignals {
        let fm = FileManager.default
        func holdsSomething(_ name: String) -> Bool {
            let attributes = try? fm.attributesOfItem(atPath: support.appendingPathComponent(name).path)
            return ((attributes?[.size] as? NSNumber)?.intValue ?? 0) > 2   // more than an empty JSON list
        }
        let phones = (try? fm.contentsOfDirectory(atPath: support.appendingPathComponent("phones").path)) ?? []
        return ExistingSignals(
            savedPhones: savedPhones,
            macChat: holdsSomething("chats.json")
                || holdsSomething("mac-chat/current-chat.json")
                || holdsSomething("mac-chat/chats.json"),
            phoneFolders: phones.contains { $0 != "emulator-socks" && !$0.hasPrefix(".") },
            chatGPTSignedIn: fm.fileExists(atPath: codexHome.appendingPathComponent("auth.json").path))
    }
}

/// What a launch does about setup.
enum OnboardingLaunch: Equatable {
    /// first run: the choice is shown (and a record begun, so a relaunch before finishing shows it again)
    case show
    /// already set up, or an automated run: the app as it is
    case skip
    /// here before onboarding existed: recorded as done with nothing chosen, never shown
    case migrate

    /// arguments that drive the app from a script or show made-up screens: setup never stands in their way
    static let automation: Set<String> = ["--preview", "--pair", "--show-code", "--say", "--install", "--uninstall",
                                          "--write-app", "--unpair", "--unpair-remote", "--emulator", "--preview-only", "--emulator-ctl",
                                          "--headless", "--backend", "--record-mic", "--ring-frames", "--app-icon"]

    static func previewOnly(_ arguments: [String]) -> Bool {
        arguments.contains("--preview-only")
    }

    /// Restore the prior normal window when there is one. A direct compact
    /// launch needs enough room for both the sidebar and the 340-point Preview.
    static func restoredPreviewFrame(compact: CGRect, previous: CGRect?, visible: CGRect) -> CGRect {
        var frame = previous ?? CGRect(x: compact.maxX - 1100, y: compact.minY,
                                       width: 1100, height: compact.height)
        frame.size.width = min(max(frame.width, 980), visible.width)
        frame.size.height = min(frame.height, visible.height)
        frame.origin.x = min(max(frame.minX, visible.minX), visible.maxX - frame.width)
        frame.origin.y = min(max(frame.minY, visible.minY), visible.maxY - frame.height)
        return frame
    }

    static func decide(record: OnboardingRecord?, signals: ExistingSignals, arguments: [String], fresh: Bool) -> OnboardingLaunch {
        if fresh { return .show }
        if arguments.contains(where: automation.contains) { return .skip }
        if let record { return record.done ? .skip : .show }
        return signals.existing ? .migrate : .show
    }
}

/// Whether discovering an existing cloud CLI login may change the user's mode or default provider.
/// Passive discovery on disk never leaves an explicit Local choice or switches providers;
/// only an explicit user connect action does.
enum CloudDiscoveryPolicy {
    static func shouldLeaveLocalMode(record: OnboardingRecord, explicitUserAction: Bool) -> Bool {
        explicitUserAction && record.done && record.path == .local
    }

    static func shouldAutoSelectProvider(explicitUserAction: Bool, codexConnected: Bool, savedDefault: CloudProviderDefault?) -> Bool {
        explicitUserAction && !codexConnected && savedDefault == nil
    }

    static func shouldActivateCloud(record: OnboardingRecord, onboardingNeeded: Bool) -> Bool {
        !onboardingNeeded && record.path != .local
    }
}

// MARK: can this Mac run the local models

/// What is known about this Mac for the local models.
struct MacFacts: Equatable {
    var appleSilicon = true
    var memoryBytes: UInt64 = 0
    /// free space on the volume the models go to (nil: not known)
    var freeBytes: Int64?
    /// the local models are already on this Mac
    var localInstalled = false

    static func live(installed: Bool, volume: URL) -> MacFacts {
        #if arch(arm64)
        let silicon = true
        #else
        let silicon = false
        #endif
        // Important-usage capacity includes purgeable data that the Python installers
        // cannot allocate yet. File-system free space matches shutil.disk_usage().free.
        // First run can precede creation of the model directory.
        var directory = volume.standardizedFileURL
        while !FileManager.default.fileExists(atPath: directory.path) {
            let parent = directory.deletingLastPathComponent()
            guard parent.path != directory.path else { break }
            directory = parent
        }
        let attributes = try? FileManager.default.attributesOfFileSystem(forPath: directory.path)
        let free = (attributes?[.systemFreeSize] as? NSNumber)?.int64Value
        return MacFacts(appleSilicon: silicon, memoryBytes: ProcessInfo.processInfo.physicalMemory,
                        freeBytes: free, localInstalled: installed)
    }

    /// `VIOLET_MAC_FIXTURE=supported|memory16|intel|lowdisk`: a Mac made up for previews and tests.
    static func fixture(_ environment: [String: String]) -> MacFacts? {
        let gb: UInt64 = 1 << 30
        switch environment["VIOLET_MAC_FIXTURE"] {
        case "supported": return MacFacts(appleSilicon: true, memoryBytes: 64 * gb, freeBytes: 400_000_000_000)
        case "memory16": return MacFacts(appleSilicon: true, memoryBytes: 16 * gb, freeBytes: 400_000_000_000)
        case "intel": return MacFacts(appleSilicon: false, memoryBytes: 32 * gb, freeBytes: 400_000_000_000)
        case "lowdisk": return MacFacts(appleSilicon: true, memoryBytes: 64 * gb, freeBytes: 9_000_000_000)
        default: return nil
        }
    }
}

/// Whether the supported local models (Inkling 2 Mini and the voice models) can run here, and if not, why.
enum LocalSupport: Equatable {
    case supported
    case needsAppleSilicon
    case needsMemory(haveGB: Int)
    /// the one limit the user can lift without another Mac
    case needsSpace(freeGB: Int)

    /// Inkling 2 Mini alone takes about 21 GB of memory while it runs; with the voice models and the system beside
    /// it, 32 GB is the least that works.
    static let memoryGB = 32
    /// About 21.3 decimal GB of model downloads, plus runtime and installer reserve.
    static let spaceGB = 24
    static let downloadSize = ModelInstallCatalog.downloadSize

    static func check(_ mac: MacFacts) -> LocalSupport {
        if !mac.appleSilicon { return .needsAppleSilicon }
        let have = Int((Double(mac.memoryBytes) / Double(1 << 30)).rounded())
        if have < memoryGB { return .needsMemory(haveGB: have) }
        if mac.localInstalled { return .supported }
        if let free = mac.freeBytes, free < Int64(spaceGB) * 1_000_000_000 { return .needsSpace(freeGB: Int(free / 1_000_000_000)) }
        return .supported
    }

    var canInstall: Bool { self == .supported }

    /// The limit in plain words, for under the choice.
    var limitation: String? {
        switch self {
        case .supported: return nil
        case .needsAppleSilicon: return "Local models need a Mac with Apple silicon. A cloud account works on this one."
        case .needsMemory(let have):
            return "Local models need \(Self.memoryGB) GB of memory. This Mac has \(have) GB, so a cloud account is the way to chat here."
        case .needsSpace(let free):
            return "Local models need \(Self.spaceGB) GB free. This Mac has \(free) GB. Free some space, or use a cloud account."
        }
    }
}

// MARK: the screen

/// ChatGPT as the choice screen sees it.
enum ChatGPTState: Equatable {
    /// not asked yet
    case unknown
    /// this copy of the app has no way to connect (no Codex in it)
    case unavailable
    case signedOut
    /// the sign-in is open in the browser
    case waiting
    case signedIn(String?)
    /// the last sign-in ended without signing in
    case didNotFinish

    var signedIn: Bool { if case .signedIn = self { return true } else { return false } }
}

/// The choice screen: what can be chosen, what the one button says, and the one line under the choices.
struct OnboardingScreen: Equatable {
    var support: LocalSupport
    var chatGPT: ChatGPTState
    var antigravity: ChatGPTState = .unavailable
    var cloudProvider: CloudProviderDefault = .codex
    var pick: ModelPath?
    var localInstalled = false

    enum Primary: Equatable { case go, connect, install, cancel }

    var anyCloudAvailable: Bool { chatGPT != .unavailable || antigravity != .unavailable }
    var activeCloudState: ChatGPTState { cloudProvider == .antigravity ? antigravity : chatGPT }

    func cloudAvailable(_ provider: CloudProviderDefault) -> Bool {
        provider == .antigravity ? true : chatGPT != .unavailable
    }

    func cloudEnabled(_ provider: CloudProviderDefault) -> Bool {
        cloudAvailable(provider) && chatGPT != .waiting && antigravity != .waiting
    }

    /// Picks the requested cloud provider when available, else whichever cloud provider is installed.
    static func resolveCloud(_ preferred: CloudProviderDefault, chatGPT: ChatGPTState, antigravity: ChatGPTState) -> CloudProviderDefault {
        if preferred == .antigravity { return .antigravity }
        if preferred == .codex && chatGPT != .unavailable { return .codex }
        if antigravity != .unavailable { return .antigravity }
        return .codex
    }

    /// what this Mac and this copy of the app allow
    func available(_ path: ModelPath) -> Bool {
        if path.wantsLocal && !support.canInstall { return false }
        if path.wantsCloud && !anyCloudAvailable { return false }
        return true
    }

    /// what can be clicked now: nothing changes while a sign-in is open
    func enabled(_ path: ModelPath) -> Bool { available(path) && chatGPT != .waiting && antigravity != .waiting }

    /// The choice that stands: the user's while this Mac allows it, else Both where it can be had (chat at once,
    /// private when the download ends), else whatever is left.
    static func resolve(_ pick: ModelPath?, support: LocalSupport, chatGPT: ChatGPTState, antigravity: ChatGPTState = .unavailable) -> ModelPath? {
        let screen = OnboardingScreen(support: support, chatGPT: chatGPT, antigravity: antigravity, pick: nil)
        if let pick, screen.available(pick) { return pick }
        return [ModelPath.both, .chatGPT, .local].first(where: screen.available)
    }

    func line(for path: ModelPath) -> String {
        let cloudName = cloudProvider.displayName
        switch path {
        case .local:
            return localInstalled ? "Runs on this Mac. Private, no account. Already installed."
                                  : "Runs on this Mac. Private, no account. A \(LocalSupport.downloadSize) download."
        case .chatGPT:
            if case .signedIn(let name) = activeCloudState {
                return name.map { "Connected to \(cloudName) as \($0)." } ?? "Connected to \(cloudName)."
            }
            return "Uses your \(cloudName) account. Ready as soon as you sign in."
        case .both:
            return localInstalled ? "\(cloudName) for the harder turns, local models for the rest."
                                  : "\(cloudName) now. Local joins when its download finishes."
        }
    }

    var primary: Primary {
        if chatGPT == .waiting || antigravity == .waiting { return .cancel }
        guard let pick else { return .go }
        if pick.wantsCloud {
            if cloudProvider == .antigravity && antigravity == .unavailable { return .install }
            return activeCloudState.signedIn ? .go : .connect
        }
        return .go
    }

    var primaryTitle: String {
        switch primary {
        case .go: return "Continue"
        case .connect: return "Connect \(cloudProvider.displayName)"
        case .install: return "Install Antigravity CLI"
        case .cancel: return "Cancel"
        }
    }

    struct Message: Equatable {
        var text: String
        var problem = false
        var busy = false
    }

    /// The one line under the choices: the sign-in while it is open, what went wrong with it, or this Mac's limit.
    var message: Message? {
        if chatGPT == .waiting {
            return Message(text: "Finish signing in to ChatGPT in your browser, then come back here.", busy: true)
        }
        if antigravity == .waiting {
            return Message(text: "Finish signing in to Google Antigravity in your browser, then come back here.", busy: true)
        }
        if pick?.wantsCloud == true || !anyCloudAvailable {
            switch activeCloudState {
            case .didNotFinish: return Message(text: "Sign-in didn’t finish. Try again.", problem: true)
            case .unavailable:
                if cloudProvider == .antigravity && anyCloudAvailable {
                    return Message(text: "Requires the Antigravity CLI (agy), separate from the desktop app. Install it, then come back here to connect.")
                }
                if !anyCloudAvailable {
                    let local = support.limitation.map { " " + $0 } ?? ""
                    return Message(text: "No cloud provider is available in this copy of Violet Agent." + local)
                }
            default: break
            }
        }
        return support.limitation.map { Message(text: $0) }
    }

    /// A way into the app when the only path left needs something the user may not have now.
    var offersLater: Bool {
        if chatGPT == .waiting || antigravity == .waiting { return false }
        if activeCloudState.signedIn { return false }
        if primary == .install { return true }
        // Continue is already a way in
        guard primary == .connect else { return false }
        return activeCloudState == .didNotFinish || !support.canInstall
    }

    /// What "set up later" keeps: the choice, without starting a local model download nobody pressed Continue for.
    var laterPath: ModelPath? { pick == .both ? .chatGPT : pick }

    /// the one button waits until it is known whether the chosen cloud provider is already signed in (a moment at launch)
    var primaryEnabled: Bool {
        guard primary == .connect else { return true }
        return activeCloudState != .unknown
    }
}

// MARK: the sidebar's word on the local models

/// What the sidebar says about the local models, above Settings. It only ever opens Settings → Models, where the
/// download is followed, retried and resumed.
enum LocalModelsBadge: Equatable {
    case hidden
    /// installing: how far in all (nil while there is nothing to measure) and the step it is at
    case working(percent: Int?, step: String)
    case paused
    case failed
    /// all here, and nothing paired to chat through yet
    case installed
    /// all here, and the local chat is starting for the paired phone
    case starting
    case ready

    /// Download sizes used to weight overall progress.
    static let weights: [ModelInstallUnit: Double] = [
        .speechStack: Double(ModelInstallCatalog.estimatedSpeechBytes),
        .inkling: Double(ModelInstallCatalog.estimatedInklingBytes),
    ]

    private static func installed(_ unit: ModelInstallUnit, in snapshot: ModelInstallSnapshot) -> Bool {
        unit.modelIDs.allSatisfy { snapshot.byModelID[$0]?.phase.isTerminalReady == true }
    }

    /// How far the whole install is, 0…1: units already here count in full, the one arriving by its own fraction,
    /// so the bar does not start again when the voice models end and Inkling begins.
    static func overall(_ snapshot: ModelInstallSnapshot) -> Double? {
        let total = weights.values.reduce(0, +)
        var have = 0.0
        var measured = false
        for unit in ModelInstallUnit.allCases {
            let weight = weights[unit] ?? 0
            if installed(unit, in: snapshot) {
                have += weight
                measured = true
            } else if snapshot.activeUnit == unit, let progress = snapshot.localVoiceGroup.progress {
                // the voice models arrive one after another, each measured by itself: count the ones done
                var part = progress.fraction
                if unit == .speechStack {
                    let total = Double(max(progress.totalItems ?? unit.modelIDs.count, 1))
                    if progress.completedItems != nil || progress.fraction != nil {
                        part = min(1, (Double(progress.completedItems ?? 0) + (progress.fraction ?? 0)) / total)
                    }
                }
                if let part {
                    have += weight * part
                    measured = true
                }
            }
        }
        return measured ? min(1, have / total) : nil
    }

    static func from(snapshot: ModelInstallSnapshot, record: OnboardingRecord, hasPhone: Bool, localChatRunning: Bool) -> LocalModelsBadge {
        let group = snapshot.localVoiceGroup
        // anything arriving or broken shows, whoever started it and wherever
        if snapshot.activeUnit != nil || !snapshot.queuedUnits.isEmpty || group.phase.isActive {
            let step = group.phase.isActive && group.phase != .queued ? group.phase.label + "…" : "Starting…"
            let percent = group.phase == .downloading ? overall(snapshot).map { Int(($0 * 100).rounded()) } : nil
            return .working(percent: percent, step: step)
        }
        if case .failed = group.phase { return .failed }
        if group.phase == .cancelled { return .paused }
        // the rest is only for someone who chose the local models at setup
        guard record.done, record.path?.wantsLocal == true else { return .hidden }
        guard group.phase.isTerminalReady else { return .paused }
        // ready is said only when something can be said to it: the local chat runs through a paired phone or the emulator
        if hasPhone, localChatRunning || group.phase == .readyToUse { return record.acknowledged >= 2 ? .hidden : .ready }
        if hasPhone { return record.acknowledged >= 2 ? .hidden : .starting }
        return record.acknowledged >= 1 ? .hidden : .installed
    }

    var title: String {
        switch self {
        case .ready: return "Local chat is ready"
        default: return "Local models"
        }
    }

    var trailing: String? {
        switch self {
        case .hidden, .ready: return nil
        case .working(let percent, let step): return percent.map { "\($0)%" } ?? step
        case .paused: return "Paused"
        case .failed: return "Needs you"
        case .installed: return "Installed"
        case .starting: return "Starting…"
        }
    }

    var help: String {
        switch self {
        case .installed: return "Local chat starts when your Violet or the emulator connects"
        case .ready: return "Your agent now answers on this Mac"
        default: return "Open Settings → Models"
        }
    }

    /// what seeing it acknowledges (see OnboardingRecord.acknowledged)
    var acknowledges: Int {
        switch self {
        case .installed: return 1
        case .ready: return 2
        default: return 0
        }
    }

    /// said once to VoiceOver when the sidebar comes to it, wherever the user is
    var announcement: String? {
        switch self {
        case .installed: return "Local models installed"
        case .ready: return "Local chat is ready"
        case .failed: return "The local models download needs you"
        default: return nil
        }
    }
}

/// What stands in the chat's place while the local models are the only path and cannot answer yet.
enum LocalWait {
    static let downloading = "Local models are still downloading."
    static let needsPhone = "Local chat runs through your Violet. Pair it, or start the emulator."
    static let starting = "Local chat is starting. You can type now and send when it’s ready."
    static let seeProgress = "See progress"
    static let paused = "The local models download is paused."
    static let stopped = "The local models download stopped."
    static let openModels = "Open Models"

    /// What to say while the local models are not all here, and the key under it (which opens Settings → Models).
    static func waiting(_ snapshot: ModelInstallSnapshot) -> (hint: String, label: String) {
        let group = snapshot.localVoiceGroup
        if snapshot.activeUnit != nil || !snapshot.queuedUnits.isEmpty || group.phase.isActive { return (downloading, seeProgress) }
        if case .failed = group.phase { return (stopped, openModels) }
        return (paused, openModels)
    }
    static let startEmulator = "Start the emulator"

    /// Whether a launch takes the local download up again by itself: chosen at setup, not all here, not paused by
    /// the user, nothing arriving already, and this Mac able to run them.
    static func resumes(record: OnboardingRecord, snapshot: ModelInstallSnapshot, support: LocalSupport, fixture: Bool) -> Bool {
        guard !fixture, record.done, record.path?.wantsLocal == true, !record.localPaused else { return false }
        switch support {
        case .needsAppleSilicon, .needsMemory: return false
        // the room asked for is for a first install: what is partly here already took its share, and the installer
        // says so itself when the rest does not fit
        case .supported, .needsSpace: break
        }
        let group = snapshot.localVoiceGroup
        return !group.phase.isTerminalReady && snapshot.activeUnit == nil && snapshot.queuedUnits.isEmpty
    }
}

// MARK: a newly paired phone's one chat

/// Where the user is when the chat becomes ready.
enum ShellSpot: Equatable { case violetTab, chatHome, elsewhere }

enum NewChatRule {
    enum Step: Equatable {
        case nothing
        /// the chat cannot answer yet (or the agent is in the middle of something): the phone keeps its claim
        case wait
        /// start the new chat; open it only where that does not take the user from what they are reading
        case create(open: Bool)
    }

    /// A phone gets its one new chat when its key was never saved before, it is a phone in the hand (the emulator
    /// pairs itself in the middle of a build), and it has not had one.
    static func owes(known: [String], greeted: [String], incoming: String, emulator: Bool) -> Bool {
        !emulator && !known.contains(incoming) && !greeted.contains(incoming)
    }

    static func step(pending: String?, shown: String?, chatReady: Bool, busy: Bool, spot: ShellSpot) -> Step {
        guard let pending, pending == shown else { return .nothing }
        guard chatReady, !busy else { return .wait }
        return .create(open: spot != .elsewhere)
    }
}

// MARK: fixtures

/// ChatGPT made up for previews and tests (`VIOLET_CHATGPT_FIXTURE`): nothing is started and no browser opens.
enum ChatGPTFixture: String {
    case signedOut, signedIn
    /// signed out; a sign-in ends well, is cancelled, or fails, a moment after it starts
    case succeeds, cancels, fails
    /// no Codex in this copy of the app
    case missing

    static func from(_ environment: [String: String]) -> ChatGPTFixture? {
        environment["VIOLET_CHATGPT_FIXTURE"].flatMap(ChatGPTFixture.init)
    }
}

/// `VIOLET_ONBOARDING=fresh` shows first run whatever is on disk and writes nothing; `VIOLET_ONBOARDING_PICK`
/// chooses for it. With it, `--snapshot-screens` takes the scenes below on the real window.
struct OnboardingFixture: Equatable {
    var fresh = false
    var pick: ModelPath?

    enum Scene: String { case choose, connecting, failed, violet, missions, models, home }

    static func from(_ environment: [String: String]) -> OnboardingFixture {
        OnboardingFixture(fresh: environment["VIOLET_ONBOARDING"] == "fresh",
                          pick: environment["VIOLET_ONBOARDING_PICK"].flatMap(ModelPath.init))
    }
}
