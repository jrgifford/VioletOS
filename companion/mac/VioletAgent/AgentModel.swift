// Violet Agent's state: the paired phone and its encrypted link, the voice
// backend (VoiceAgent for Local Inkling / Inkling + Codex CLI, or BroAgent),
// the app builder (LocalInklingBuilder or Codex), and phone installs.
// Everything runs on the main queue.
import CryptoKit
import Combine
import Foundation
import SwiftUI
import CoreImage
import AppKit

struct Line: Identifiable {
    let id = UUID()
    let user: Bool
    let text: String
    var linkURL: String? = nil
    var linkLabel: String? = nil
    /// When it was said (or restored), so the Mac can place builds and runs between the words.
    var at = Date()
}

final class AgentModel: ObservableObject {
    /// Cloud typing remains available without local speech downloads. Each device
    /// owns a separate thread, workspace and transcript rather than the Mac singleton.
    lazy var typedChat: MacChat = {
        let chat = MacChat(codexHome: codexHome, workspace: support.appendingPathComponent("typed-chat"))
        chat.onConversationChanged = { [weak self] lines in self?.syncTypedChat(lines) }
        // a turn typed on the Mac kept the phone's waiting: they go now
        chat.onTurnEnded = { [weak self] in DispatchQueue.main.async { self?.drainHandsetTexts() } }
        return chat
    }()

    private func syncTypedChat(_ lines: [MacChat.Line]) {
        let source = ConversationLedger.sourceKey(for: self)
        ChatStore.of(self).syncSource(key: source + ":typed", lines: lines.map { $0.source(source) })
    }

    var activeConversationContext: [SavedLine] {
        DeviceCoexistence.conversationContext(sourceKey: ConversationLedger.sourceKey(for: self),
                                             lines: ChatStore.of(self).unifiedLiveLines)
    }

    func prepareTypedChat() {
        guard !typedChat.inTurn else { return }
        if backendKind == .antigravity || backendKind == .codex {
            typedChat.setCloudProvider(backendKind == .antigravity ? .antigravity : .codex)
        }
        syncTypedChat(typedChat.lines)
        typedChat.setConversationContext(handsetTexts.conversation != nil ? handsetContext : activeConversationContext)
        let ledger = ConversationLedger.of(self)
        let held = ledger.queueHeld
        typedChat.take(ledger.takeQueued(), held: held)
    }

    /// What was said in the phone's own conversation, each line with when, so only its account hears it again.
    private var handsetContext: [SavedLine] { handsetTexts.said.map { SavedLine(user: $0.user, text: $0.text, at: $0.at) } }

    /// Use the private cloud thread only when speech is unavailable. Startup of
    /// an installed voice worker keeps its existing per-device route.
    var usesTypedChat: Bool {
        ChatSendRouter.usesTypedChat(chatGPT: backendKind == .codex || backendKind == .antigravity, speech: speechEnabled,
                                     voiceModels: voiceModelsDownloaded, typedTurn: typedChat.inTurn)
    }

    func activateVoiceConversation() {
        guard backendKind == .codex || backendKind == .antigravity else { return }
        let held = typedChat.queueHeld  // before the pause, which holds what waits too
        typedChat.pause()
        moveTypedQueue(held: held)
        (agent as? VoiceAgent)?.setConversation(voiceContext)
    }

    /// What waited for the typed chat waits for the phone's own agent.
    private func moveTypedQueue(held: Bool) {
        let waiting = typedChat.takeQueued()
        if !waiting.isEmpty { ConversationLedger.of(self).take(waiting, held: held) }
    }

    /// The conversation a voice worker starts with. Nothing said under another account goes to ChatGPT; the model on
    /// this Mac gets every line, with those marked for it to keep.
    private var voiceContext: [[String: Any]] {
        host.modelChoices.voiceContext(handsetTexts.conversation != nil ? handsetContext.map { ($0.user, $0.text, $0.said) }
                                           : activeConversationContext.map { ($0.user, $0.text, $0.said) },
                                       onMac: backendKind != .codex && backendKind != .antigravity,
                                       provider: backendKind == .antigravity ? .antigravity : .codex)
    }

    // MARK: the chosen model

    /// what went wrong with the last message, or another model that answered it, in one sentence
    @Published private(set) var modelNotice: String?
    /// the model this voice worker's Codex is too old for, though the account's list has it
    @Published private var needsNewChatFor: String?
    /// what the reply being written was asked with
    @Published private var answeringRoute: ModelRoute?
    /// the last choice the voice worker said it has
    @Published private var acknowledgedModel = 0
    /// the sentence for a failure just reported, which its turn then ends with
    private var failureSaid: String?
    /// the phone's messages wait for a new choice, or for the next message typed there
    private var handsetHeld = false
    /// the worker lost its sign-in: signing in again starts another
    private var workerSignedOut = false

    /// The picker, the thinking levels and whether a message may go, for this phone's provider. Every send asks it.
    var modelDecision: ModelDecision {
        if usesTypedChat { return typedChat.decision }
        return voiceDecision(broPaired: backendKind != .bro || BroAgent.hasPairToken())
    }

    private func voiceDecision(broPaired: Bool) -> ModelDecision {
        host.modelChoices.decision(ModelProvider(rawValue: backendKind.rawValue) ?? .local) {
            $0.path = .voiceWorker
            $0.signedIn = backendKind == .antigravity ? antigravitySignIn.signedIn : codexSignIn.signedIn
            $0.needsNewChatFor = needsNewChatFor
            $0.answering = modelPickerReplyInFlight ? answeringRoute : nil
            $0.unacknowledged = voiceReady && acknowledgedModel < ((agent as? VoiceAgent)?.chatModelSeq ?? 0)
            $0.broPaired = broPaired
        }
    }

    /// Why words from the microphone may not go now. Asked for every packet, so it reads no file.
    private var speechRefusal: String? { backendKind == .local ? nil : voiceDecision(broPaired: true).refusal }

    /// Whether the composer may send, and what to say when not; the sendMacChat hook gives the same answer.
    var composer: (canCompose: Bool, hint: String) {
        if usesTypedChat {
            if backendKind == .antigravity {
                if antigravitySignIn == .required, typedChat.status != .ready { return (false, "Sign in to Google Antigravity to send messages here.") }
            } else if codexSignIn == .required, typedChat.status != .ready {
                return (false, "Sign in to ChatGPT to send messages here.")
            }
            return HostModel.macComposer(typedChat)
        }
        if let why = modelDecision.refusal { return (false, why) }
        if canCompose { return (true, "") }
        if backendKind == .codex, let hint = codexSignIn.hint { return (false, hint) }
        if backendKind == .antigravity, let hint = antigravitySignIn.hint(for: "Google Antigravity") { return (false, hint) }
        return (false, speechEnabled ? "Available when the models are running" : "The agent is off on this Mac")
    }

    /// A new choice: the worker is told, and what waited for one goes.
    func modelChoiceChanged(_ provider: ModelProvider) {
        if provider == .codex || provider == .antigravity { typedChat.choiceChanged() }
        guard provider.rawValue == backendKind.rawValue else { return }
        modelNotice = nil
        if provider == .codex || provider == .antigravity { syncChatModel() }
        if provider == .bro { (agent as? BroAgent)?.setTaskRoute(host.modelChoices.broPick) }
        releaseHeld()
    }

    /// What waited for a model that can answer goes: the phone's messages and the Mac's.
    private func releaseHeld() {
        handsetHeld = false
        drainHandsetTexts()
        ConversationLedger.of(self).release()
    }

    /// A message waiting in line here may go: a worker takes one at a time, and the phone's go first.
    var takesFollowUp: Bool {
        backendKind == .bro || (!modelPickerReplyInFlight && activeHandsetText == nil && (handsetHeld || handsetTexts.next == nil))
    }

    /// The next message would fail as the last one did: what waits in line stays there.
    private func holdQueues() {
        handsetHeld = true
        ConversationLedger.of(self).hold()
    }

    /// This Mac signed in to ChatGPT, from here or from another chat: what waited for that goes once ChatGPT is ready.
    func chatGPTSignedIn() {
        typedChat.signedInElsewhere()
        guard backendKind == .codex else { return }
        handsetHeld = false
        ConversationLedger.of(self).releaseHold()
    }

    /// ChatGPT is ready on this Mac. A voice worker says by itself when it is; the typed chat starts with a message.
    func chatGPTReady() {
        if usesTypedChat, codexSignIn == .signedIn { drainHandsetTexts() }
    }

    /// The voice worker has what goes with the next cloud message. Nothing is sent twice.
    func syncChatModel() {
        if backendKind == .codex { (agent as? VoiceAgent)?.setChatModel(host.modelChoices.route(.voiceWorker, provider: .codex)) }
        else if backendKind == .antigravity { (agent as? VoiceAgent)?.setChatModel(host.modelChoices.route(.voiceWorker, provider: .antigravity)) }
    }

    func markAntigravityAccountChangedIfRunning() {
        if backendKind == .antigravity && voiceReady { workerAccountChanged = true }
    }

    func syncAntigravity(status: CodexSignIn, login: AntigravityLogin?, signedOut: Bool = false, runMissions: Bool = false) {
        antigravitySignIn = status
        activeAntigravityLogin = (status == .signedIn && !host.isLocalOnlyMode) ? login : nil
        if status == .signedIn, let login, !host.isLocalOnlyMode {
            if typedChat.cloudProvider == .antigravity { typedChat.signedInElsewhere() }
            syncPreferredAppBackend()
            if backendKind == .antigravity {
                handsetHeld = false
                ConversationLedger.of(self).releaseHold()
                if speechEnabled && voiceModelsDownloaded && !voiceReady && !voiceStarting && !forceLocalInkling {
                    startVoice(login: nil, antigravityLogin: login, nanoPort: nanoServer?.port ?? 8080)
                }
            }
            if runMissions { runQueuedMission() }
        } else if signedOut {
            workerSignedOut = true
            syncPreferredAppBackend()
            if typedChat.cloudProvider == .antigravity, typedChat.status != .signIn { typedChat.signedOut() }
        } else {
            syncPreferredAppBackend()
        }
        sendChatModels()
        refreshLocalModels()
    }

    func syncPreferredAppBackend() {
        if host.isLocalOnlyMode {
            if let port = nanoServer?.port {
                setAppBackend(.chat(port: port), label: "Inkling 2 Mini (local)")
            } else {
                setAppBackend(nil, label: "")
            }
            return
        }
        let preferred = host.effectiveCloudProvider
        if preferred == .antigravity, let agy = activeAntigravityLogin {
            setAppBackend(.antigravity(binary: agy.binary), label: "Google Antigravity")
        } else if let login = activeLogin {
            setAppBackend(.codex(home: login.home.path, provider: nil), label: "ChatGPT")
        } else if let agy = activeAntigravityLogin {
            setAppBackend(.antigravity(binary: agy.binary), label: "Google Antigravity")
        } else if let port = nanoServer?.port {
            setAppBackend(.chat(port: port), label: "Inkling 2 Mini (local)")
        } else {
            setAppBackend(nil, label: "")
        }
    }

    func antigravityReady() {
        if usesTypedChat, backendKind == .antigravity, antigravitySignIn == .signedIn { drainHandsetTexts() }
    }

    func signInToAntigravity() { host.signInToAntigravity() }
    func cancelAntigravitySignIn() { host.cancelAntigravitySignIn() }

    /// Bro's list came and has the model chosen: the route goes to it again, and what it could not run before.
    func retryBroRoute() {
        guard let bro = agent as? BroAgent else { return }
        bro.retryTaskRoute()
        releaseHeld()
    }

    /// Signed out of ChatGPT on this Mac. Nothing that runs locally stops.
    func chatGPTSignedOut() {
        codexSignIn = .required
        activeLogin = nil
        appCodex = nil
        workerSignedOut = true
        if typedChat.status != .signIn { typedChat.signedOut() }
        sendChatModels()
    }

    /// Another phone began a new chat after the account changed: this one's open cloud session starts empty too.
    func forgetCloudContext() {
        typedChat.forget()
        guard backendKind == .codex || backendKind == .antigravity else { return }
        forgetHandsetWords()
        (agent as? VoiceAgent)?.setConversation([])
    }

    var hasConversation: Bool { !handsetTexts.history.isEmpty || !activeConversationContext.isEmpty }

    /// The phone's saved conversation was said under another cloud account: it ends, on the phone as well. One
    /// that Violet or Bro answers goes on; what was said in it before now is never given to the new account.
    func forgetHandsetWords() {
        guard backendKind == .codex || backendKind == .antigravity, !handsetTexts.history.isEmpty else { return }
        let scope = UUID().uuidString.replacingOccurrences(of: "-", with: "").lowercased()
        do {
            guard try handsetTexts.reset(scope) else { return }
            handsetTextTimeout?.cancel()
            activeHandsetText = nil
            handsetTextReplyID = nil
            link.send(["t": "new_conversation", "conversation_id": scope])
        } catch { log("Could not reset handset conversation: \(error.localizedDescription)") }
    }

    /// A cloud turn failed: one sentence for the Mac and the phone, and the queue waits unless the next may work.
    private func modelFailed(_ failure: VoiceTurnFailure) {
        let why = failure.why
        let provider: ModelProvider = backendKind == .antigravity ? .antigravity : .codex
        let route = failure.route ?? answeringRoute ?? host.modelChoices.route(.voiceWorker, provider: provider)
        var said = failure.sentence(for: route, provider: provider)
        if backendKind == .codex, !failure.phoneTask {
            if host.modelChoices.refused(why, route: route, client: failure.client) {
                needsNewChatFor = route.model
                said = ModelFailure.newChatSentence(route.model)
            }
            if why == .loginRequired {
                codexSignIn = .required
                workerSignedOut = true
            }
            if why.holdsQueue { holdQueues() }
        } else if backendKind == .antigravity, !failure.phoneTask {
            host.modelChoices.antigravityRefused(why, route: route)
            if why == .antigravityLoginRequired || why == .loginRequired {
                antigravitySignIn = .required
                activeAntigravityLogin = nil
                workerSignedOut = true
                sendChatModels()
            }
            if why == .accountChanged {
                workerAccountChanged = true
            }
            if why.holdsQueue { holdQueues() }
        }
        modelNotice = failure.phoneTask ? said : modelDecision.notice(said)
        guard !failure.phoneTask else { return }
        // the turn's own end follows and takes the sentence to the chat and, unless a message typed there is
        // answered with it here, to the phone
        failureSaid = said
        modelPickerReplyInFlight = false
        answeringRoute = nil
        if let active = activeHandsetText { finishHandsetText(active, error: said) }
    }

    /// A worker that stopped or was replaced takes the reply it was writing and its phone tasks with it.
    private func workerEnded() {
        modelPickerReplyInFlight = false
        answeringRoute = nil
        replyText = [:]
        abandonedHandsetReplyIDs = []
        tasks = PhoneTasks.ended(tasks)
    }

    private lazy var handsetTexts = HandsetTextQueue(file: support.appendingPathComponent("handset-text-queue.json"))
    private var activeHandsetText: String?
    private var handsetTextReplyID: String?
    private var abandonedHandsetReplyIDs = Set<String>()
    private var handsetTypedPeer = false
    private var handsetTextTimeout: DispatchWorkItem?

    private var chatModelRevision = UUID().uuidString
    private var chatModelSequence: UInt64 = 0
    private var chatModelFingerprint: Data?
    private var modelPickerReplyInFlight = false
    private var modelSelectionReceipts: [String: (id: String, revision: String, error: String?)] = [:]
    private var modelSelectionReceiptOrder: [String] = []

    private let handsetDictation = HandsetDictation()

    struct ModelDownloadProgress: Decodable, Equatable {
        let title: String
        let step: Int
        let stages: Int
        var bytes: Int? = nil
        var totalBytes: Int? = nil
    }

    @Published private(set) var codexInstalled = Codex.cloudBinary() != nil
    @Published private(set) var antigravitySignIn: CodexSignIn = .checking
    @Published private(set) var voiceModelsDownloaded = false
    @Published private(set) var downloadingVoiceModels = false
    @Published private(set) var modelSetupMessage: String?
    @Published private(set) var modelDownloadProgress: ModelDownloadProgress?
    @Published private(set) var modelStartupDetail: String?
    @Published private(set) var localModels: [LocalModelEntry] = []
    @Published private(set) var modelInstallSnapshot = ModelInstallSnapshot()
    @Published private(set) var modelResourceSnapshot = ModelResourceSnapshot()
    @Published private(set) var modelActionMessage: String?
    @Published private(set) var importingInkling = false
    var localModelsSummary: LocalModelsSummary { LocalModelsSummary(entries: localModels) }
    private var shieldSnapCancellable: AnyCancellable?
    private var cachedInklingProbe: (at: Date, value: InklingAssetProbe.Inspection)?
    private var modelProgressPath: URL?
    private var lastWrittenStatusData: Data?
    private let statusWriteQueue = DispatchQueue(label: "com.immortal.violet.agent.status-write", qos: .utility)
    @Published private(set) var inklingStartupError: String?
    var canCompose: Bool { voiceReady && (backendKind == .bro || voiceModelsDownloaded) }
    @Published private(set) var workspacePreparing = true
    @Published private(set) var workspaceReady = false
    @Published private(set) var voiceReady = false
    var workspaceFailed: Bool { !workspaceReady && !workspacePreparing }
    var workspaceCanRetry: Bool { workspaceFailed }
    var voiceCanStart: Bool {
        speechEnabled && backendKind != .bro && !voiceReady && !voiceStarting
            && voiceModelsDownloaded && (backendKind == .codex || backendKind == .antigravity || inklingAssetsInstalled)
    }
    var localSetupHint: String? {
        backendKind == .local ? LocalModelStartup.waitHint(modelInstallSnapshot) : nil
    }
    private var inklingAssetsInstalled: Bool {
        let probe = cachedInklingProbe?.value ?? InklingAssetProbe.inspect()
        return probe.checkpointInstalled && probe.runtimeInstalled
    }

    @Published var relayUp = false
    @Published var online = false
    private let voiceSession = VoiceSession()
    @Published var phone: PairedPhone?
    @Published private(set) var hasMadeFirstApp = false

    @Published var lines: [Line] = []
    private var didRestoreConversation = false
    @Published var heard = ""
    @Published var codexState = "Starting the builder…"
    @Published private(set) var codexSignIn: CodexSignIn = .checking
    @Published private(set) var codexConnectionMessage: String?
    @Published private(set) var showingCodexBuildOffer = false
    @Published private(set) var githubSharingDismissed = false
    private let codexBuildOffersKey: String
    private let githubSharingDismissedKey: String
    private lazy var codexBuildOffers: CodexBuildOffers = {
        guard let data = AgentIsolation.defaults.data(forKey: codexBuildOffersKey),
              let history = try? JSONDecoder().decode(CodexBuildOffers.self, from: data) else {
            return CodexBuildOffers()
        }
        return history
    }()
    @Published var speechState = "Starting Violet…"
    /// Active tasks (app builds and phone tasks), newest last, as reported by the voice bus.
    @Published var tasks: [Int: [String: Any]] = [:]
    @Published var workspaceState = "Preparing the app workspace…"
    @Published var activity = "idle"
    enum TextTurnStatus: Equatable {
        case idle, connecting, sending, working(String), interrupted
    }
    @Published private(set) var textTurnStatus: TextTurnStatus = .idle
    @Published var directPath: String?
    @Published var lastTiming: String?
    @Published var agentName = "Violet"
    @Published var backendKind: AgentBackendKind = .local

    @Published var locomoStatus = "Downloads Locomo Music and prepares its local models."
    private static let locomoFeatureEnabled = ProcessInfo.processInfo.arguments.contains("--enable-locomo")
    @Published private(set) var locomoApp: URL?
    @Published private(set) var locomoInstalling = false
    private var locomoJob: (id: UUID, phone: String, status: String, song: LocomoPlugin.Song?)?
    @Published private(set) var locomoRunning = false
    var locomoToken: String { phone.map { LocomoServer.shared.token(for: $0.key) } ?? "" }
    private var locomoRegistration: URL { host.support.appendingPathComponent("locomo-plugin") }

    @Published var phoneApps: [PhoneApp] = []
    @Published private(set) var phoneAppsHasSnapshot = false
    @Published private(set) var phoneAppsSyncedLive = false
    @Published var appBackends: [String: BackendDeployment] = [:]
    @Published var phoneAppsFreeBytes: Int64?
    @Published var phoneAppsPythonInstalled: Bool?
    @Published var phoneAppsSyncing = false

    /// Reconcilable inventory state for the paired phone: distinguishes live sync, offline cache, syncing, and unavailable.
    var phoneAppsInventory: PhoneAppInventory {
        guard let key = phone?.key else { return .unpaired }
        if online {
            if phoneAppsSyncing {
                return .syncing(deviceID: key, cached: phoneAppsHasSnapshot ? phoneApps : [])
            }
            if phoneAppsSyncedLive {
                return .synced(deviceID: key, apps: phoneApps)
            }
            if phoneAppsHasSnapshot {
                return .cachedOffline(deviceID: key, apps: phoneApps)
            }
            return .unavailable(deviceID: key)
        }
        if phoneAppsHasSnapshot {
            return .cachedOffline(deviceID: key, apps: phoneApps)
        }
        return .unavailable(deviceID: key)
    }
    @Published var activeMirrorFrame: NSImage?
    @Published var activeMirrorPackage: String?
    @Published var activeMirrorStatus = ""
    @Published var activeMirrorError: String?
    lazy var macRunner = MacAppRunner(support: support, repo: repo, workspace: workspace, codexHome: codexHome)

    unowned let host: HostModel
    let shield: Shield
    private var link: PhoneLink!
    private var shieldSession: UUID?
    private var idleSince: Date?
    private var started = false
    private var reconcilingBroAvailability = false
    /// Active voice backend: VoiceAgent (Local Inkling / Inkling + Codex) or BroAgent (pixel-voice).
    private var agent: any VoiceBackend = VoiceAgent() { didSet { workerEnded() } }
    @Published var voiceInstructions: VoiceInstructionSnapshot?
    @Published var voiceInstructionError: String?
    private func profileInstructions(_ operation: [String: Any]) {
        do {
            voiceInstructions = try VoiceInstructionSnapshot.profile(repo: repo, profile: voiceProfile,
                                                                     name: agentName, operation: operation)
            voiceInstructionError = nil
            if voiceReady { (agent as? VoiceAgent)?.instructionSettings() }
        } catch { voiceInstructionError = error.localizedDescription }
    }
    func refreshVoiceInstructions() { profileInstructions([:]) }
    func saveVoiceInstructions(_ fields: VoiceInstructionFields?) {
        if let fields {
            profileInstructions(["save": ["style": fields.style, "followUp": fields.followUp, "workflow": fields.workflow]])
        } else {
            profileInstructions(["save": NSNull()])
        }
    }

    let modelSetupEnabled = !CommandLine.arguments.contains("--no-speech")
    var speechEnabled: Bool { modelSetupEnabled && !CommandLine.arguments.contains("--no-inference") }
    var voiceStartupError: String? {
        if let inklingStartupError { return inklingStartupError }
        let text = speechState
        return text.localizedCaseInsensitiveContains("failed") ||
            text.localizedCaseInsensitiveContains("could not") ||
            text.localizedCaseInsensitiveContains("stopped") ? text : nil
    }
    private let forceLocalInkling = CommandLine.arguments.contains("--local-inkling")
        || CommandLine.arguments.contains("--local-only")
        || ProcessInfo.processInfo.environment["VIOLET_LOCAL_INKLING"] == "1"
        || ProcessInfo.processInfo.environment["VIOLET_LOCAL_ONLY"] == "1"
    private var nanoServer: NanoServer?
    private var localBuilder: LocalInklingBuilder?
    private var builderServer: NanoServer?
    /// Phone apps' questions (AppModel.swift), answered by the builder's model.
    private var appModel: AppModelService { host.appModel }
    /// The sign-in the Codex builder runs on, for the apps' Codex.
    private var appCodex: CodexLogin?
    var appModelEnabled: Bool {
        get { phone?.appModel ?? true }
        set {
            updateProfile { $0.appModel = newValue }
            if !newValue, let key = phone?.key { appModel.drop(phone: key) }
            appModelChanged()
        }
    }
    private var appModelAvailable: Bool { appModelEnabled && appModel.available }
    @Published private(set) var appModelState = "Waiting for the builder's model…"
    private let codexHome: URL
    private var activeLogin: CodexLogin?
    /// the ChatGPT sign-in open in the browser
    private var browserLogin: ChatGPTSignIn?
    private var refreshBuilderAfterBuild = false
    /// Optional cloud app builder (`Codex` or `Antigravity`).
    private var builder: (any CloudAgentSession)?
    private var builderProvider: AppBuilderChoice?
    private var activeAntigravityLogin: AntigravityLogin?
    private var accountCheck: Codex?
    private var builderArch: String?
    private var idleBuilder: DispatchWorkItem?
    private var localCompletion: (ok: Bool, summary: String)?
    private var installedTaskApps: [Int: InstalledAppReceipt] = [:]
    private var buildReceiptGeneration = UUID()
    private var localInstallPending = false
    /// The build in flight: its task id, when it started, whether it was cancelled.
    private struct Build {
        let id = UUID()
        let task: Int
        let choice: AppBuilderChoice
        var mission: UInt64?
        let started = Date()
        var request = ""
        var running = false
        /// The workspace is ready and the builder has the request.
        var writing = false
        var cancelled = false
        var backend: (ok: Bool, text: String, url: String?, revision: Int?)?
        var install: (ok: Bool, text: String, title: String?)?
    }
    var buildingApp: Bool { building != nil }
    private var building: Build?
    private var pendingBuildLink: (label: String, url: String)?
    private var builderReply = ""
    @Published private(set) var missionBook = MissionBook()
    var missionBuilds: [MissionBuild] { missionBook.jobs }
    /// what the builder said it did for each mission build, as it went (the build's steps on the Mac)
    @Published private(set) var missionSteps: [UInt64: [String]] = [:]
    @Published private(set) var missionBuildError: String?
    private let missionStore: MissionBuildStore
    /// `direct`: it goes into the emulator's memory, not over the phone's link, so a lost link does not end it.
    private var missionDelivery: (number: UInt64, token: UUID, direct: Bool, cut: Bool)?
    /// Which try of which build each delivery was: a phone's answer can come after Violet Agent stopped waiting.
    private var missionReceipts: [UUID: (number: UInt64, attempt: Int)] = [:]
    private(set) var missionStoreUnreadable = false
    private var retireWhenRead = false
    private var missionsUnsaved = false
    private var missionSync = MissionSync()
    /// The phone takes the whole list of builds and answers for it (`builds`); an older one takes one at a time.
    private var phoneTakesBuilds = false
    private var phoneHello = false
    private var helloWatch = HelloWatch()
    @Published private(set) var phoneHelloDone = false
    /// Whether the phone has Python (its hello says); nil until it says.
    private var phonePython: Bool?
    private var phonePythonHTTPS: Bool?
    /// Python was installed but the phone unpacks it only at its next start
    /// (its heap still held the Python it replaced): don't send it again meanwhile.
    private var pythonRestartPeer: String?
    private var pythonAfterRestart: Bool { pythonRestartPeer != nil && pythonRestartPeer == phone?.key }
    @Published private(set) var phoneArch: String?
    @Published private(set) var phoneSupportsStagedOffers = false
    /// From its latest hello, kept while it is away.
    @Published private(set) var ownerOSPhone: OwnerOSPhone?
    @Published private(set) var phoneVersion: Int = 0
    @Published private(set) var overlayEnrolled = false
    @Published private(set) var overlayBaseHex: String?
    private var overlayStatusWaiters: [(Bool, String?) -> Void] = []
    /// The phone counts Python only when it runs there ("python_arch" in its hello):
    /// its answer is then enough, without this Mac's record of what it sent.
    private var phoneChecksPython = false
    let support: URL
    let repo: URL
    let workspace: URL
    // PhoneLink delivers its connection and decrypted message callbacks on the main queue.
    @MainActor lazy var publisher: Publisher = {
        let client = Publisher()
        client.allowsPublishing = { [weak self] in self?.phone.map { $0.allowPublishing != false } ?? false }
        client.send = { [weak self] in self?.link.send($0) }
        return client
    }()

    private func disconnectPublisher() {
        MainActor.assumeIsolated {
            publisher.disconnect()
            publisherConnectionID = nil
        }
    }
    // Installs and the request they answer, for timing.
    private var requestAt: Date?
    /// Each reply's full text as the voice server streams it (assistant_partial), by reply id.
    /// assistant_turn carries only what the phone reported playing, which a late or
    /// lost play report over the relay cuts short or empties.
    /// Replies being spoken, by turn id, as the voice server streams them (`assistant_partial`).
    @Published private(set) var replyText: [String: String] = [:]
    /// The reply being written now, for the Mac to show as it arrives.
    var streamingReply: String? { replyText.values.first { !$0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty } }
    /// The phone takes Violet's speech as µ-law (record 0x24, half the bytes of
    /// 0x21's s16le), which matters through a relay: "speech_mulaw" in its hello.
    private var phoneMulaw = false
    /// Settings › Agent › Speak replies to Mac messages on the paired phone (default off).
    @Published private(set) var phoneSpeakMacReplies = false
    /// Origin of the currently speaking reply ("phone" or "mac_text") for defense-in-depth audio gating.
    private var currentSpeechOrigin: String = TurnOrigin.phone.rawValue
    private var request = ""
    private var installs: [String: (UUID, ([String: Any]) -> Void)] = [:]
    /// Answers the phone owes: its list of apps, and removals by name.
    private var appLists: [([String: Any]) -> Void] = []
    private var removals: [String: ([String: Any]) -> Void] = [:]
    private var opens: [String: (UUID, ([String: Any]) -> Void)] = [:]
    /// Pending phone commands (screenshots, touches, opening apps) waiting for the phone's answer.
    private var phoneCalls: [Int: ([String: Any]) -> Void] = [:]
    private var nextPhoneCall = 1
    private var timing: [String: Any] = [:]
    /// --say TEXT (repeatable): typed requests once online, --say-gap seconds apart (default 10).
    private var pendingSays: [String] = []
    /// --say-after-install TEXT: a typed turn once an app (not Python) is installed (tests).
    private var afterInstall: [String] = []
    /// --install NAME[|TITLE]=PATH (repeatable): install locally built programs after connecting.
    private var pendingInstalls: [(name: String, title: String, path: String)] = []
    /// --record-mic: the phone's microphone stream, kept as mic.wav (measurements).
    private var recording: Data?
    private var micBytes = 0
    private var micSince = Date()
    private var lastPhoneVoiceNotice: (text: String, uptime: TimeInterval)?
    private let logLock = NSLock()
    private let timingsLock = NSLock()
    private var fontWaiters: [String: [(Bool, String) -> Void]] = [:]
    private var suppressInterruptedAssistantTurn = false

    init(host: HostModel, phone: PairedPhone, directory: URL) {
        self.host = host
        let suffix = phone.key == host.legacyWorkspaceOwner ? "" : "." + phone.key
        codexBuildOffersKey = "codexBuildOffers" + suffix
        githubSharingDismissedKey = "githubSharingDismissed" + suffix
        githubSharingDismissed = AgentIsolation.defaults.bool(forKey: githubSharingDismissedKey)
        self.phone = phone
        support = directory
        missionStore = MissionBuildStore(directory: directory.appendingPathComponent("mission-builds"))
        workspace = directory.appendingPathComponent("workspace")
        shield = Shield(dataDirectory: directory.appendingPathComponent("shield"))
        repo = host.repo
        codexHome = host.codexHome
        phoneArch = phone.architecture
        agentName = phone.agentName ?? "Violet"
        backendKind = AgentBackendKind.resolved(fromStored: phone.backend)
        hasMadeFirstApp = host.saved.phonesWithFirstApp?.contains(phone.key) == true
        link = PhoneLink(identity: host.identity) { [weak self] e in self?.on(e) }
        let fm = FileManager.default
        if let environment = VoiceAgent.environment(repo: repo, support: host.support) {
            voiceModelsDownloaded = fm.fileExists(atPath: environment.appendingPathComponent(".violet-voice-models-ready").path)
        }
        modelInstallSnapshot = host.modelInstallSnapshot
        modelResourceSnapshot = host.modelResourceSnapshot
        restoreMissionBuilds()
        loadCachedPhoneApps()
        refreshAppBackends()
        handsetDictation.onStateChange = { [weak self] in self?.refreshLocalModels() }
        shieldSnapCancellable = shield.ui.$modelHealth.dropFirst().sink { [weak self] _ in
            self?.refreshLocalModels()
        }
        refreshLocalModels(forceProbe: true)
    }

    func refreshLocalModels(forceProbe: Bool = false, notifyHost: Bool = true) {
        reconcileBroAvailability()
        let now = Date()
        let probe: InklingAssetProbe.Inspection
        if !forceProbe, let cached = cachedInklingProbe, now.timeIntervalSince(cached.at) < 2.0 {
            probe = cached.value
        } else {
            let fresh = InklingAssetProbe.inspect()
            cachedInklingProbe = (now, fresh)
            probe = fresh
        }

        let inklingSnap = nanoServer?.snapshot(probe: probe) ?? NanoServer.liveSnapshot(probe: probe)
        let voiceAgent = agent as? VoiceAgent
        let broAgent = agent as? BroAgent

        let speechSnap = VoiceSpeechRuntimeSnapshot(
            environmentInstalled: VoiceAgent.environment(repo: repo, support: host.support) != nil,
            modelsDownloaded: voiceModelsDownloaded,
            downloading: downloadingVoiceModels,
            downloadTitle: modelDownloadProgress?.title,
            downloadBytes: modelDownloadProgress?.bytes,
            downloadTotalBytes: modelDownloadProgress?.totalBytes,
            speechEnabled: speechEnabled,
            modelSetupEnabled: modelSetupEnabled,
            setupError: modelSetupMessage,
            startupError: voiceStartupError,
            voiceStarting: voiceStarting,
            voiceReady: voiceReady,
            daemonRunning: VoiceAgent.speechDaemonRunning,
            workerRunning: voiceAgent?.isRunning == true,
            online: online,
            activity: activity,
            hearingSpeech: voiceAgent?.hearingSpeech == true || !heard.isEmpty,
            activeVoice: voiceAgent?.activeVoice ?? phone?.voice ?? "zoey",
            ttsRepo: voiceAgent?.configuredTTSRepo ?? (ProcessInfo.processInfo.environment["VIOLET_TTS"] ?? LocalModelInventory.defaultTTSRepo),
            startupDetail: modelStartupDetail ?? voiceAgent?.startupDetail,
            loadSeconds: voiceAgent?.loadSeconds ?? [:]
        )

        let broSnap: BroRuntimeSnapshot
        if let broAgent {
            broSnap = broAgent.telemetrySnapshot(selected: backendKind == .bro, activity: activity, error: backendKind == .bro ? voiceStartupError : nil)
        } else {
            broSnap = BroRuntimeSnapshot(
                selected: backendKind == .bro,
                hasPairToken: BroAgent.hasPairToken(),
                endpoint: BroAgent.defaultEndpointString(),
                connecting: backendKind == .bro && voiceStarting,
                connected: false,
                ready: backendKind == .bro && voiceReady,
                muted: false,
                speaking: false,
                modelLabel: "Bro",
                activity: activity,
                error: backendKind == .bro ? voiceStartupError : nil
            )
        }

        let builderSnap = LocalBuilderRuntimeSnapshot(
            workerRunning: localBuilder?.isRunning == true,
            ready: localBuilder?.ready == true,
            building: building?.choice == .local,
            choice: building?.choice ?? nextBuilder,
            port: localBuilder?.serverPort ?? inklingSnap.port,
            modelID: localBuilder?.activeModel ?? inklingSnap.configuredModelID,
            progressDetail: localBuilder?.activeProgress,
            nanoReady: inklingSnap.ready,
            nanoUnavailable: inklingStartupError != nil || (!inklingSnap.ready && !inklingSnap.starting && (!inklingSnap.checkpointInstalled || !inklingSnap.runtimeInstalled))
        )

        let appBackendSnap: AppModelBackendSnapshot
        switch appModel.backend {
        case .chat(let port): appBackendSnap = .localChat(port: port)
        case .codex: appBackendSnap = .codex
        case .antigravity: appBackendSnap = .antigravity
        case nil: appBackendSnap = .none
        }
        let appModelSnap = AppModelRuntimeSnapshot(
            enabled: appModelEnabled,
            backend: appBackendSnap,
            activeApp: appModel.activeApp,
            queuedCount: appModel.queuedCount,
            modelLabel: appModel.activeModelLabel
        )

        let rawShield = shield.ui.snap
        let shieldSnap = ShieldTelemetrySnapshot(
            modelState: rawShield.modelState,
            computeUnits: rawShield.computeUnits,
            linkUp: rawShield.linkUp,
            windowsScored: rawShield.windowsScored,
            lastLatencyMs: rawShield.lastLatencyMs,
            shieldsSent: rawShield.shieldsSent
        )

        let (locomoQueued, locomoStation) = MainActor.assumeIsolated {
            (LocomoPlugin.generationQueue.queued, LocomoPlugin.activeStation)
        }
        let locomoSnap = LocomoRuntimeProbe.inspect(
            appInstalled: locomoApp != nil,
            appRunning: LocomoPlugin.isAppRunning,
            installing: locomoInstalling,
            generating: locomoRunning,
            queuedJobs: locomoQueued,
            activeStation: locomoStation,
            statusMessage: locomoStatus
        )

        let input = LocalModelsInput(
            voiceBackendIsBro: backendKind == .bro,
            inkling: inklingSnap,
            speech: speechSnap,
            bro: broSnap,
            builder: builderSnap,
            appModel: appModelSnap,
            shield: shieldSnap,
            locomo: locomoSnap,
            dictation: handsetDictation.statusSnapshot()
        )
        let updated = LocalModelInventory.build(input)
        sendChatModels()
        if updated != localModels {
            localModels = updated
            if notifyHost { host.refreshLocalModels() }
        }
    }

    func refreshAppBackends() {
        appBackends = ChariotApps.allBackends(workspace: workspace)
    }

    func connect(localPort: UInt16?) {
        guard let phone else { return }
        link.localRelayPort = localPort
        if phone.relay != LocalCompanion.relay || localPort != nil { link.connect(phone) }
        else { link.stop(); relayUp = false }
    }

    func configureCommandLine(_ args: [String]) {
        for (i, a) in args.enumerated() where a == "--say" && i + 1 < args.count { pendingSays.append(args[i + 1]) }
        for (i, a) in args.enumerated() where a == "--say-after-install" && i + 1 < args.count { afterInstall.append(args[i + 1]) }
        if args.contains("--record-mic") { recording = Data() }
        if let i = args.firstIndex(of: "--name"), i + 1 < args.count { agentName = args[i + 1]; updateProfile { $0.agentName = agentName } }
        if let i = args.firstIndex(of: "--backend"), i + 1 < args.count, let parsed = AgentBackendKind.parse(args[i + 1]) {
            let target = parsed
            if parsed == .bro && target != .bro {
                log("Ignoring --backend bro: pixel-voice pair token is unavailable; using \(target.rawValue)")
                if backendKind == .bro {
                    backendKind = target
                    textTurnStatus = .idle
                }
            } else {
                backendKind = target
                textTurnStatus = .idle
                updateProfile { $0.backend = target.rawValue }
            }
        }
        for (i, a) in args.enumerated() where a == "--install" && i + 1 < args.count {
            if let eq = args[i + 1].firstIndex(of: "=") {
                let spec = args[i + 1]
                let label = spec[..<eq].split(separator: "|", maxSplits: 1)
                guard let first = label.first else { continue }
                let name = String(first)
                let title = label.count == 2 ? String(label[1]) : name.capitalized
                pendingInstalls.append((name, title, String(spec[spec.index(after: eq)...])))
            }
        }
    }

    func start() {
        guard !started, phone != nil else { return }
        reconcileBroAvailability()
        started = true
        idleSince = nil
        let args = CommandLine.arguments
        if Self.locomoFeatureEnabled && phone?.relay != PhoneLink.emulatorRelay {
            if let i = args.firstIndex(of: "--locomo-app"), i + 1 < args.count {
                enableLocomo(URL(fileURLWithPath: args[i + 1]))
            } else if FileManager.default.fileExists(atPath: locomoRegistration.path),
                      let app = [LocomoSetup.installedApp, URL(fileURLWithPath: "/Applications/Locomo Music.app")]
                          .first(where: { FileManager.default.fileExists(atPath: $0.path) }) {
                enableLocomo(app)
            }
        }
        speechState = speechEnabled ? (backendKind == .bro ? "Connecting to Bro (pixel-voice)…" : "Starting Violet…") : "No agent (--no-speech)"
        if speechEnabled && backendKind == .bro {
            startBro()
        }
        prepareWorkspace()
        if backendKind == .local && !voiceModelsDownloaded { host.requestModels(for: self) }
        startBuilder()
        refreshLocalModels(forceProbe: true)
    }

    func setupLog(_ name: String) -> URL {
        (name == "workspace-setup.log" ? host.support : support).appendingPathComponent(name)
    }

    func retryWorkspace() {
        guard workspaceCanRetry else { return }
        prepareWorkspace()
    }

    private func prepareWorkspace() {
        workspacePreparing = true
        workspaceState = "Preparing the app workspace…"
        Task { @MainActor in
            let ok = await host.buildServices.warm(repo: repo, template: host.workspaceTemplate, log: host.support.appendingPathComponent("workspace-setup.log"))
            // Legacy projects must also be ready for sharing and preview before the first build.
            var ready = ok
            if ok, let key = phone?.key, host.legacyWorkspaceOwner == key {
                ready = await ensureWorkspace()
            }
            workspaceReady = ready
            workspacePreparing = false
            workspaceState = ready ? "App workspace ready" : "Workspace setup failed. See workspace-setup.log."
            if ready { refreshAppBackends() }
            log(workspaceState)
        }
    }

    private var preparingWorkspace: Task<Bool, Never>?

    /// One at a time: after a stop the next build starts at once, and waits for a copy still being made.
    @MainActor private func ensureWorkspace() async -> Bool {
        if let preparingWorkspace { return await preparingWorkspace.value }
        let task = Task { await prepareWorkspace() }
        preparingWorkspace = task
        defer { preparingWorkspace = nil }
        return await task.value
    }

    @MainActor private func prepareWorkspace() async -> Bool {
        let template = host.workspaceTemplate
        guard await host.buildServices.warm(repo: repo, template: template, log: host.support.appendingPathComponent("workspace-setup.log")) else { return false }
        var args = [repo.appendingPathComponent("tools/agent_build.py").path, "clone", template.path, workspace.path]
        if host.hasLocalCheckout, let key = phone?.key, key == host.legacyWorkspaceOwner {
            args.append(repo.appendingPathComponent("build/agent-workspace").path)
        }
        let python = HermeticToolchain.shared.pythonExecutable
            ?? Emulator.python(in: repo)
            ?? "/usr/bin/python3"
        let env = HermeticToolchain.shared.buildEnvironment(
            base: AgentSetupTool.withoutChariot(ProcessInfo.processInfo.environment),
            workspace: workspace,
            support: host.support
        )
        return await AgentSetupTool.run(python, args, log: support.appendingPathComponent("workspace-clone.log"), environment: env)
    }

    func recheckCodexInstallation() {
        let found = Codex.cloudBinary() != nil
        guard found != codexInstalled else { return }
        codexInstalled = found
        // Its worker also ends without Codex, and that ends the build: never from here, where nobody would hear of it.
        if building != nil {
            refreshBuilderAfterBuild = true
            return
        }
        if !found {
            activeLogin = nil
            builder?.stop()
            if speechEnabled && backendKind == .local { startLocalInklingStack() }
        }
        startBuilder()
    }

    func downloadVoiceModels() { host.requestModels(for: self) }

    func setModelsViewVisible(_ visible: Bool) {
        host.setModelsViewVisible(visible)
    }

    func refreshModelResources(forceDiskRescan: Bool = false) {
        host.refreshModelResources(forceDiskRescan: forceDiskRescan)
    }

    func syncHostResourceSnapshot(_ snapshot: ModelResourceSnapshot) {
        if snapshot != modelResourceSnapshot {
            modelResourceSnapshot = snapshot
        }
    }

    func installModel(id: String) {
        if id == "locomo-music" {
            modelActionMessage = nil
            setupLocomo()
            return
        }
        host.installModel(id: id)
    }

    func installAllLocalVoice() {
        host.installAllLocalVoice()
    }

    func cancelInstall(modelID: String? = nil) {
        host.cancelInstall(modelID: modelID)
    }

    func resumeInstall(modelID: String) {
        host.resumeInstall(modelID: modelID)
    }

    func retryInstall(modelID: String) {
        if modelID == "locomo-music" {
            modelActionMessage = nil
            setupLocomo()
            return
        }
        host.retryInstall(modelID: modelID)
    }

    func startModel(id: String) {
        if id == "inkling-llm" || id == "local-builder" {
            retryInkling()
        } else if ModelInstallUnit.speechStack.modelIDs.contains(id) {
            startVoiceModels()
        }
    }

    func syncHostInstallSnapshot(_ snapshot: ModelInstallSnapshot) {
        modelInstallSnapshot = snapshot
        if let hint = localSetupHint, !voiceReady {
            inklingStartupError = nil
            if nanoServer?.starting != true { voiceStarting = false }
            speechState = hint
            modelStartupDetail = hint
        }
        let speechActive = snapshot.activeUnit == .speechStack || snapshot.queuedUnits.contains(.speechStack)
        downloadingVoiceModels = speechActive
        let speechState = snapshot.state(for: "voice-vad")
        if let err = speechState?.errorMessage {
            modelSetupMessage = err
        } else if speechActive || speechState?.phase.isTerminalReady == true {
            modelSetupMessage = nil
        }
        if snapshot.activeUnit == .speechStack {
            let group = snapshot.localVoiceGroup
            let progress = group.progress
            modelDownloadProgress = ModelDownloadProgress(
                title: group.detail ?? "Downloading voice models…",
                step: group.phase == .preparing || group.phase == .installing ? 1 : 2,
                stages: 3,
                bytes: progress?.downloadedBytes.map { Int(min($0, Int64(Int.max))) },
                totalBytes: progress?.totalBytes.map { Int(min($0, Int64(Int.max))) }
            )
        } else {
            modelDownloadProgress = nil
        }
        refreshLocalModels()
    }

    func modelSetupFinished(ready: Bool, error: String?) {
        if ready { modelsInstalled() }
        else { modelSetupMessage = error }
        refreshLocalModels(forceProbe: true)
    }

    func modelsInstalled() { localModelInstalled(.speechStack) }

    func localModelInstalled(_ unit: ModelInstallUnit) {
        if unit == .speechStack {
            voiceModelsDownloaded = true
            modelSetupMessage = nil
        }
        inklingStartupError = nil
        cachedInklingProbe = nil
        if backendKind == .local && !voiceReady {
            modelActionMessage = nil
            speechState = localSetupHint ?? "Preparing local chat…"
            modelStartupDetail = speechState
        }
        refreshLocalModels(forceProbe: true)
        // Installer completion runs before its final snapshot is published. Resume on
        // the next main turn so readiness sees both verified units and the updated queue.
        Task { @MainActor [weak self] in
            guard let self, self.started, self.phone != nil, self.backendKind != .bro else { return }
            self.startVoiceModels()
        }
    }

    func runModelDownload() {
        guard modelSetupEnabled, backendKind != .bro, !downloadingVoiceModels else { return }
        downloadingVoiceModels = true
        modelSetupMessage = nil
        modelDownloadProgress = ModelDownloadProgress(title: "Preparing voice model setup", step: 1, stages: 3)
        refreshLocalModels()
        let progress = support.appendingPathComponent("model-progress-" + UUID().uuidString + ".json")
        modelProgressPath = progress
        let script = repo.appendingPathComponent("companion/mac/voice/setup.sh")
        Task { @MainActor in
            let output = support.appendingPathComponent("model-setup.log")
            let env = ProcessInfo.processInfo.environment
            defer {
                downloadingVoiceModels = false
                host.modelsFinished(self)
                modelDownloadProgress = nil
                modelProgressPath = nil
                try? FileManager.default.removeItem(at: progress)
                try? FileManager.default.removeItem(at: progress.deletingPathExtension().appendingPathExtension("tmp"))
                refreshLocalModels(forceProbe: true)
            }
            guard let python = SpeechSetupPython.executable(repo: repo, support: host.support,
                environment: env) else {
                modelSetupMessage = SpeechSetupPython.unavailableMessage
                return
            }
            guard await AgentSetupTool.run("/bin/bash", [script.path], log: output,
                                           append: false,
                                           environment: [
                                               "VIOLET_MODEL_PROGRESS_PATH": progress.path,
                                               "VOICE_ENV": host.voiceEnvironmentTarget.path,
                                               "VOICE_PYTHON": python,
                                           ]) else {
                modelSetupMessage = "Model setup failed. See model-setup.log."
                return
            }
            voiceModelsDownloaded = true
        }
    }

    private func refreshModelProgress() {
        guard let modelProgressPath, let data = try? Data(contentsOf: modelProgressPath),
              let update = try? JSONDecoder().decode(ModelDownloadProgress.self, from: data),
              update != modelDownloadProgress else { return }
        modelDownloadProgress = update
        refreshLocalModels()
    }

    func startVoiceModels() {
        guard voiceCanStart, !downloadingVoiceModels else { return }
        if backendKind == .codex {
            if let activeLogin { startChatGPTVoice(login: activeLogin) }
            else { speechState = "Sign in to ChatGPT on your Mac." }
        } else if backendKind == .antigravity {
            if let activeAntigravityLogin { startVoice(login: nil, antigravityLogin: activeAntigravityLogin, nanoPort: nanoServer?.port ?? 8080) }
            else { speechState = "Sign in to Google Antigravity on your Mac." }
        } else if backendKind == .local {
            startLocalInklingStack()
        }
    }

    func performLocalModelAction(_ action: LocalModelAction) {
        switch action {
        case .installVoiceModels:
            modelActionMessage = nil
            downloadVoiceModels()
        case .startVoiceModels:
            modelActionMessage = nil
            startVoiceModels()
        case .installLocomo:
            modelActionMessage = nil
            setupLocomo()
        case .installInkling:
            host.installInkling()
        case .importInkling:
            importInklingAssets()
        case .openInklingFolder:
            openInklingFolder()
        case .retryInkling:
            retryInkling()
        }
    }

    func retryInkling() {
        guard backendKind != .bro, speechEnabled else { return }
        modelActionMessage = nil
        inklingStartupError = nil
        refreshLocalModels(forceProbe: true)
        if backendKind == .codex {
            if let activeLogin { startChatGPTVoice(login: activeLogin) }
            else { speechState = "Sign in to ChatGPT on your Mac." }
        } else if backendKind == .antigravity {
            if let activeAntigravityLogin { startVoice(login: nil, antigravityLogin: activeAntigravityLogin, nanoPort: nanoServer?.port ?? 8080) }
            else { speechState = "Sign in to Google Antigravity on your Mac." }
        } else if backendKind == .local {
            startLocalInklingStack()
        }
    }

    func openInklingFolder() {
        let dir = InklingAssetProbe.assetsDirectory()
        do {
            try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true,
                                                    attributes: [.posixPermissions: 0o700])
            NSWorkspace.shared.open(dir)
            modelActionMessage = "Place checkpoint/ and \(InklingAssetProbe.runtimeDirectoryName)/ in \(dir.path), then click Retry."
        } catch {
            modelActionMessage = "Could not open Inkling folder: \(error.localizedDescription)"
        }
        host.syncActionFeedback(from: self)
    }

    func importInklingAssets() {
        guard !importingInkling, !host.installingInkling else { return }
        let panel = NSOpenPanel()
        panel.title = "Import Inkling 2 Mini"
        panel.message = "Choose an Inkling folder (containing checkpoint/, \(InklingAssetProbe.runtimeDirectoryName)/, or draft/) or any individual component folder."
        panel.prompt = "Import"
        panel.canChooseFiles = false
        panel.canChooseDirectories = true
        panel.allowsMultipleSelection = false
        guard panel.runModal() == .OK, let source = panel.url else { return }

        importingInkling = true
        modelActionMessage = "Importing Inkling assets from \(source.lastPathComponent)…"
        host.syncActionFeedback(from: self)
        Task { @MainActor in
            let result: Result<InklingAssetInstaller.ImportResult, Error> = await Task.detached(priority: .utility) {
                do { return .success(try InklingAssetInstaller.install(from: source)) }
                catch { return .failure(error) }
            }.value
            importingInkling = false
            switch result {
            case .success(let outcome):
                modelActionMessage = outcome.summary
                log("inkling import: \(outcome.summary)")
                refreshLocalModels(forceProbe: true)
                host.refreshModelResources(forceDiskRescan: true)
                host.syncActionFeedback(from: self)
                if outcome.isComplete && backendKind == .local && speechEnabled {
                    retryInkling()
                }
            case .failure(let error):
                modelActionMessage = error.localizedDescription
                log("inkling import failed: \(error.localizedDescription)")
                refreshLocalModels(forceProbe: true)
                host.refreshModelResources(forceDiskRescan: true)
                host.syncActionFeedback(from: self)
            }
        }
    }

    // MARK: voice backend (Local Inkling / Inkling + Codex / Bro)

    /// Voice server state for this profile: identity, journal, transcripts, instructions.
    var voiceProfile: URL { support.appendingPathComponent("voice") }

    private func resetVoiceBackend(to target: AgentBackendKind) {
        let wasReconciling = reconcilingBroAvailability
        reconcilingBroAvailability = true
        defer { reconcilingBroAvailability = wasReconciling }
        let previousAgent = agent
        needsNewChatFor = nil
        agent = VoiceAgent()
        broUnpaired = false
        voiceReady = false
        voiceStarting = false
        inklingStartupError = nil
        textTurnStatus = .idle
        backendKind = target
        if target == .local {
            speechState = speechEnabled ? "Starting Violet…" : "No agent (--no-speech)"
        }
        previousAgent.terminate()
        refreshVoiceInstructions()
    }

    /// Bro stays the choice when its pairing goes missing: it stops, says so, and starts again when the pairing is
    /// back. Nothing else answers in its place.
    @discardableResult
    private func reconcileBroAvailability() -> Bool {
        guard !reconcilingBroAvailability, backendKind == .bro else { return false }
        if BroAgent.hasPairToken() {
            guard broUnpaired else { return false }
            broUnpaired = false
            if started && speechEnabled { startBro() }
            return true
        }
        guard !broUnpaired else { return false }
        log("Pixel-voice pair token unavailable; Bro stays selected and cannot answer until it is set up again")
        resetVoiceBackend(to: .bro)
        broUnpaired = true
        speechState = "Set up Bro again."
        return true
    }
    private var broUnpaired = false

    func setBackend(_ kind: AgentBackendKind) {
        if let why = host.setConversationBackend(kind, source: self) { modelNotice = why }
    }

    /// Apply a choice that HostModel has already saved for this device.
    func applySavedBackend(_ kind: AgentBackendKind) {
        let target = kind
        guard target != backendKind else { return }
        modelNotice = nil
        handsetHeld = false
        ConversationLedger.of(self).releaseHold()
        log("Switching voice backend from \(backendKind.rawValue) to \(target.rawValue)")
        resetVoiceBackend(to: target)
        switch target {
        case .bro:
            if started && speechEnabled { startBro() }
        case .local:
            if started && speechEnabled {
                if voiceModelsDownloaded { startVoiceModels() }
                else { downloadVoiceModels() }
            }
        case .codex:
            if started && speechEnabled && voiceModelsDownloaded { startVoiceModels() }
        case .antigravity:
            if started && speechEnabled && voiceModelsDownloaded { startVoiceModels() }
        }
        // with a voice worker for a cloud provider, what waits in line is for that worker when it is ready
        if target != .codex && target != .antigravity { typedChat.pause(); moveTypedQueue(held: false) }
        else if usesTypedChat {
            prepareTypedChat()
            drainHandsetTexts()  // no voice worker will come to say it is ready for the phone's messages
        }
        refreshLocalModels()
    }

    @Published private(set) var voiceStarting = false

    private func wireBackend(_ target: any VoiceBackend, label: String) {
        buildReceiptGeneration = UUID()
        installedTaskApps.removeAll()
        target.onBus = { [weak self, weak target] m in
            guard let self, let target, self.started, self.phone != nil, self.agent === target else { return }
            self.bus(m)
        }
        let current: () -> AgentModel? = { [weak self, weak target] in
            guard let self, let target, self.started, self.phone != nil, self.agent === target else { return nil }
            return self
        }
        target.onControl = { m in current()?.link.send(["t": "audio", "ctl": m]) }
        target.onPCM = { seg, pcm in current()?.sendSpeech(seg, pcm) }
        target.onCall = { id, name, args in current()?.call(id, name, args) }
        target.onBuild = { task, request in current()?.startBuild(task, request) }
        target.onBuildUpdate = { task, instruction in
            guard let self = current(), self.building?.task == task else { return }
            self.log("build \(task): more from the owner: \(instruction)")
            if self.useCloudBuilder && self.building?.running == true { self.builder?.say(instruction, refused: nil) }
            else { self.building?.request += "\n" + instruction }
        }
        target.onBuildCancel = { task in
            guard let self = current(), self.building?.task == task else { return }
            self.building?.cancelled = true
            if self.useCloudBuilder, self.builder?.activeTurn != nil { self.builder?.interrupt() }
            else {
                self.reapBuilder()
                self.buildEnded(false)
            }
        }
        target.onFailed = { [weak self, weak target] why in
            guard let self, let target, self.started, self.phone != nil, self.agent === target else { return }
            let wasReady = self.voiceReady
            self.voiceReady = false
            self.workerEnded()
            if wasReady {
                self.sendPhoneVoiceNotice("Voice stopped. Check Violet on your Mac.")
            }
            self.voiceStarting = false
            self.failHandsetTexts("The assistant stopped on your Mac. Try again after restarting it.")
            self.refreshVoiceInstructions()
            self.speechState = why
            self.log("\(label): \(why)")
            self.refreshLocalModels()
        }
        if let voice = target as? VoiceAgent {
            voice.onStateChange = { [weak self, weak voice] in
                guard let self, let voice, self.agent === voice else { return }
                self.refreshLocalModels()
            }
        } else if let bro = target as? BroAgent {
            bro.onStateChange = { [weak self, weak bro] in
                guard let self, let bro, self.agent === bro else { return }
                self.refreshLocalModels()
            }
        }
    }

    private var broBuildReceipt: URL { support.appendingPathComponent("bro-build-receipt.json") }

    private func startBro() {
        guard BroAgent.hasPairToken() else {
            reconcileBroAvailability()
            return
        }
        let bro = BroAgent(buildReceipt: broBuildReceipt)
        agent = bro
        broUnpaired = false
        host.modelChoices.refreshBro(.stale)
        wireBackend(bro, label: "Bro")
        bro.setTaskRoute(host.modelChoices.broPick)
        bro.onTaskModels = { [weak self] in self?.host.modelChoices.broReady(revision: $0) }
        bro.onRouteRejected = { [weak self] route, why in self?.host.modelChoices.broRefused(route, reason: why) }
        speechState = "Connecting to Bro (pixel-voice)…"
        voiceStarting = true
        if bro.start() {
            bro.phone(online: online)
            bro.setSpeakMacReplies(phoneSpeakMacReplies)
            voiceSession.restore(on: bro, online: online)
        }
        refreshLocalModels()
    }

    private func startVoice(login: CodexLogin?, antigravityLogin: AntigravityLogin? = nil, nanoPort: Int) {
        guard phone != nil, started, speechEnabled, backendKind != .bro, voiceModelsDownloaded, !downloadingVoiceModels else { return }
        agent.terminate()
        modelStartupDetail = "Loading voice models on this Mac…"
        voiceReady = false
        let voice = VoiceAgent()
        agent = voice
        workerSignedOut = false
        needsNewChatFor = nil
        acknowledgedModel = 0
        wireBackend(voice, label: "Violet")
        speechState = backendKind == .codex ? "Starting ChatGPT…" : (backendKind == .antigravity ? "Starting Google Antigravity…" : "Starting Violet (Local Inkling)…")
        voiceStarting = true
        let emulatorTools = host.hasEmulatorCapability || phone?.isEmulator == true || Emulator.shared.osWorkspaceURL != nil
        let accountBoundary = host.modelChoices.accountBoundary(for: backendKind == .antigravity ? .antigravity : .codex)
        if voice.start(repo: repo, support: host.support, workspace: workspace, profile: voiceProfile, name: agentName, voice: phone?.voice,
                       log: support.appendingPathComponent("voice.log"), login: login, antigravityLogin: antigravityLogin, assistant: backendKind, nanoPort: nanoPort,
                       emulatorTools: emulatorTools, accountSince: accountBoundary) {
            if backendKind == .codex { voice.setChatModel(host.modelChoices.route(.voiceWorker, provider: .codex)) }
            else if backendKind == .antigravity { voice.setChatModel(host.modelChoices.route(.voiceWorker, provider: .antigravity)) }
            voice.setConversation(voiceContext)
            voice.phone(online: online)
            voice.setSpeakMacReplies(phoneSpeakMacReplies)
            voiceSession.restore(on: voice, online: online)
        }
        refreshLocalModels()
    }

    /// A typed turn from the Mac window (silent on the phone unless the phone opted in). False when it may not go:
    /// the caller keeps the words.
    @discardableResult
    func userTurn(_ t: String) -> Bool {
        guard canCompose else { return false }
        guard modelDecision.canSend else { return false }
        host.modelChoices.clearNotice()
        agent.text(t, origin: .macText)
        return true
    }

    /// Give the agent a new name from the Mac window.
    func rename(_ name: String) {
        let n = String(name.trimmingCharacters(in: .whitespacesAndNewlines).prefix(24))
        guard !n.isEmpty else { return }
        agent.rename(n)
    }

    /// Clears transient active-chat state when starting or deleting the unified current chat.
    func clearActiveChatState() {
        modelNotice = nil
        handsetHeld = false
        // a worker on an older client, or signed in as someone else, cannot open this chat: the new one brings its own
        let replace = (backendKind == .codex || backendKind == .antigravity) && agent is VoiceAgent && (needsNewChatFor != nil || workerAccountChanged)
        needsNewChatFor = nil
        workerAccountChanged = false
        if replace, !handsetTypedPeer { restartForNewChat = true }
        if handsetTypedPeer {
            let scope = UUID().uuidString.replacingOccurrences(of: "-", with: "").lowercased()
            do {
                if try handsetTexts.reset(scope) {
                    handsetTextTimeout?.cancel()
                    activeHandsetText = nil
                    handsetTextReplyID = nil
                    link.send(["t": "new_conversation", "conversation_id": scope])
                    resetVoiceBackend(to: backendKind)
                    if backendKind == .bro { startBro() } else { startVoiceModels() }
                }
            } catch { log("Could not reset handset conversation: \(error.localizedDescription)") }
        }
        buildReceiptGeneration = UUID()
        installedTaskApps.removeAll()
        let wasActive = textTurnStatus != .idle
            || !replyText.isEmpty
            || !heard.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        heard = ""
        replyText = [:]
        pendingBuildLink = nil
        textTurnStatus = .idle
        typedChat.newChat()
        if restartForNewChat {
            restartForNewChat = false
            resetVoiceBackend(to: backendKind)
            startVoiceModels()
        }
        else if let voice = agent as? VoiceAgent { voice.setConversation([]) }
        else if backendKind == .bro {
            resetVoiceBackend(to: .bro)
            if started && speechEnabled { startBro() }
        }
        if wasActive {
            suppressInterruptedAssistantTurn = true
            agent.interrupt()
            DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) { [weak self] in
                self?.suppressInterruptedAssistantTurn = false
            }
        }
        writeStatus()
    }

    private var restartForNewChat = false
    /// the worker refused a turn because another account is signed in
    private var workerAccountChanged = false

    /// An event on the active backend's bus.
    private func bus(_ m: [String: Any]) {
        // the phone was told that its message failed: the reply's words stand in the chat here, but not there
        let abandoned = abandonedHandsetReplyIDs.contains("\(m["id"] ?? "")")
        switch m["kind"] as? String {
        case "conversation_history":
            guard !didRestoreConversation, let rows = m["lines"] as? [[String: Any]] else { return }
            didRestoreConversation = true
            let history = rows.compactMap { row -> Line? in
                guard let user = row["user"] as? Bool, let text = row["text"] as? String else { return nil }
                return Line(user: user, text: text, at: .distantPast)
            }
            lines.insert(contentsOf: history, at: 0)
        case "instruction_settings":
            guard let data = try? JSONSerialization.data(withJSONObject: m),
                  let snapshot = try? JSONDecoder().decode(VoiceInstructionSnapshot.self, from: data) else { return }
            voiceInstructions = snapshot
            voiceInstructionError = nil
        case "instruction_error":
            voiceInstructionError = m["message"] as? String
        case "ready":
            if backendKind != .bro || (agent as? BroAgent)?.hasActiveCall == false {
                modelPickerReplyInFlight = false
            }
            modelStartupDetail = nil
            voiceStarting = false
            voiceReady = true
            lastPhoneVoiceNotice = nil
            if backendKind != .bro { voiceModelsDownloaded = true }
            agent.setSpeakMacReplies(phoneSpeakMacReplies)
            (agent as? VoiceAgent)?.instructionSettings()
            if backendKind == .bro {
                let modelLabel = m["model"] as? String ?? "Bro"
                if let stateLabel = m["stateLabel"] as? String {
                    speechState = stateLabel
                } else {
                    speechState = "Bro is listening (\(modelLabel), ready in \(m["seconds"] ?? "?") s)"
                }
                log("Bro ready (\(modelLabel))")
            } else {
                speechState = "Violet is listening (ready in \(m["seconds"] ?? "?") s)"
                log("Violet voice server ready")
            }
            sayPending()
            drainHandsetTexts()
            ConversationLedger.of(self).continueQueue()
            refreshLocalModels()
        case "chat_model":
            acknowledgedModel = m["seq"] as? Int ?? acknowledgedModel
        case "model_route":
            guard let route = ModelRoute(json: m) else { break }
            answeringRoute = route
            if let to = m["rerouted"] as? String { modelNotice = ModelFailure.rerouteSentence(from: route.model, to: to) }
        case "model_notice":
            let text = m["text"] as? String ?? ""
            modelNotice = text.isEmpty ? nil : text
        case "refused":
            // Bro's server cannot take the model that was chosen, so nothing was asked of it
            let why = m["text"] as? String ?? ""
            modelPickerReplyInFlight = false
            modelNotice = modelDecision.notice(why)
            let unsent = m["unsent"] as? [String] ?? []
            for text in unsent { lines.removeLast { $0.user && $0.text == text } }
            ConversationLedger.of(self).putBack(unsent)
            textTurnStatus = .idle
            if let active = activeHandsetText { finishHandsetText(active, error: why) } else { sendPhoneVoiceNotice(why) }
        case "status":
            if m["state"] as? String == "loading", let detail = m["detail"] as? String {
                modelStartupDetail = detail
            }
            setActivity(m["state"] as? String ?? "listening")
            refreshLocalModels()
        case "text_status":
            switch m["state"] as? String {
            case "connecting": textTurnStatus = .connecting
            case "sending": textTurnStatus = .sending
            case "working": textTurnStatus = .working(m["detail"] as? String ?? "")
            case "interrupted":
                modelPickerReplyInFlight = false
                failHandsetTexts("The assistant connection ended before this reply finished. Send a new message to try again.")
                textTurnStatus = suppressInterruptedAssistantTurn ? .idle : .interrupted
            default:
                if m["state"] as? String == "idle" { modelPickerReplyInFlight = false }
                textTurnStatus = .idle
            }
        case "assistant_audio_start":
            let origin = m["origin"] as? String ?? TurnOrigin.phone.rawValue
            currentSpeechOrigin = origin
            if origin == TurnOrigin.macText.rawValue && !phoneSpeakMacReplies {
                break
            }
            setActivity("speaking", origin: origin)
        case "partial":
            heard = m["text"] as? String ?? ""
        case "user_turn":
            modelPickerReplyInFlight = true
            modelNotice = nil
            failureSaid = nil
            answeringRoute = modelDecision.route
            suppressInterruptedAssistantTurn = false
            let t = m["text"] as? String ?? ""
            heard = ""
            lines.append(Line(user: true, text: t))
            if let active = activeHandsetText, m["origin"] as? String == TurnOrigin.phoneText.rawValue {
                handsetTextReplyID = "\(m["id"] ?? "")"
                sendHandsetTranscript(user: true, text: t, final: true, messageID: active)
            } else {
                // Bro answers each message by itself; a worker's reply is cut off by the next one
                if backendKind != .bro, let active = activeHandsetText { finishHandsetText(active, error: "Reply interrupted. Please send again.") }
                sendHandsetTranscript(user: true, text: t, final: true)
            }
            log("user: \(t)")
            if requestAt == nil || activity == "listening" {
                requestAt = Date()
                request = t
                timing = ["request": t, "at": ISO8601DateFormatter().string(from: Date())]
            }
        case "assistant_partial":
            if abandoned { break }
            let t = m["text"] as? String ?? ""
            replyText["\(m["id"] ?? "")"] = t
            sendHandsetTranscript(user: false, text: t, final: false, messageID: handsetMessageID(for: m))
        case "assistant_turn":
            // Bro says by its text status when it is free; a worker is free now
            defer { if backendKind != .bro { ConversationLedger.of(self).continueQueue() } }
            modelPickerReplyInFlight = false
            answeringRoute = nil
            let beforeFailure = VoiceTurnFailure.words(m)
            let heardText = (beforeFailure ?? m["text"] as? String ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
            let full = (replyText.removeValue(forKey: "\(m["id"] ?? "")") ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
            let interrupted = m["interrupted"] as? Bool ?? false
            if interrupted && suppressInterruptedAssistantTurn && beforeFailure == nil {
                suppressInterruptedAssistantTurn = false
                break
            }
            suppressInterruptedAssistantTurn = false
            var t = Self.shownReply(heard: heardText, full: full)
            if beforeFailure != nil {
                t = [t, failureSaid ?? m["failure"] as? String ?? ""].filter { !$0.isEmpty }.joined(separator: "\n\n")
            }
            failureSaid = nil
            if !t.isEmpty {
                let link = pendingBuildLink
                pendingBuildLink = nil
                lines.append(Line(user: false, text: t, linkURL: link?.url, linkLabel: link?.label))
            }
            let messageID = handsetMessageID(for: m)
            // Bro did not run this one, and would not run the next; Violet was only busy for a moment
            if backendKind == .bro, m["retryable"] as? Bool == true { holdQueues() }
            // A final transcript is terminal on the phone. An unfinished
            // answer must have just one outcome, even if it streamed words.
            if let messageID, m["retryable"] as? Bool == true {
                finishHandsetText(messageID, error: t)
            } else if let messageID, let error = HandsetTextQueue.replyError(text: t, interrupted: interrupted) {
                finishHandsetText(messageID, error: error)
            } else if !abandoned {
                sendHandsetTranscript(user: false, text: t, final: true, messageID: messageID)
                if let messageID { finishHandsetText(messageID, reply: t) }
            }
            log("agent: \(t)\(interrupted ? " (interrupted; heard: \"\(heardText)\")" : "")")
        case "task":
            if let t = m["task"] as? [String: Any], let id = t["id"] as? Int {
                let status = t["status"] as? String ?? ""
                if tasks[id]?["status"] as? String != status {
                    log("task \(id) (\(t["kind"] ?? "")): \(status) \((t["result"] as? String ?? "").prefix(160))")
                }
                tasks[id] = installedTaskApps[id]?.applying(to: t) ?? t
            }
        case "assistant_name":
            let n = m["name"] as? String ?? agentName
            agentName = n
            updateProfile { $0.agentName = n }
            link.send(["t": "hello", "name": Host.current().localizedName ?? "Mac", "agent_name": n, "shield": true, "typed_status": true])
            log("the agent is now called \(n)")
        case "voice":
            updateProfile { $0.voice = m["voice"] as? String }
        case "barge", "speech_start", "turn_end", "warning":
            log("Voice \(m["kind"] ?? ""): \(m["stage"] ?? m["text"] ?? m["message"] ?? "") \(m["reason"] ?? "")")
        case "inkling_unavailable":
            modelPickerReplyInFlight = false
            failHandsetTexts("The local model is unavailable. Check Violet on your Mac.")
            inklingUnavailable()
        case "error":
            let failure = VoiceTurnFailure(bus: m)
            if voiceReady, let failure {
                log("Voice: \(failure.why.rawValue) (\(failure.route?.model ?? "no model"))")
                if failure.why == .accountChanged, !failure.phoneTask { workerAccountChanged = true }
                modelFailed(failure)
                refreshLocalModels()
                break
            }
            // a worker that cannot start names its reason only by the code
            let why = failure.flatMap { $0.why == .turnFailed ? nil : $0.sentence(for: $0.route ?? host.modelChoices.route(.voiceWorker)) }
                ?? m["message"] as? String
            modelPickerReplyInFlight = false
            failHandsetTexts(why ?? "The assistant could not finish this reply.")
            log("Voice: \(m["message"] ?? "")")
            if !voiceReady {
                voiceStarting = false
                speechState = "Violet could not start: \(why ?? "")"
            } else {
                sendPhoneVoiceNotice("Voice hit an error. Try again or check your Mac.")
            }
            refreshLocalModels()
        default:
            break
        }
    }

    // MARK: app builder

    private static let builderInstructions = """
    You build apps for the user's VioletOS phone, following AGENTS.md in this workspace. Requests come from the \
    voice agent the user is talking with. To install or update an app from GitHub (a repository with the violetos \
    topic), fetch it with get_github_app and follow "Apps from GitHub" in AGENTS.md—NEVER deploy a server or call \
    deploy_backend when installing from GitHub. Otherwise write or edit the app. Follow the owner's language choice \
    and keep an existing app's language and name on edits. For a new shared-data app, follow "Full-stack apps" in \
    AGENTS.md: deploy servers/NAME/worker.mjs with deploy_backend, then put the URL in the app (directly or via \
    backend_url.txt / @VIOLET_APP_BASE_URL@ / env!("VIOLET_APP_BASE_URL"); ./build automatically injects the saved \
    URL from backend_url.txt or servers/NAME/deployment.json). On client-only edits to an existing full-stack app, \
    do not call deploy_backend again. Build the app, install it with install_app, then reply with one short plain \
    sentence without raw URLs (links are shown in the companion app). Keep sources in the workspace. Violet handles \
    publication when the owner asks to share an app.
    """

    private static let builderTools: [[String: Any]] = [
        ["type": "function", "name": "install_app",
         "description": "Install a program built with ./build on the user's phone. Returns once it is installed and listed on the phone.",
         "inputSchema": ["type": "object", "properties": [
            "name": ["type": "string", "description": "The app's folder name"],
            "title": ["type": "string", "description": "The title shown on the phone"],
            "path": ["type": "string", "description": "The path ./build printed"]],
                         "required": ["name", "title", "path"]]],
        ["type": "function", "name": "deploy_backend",
         "description": "Publish servers/NAME/worker.mjs with the connected phone and save its URL/revision to servers/NAME/deployment.json. Only call when creating or changing worker.mjs—never when installing from GitHub or on client-only edits.",
         "inputSchema": ["type": "object", "properties": [
            "name": ["type": "string", "description": "The folder in servers/ (lowercase letters, digits, hyphens)"],
            "revision": ["type": "integer", "description": "Optional current revision when resolving a revision conflict"]],
                         "required": ["name"]]],
        ["type": "function", "name": "get_github_app",
         "description": "Download a public GitHub repository tagged with the violetos topic into this workspace's github/ folder. Returns the folder and its files.",
         "inputSchema": ["type": "object", "properties": [
            "repo": ["type": "string", "description": "OWNER/REPO"]],
                         "required": ["repo"]]],
    ]

    /// ChatGPT sign-in in the default browser, through the Codex app server (no Terminal). Asked again while one
    /// is open (its tab was lost), that one ends and a new one opens. A Mac already signed in connects at once.
    func signInToCodex() {
        if browserLogin != nil { cancelCodexSignIn() }
        guard codexSignIn == .required || !codexInstalled else { return }
        guard let binary = Codex.cloudBinary() else {
            reportCodexConnection("Codex is missing. Reinstall Violet Agent or install Codex CLI and try again.")
            return
        }
        codexInstalled = true
        let attempt = ChatGPTSignIn(login: CodexLogin(home: codexHome, binary: binary), openBrowser: ChatGPTBrowser.open)
        browserLogin = attempt
        codexSignIn = .inBrowser
        reportCodexConnection(ChatGPTSignIn.handoff)
        attempt.start { [weak self, weak attempt] outcome in
            guard let self, let attempt, self.browserLogin === attempt else { return }
            self.browserLogin = nil
            switch outcome {
            case .signedIn(let already):
                // the browser kept the focus: Violet comes forward with ChatGPT connected
                if !already { ChatGPTBrowser.comeBack() }
                self.finishCodexSignIn(error: nil)
            case .canceled:
                self.codexSignIn = .required
                self.reportCodexConnection("Sign-in canceled.")
            case .failed(let why):
                self.finishCodexSignIn(error: why)
            }
        }
    }

    /// Stops the ChatGPT sign-in open in the browser.
    func cancelCodexSignIn() {
        guard let attempt = browserLogin else { return }
        browserLogin = nil
        attempt.cancel()
        codexSignIn = .required
        reportCodexConnection("Sign-in canceled.")
    }

    private func reportCodexConnection(_ message: String) {
        codexConnectionMessage = message
        codexState = message
    }

    private func finishCodexSignIn(error: String?) {
        if let error {
            codexSignIn = .required
            reportCodexConnection(error)
            return
        }
        host.chatGPTDidSignIn(home: codexHome, source: self)
        if building != nil {
            refreshBuilderAfterBuild = true
            codexSignIn = .checking
            reportCodexConnection("You’re signed in. ChatGPT will be used for your next build.")
        } else {
            reportCodexConnection("Connecting ChatGPT…")
            startBuilder()
        }
    }

    func refreshSharedChatGPTLogin() {
        switch ChatGPTLoginRefresh.action(started: started, localOnly: forceLocalInkling,
            signingIn: browserLogin != nil, connected: codexSignIn == .signedIn && activeLogin != nil,
            building: building != nil) {
        case .skip: return
        case .afterBuild: refreshBuilderAfterBuild = true
        case .probe:
            // Replace the pre-login probe, preserving any active local conversation.
            startBuilder(preserveLocalVoice: backendKind == .local && (voiceReady || voiceStarting))
        }
    }

    private var nextBuilder: AppBuilderChoice {
        AppBuilderChoice.select(
            codexSignedIn: activeLogin != nil,
            antigravitySignedIn: activeAntigravityLogin != nil,
            defaultCloud: host.effectiveCloudProvider,
            preferLocal: forceLocalInkling || host.isLocalOnlyMode || AgentIsolation.defaults.bool(forKey: AppBuilderChoice.preferenceKey)
        )
    }

    private var useCloudBuilder: Bool {
        guard let choice = building?.choice, choice == builderProvider, builder?.thread != nil else { return false }
        return (choice == .codex && activeLogin != nil) || (choice == .antigravity && activeAntigravityLogin != nil)
    }

    private func reapBuilder() {
        idleBuilder?.cancel()
        idleBuilder = nil
        builder?.stop()
        localBuilder?.stop()
        builderServer?.stop()
        builderServer = nil
        builder = nil
        builderProvider = nil
        localBuilder = nil
        builderArch = nil
        localCompletion = nil
        localInstallPending = false
        refreshLocalModels()
    }

    func stopBuilder() {
        accountCheck?.stop()
        accountCheck = nil
        if let current = building {
            building = nil
            if let mission = current.mission {
                missionBook.interrupt(mission)
                missionChanged(mission)
            }
            host.buildServices.builds.finish(current.id)
        }
        reapBuilder()
        nanoServer?.stop()
        nanoServer = nil
        refreshLocalModels()
    }

    /// Check the shared account with a short-lived connection. Only an actual
    /// phone build opens a builder thread and its private workspace.
    private func startBuilder(preserveLocalVoice: Bool = false) {
        accountCheck?.stop()
        accountCheck = nil
        reapBuilder()
        if !forceLocalInkling, let agyBinary = Antigravity.cloudBinary() {
            if host.antigravitySignIn == .signedIn { syncAntigravity(status: .signedIn, login: AntigravityLogin(binary: agyBinary)) }
            else { host.checkAntigravityAccount() }
        } else {
            syncAntigravity(status: .required, login: nil)
        }
        guard !forceLocalInkling, let binary = Codex.cloudBinary() else {
            codexSignIn = .required
            activeLogin = nil
            appCodex = nil
            if !preserveLocalVoice || backendKind != .local { startLocalInklingStack() }
            return
        }
        codexInstalled = true
        codexSignIn = .checking
        codexState = "Checking ChatGPT sign-in…"
        let login = CodexLogin(home: codexHome, binary: binary)
        let probe = Codex("account", workspace: support, instructions: "", tools: [])
        accountCheck = probe
        do { try login.prepare() } catch {
            codexSignIn = .required
            accountCheck = nil
            activeLogin = nil
            appCodex = nil
            if !preserveLocalVoice || backendKind != .local { startLocalInklingStack() }
            return
        }
        probe.start(login: login, accountOnly: true, account: { [weak self, weak probe] signedIn in
            guard let self, let probe, self.accountCheck === probe else { return }
            self.codexSignIn = signedIn ? .signedIn : .required
            self.activeLogin = signedIn ? login : nil
        }, ready: { [weak self, weak probe] error in
            guard let self, let probe, self.accountCheck === probe else { return }
            self.accountCheck = nil
            probe.stop()
            if error == nil, let login = self.activeLogin, self.codexSignIn == .signedIn {
                self.codexState = "ChatGPT connected"
                // a chat that was going on when the account changed is not restarted: it ends with a new chat
                let running = self.backendKind == .codex && self.voiceReady
                self.host.chatGPTConnected(ChatGPTAccount(email: probe.accountEmail, workspace: probe.accountWorkspace), client: probe.clientVersion)
                if self.host.modelChoices.accountChanged { self.workerAccountChanged = running }
                let keepWorker = running && (self.host.modelChoices.accountChanged || !self.workerSignedOut)
                self.appCodex = login
                self.syncPreferredAppBackend()
                self.dismissCodexBuildOffer()
                if self.codexConnectionMessage != nil { self.reportCodexConnection("ChatGPT connected.") }
                if self.speechEnabled && self.backendKind == .codex { if !keepWorker { self.startChatGPTVoice(login: login) } }
                else if !preserveLocalVoice && self.speechEnabled && self.backendKind == .local { self.startLocalInklingStack() }
            } else {
                self.activeLogin = nil
                self.appCodex = nil
                self.codexSignIn = .required
                if !preserveLocalVoice || self.backendKind != .local { self.startLocalInklingStack() }
            }
            self.sendChatModels()
            self.runQueuedMission()
        })
    }

    private func launchBuilder(codexLogin: CodexLogin? = nil, antigravityLogin: AntigravityLogin? = nil, architecture: String, ready: @escaping (String?) -> Void) {
        let config = UnifiedBuilderPolicy.configuration(
            hasEmulatorCapability: host.hasEmulatorCapability || Emulator.shared.on,
            isEmulatorTarget: phone?.isEmulator == true,
            effectiveLocalRepo: host.effectiveLocalRepo?.path,
            osWorkspaceURL: Emulator.shared.osWorkspaceURL?.path,
            hasPairedPhysicalPhone: host.physicalPhone != nil,
            baseInstructions: Self.builderInstructions
        )
        let tools = config.attachEmulatorTools
            ? (Self.builderTools + CapabilityCatalog.codexTools(for: config.audience))
            : Self.builderTools
        let builder: any CloudAgentSession
        let providerChoice: AppBuilderChoice
        let startSession: (@escaping (String?) -> Void) -> Void
        if let agyLogin = antigravityLogin {
            let agy = Antigravity("builder", workspace: workspace, instructions: config.instructions, tools: tools, sandbox: "workspace-write", effort: "high")
            builder = agy
            providerChoice = .antigravity
            startSession = { agy.start(login: agyLogin, account: { _ in }, ready: $0) }
        } else if let login = codexLogin {
            let codex = Codex("builder", workspace: workspace, instructions: config.instructions, tools: tools)
            builder = codex
            providerChoice = .codex
            startSession = { codex.start(login: login, account: { _ in }, ready: $0) }
        } else {
            return ready("No cloud builder login is available.")
        }
        builder.architecture = architecture
        var denied = [support.deletingLastPathComponent(), codexHome]
        if host.hasLocalCheckout {
            denied.append(repo.appendingPathComponent("build/agent-workspace"))
        }
        builder.deniedDirectories = denied
        let osRootURL: URL? = config.canModifyOS ? (host.effectiveLocalRepo ?? Emulator.shared.osWorkspaceURL) : nil
        if let osRootURL {
            builder.additionalWriteRoots = [osRootURL]
        }
        builder.onStop = { [weak self, weak builder] in
            guard let self, let builder, self.builder === builder else { return }
            self.builder = nil
            self.builderProvider = nil
            if self.building?.running == true { self.buildEnded(false) }
        }
        self.builder = builder
        self.builderProvider = providerChoice
        builder.onLog = { [weak self] s in self?.log(s) }
        builder.onMessage = { [weak self, weak builder] _, text in
            guard let self, let builder, self.builder === builder else { return }
            self.builderReply = text
        }
        builder.onProgress = { [weak self, weak builder] p in
            guard let self, let builder, self.builder === builder, let b = self.building else { return }
            self.log("builder: \(p)")
            if let m = b.mission {
                var steps = self.missionSteps[m] ?? []
                if steps.last != p { steps.append(p) }
                self.missionSteps[m] = Array(steps.suffix(40))
            } else { self.agent.buildProgress(b.task, p) }
        }
        builder.onTool = { [weak self, weak builder] tool, args, done in
            guard let self, let builder, self.builder === builder, self.building?.running == true else {
                return done(["success": false, "contentItems": [["type": "inputText", "text": "The build ended."]]])
            }
            if tool == "get_github_app" {
                let repo = args["repo"] as? String ?? ""
                if let b = self.building { self.agent.buildProgress(b.task, "Fetching \(repo) from GitHub.") }
                let workspace = self.workspace
                Task { @MainActor in
                    let (ok, text) = await GitHubApps.fetch(repo, workspace: workspace, sourceHelper:
                        self.repo.appendingPathComponent("companion/mac/scripts/github_source.py"))
                    self.log("github \(repo): \(ok ? "fetched" : text)")
                    done(["success": ok, "contentItems": [["type": "inputText", "text": text]]])
                }
                return
            }
            if tool == "deploy_backend" {
                let name = args["name"] as? String ?? ""
                let explicitRevision = (args["revision"] as? NSNumber)?.intValue
                let current = self.building?.id
                if let b = self.building { self.agent.buildProgress(b.task, "Deploying the \(name) backend on Chariot.") }
                Task { @MainActor in
                    let (ok, text, url, rev) = await ChariotApps.deploy(name, workspace: self.workspace, publisher: self.publisher, revision: explicitRevision)
                    if let current, self.building?.id == current, let task = self.building?.task {
                        self.building?.backend = (ok, text, url, rev)
                        let progress = ok ? "Deployed backend revision \(rev ?? 0) for \(name)." : text
                        self.agent.buildProgress(task, progress)
                    }
                    if ok { self.refreshAppBackends() }
                    self.log("deploy_backend \(name): \(text)")
                    done(["success": ok, "contentItems": [["type": "inputText", "text": text]]])
                }
                return
            }
            if tool == "install_app" {
                if let mission = self.building?.mission {
                    return self.stageMissionArtifact(mission, args) { ok, text in
                        done(["success": ok, "contentItems": [["type": "inputText", "text": text]]])
                    }
                }
                if let b = self.building { self.agent.buildProgress(b.task, "Installing \(args["title"] ?? "the app") on the phone.") }
                let task = self.building?.task
                let title = (args["title"] as? String) ?? (args["name"] as? String)
                self.install(args, fromBuilder: true) { ok, text in
                    if let task, self.building?.task == task { self.building?.install = (ok, text, title) }
                    if ok { self.refreshAppBackends() }
                    done(["success": ok, "contentItems": [["type": "inputText", "text": text]]])
                }
                return
            }
            if let spec = CapabilityCatalog.spec(forToolName: tool) {
                guard config.attachEmulatorTools, spec.audiences.contains(config.audience) else {
                    return done(CapabilityError.forbidden("Tool '\(tool)' is not available for this builder target.").aiToolPayload())
                }
                var normalizedArgs = args
                if spec.id == .screenshot {
                    let rawOut = (normalizedArgs["outputPath"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
                    if rawOut.isEmpty {
                        // Red-Team #7: keep screenshots inside `<workspace>/screenshots/<id>.png` so sandboxed builders can read them.
                        normalizedArgs["outputPath"] = self.workspace
                            .appendingPathComponent("screenshots/\(UUID().uuidString.prefix(8)).png").path
                    }
                    normalizedArgs["format"] = "json"
                }
                let context = CapabilityExecutionContext(
                    caller: config.audience,
                    supportDirectory: Emulator.shared.supportDirectory,
                    activeWorkspace: self.workspace,
                    localRepo: osRootURL ?? self.host.writableOSRepo,
                    activePhoneKey: self.phone?.key,
                    isEmulatorTarget: true
                )
                Task {
                    let result = await Emulator.shared.coordinator.executeCodexTool(
                        name: tool,
                        arguments: normalizedArgs,
                        context: context
                    )
                    await MainActor.run {
                        done(result)
                    }
                }
                return
            }
            return done(["success": false, "contentItems": [["type": "inputText", "text": "Unknown tool \(tool)"]]])
        }
        builder.onTurnEnd = { [weak self, weak builder] ok in
            guard let self, let builder, self.builder === builder else { return }
            self.buildEnded(ok)
        }
        if let osRootURL,
           osRootURL.standardizedFileURL == Emulator.shared.osWorkspaceURL?.standardizedFileURL {
            DispatchQueue.global(qos: .userInitiated).async { [weak self, weak builder] in
                _ = try? HermeticToolchain.shared.osWorkspace.ensureSeeded()
                if !FileManager.default.fileExists(atPath: osRootURL.path) {
                    try? FileManager.default.createDirectory(at: osRootURL, withIntermediateDirectories: true)
                }
                DispatchQueue.main.async {
                    guard let self, let builder, self.builder === builder else { return }
                    startSession(ready)
                }
            }
        } else {
            startSession(ready)
        }
    }

    /// The model phone apps ask (AppModel.swift): the builder's, as it becomes ready.
    private func setAppBackend(_ backend: AppModelService.Backend?, label: String) {
        guard let key = phone?.key else { return }
        host.configureAppModel(backend, for: key, label: label, login: appCodex)
    }

    func appModelChanged(label: String? = nil) {
        if let label { appModelState = label.isEmpty ? "No model for apps" : "Apps ask \(label)" }
        if online { link.send(["t": "llm_available", "enabled": appModelAvailable]) }
        refreshLocalModels()
    }

    /// ChatGPT owns every turn when selected. Local speech models provide audio only.
    private func startChatGPTVoice(login: CodexLogin) {
        guard backendKind == .codex, activeLogin != nil, !forceLocalInkling else { return }
        startVoice(login: login, nanoPort: nanoServer?.port ?? 8080)
    }

    private func startInklingServer(onReady: @escaping (NanoServer, Bool) -> Void) {
        if speechEnabled && backendKind == .local && waitForLocalSetupIfNeeded() { return }
        if speechEnabled && backendKind == .local {
            agent.terminate()
            agent = VoiceAgent()
            inklingStartupError = nil
            voiceReady = false
            voiceStarting = voiceModelsDownloaded && !downloadingVoiceModels
            speechState = "Starting Inkling 2 Mini…"
            modelStartupDetail = speechState
        }
        if let existing = nanoServer, existing.ready {
            onReady(existing, true)
            return
        }
        let server: NanoServer
        if let existing = nanoServer, existing.starting {
            server = existing
        } else {
            nanoServer?.stop()
            server = NanoServer()
            nanoServer = server
        }
        server.onLog = { [weak self] line in self?.log(line) }
        server.onStateChange = { [weak self, weak server] in
            guard let self, let server, self.nanoServer === server else { return }
            self.refreshLocalModels()
        }
        server.onReady = { [weak self, weak server] ready in
            guard let self, let server, self.nanoServer === server else { return }
            if !ready { self.inklingUnavailable() }
            self.refreshLocalModels()
            onReady(server, ready)
        }
        if !server.starting { server.start(repo: repo, support: host.support) }
        refreshLocalModels()
    }

    private func inklingUnavailable() {
        guard speechEnabled, backendKind == .local else { return }
        if localSetupHint != nil {
            _ = waitForLocalSetupIfNeeded()
            return
        }
        let message = "Inkling 2 Mini is unavailable. Start the local model server, then retry."
        agent.terminate()
        agent = VoiceAgent()
        nanoServer?.stop()
        voiceReady = false
        voiceStarting = false
        modelStartupDetail = nil
        inklingStartupError = message
        speechState = message
        setActivity("idle")
        log(message)
        sendPhoneVoiceNotice("Inkling 2 Mini is unavailable. Check Violet on your Mac.")
        refreshLocalModels()
    }

    /// Missing downloads are setup progress, never a failed server start.
    private func waitForLocalSetupIfNeeded() -> Bool {
        guard !voiceReady else { return false }
        guard !LocalModelStartup.canStart(snapshot: modelInstallSnapshot,
            speechInstalled: voiceModelsDownloaded, inklingInstalled: inklingAssetsInstalled) else { return false }
        let message = localSetupHint ?? (voiceModelsDownloaded
            ? "Install Inkling 2 Mini in Settings → Models to start local chat."
            : "Install the local voice models in Settings → Models to start local chat.")
        inklingStartupError = nil
        voiceStarting = false
        modelStartupDetail = message
        speechState = message
        if codexSignIn != .signedIn { codexState = message }
        refreshLocalModels()
        return true
    }

    /// Violet always uses local speech and Inkling first. A connected account enables delegation.
    private func startLocalInklingStack() {
        guard backendKind == .local else {
            if backendKind == .codex || backendKind == .antigravity {
                agent.terminate()
                agent = VoiceAgent()
                voiceReady = false
                voiceStarting = false
                speechState = backendKind == .antigravity ? "Sign in to Google Antigravity on your Mac." : "Sign in to ChatGPT on your Mac."
            }
            return
        }
        if codexSignIn != .signedIn {
            codexState = "Starting Local Inkling 2 Mini server…"
        }
        startInklingServer { [weak self] server, ready in
            guard let self, self.backendKind == .local else { return }
            guard ready else {
                self.codexState = "Local Inkling server unavailable on port \(server.port)"
                self.setAppBackend(nil, label: "")
                self.runQueuedMission()
                return
            }
            let login = self.forceLocalInkling ? nil : self.activeLogin
            if login == nil {
                self.setAppBackend(.chat(port: server.port), label: "Inkling 2 Mini (local)")
                self.codexState = "Local Inkling 2 Mini ready (port \(server.port))"
            }
            self.startVoice(login: login, nanoPort: server.port)
            self.runQueuedMission()
        }
    }

    private func launchLocalBuilder(port: Int, architecture: String, ready: @escaping (String?) -> Void) {
        let worker = LocalInklingBuilder(repo: repo, workspace: workspace, codexHome: codexHome, port: port, architecture: architecture)
        localBuilder = worker
        worker.onLog = { [weak self] line in self?.log(line) }
        worker.onStateChange = { [weak self, weak worker] in
            guard let self, let worker, self.localBuilder === worker else { return }
            self.refreshLocalModels()
        }
        worker.onProgress = { [weak self, weak worker] detail in
            guard let self, let worker, self.localBuilder === worker, let task = self.building?.task else { return }
            self.agent.buildProgress(task, detail)
        }
        worker.onInstall = { [weak self, weak worker] name, title, path in
            guard let self, let worker, self.localBuilder === worker, let build = self.building else { return }
            let id = build.id
            if let mission = self.building?.mission {
                self.stageMissionArtifact(mission, ["name": name, "title": title, "path": path]) { _, _ in }
                return
            }
            self.localInstallPending = true
            let receiptGeneration = self.buildReceiptGeneration
            let taskID = build.task
            let taskSnapshot = self.tasks[taskID] ?? [:]
            self.install(["name": name, "title": title, "path": path], fromBuilder: true) { ok, text in
                guard self.building?.id == id else { return }
                self.building?.install = (ok, text, title)
                self.localInstallPending = false
                if ok, receiptGeneration == self.buildReceiptGeneration {
                    let receipt = InstalledAppReceipt(name: name, title: title, artifactPath: path, task: taskSnapshot)
                    self.installedTaskApps[taskID] = receipt
                    if let task = self.tasks[taskID] { self.tasks[taskID] = receipt.applying(to: task) }
                    self.refreshAppBackends()
                }
                self.finishLocalBuild()
            }
        }
        worker.onDone = { [weak self, weak worker] ok, summary in
            guard let self, let worker, self.localBuilder === worker else { return }
            self.localCompletion = (ok, summary)
            self.finishLocalBuild()
        }
        worker.onStop = { [weak self, weak worker] in
            guard let self, let worker, self.localBuilder === worker else { return }
            self.localBuilder = nil
            if self.building?.running == true { self.buildEnded(false) }
        }
        worker.start(ready)
    }

    private func finishLocalBuild() {
        guard let result = localCompletion, !localInstallPending else { return }
        localCompletion = nil
        builderReply = result.summary
        buildEnded(result.ok, expectsInstall: result.ok)
    }

    private func restoreMissionBuilds() {
        do {
            let saved = try missionStore.load()
            if saved.damaged { try missionStore.setAside() }
            missionsRead(saved.jobs, damaged: saved.damaged)
        } catch {
            if !missionStoreUnreadable { log("mission builds: \(error.localizedDescription)") }
            // Damaged: reading it again gives the same. Not opened (a lock, the disk): `tick` tries again.
            if error is DecodingError, (try? missionStore.setAside()) != nil {
                missionsRead([], damaged: true)
                return
            }
            missionStoreUnreadable = true
            missionBuildError = "Violet Agent couldn’t read the saved builds."
        }
    }

    private func missionsRead(_ saved: [MissionBuild], damaged: Bool) {
        let late = missionStoreUnreadable
        missionStoreUnreadable = false
        if late { missionBuildError = nil }
        if damaged {
            log("mission builds: some could not be read; the file was kept")
            missionBuildError = "Some earlier builds couldn’t be read. Build them again if you need them."
        }
        guard late || damaged || !saved.isEmpty else { return }
        missionBook.recover(saved)
        if retireWhenRead { missionBook.retire() }
        retireWhenRead = false
        saveMissions()
        if late {
            tellPhoneBuilds()
            runQueuedMission()
            deliverReadyMission()
        }
    }

    /// What happened is in memory already, whatever the disk says. A failed save is tried again (`tick`).
    @discardableResult
    private func saveMissions() -> Bool {
        // The history that could not be read stays on disk until it can be opened again.
        guard !missionStoreUnreadable else { return false }
        do {
            try missionStore.save(missionBuilds)
            if missionsUnsaved { missionBuildError = nil }
            missionsUnsaved = false
            return true
        } catch {
            if !missionsUnsaved { log("mission builds: \(error.localizedDescription)") }
            missionsUnsaved = true
            missionBuildError = "Violet Agent couldn’t save the build. Check space on this Mac."
            return false
        }
    }

    private func updateMission(_ number: UInt64, _ change: (inout MissionBuild) -> Void) {
        guard missionBook.change(number, change) else { return }
        missionChanged(number)
    }

    private func missionChanged(_ number: UInt64) {
        saveMissions()
        tellPhoneBuilds(changed: number)
    }

    /// Tell the phone where its builds are. Nothing is said before its hello: what it understands is in there, and
    /// the hello is answered with everything.
    private func tellPhoneBuilds(changed: UInt64? = nil) {
        guard online, phoneHello else { return }
        guard phoneTakesBuilds, !missionStoreUnreadable else {
            missionBook.messages(after: changed).forEach {
                var message = $0
                // Not the whole list: the phone keeps what it knows of the others.
                if phoneTakesBuilds { message["partial"] = true }
                link.send(message)
            }
            return
        }
        sendBuilds(missionSync.next(at: Date()))
    }

    private func sendBuilds(_ sequence: Int) {
        link.send(["t": "builds", "sequence": sequence, "builds": missionBook.snapshot()])
    }

    /// Returns what to say to the person who asked.
    @discardableResult
    private func submitMission(_ mission: AppMission, canRepeat: Bool = true) -> String {
        let submission = missionBook.submit(mission, canRepeat: canRepeat)
        switch submission {
        case .running, .finished:
            tellPhoneBuilds(changed: mission.number)
            return submission == .running ? "Violet Agent already has this mission. Its progress appears here."
                : "Violet Agent already finished this mission."
        case .new, .again:
            missionSteps[mission.number] = nil
            // Always persist the user's intent before starting a worker.
            guard saveMissions() else {
                missionBook.refuse(mission.number, missionStoreUnreadable
                    ? "Violet Agent couldn’t read its saved builds, so it didn’t start this one."
                    : "Violet Agent couldn’t save this build. Check space on this Mac, then try again.")
                tellPhoneBuilds(changed: mission.number)
                return "Your mission could not start. Check Violet Agent on your Mac."
            }
            tellPhoneBuilds(changed: mission.number)
            runQueuedMission()
            return "Your mission was submitted. Its progress will appear here."
        }
    }

    /// The same phone was paired again (HostModel): builds from before it do not start or install by themselves.
    func retireMissionsForNewPairing() {
        retireWhenRead = missionStoreUnreadable
        guard missionBuilds.contains(where: \.live) else { return }
        missionDelivery = nil
        missionReceipts = [:]
        let running = building?.mission
        missionBook.retire()
        saveMissions()
        if running != nil { buildEnded(false) }
        tellPhoneBuilds()
    }

    /// An app asked for on the Mac (in the chat, or a mission taken on there), built and delivered to this phone the
    /// way a mission from the phone's Missions app is: the Codex builder writes and checks it in the phone's app
    /// workspace, and Violet Agent installs it. Needs this phone paired and ChatGPT signed in.
    @discardableResult func buildApp(title: String, brief: String) -> Bool {
        let number = UInt64(Date().timeIntervalSince1970 * 1000) % 1_000_000_000_000
        let text = "VioletOS Mission #\(number): \(title)\nCategory: Apps | Tier: Mac\nIssue: https://github.com/Immortal-Protocols/VioletOS\n\(brief)"
        guard let mission = AppMission(brief: text) else { return false }
        if !started { start() }
        submitMission(mission)
        return true
    }

    /// Installs a Python app written and checked on this Mac (MacChat): reuses `builtBinary` if already built,
    /// syncs into this phone's workspace inside `buildServices.builds`, and deploys via `AppBuildDeployPipeline`.
    func installMacApp(
        name: String,
        title: String,
        from folder: URL,
        builtBinary: URL? = nil,
        _ done: @escaping (Bool, String) -> Void
    ) {
        Task { @MainActor [weak self] in
            guard let self else { return }
            let binaryURL: URL
            if let builtBinary, FileManager.default.fileExists(atPath: builtBinary.path) {
                binaryURL = builtBinary
            } else {
                let jobID = UUID()
                let built: MacAppBuild.Result = await withCheckedContinuation { cont in
                    self.host.buildServices.builds.submit(jobID) { [weak self] in
                        Task { @MainActor [weak self] in
                            defer { self?.host.buildServices.builds.finish(jobID) }
                            let res = await MacAppBuild.run(name, in: folder, phoneKey: self?.phone?.key, workspace: folder)
                            cont.resume(returning: res)
                        }
                    }
                }
                guard built.ok, let path = built.path else {
                    return done(false, built.error)
                }
                binaryURL = URL(fileURLWithPath: path)
            }

            let synced: AppBuildDeployPipeline.SyncedWorkspaceArtifact
            do {
                if folder.standardizedFileURL != self.workspace.standardizedFileURL {
                    let syncJobID = UUID()
                    synced = try await withCheckedThrowingContinuation { cont in
                        self.host.buildServices.builds.submit(syncJobID) { [weak self] in
                            Task { @MainActor [weak self] in
                                defer { self?.host.buildServices.builds.finish(syncJobID) }
                                guard let self else {
                                    return cont.resume(throwing: CapabilityError.unavailable("Phone model closed."))
                                }
                                do {
                                    let res = try await AppBuildDeployPipeline.syncBuiltAppToWorkspace(
                                        name: name,
                                        from: folder,
                                        to: self.workspace,
                                        builtBinaryURL: binaryURL
                                    )
                                    cont.resume(returning: res)
                                } catch {
                                    cont.resume(throwing: error)
                                }
                            }
                        }
                    }
                } else {
                    synced = try await AppBuildDeployPipeline.syncBuiltAppToWorkspace(
                        name: name,
                        from: folder,
                        to: self.workspace,
                        builtBinaryURL: binaryURL
                    )
                }
            } catch {
                return done(false, "The app couldn’t be put in the phone’s workspace: \(error.localizedDescription)")
            }

            guard let data = try? Data(contentsOf: synced.binaryURL), !data.isEmpty else {
                return done(false, "Built app file is missing at \(synced.binaryURL.path).")
            }

            AppBuildDeployPipeline.deploy(
                AppBuildDeployPipeline.DeployRequest(
                    name: name,
                    title: title,
                    binaryData: data,
                    binaryURL: synced.binaryURL,
                    sourceDirectory: synced.sourceDir,
                    launch: true,
                    fromBuilder: true
                ),
                on: self
            ) { [weak self] ok, text in
                if ok {
                    self?.refreshAppBackends()
                }
                done(ok, text)
            }
        }
    }

    /// Explicitly install an already-built app file (e.g. built and tested in the emulator) onto this phone.
    /// Used only when the user explicitly chooses "Send to Violet".
    func installBuiltFile(name: String, title: String, fileURL: URL, _ done: @escaping (Bool, String) -> Void) {
        Task { @MainActor in
            let isEmulator = phone?.isEmulator == true
            if !isEmulator {
                guard online else {
                    done(false, "\(phone?.displayName ?? "Violet phone") is offline.")
                    return
                }
            }
            let staged: (url: URL, data: Data, isPython: Bool)
            do {
                staged = try await AppBuildDeployPipeline.stageStandaloneBinary(
                    name: name,
                    fileURL: fileURL,
                    into: workspace,
                    expectedArch: phoneArch,
                    isEmulator: isEmulator
                )
            } catch {
                done(false, error.localizedDescription)
                return
            }

            AppBuildDeployPipeline.deploy(
                AppBuildDeployPipeline.DeployRequest(
                    name: name,
                    title: title,
                    binaryData: staged.data,
                    binaryURL: staged.url,
                    sourceDirectory: nil,
                    launch: true,
                    fromBuilder: false
                ),
                on: self
            ) { ok, text in
                if ok {
                    self.refreshPhoneApps()
                }
                done(ok, text)
            }
        }
    }

    /// Ensures Python and the Violet glyph atlas are installed on the emulator before `VBDL1` Python installs (Red-Team #18).
    @MainActor func ensureEmulatorPythonAndFont() async throws {
        if !online {
            // If emulator is booting, wait briefly for LocalCompanion PhoneLink before failing.
            let deadline = Date().addingTimeInterval(8.0)
            while !online && Emulator.shared.on && Date() < deadline {
                try await Task.sleep(for: .milliseconds(200))
            }
        }
        guard online, let peer = phone?.key else {
            throw CapabilityError.unavailable("Emulator PhoneLink is not online yet; wait for boot to finish before installing Python apps.")
        }

        if phonePython == nil {
            let probed: Bool? = await withCheckedContinuation { cont in
                var finished = false
                let finish: (Bool?) -> Void = { val in
                    guard !finished else { return }
                    finished = true
                    cont.resume(returning: val)
                }
                appLists.append { o in
                    if let https = o["python_https"] as? Bool { self.phonePythonHTTPS = https }
                    finish(o["python"] as? Bool)
                }
                link.send(["t": "apps"])
                DispatchQueue.main.asyncAfter(deadline: .now() + 10) {
                    finish(nil)
                }
            }
            if phonePython == nil {
                phonePython = probed ?? false
            }
        }

        if !pythonAfterRestart && (phonePython != true || (!phoneChecksPython && !pythonCurrent())) {
            let pyResult: (Bool, String) = await withCheckedContinuation { cont in
                installPython { ok, err in
                    cont.resume(returning: (ok, err))
                }
            }
            guard pyResult.0 else {
                throw CapabilityError.unavailable("Python could not be installed on the emulator: \(pyResult.1)")
            }
        }

        _ = peer
        try await ensureFontCoalesced(throwOnUnavailable: true)
    }

    @MainActor func syncEmulatorInstalledApp(
        name: String,
        title: String,
        workspace: URL?,
        artifactURL: URL?,
        bytes: Int
    ) {
        recordInstalledPhoneApp(name: name, title: title, bytes: bytes)
        if let key = phone?.key {
            recordFirstApp(on: key)
        }
        refreshAppBackends()
        if online {
            refreshPhoneApps()
        }
        _ = workspace
        _ = artifactURL
    }

    @MainActor func ensureFontIfPossible() async throws {
        try? await ensureFontCoalesced(throwOnUnavailable: false)
    }

    /// The text atlas Python apps draw with, coalesced per peer via `fontWaiters` (Red-Team #18).
    @MainActor private func ensureFontCoalesced(throwOnUnavailable: Bool) async throws {
        guard let peer = phone?.key, online else {
            if throwOnUnavailable {
                throw CapabilityError.unavailable("Phone is offline; cannot install Violet text atlas.")
            }
            return
        }
        let file = support.appendingPathComponent("font-sent.json")
        let sent = (try? Data(contentsOf: file)).flatMap { try? JSONSerialization.jsonObject(with: $0) as? [String: String] } ?? [:]
        let primaryRepo = self.repo
        let fallbackRepo = host.effectiveLocalRepo
        guard let data = await Task.detached(operation: {
            FontPackage.make(in: primaryRepo) ?? fallbackRepo.flatMap { FontPackage.make(in: $0) }
        }).value else {
            log("text atlas: none on this Mac (build/violet-font.bin); Python apps draw no text where the phone lacks one")
            return
        }
        let digest = sha256(data).hex
        guard sent[peer] != digest else { return }

        let result: (Bool, String) = await withCheckedContinuation { cont in
            fontWaiters[peer, default: []].append { ok, err in
                cont.resume(returning: (ok, err))
            }
            guard fontWaiters[peer]?.count == 1 else { return }
            log("text atlas: installing it on the phone (\(data.count) bytes)")
            send(name: "violetfont", title: "Violet text", data: data, timeout: 120) { [weak self] ok, error in
                guard let self else { return }
                self.log("text atlas: \(ok ? "installed\(error == "after-restart" ? " (after a restart)" : "")" : "failed \(error)")")
                if ok {
                    var updated = (try? Data(contentsOf: file)).flatMap { try? JSONSerialization.jsonObject(with: $0) as? [String: String] } ?? [:]
                    updated[peer] = digest
                    if let json = try? JSONSerialization.data(withJSONObject: updated) {
                        try? json.write(to: file, options: .atomic)
                    }
                }
                let waiters = self.fontWaiters.removeValue(forKey: peer) ?? []
                for waiter in waiters {
                    if self.phone?.key == peer { waiter(ok, error) } else { waiter(false, "phone changed") }
                }
            }
        }
        if !result.0 && throwOnUnavailable {
            throw CapabilityError.internalError("Failed to install Violet text font: \(result.1)")
        }
    }

    /// Opens an app on the paired phone (the phone's agent launches it, as when you tap its tile).
    func openOnPhone(_ name: String) {
        guard phone != nil, online else { return }
        log("opening \(name) on the phone")
        link.send(["t": "open", "name": name])
    }

    /// whether a build asked for here can run now: the phone paired and the builder signed in
    var canBuildApps: Bool { phone != nil && codexSignIn == .signedIn }

    func retryMission(_ number: UInt64) {
        guard !missionStoreUnreadable, missionBook.retry(number) else { return }
        missionSteps[number] = nil
        missionChanged(number)
        if !started { start() }
        runQueuedMission()
        deliverReadyMission()
    }

    /// Stop this build only: the next one waiting starts, and other phones' builds go on.
    func stopMission(_ number: UInt64) {
        guard missionBook.stop(number) else { return }
        missionChanged(number)
        if building?.mission == number { buildEnded(false) }
    }

    private func runQueuedMission() {
        guard started, phone != nil, building == nil, accountCheck == nil,
              activeLogin != nil || !codexState.hasPrefix("Starting Local Inkling"),
              let job = missionBuilds.first(where: { $0.stage == .queued }) else { return }
        let instructions = """
        Build and test this app in the current phone's app workspace. Use the install_app handoff once the verified artifact is ready. Violet Agent takes care of delivery to the paired phone. Keep the source local.

        \(job.brief)
        """
        startBuild(-1, instructions, mission: job.id)
    }

    private func stageMissionArtifact(_ number: UInt64, _ args: [String: Any], _ done: (Bool, String) -> Void) {
        guard missionBuilds.first(where: { $0.id == number })?.artifact == nil else {
            return done(false, "An app artifact is already queued for this mission.")
        }
        prepareInstall(args, fromBuilder: true) { artifact, data, error in
            guard let artifact, let data else { return done(false, error) }
            guard data.count <= 8 << 20 else { return done(false, "This app is larger than the phone’s install limit.") }
            do { try missionStore.saveArtifact(data, for: number) }
            catch { return done(false, "Violet Agent couldn’t save the compiled app.") }
            updateMission(number) { $0.artifact = artifact }
            guard !missionsUnsaved else {
                updateMission(number) { $0.artifact = nil }
                return done(false, "Violet Agent couldn’t record the compiled app.")
            }
            done(true, "Saved for delivery by Violet Agent. Delivery is independent of this build session.")
        }
    }

    private func finishMissionBuild(_ number: UInt64) {
        missionBook.finish(number, reply: Self.stripURLs(builderReply.trimmingCharacters(in: .whitespacesAndNewlines)))
        missionChanged(number)
    }

    private func deliverReadyMission() {
        guard online, phoneHello, let peer = phone?.key, missionDelivery == nil, installs.isEmpty,
              let job = missionBook.nextReady else { return }
        guard let artifact = job.artifact,
              let data = try? Data(contentsOf: missionStore.artifact(for: job.id)),
              !data.isEmpty, data.count <= 8 << 20 else {
            updateMission(job.id) {
                $0.artifact = nil
                $0.stage = .failed
                $0.detail = "The saved app is missing. Retry to rebuild it."
            }
            deliverReadyMission()
            return
        }
        let token = UUID()
        missionDelivery = (job.id, token, false, false)
        missionReceipts[token] = (job.id, job.tries)
        updateMission(job.id) { $0.stage = .installing }
        let completion: (Bool, String) -> Void = { [weak self] ok, detail in
            guard let self, self.phone?.key == peer, let delivery = self.missionDelivery, delivery.token == token else { return }
            self.missionDelivery = nil
            if ok {
                self.missionInstalled(job.id, attempt: job.tries)
            } else {
                // Without its phone it is not refused, only not delivered yet.
                let refused = self.online && !delivery.cut
                self.updateMission(job.id) {
                    $0.stage = refused ? .failed : .ready
                    $0.detail = refused ? detail : ""
                }
            }
            self.deliverReadyMission()
        }
        AppBuildDeployPipeline.deploy(
            AppBuildDeployPipeline.DeployRequest(
                name: artifact.name,
                title: artifact.title,
                binaryData: data,
                binaryURL: nil,
                sourceDirectory: nil,
                launch: false,
                fromBuilder: true,
                deliveryToken: token
            ),
            on: self,
            completion: completion
        )
    }

    /// AppBuildDeployPipeline: this delivery goes straight into the emulator.
    func missionDeliversDirectly(_ token: UUID?) {
        if let token, missionDelivery?.token == token { missionDelivery?.direct = true }
    }

    private func missionInstalled(_ number: UInt64, attempt: Int) {
        guard missionBook.installed(number, attempt: attempt) else { return }
        missionChanged(number)
        // The saved app goes only once it is written down that the phone has it.
        if !missionsUnsaved { try? FileManager.default.removeItem(at: missionStore.artifact(for: number)) }
        refreshAppBackends()
    }

    /// Nothing sent over an earlier connection arrives any more: end it now rather than at its timeout. A build's
    /// app goes again on the next one.
    private func cutOffInstalls() {
        if missionDelivery?.direct == true {
            missionDelivery?.cut = true
        } else if let delivery = missionDelivery {
            missionDelivery = nil
            updateMission(delivery.number) {
                $0.stage = .ready
                $0.detail = ""
            }
        }
        let interrupted = installs
        installs.removeAll()
        for (name, (_, done)) in interrupted { log("install of \(name) cut off"); done(["ok": false, "error": "the phone went offline during the transfer"]) }
    }

    private func startBuild(_ task: Int, _ request: String, mission: UInt64? = nil) {
        guard phone != nil else {
            return agent.buildDone(task, status: "failed", result: "This phone is unpaired.")
        }
        // A repeated start for the running task is a duplicate event; ignore it.
        // A different task must not be folded into the running build.
        if let active = building {
            if active.task != task {
                agent.buildDone(task, status: "failed", result: "Build task \(active.task) is already running.")
            }
            return
        }
        idleBuilder?.cancel()
        builderReply = ""
        let build = Build(task: task, choice: nextBuilder, mission: mission, request: request)
        building = build
        setActivity("building")
        refreshLocalModels()
        host.buildServices.builds.submit(build.id) { [weak self] in
            Task { @MainActor [weak self] in
                guard let self, self.building?.id == build.id else { return }
                self.building?.running = true
                if let mission {
                    self.updateMission(mission) { $0.stage = .building }
                }
                // A build that hangs before it starts would hold every other one up. The first setup can be slow.
                self.limit(build.id, minutes: 30, writing: false, "The app workspace is still being set up on this Mac.")
                guard await self.ensureWorkspace() else {
                    if self.building?.id == build.id {
                        self.builderReply = "The private app workspace could not be prepared."
                        self.buildEnded(false)
                    }
                    return
                }
                guard self.building?.id == build.id else { return }
                self.building?.writing = true
                self.limit(build.id, minutes: 15, writing: true, "The build reached its time limit.")
                self.runBuild(build.id)
            }
        }
        if mission == nil && host.buildServices.builds.queued > 0 {
            agent.buildProgress(task, "Queued behind another build on this Mac…")
        }
        // Check the specific build again after the deadline. A cancelled or
        // completed build must never spend an offer meant for a slow build.
        DispatchQueue.main.asyncAfter(deadline: .now() + CodexBuildOffers.buildDelay) { [weak self] in
            self?.offerCodex(for: build.id)
        }
    }

    private func limit(_ id: UUID, minutes: Double, writing: Bool, _ why: String) {
        guard building?.mission != nil else { return }
        DispatchQueue.main.asyncAfter(deadline: .now() + minutes * 60) { [weak self] in
            guard let self, let build = self.building, build.id == id, build.writing == writing else { return }
            self.builderReply = why
            self.buildEnded(false)
        }
    }

    private func runBuild(_ id: UUID) {
        let arch = pythonArch
        guard let choice = building?.choice else { return }
        let switchingBuilder = (choice == .local && builder != nil)
            || (choice != .local && (builderServer != nil || (builder != nil && builderProvider != choice)))
        if builderArch != arch || switchingBuilder || (localBuilder != nil && builderServer?.ready != true) {
            reapBuilder()
        }
        builderArch = arch
        let ready: (String?) -> Void = { [weak self] error in
            guard let self, let current = self.building, current.id == id else { return }
            if let error {
                self.builderReply = error
                self.reapBuilder()
                return self.buildEnded(false)
            }
            if let mission = current.mission { self.log("building app mission #\(mission)") }
            else { self.log("build \(current.task): \(current.request)") }
            if self.useCloudBuilder { self.builder?.say(current.request, refused: nil) }
            else if current.choice == .local, let local = self.localBuilder, local.ready { local.build(current.request) }
            else { self.buildEnded(false) }
        }
        if choice == .codex {
            guard let login = activeLogin else { return ready("Sign in to ChatGPT to build this app.") }
            if useCloudBuilder { return ready(nil) }
            return launchBuilder(codexLogin: login, architecture: arch, ready: ready)
        }
        if choice == .antigravity {
            guard let login = activeAntigravityLogin else { return ready("Sign in to Google Antigravity to build this app.") }
            if useCloudBuilder { return ready(nil) }
            return launchBuilder(antigravityLogin: login, architecture: arch, ready: ready)
        }
        if localBuilder?.ready == true && builderServer?.ready == true { return ready(nil) }
        // Subscribe independently to the shared process so a build never restarts voice.
        let server = NanoServer()
        builderServer = server
        server.onReady = { [weak self, weak server] available in
            guard let self, let server, self.builderServer === server, self.building?.id == id else { return }
            guard available else { return ready("The local Inkling server is unavailable. Check Inkling 2 Mini in Settings.") }
            self.launchLocalBuilder(port: server.port, architecture: arch, ready: ready)
        }
        server.start(repo: repo, support: host.support)
    }

    private func offerCodex(for buildID: UUID) {
        guard let build = building, build.id == buildID, !build.cancelled,
              !forceLocalInkling, activeLogin == nil, activeAntigravityLogin == nil,
              codexSignIn == .required || (!codexInstalled && codexSignIn == .checking),
              codexBuildOffers.recordOffer(at: Date()) else { return }
        if let data = try? JSONEncoder().encode(codexBuildOffers) {
            AgentIsolation.defaults.set(data, forKey: codexBuildOffersKey)
        }
        showingCodexBuildOffer = true
        let text = "This build is taking a while. Connect a cloud account in Settings → Models for faster builds next time."
        if online, voiceReady, let voice = agent as? VoiceAgent {
            voice.announceSlowBuild(build.task, text: text)
        } else {
            lines.append(Line(user: false, text: text))
            sendPhoneVoiceNotice(text)
        }
    }

    func dismissCodexBuildOffer() {
        showingCodexBuildOffer = false
    }

    func dismissGitHubSharing() {
        githubSharingDismissed = true
        AgentIsolation.defaults.set(true, forKey: githubSharingDismissedKey)
    }

    private static func stripURLs(_ text: String) -> String {
        guard let regex = try? NSRegularExpression(pattern: #"https?://[^\s)\]>]+"#) else { return text }
        let range = NSRange(text.startIndex..., in: text)
        var cleaned = regex.stringByReplacingMatches(in: text, range: range, withTemplate: "")
        cleaned = cleaned.replacingOccurrences(of: #"\s+([.,!?;:])"#, with: "$1", options: .regularExpression)
        cleaned = cleaned.replacingOccurrences(of: #"\s{2,}"#, with: " ", options: .regularExpression)
        return cleaned.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    private func buildEnded(_ ok: Bool, expectsInstall: Bool = true) {
        guard let b = building else { return }
        building = nil
        if activity == "building" { setActivity("listening") }
        refreshLocalModels()
        host.buildServices.builds.finish(b.id)
        idleBuilder?.cancel()
        if let mission = b.mission {
            finishMissionBuild(mission)
            reapBuilder()
            if refreshBuilderAfterBuild {
                refreshBuilderAfterBuild = false
                startBuilder()
            }
            runQueuedMission()
            deliverReadyMission()
            return
        }
        defer { runQueuedMission() }
        let idle = DispatchWorkItem { [weak self] in
            if self?.building == nil { self?.reapBuilder() }
        }
        idleBuilder = idle
        DispatchQueue.main.asyncAfter(deadline: .now() + 600, execute: idle)
        let reply = builderReply.trimmingCharacters(in: .whitespacesAndNewlines)
        let cleanReply = Self.stripURLs(reply)
        let installed = b.install?.ok == true
        let status = b.cancelled ? "cancelled" : (installed && b.backend?.ok != false ? "done" : "failed")
        let title = b.install?.title?.trimmingCharacters(in: .whitespacesAndNewlines)
        let appLabel = (title?.isEmpty == false ? title! : "the app")

        let destination = phone?.isEmulator == true ? "in Preview" : "on your phone"
        var logOutcomes: [String] = []
        if b.cancelled { logOutcomes.append("Stopped the build.") }
        if let backend = b.backend { logOutcomes.append(backend.text) }
        if let install = b.install { logOutcomes.append(install.text) }
        else if expectsInstall { logOutcomes.append("Installation was not confirmed.") }
        if !reply.isEmpty { logOutcomes.append(reply) }
        let logSummary = logOutcomes.joined(separator: " ")

        let spoken: String
        if b.cancelled {
            spoken = "Stopped the build."
        } else if installed && b.backend?.ok == true {
            spoken = "Deployed the backend and installed \(appLabel) \(destination). The link is in the companion app."
        } else if installed && b.backend == nil {
            spoken = "Installed \(appLabel) \(destination)."
        } else if b.backend?.ok == true {
            let err = b.install.map { Self.stripURLs($0.text) } ?? "installation was not confirmed."
            spoken = "Deployed the backend, but installing \(appLabel) \(destination) failed. \(err)"
        } else if let backend = b.backend, !backend.ok {
            let err = Self.stripURLs(backend.text)
            spoken = installed
                ? "Installed \(appLabel) \(destination), but updating the backend failed: \(err)"
                : "Deploying the backend failed: \(err)"
        } else if let install = b.install, !install.ok {
            spoken = Self.stripURLs(install.text)
        } else if !cleanReply.isEmpty {
            spoken = cleanReply
        } else if !ok {
            spoken = "The builder stopped before finishing."
        } else if expectsInstall {
            spoken = "Installation was not confirmed."
        } else {
            spoken = "Build finished."
        }

        if let url = b.backend?.url, b.backend?.ok == true {
            pendingBuildLink = (label: "Backend for \(appLabel)", url: url)
        } else {
            pendingBuildLink = nil
        }

        refreshAppBackends()
        log("build \(b.task) \(status) in \(Int(Date().timeIntervalSince(b.started))) s: \(logSummary)")
        if backendKind == .bro {
            let receipt = BroBuildReceipt(installed: installed, cancelled: b.cancelled, app: title)
            do {
                try receipt.save(to: broBuildReceipt)
            } catch {
                log("Could not save Bro’s build result: \(error.localizedDescription)")
            }
            if (agent as? BroAgent)?.hasActiveCall == false {
                lines.append(Line(user: false, text: receipt.text))
                sendPhoneVoiceNotice(receipt.text)
            }
        }
        agent.buildDone(b.task, status: status, result: spoken)
        if refreshBuilderAfterBuild {
            refreshBuilderAfterBuild = false
            if codexConnectionMessage != nil { reportCodexConnection("Connecting ChatGPT…") }
            startBuilder()
        }
    }

    /// Process queued installs once online; with --wait-direct, once the direct
    /// path is open (or 20 s have passed), so a test sees a program cross it.
    private func installPending(waited: Double) {
        guard let (name, title, path) = pendingInstalls.first, online else { return }
        if CommandLine.arguments.contains("--wait-direct") && directPath == nil && waited < 20 {
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) { [weak self] in self?.installPending(waited: waited + 0.5) }
            return
        }
        pendingInstalls.removeFirst()
        let via = directPath.map { "direct path \($0)" } ?? "relay"
        install(["name": name, "title": title, "path": path]) { [weak self] ok, text in
            self?.log("test install \(name): \(ok ? "ok" : "failed") \(text) (via \(via))")
            self?.installPending(waited: 20)
        }
    }

    private func sayPending() {
        guard let s = pendingSays.first, online, voiceReady else { return }
        pendingSays.removeFirst()
        log("typed request: \(s)")
        agent.text(s, origin: .macText)
        guard !pendingSays.isEmpty else { return }
        let args = CommandLine.arguments
        let gap = args.firstIndex(of: "--say-gap").flatMap { $0 + 1 < args.count ? Double(args[$0 + 1]) : nil } ?? 10
        DispatchQueue.main.asyncAfter(deadline: .now() + gap) { [weak self] in self?.sayPending() }
    }

    func updateProfile(_ change: (inout PairedPhone) -> Void) {
        guard var p = phone else { return }
        change(&p)
        host.update(p)
    }

    @discardableResult
    func tick() -> Bool {
        if missionStoreUnreadable { restoreMissionBuilds() }
        if missionsUnsaved { saveMissions() }
        let changedBro = (backendKind == .bro) ? reconcileBroAvailability() : false
        if !started {
            if changedBro {
                refreshLocalModels(notifyHost: false)
                return true
            }
            return false
        }
        if online, !phoneHello, helloWatch.ask(at: Date()) {
            log("the phone's hello did not arrive: asking again")
            link.send(["t": "hello_again"])
        }
        if online, phoneHello, phoneTakesBuilds, installs.isEmpty, missionSync.again(at: Date()) {
            sendBuilds(missionSync.sequence)
        }
        // Keep a disconnected phone's worker briefly for reconnects and background results.
        if !online, phone?.isPrimary != true, let idleSince, Date().timeIntervalSince(idleSince) > 600,
           building == nil, !locomoRunning, browserLogin == nil, !downloadingVoiceModels {
            started = false
            self.idleSince = nil
            agent.terminate()
            agent = VoiceAgent()
            stopBuilder()
            voiceReady = false
            voiceStarting = false
            if let key = phone?.key { host.configureAppModel(nil, for: key, label: "", login: nil) }
            writeStatus()
            return true
        }
        if downloadingVoiceModels || voiceStarting || modelProgressPath != nil {
            refreshModelProgress()
        }
        let needsModelRefresh = changedBro
            || downloadingVoiceModels
            || voiceStarting
            || building != nil
            || host.isModelsViewVisible
        var modelsChanged = false
        if needsModelRefresh {
            let before = localModels
            refreshLocalModels(notifyHost: false)
            modelsChanged = (localModels != before)
        }
        writeStatus()
        return changedBro || modelsChanged
    }

    func sendModel(_ message: [String: Any]) { link.send(message) }

    func unpair() {
        handsetDictation.cancel()
        guard let key = phone?.key else { return }
        host.forget(key, notifyPhone: true)
    }

    func close() {
        detach()
        if missionsUnsaved { saveMissions() }
        link.stop()
    }

    func detach() {
        guard let key = phone?.key else { return }
        on(.online(false))
        LocomoServer.shared.revoke(key)
        phone = nil
        agent.terminate()
        agent = VoiceAgent()
        stopBuilder()
        macRunner.stop()
    }

    private func on(_ e: PhoneLink.Event) {
        guard phone != nil else { return }
        switch e {
        case .relay(let up):
            relayUp = up
        case .paired:
            break // Only the host's invitation link enters a pairing room.
        case .online(let up):
            if up != online {
                log(up ? "phone online" : "phone offline")
                lastPhoneVoiceNotice = nil
            }
            if online != up {
                phoneHello = false
                phoneTakesBuilds = false
                phoneHelloDone = false
            }
            online = up
            if let key = phone?.key { host.ownerOS.linkChanged(key) }
            if up { helloWatch.connected(at: Date()) }
            idleSince = up ? nil : Date()
            refreshLocalModels()
            if up { start() }
            if let session = shieldSession { shield.disconnectAgent(session) }
            shieldSession = up ? UUID() : nil
            if !up {
                voiceSession.end()
                handsetDictation.cancel()
                shield.setEnabled(false)
                disconnectPublisher()
                cutOffInstalls()
                if !overlayStatusWaiters.isEmpty {
                    let waiters = overlayStatusWaiters
                    overlayStatusWaiters.removeAll()
                    for w in waiters { w(false, "Violet phone went offline while waiting for overlay enrollment.") }
                }
                phoneAppsSyncing = false
                phoneAppsSyncedLive = false
                phonePython = nil
                phonePythonHTTPS = nil
                phoneChecksPython = false
                phoneMulaw = false
                if let key = phone?.key {
                    appModel.drop(phone: key)
                    if phone?.relay != PhoneLink.emulatorRelay {
                        host.phoneTwinSync.handlePhoneOffline(phoneKey: key)
                    }
                }
            }
            agent.phone(online: up)
            if up {
                chatModelRevision = UUID().uuidString
                let locomoActive = Self.locomoFeatureEnabled && self.phone?.relay != PhoneLink.emulatorRelay && locomoApp != nil
                var hello: [String: Any] = ["t": "hello", "name": Host.current().localizedName ?? "Mac",
                                            "agent_name": agentName, "shield": true, "locomo": locomoActive, "typed_status": true,
                                            "llm": appModelAvailable]
                if locomoActive {
                    hello["locomo_lan"] = LocomoServer.shared.urls
                    hello["locomo_token"] = locomoToken
                }
                link.send(hello)
                sendChatModels(force: true)
                DispatchQueue.main.asyncAfter(deadline: .now() + 0.35) { [weak self] in
                    self?.refreshPhoneApps()
                }
                sayPending()
                if host.commandTarget == phone?.key, CommandLine.arguments.contains("--unpair-remote") {
                    log("unpairing (--unpair-remote)")
                    unpair()
                }
                if host.commandTarget == phone?.key, let ui = CommandLine.arguments.firstIndex(of: "--uninstall"), ui + 1 < CommandLine.arguments.count {
                    let target = CommandLine.arguments[ui + 1]
                    log("uninstalling \(target) (--uninstall)")
                    link.send(["t": "uninstall", "name": target])
                    DispatchQueue.main.asyncAfter(deadline: .now() + 2.5) { [weak self] in
                        self?.installPending(waited: 0)
                    }
                } else {
                    installPending(waited: 0)
                }
            }
        case .note(let s):
            log(s)
        case .direct(let addr):
            directPath = addr
        case .dictationAudio(let id, let pcm):
            handsetDictation.append(id, pcm: pcm)
        case .mic(let pcm):
            if let notice = phoneVoiceUnavailable {
                sendPhoneVoiceNotice(notice, speech: pcm)
            }
            // words said to a model that cannot be used are refused, not answered by another
            if let why = speechRefusal { sendPhoneVoiceNotice(why, speech: pcm) }
            else { voiceSession.feed(pcm, to: agent) }
            micBytes += pcm.count
            if Date().timeIntervalSince(micSince) >= 10 {
                log(String(format: "microphone: %.1f KB/s from the phone", Double(micBytes) / Date().timeIntervalSince(micSince) / 1000))
                micBytes = 0
                micSince = Date()
            }
            if recording != nil {
                recording!.append(pcm)
                if recording!.count % (32000 * 5) < pcm.count { saveRecording() }
            }
        case .appImage(let data):
            if let key = phone?.key { appModel.part(data, phone: key) }
        case .twinChunk(let reqID, let offset, let data):
            if let p = phone, p.relay != PhoneLink.emulatorRelay {
                host.phoneTwinSync.handleFetchChunk(phoneKey: p.key, reqID: reqID, offset: offset, data: data)
            }
        case .shield(let data):
            guard let session = shieldSession else { return }
            shield.receiveAgent(data, session: session) { [weak self] warning in
                DispatchQueue.main.async {
                    guard let self, self.shieldSession == session else { return }
                    self.link.send(kind: 0x32, warning)
                }
            }
        case .json(let o):
            phoneMessage(o)
        }
    }

    func setupLocomo() {
        guard locomoApp == nil else { return }
        guard !host.tenants.values.contains(where: { $0.locomoInstalling }) else {
            locomoStatus = "Locomo setup is already running on this Mac."
            return
        }
        locomoInstalling = true
        locomoStatus = "Downloading and verifying Locomo Music…"
        refreshLocalModels()
        Task { @MainActor in
            defer {
                locomoInstalling = false
                refreshLocalModels()
            }
            do {
                let app = try await LocomoSetup.installApp()
                if LocomoPlugin.encoder == nil {
                    locomoStatus = "Installing ffmpeg for phone playback…"
                    try await LocomoSetup.installEncoder()
                }
                locomoStatus = "Preparing Locomo’s music models…"
                try await LocomoSetup.prepareModels(app) { self.locomoStatus = $0 }
                try Data().write(to: locomoRegistration, options: .atomic)
                host.locomoChanged(app)
            } catch {
                locomoStatus = error.localizedDescription
            }
        }
    }

    func removeLocomo() {
        guard !host.tenants.values.contains(where: { $0.locomoRunning }) else { return }
        do {
            if FileManager.default.fileExists(atPath: locomoRegistration.path) {
                try FileManager.default.removeItem(at: locomoRegistration)
            }
            host.locomoChanged(nil)
        } catch {
            locomoStatus = error.localizedDescription
        }
    }

    func setLocomo(_ url: URL?) {
        if let url { enableLocomo(url) }
        else {
            locomoApp = nil
            if let key = phone?.key { LocomoServer.shared.revoke(key) }
            locomoJob = nil
            locomoStatus = "Downloads Locomo Music and prepares its local models."
            link.send(["t": "locomo_available", "enabled": false])
            refreshLocalModels()
        }
    }

    private func enableLocomo(_ url: URL) {
        guard Self.locomoFeatureEnabled && phone?.relay != PhoneLink.emulatorRelay else {
            locomoApp = nil
            return
        }
        do {
            try LocomoPlugin.verify(url)
            locomoApp = url
            locomoStatus = "Cool Jazz is ready to request from Locomo Music on the paired device."
            LocomoServer.shared.start { [weak self] msg in
                DispatchQueue.main.async { self?.log(msg) }
            }
            log("locomo: enabled \(url.path) (encoder: \(LocomoPlugin.encoder ?? "missing"))")
            link.send(["t": "locomo_available", "enabled": true,
                       "locomo_lan": LocomoServer.shared.urls,
                       "locomo_token": locomoToken])
            refreshLocalModels()
        } catch {
            locomoStatus = error.localizedDescription
            log("locomo: failed to enable \(url.path): \(error.localizedDescription)")
            refreshLocalModels()
        }
    }

    private func receiveLocomo(_ o: [String: Any]) {
        guard let raw = o["id"] as? String, let id = UUID(uuidString: raw), let phone else { return }
        func reply(_ message: String, failed: Bool = true) {
            link.send(["t": "locomo_status", "id": raw, "message": message, "done": failed])
        }
        if let job = locomoJob, job.id == id, job.phone == phone.key {
            if let song = job.song { sendLocomo(song, id: raw) }
            else { reply(job.status, failed: !locomoRunning) }
            return
        }
        guard o["resume"] as? Bool != true else { return reply("The Mac no longer has that song request.") }
        guard !locomoRunning else { return reply("Locomo is already making a song.") }
        guard let app = locomoApp else { return reply("Enable Locomo in Violet Agent on the Mac.") }
        let track = (o["track"] as? String).flatMap(UUID.init(uuidString:))
        let options = LocomoPlugin.Options(o)
        guard track != nil || (options != nil && o["track"] == nil) else { return reply("Locomo request options are invalid.") }
        locomoRunning = true
        locomoJob = (id, phone.key, "Contacting Locomo Music…", nil)
        refreshLocalModels()
        reply("Contacting Locomo Music…", failed: false)
        if track == nil, let options { log("locomo: requested \(options.station) song") }
        Task { @MainActor in
            var status = "Locomo request finished."
            func progress(_ message: String) {
                status = message
                self.locomoJob?.status = message
                self.locomoStatus = message
                self.refreshLocalModels()
                self.log("locomo: \(message)")
                if self.phone?.key == phone.key { reply(message, failed: false) }
            }
            defer {
                locomoRunning = false
                refreshLocalModels()
            }
            do {
                let song: LocomoPlugin.Song?
                if let track {
                    song = try await Task.detached(priority: .utility) { try LocomoPlugin.read(track) }.value
                } else if let options {
                    song = try await LocomoPlugin.run(app: app, options: options, owner: phone.key,
                        valid: { self.phone?.key == phone.key && self.locomoApp == app }, status: progress)
                } else {
                    return
                }
                locomoJob?.song = song
                if let song {
                    locomoStatus = "Ready to play \(song.title)"
                    log("locomo: delivering \(song.title) (\(song.audio.count) MP3 bytes)")
                    if self.phone?.key == phone.key { sendLocomo(song, id: raw) }
                } else if self.phone?.key == phone.key {
                    reply(status)
                }
            } catch {
                locomoJob?.status = error.localizedDescription
                locomoStatus = error.localizedDescription
                log("locomo: \(error.localizedDescription)")
                if self.phone?.key == phone.key { reply(error.localizedDescription) }
            }
        }
    }

    private func receiveLocomoBrowse(_ message: [String: Any]) {
        guard let reqNum = message["request"] as? NSNumber, let phone else {
            log("locomo: browse dropped (request=\(String(describing: message["request"])), phone=\(phone != nil))")
            return
        }
        let request = reqNum.uint32Value
        guard let app = locomoApp else {
            log("locomo: browse #\(request) rejected (locomoApp is nil)")
            link.send(["t": "locomo_library", "request": request, "tracks": [], "more": false,
                       "error": "Enable Locomo Music on the Mac."])
            return
        }
        let query = message["query"] as? String ?? ""
        let page = message["page"] as? Int ?? 0
        let favorites = message["favorites"] as? Bool == true
        log("locomo: browse #\(request) query='\(query)' page=\(page) favorites=\(favorites)")
        Task { @MainActor in
            do {
                let (entries, more) = try await Task.detached(priority: .utility) {
                    try LocomoPlugin.verify(app)
                    return try LocomoPlugin.browse(query: query, page: page, favorites: favorites)
                }.value
                let bytes = try JSONEncoder().encode(entries)
                let tracks = try JSONSerialization.jsonObject(with: bytes)
                guard self.phone?.key == phone.key, self.locomoApp == app else { return }
                log("locomo: browse #\(request) replying with \(entries.count) tracks (more=\(more))")
                link.send(["t": "locomo_library", "request": request, "tracks": tracks, "more": more])
            } catch {
                log("locomo: browse #\(request) error: \(error.localizedDescription)")
                guard self.phone?.key == phone.key else { return }
                link.send(["t": "locomo_library", "request": request, "tracks": [], "more": false,
                           "error": error.localizedDescription])
            }
        }
    }

    private func sendLocomo(_ song: LocomoPlugin.Song, id: String) {
        // Bulk, in pieces of a dozen fragments: speech goes between them.
        link.send(["t": "locomo_track", "id": id, "title": song.title, "durationMs": song.durationMs,
                   "station": song.station, "size": song.audio.count, "sha256": sha256(song.audio).hex], bulk: true)
        for offset in stride(from: 0, to: song.audio.count, by: Self.bulkPiece) {
            var body = Data()
            withUnsafeBytes(of: UInt32(offset).littleEndian) { body.append(contentsOf: $0) }
            body.append(song.audio[offset..<min(offset + Self.bulkPiece, song.audio.count)])
            link.send(kind: 0x33, body, bulk: true)
        }
        link.send(["t": "locomo_end", "id": id], bulk: true)
    }

    var handsetModelPickerBusy: Bool {
        activeHandsetText != nil || handsetTexts.occupies(held: handsetHeld, refusal: handsetRefusal) || typedChat.inTurn
            || modelPickerReplyInFlight || building?.running == true || PhoneTasks.running(tasks)
    }

    private var handsetChatModelOptions: [HandsetModelPickerPolicy.Option] {
        let localReady = speechEnabled && voiceModelsDownloaded && inklingAssetsInstalled
        let localReason = !speechEnabled ? "Enable Violet on your Mac first."
            : (!voiceModelsDownloaded ? "Finish voice model setup on your Mac first."
               : (!inklingAssetsInstalled ? "Set up Inkling in Models on your Mac first." : ""))
        let broReady = BroAgent.hasPairToken()
        let cloudReady = codexInstalled && codexSignIn == .signedIn && activeLogin != nil
        let antigravityReady = antigravitySignIn == .signedIn && activeAntigravityLogin != nil
        return [
            .init(id: "local", label: "Violet", available: localReady, reason: localReason),
            .init(id: "bro", label: "Bro", available: broReady, reason: broReady ? "" : "Set up Bro on your Mac first."),
            .init(id: "codex", label: "ChatGPT", available: cloudReady, reason: cloudReady ? "" : "Sign in to ChatGPT on your Mac first."),
            .init(id: "antigravity", label: "Antigravity", available: antigravityReady, reason: antigravityReady ? "" : "Sign in to Google Antigravity on your Mac first.")
        ]
    }

    /// Snapshot belongs to this authenticated tenant and this Mac profile.
    /// A fresh opaque revision invalidates requests prepared against older choices.
    func sendChatModels(force: Bool = false, requestID: String? = nil, error: String? = nil) {
        guard phone != nil else { return }
        let options = handsetChatModelOptions.map { option -> [String: Any] in
            ["id": option.id, "label": option.label, "available": option.available, "reason": option.reason]
        }
        let state: [String: Any] = ["selected": backendKind.rawValue, "options": options]
        let fingerprint = try? JSONSerialization.data(withJSONObject: state, options: .sortedKeys)
        let changed = fingerprint != chatModelFingerprint
        if changed {
            chatModelFingerprint = fingerprint
            chatModelRevision = UUID().uuidString
        }
        guard online, force || changed || requestID != nil || error != nil else { return }
        var packet = state
        packet["t"] = "chat_models"
        packet["revision"] = chatModelRevision
        // The relay and direct path can overlap. Keep the most recent snapshot.
        chatModelSequence += 1
        packet["sequence"] = chatModelSequence
        if let requestID { packet["request_id"] = requestID }
        if let error { packet["error"] = error }
        link.send(packet)
    }

    private func selectHandsetChatModel(_ packet: [String: Any]) {
        let id = packet["id"] as? String ?? ""
        let revision = packet["revision"] as? String ?? ""
        let requestID = packet["request_id"] as? String ?? ""
        sendChatModels()
        guard let key = phone?.key, online, host.tenants[key] === self else {
            sendChatModels(force: true, requestID: requestID, error: "Check your pairing on the Mac.")
            return
        }
        if let receipt = modelSelectionReceipts[requestID] {
            let error = receipt.id == id && receipt.revision == revision ? receipt.error
                : "This request identifier was already used for another model choice."
            sendChatModels(force: true, requestID: requestID, error: error)
            return
        }
        let targetKeys = DeviceCoexistence.assistantSelectionTargets(sourceKey: key, phones: host.saved.phones)
        let busy = targetKeys.contains { host.tenants[$0]?.handsetModelPickerBusy == true }
        var error = HandsetModelPickerPolicy.validate(id: id, revision: revision, requestID: requestID,
            currentRevision: chatModelRevision, options: handsetChatModelOptions, busy: busy,
            identityBound: !targetKeys.isEmpty && targetKeys.contains(key))
        if error == nil, let kind = AgentBackendKind(rawValue: id) {
            error = host.setConversationBackend(kind, source: self)
        }
        // Invalid IDs never occupy the receipt cache. The profile revision changes
        // whenever a saved choice changes, including across process restarts.
        if requestID.utf8.count == 32 && requestID.utf8.allSatisfy({ (48...57).contains($0) || (97...102).contains($0) }) {
            modelSelectionReceipts[requestID] = (id, revision, error)
            modelSelectionReceiptOrder.append(requestID)
            if modelSelectionReceiptOrder.count > 256 {
                let old = modelSelectionReceiptOrder.removeFirst()
                modelSelectionReceipts.removeValue(forKey: old)
            }
        }
        sendChatModels(force: true, requestID: requestID, error: error)
    }

    private func sendHandsetReceipt(_ id: String, scope: String, error: String? = nil) {
        var packet: [String: Any] = ["t": "typed_status", "message_id": id, "conversation_id": scope, "status": error == nil ? "accepted" : "error"]
        if let error { packet["error"] = error }
        link.send(packet)
    }

    private func sendHandsetTranscript(user: Bool, text: String, final: Bool, messageID: String? = nil) {
        var packet: [String: Any] = ["t": "transcript", "who": user ? "user" : "agent", "text": text, "final": final]
        if handsetTypedPeer, let scope = handsetTexts.conversation { packet["conversation_id"] = scope }
        if let messageID { packet["message_id"] = messageID }
        link.send(packet)
    }

    private func handsetMessageID(for event: [String: Any]) -> String? {
        guard let active = activeHandsetText else { return nil }
        let eventID = "\(event["id"] ?? "")"
        guard handsetTextReplyID == eventID else { return nil }
        return active
    }

    private func replayHandsetTurn(_ turn: HandsetTextQueue.Turn, scope: String) {
        sendHandsetReceipt(turn.id, scope: scope, error: turn.error)
        if turn.state == "complete", let reply = turn.reply {
            sendHandsetTranscript(user: true, text: turn.text, final: true, messageID: turn.id)
            sendHandsetTranscript(user: false, text: reply, final: true, messageID: turn.id)
        }
    }

    private func replayHandsetTexts(ids: [String]) {
        guard let scope = handsetTexts.conversation else { return }
        let requested = Set(ids.prefix(64))
        for turn in handsetTexts.turns where requested.contains(turn.id) { replayHandsetTurn(turn, scope: scope) }
    }

    private func finishHandsetText(_ id: String, reply: String? = nil, error: String? = nil) {
        guard activeHandsetText == id else { return }
        do { try handsetTexts.update(id, state: error == nil ? "complete" : "error", reply: reply, error: error) }
        catch { log("Could not save handset reply: \(error.localizedDescription)") }
        if let error, let scope = handsetTexts.conversation {
            if let replyID = handsetTextReplyID, !replyID.isEmpty { abandonedHandsetReplyIDs.insert(replyID) }
            sendHandsetReceipt(id, scope: scope, error: error)
        }
        handsetTextTimeout?.cancel()
        activeHandsetText = nil
        handsetTextReplyID = nil
        DispatchQueue.main.async { [weak self] in self?.drainHandsetTexts() }
    }

    /// The assistant cannot answer: the phone's messages say so. An app to build needs no assistant and goes on.
    private func failHandsetTexts(_ reason: String) {
        if let id = activeHandsetText { finishHandsetText(id, error: reason) }
        guard let scope = handsetTexts.conversation else { return }
        failQueued(handsetTexts.chats(isMission: Self.isMission), scope, reason)
        if handsetTexts.next != nil { DispatchQueue.main.asyncAfter(deadline: .now() + 1) { [weak self] in self?.drainHandsetTexts() } }
    }

    private func failQueued(_ turns: [HandsetTextQueue.Turn], _ scope: String, _ reason: String) {
        for turn in turns {
            handsetTexts.fail(turn.id, reason)
            sendHandsetReceipt(turn.id, scope: scope, error: reason)
        }
    }

    /// why no message from the phone may go now, until it is put right
    private var handsetRefusal: String? {
        let readyCloud = (backendKind == .codex && codexSignIn == .signedIn)
            || (backendKind == .antigravity && antigravitySignIn == .signedIn)
        return readyCloud || backendKind == .bro ? modelDecision.refusal : nil
    }

    private static func isMission(_ text: String) -> Bool { AppMission(brief: text) != nil }

    private func drainHandsetTexts() {
        guard started, phone != nil, activeHandsetText == nil, handsetTexts.next != nil else { return }
        let cloudText = (backendKind == .codex || backendKind == .antigravity) && usesTypedChat
        // the Mac's own message is being answered: the phone's goes after it
        let held = handsetHeld || typedChat.inTurn
        let refusal = handsetRefusal
        let turn: HandsetTextQueue.Turn
        switch handsetTexts.step(held: held, refusal: refusal, ready: canCompose || cloudText,
                                 starting: voiceStarting || downloadingVoiceModels || workspacePreparing, isMission: Self.isMission) {
        case .send(let next): turn = next
        case .wait: return
        case .refused(let why): return sendPhoneVoiceNotice(why)
        case .later:
            // Accepted turns remain durable while the selected runtime starts.
            DispatchQueue.main.asyncAfter(deadline: .now() + 1) { [weak self] in self?.drainHandsetTexts() }
            return
        case .unavailable: return failHandsetTexts(phoneVoiceUnavailable ?? "The assistant is unavailable on your Mac.")
        }
        let mission = AppMission(brief: turn.text)
        if mission == nil, cloudText {
            let signedIn = backendKind == .antigravity ? antigravitySignIn == .signedIn : codexSignIn == .signedIn
            if !signedIn {
                failHandsetTexts(backendKind == .antigravity ? "Sign in to Google Antigravity on your Mac." : "Sign in to ChatGPT on your Mac.")
                return
            }
        }
        do { try handsetTexts.update(turn.id, state: "working") }
        catch {
            // all of them, missions too: nothing here can be saved, so nothing is tried again
            if let scope = handsetTexts.conversation {
                failQueued(handsetTexts.turns.filter { $0.state == "queued" }, scope, "The Mac could not save this message. Check its available storage.")
            }
            return
        }
        activeHandsetText = turn.id
        handsetTextReplyID = nil
        let scope = handsetTexts.conversation
        let timeout = DispatchWorkItem { [weak self] in
            guard let self, self.handsetTexts.conversation == scope, self.activeHandsetText == turn.id else { return }
            self.finishHandsetText(turn.id, error: "Reply timed out. Please send again.")
            self.typedChat.pause(.timedOut)
            self.resetVoiceBackend(to: self.backendKind)
            if self.backendKind == .bro { self.startBro() } else { self.startVoiceModels() }
        }
        handsetTextTimeout?.cancel()
        handsetTextTimeout = timeout
        DispatchQueue.main.asyncAfter(deadline: .now() + 180, execute: timeout)
        if let mission {
            // Mission submission owns its existing build/status presentation.
            sendHandsetTranscript(user: true, text: turn.text, final: true, messageID: turn.id)
            let reply = submitMission(mission)
            sendHandsetTranscript(user: false, text: reply, final: true, messageID: turn.id)
            finishHandsetText(turn.id, reply: reply)
        } else if cloudText {
            typedChat.setCloudProvider(backendKind == .antigravity ? .antigravity : .codex)
            typedChat.setConversationContext(handsetContext)
            bus(["kind": "user_turn", "text": turn.text, "origin": TurnOrigin.phoneText.rawValue])
            typedChat.ask(turn.text) { [weak self] partial, final, failed in
                guard let self, self.handsetTexts.conversation == scope, self.activeHandsetText == turn.id else { return }
                if let partial { self.bus(["kind": "assistant_partial", "text": partial]) }
                if let final, failed {
                    self.modelPickerReplyInFlight = false
                    self.answeringRoute = nil
                    self.modelNotice = self.modelDecision.notice(final)
                    let words = (self.replyText.removeValue(forKey: "") ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
                    self.lines.append(Line(user: false, text: [words, final].filter { !$0.isEmpty }.joined(separator: "\n\n")))
                    self.handsetHeld = self.typedChat.lastFailure?.holdsQueue == true
                    self.finishHandsetText(turn.id, error: final)
                } else if let final { self.bus(["kind": "assistant_turn", "text": final]) }
            }
        } else {
            agent.text(turn.text, origin: .phoneText)
        }
    }

    private var phoneVoiceUnavailable: String? {
        guard !voiceReady else { return nil }
        if inklingStartupError != nil { return "Inkling 2 Mini is unavailable. Check Violet on your Mac." }
        if backendKind == .codex && codexSignIn != .signedIn { return "Sign in to ChatGPT on your Mac." }
        if backendKind == .antigravity && antigravitySignIn != .signedIn { return "Sign in to Google Antigravity on your Mac." }
        if backendKind != .bro && !voiceModelsDownloaded {
            if downloadingVoiceModels { return "Downloading voice models on your Mac…" }
            if modelSetupMessage != nil { return "Model download failed. Check Violet on your Mac." }
            return "Voice models need setup. Open Violet on your Mac."
        }
        if !speechEnabled { return "Voice replies are paused on your Mac." }
        if voiceStarting { return "Violet is starting on your Mac. Try again shortly." }
        return "Voice couldn’t start. Check Violet on your Mac."
    }

    private func sendPhoneVoiceNotice(_ text: String, speech: Data? = nil) {
        guard online else { return }
        let uptime = ProcessInfo.processInfo.systemUptime
        if let last = lastPhoneVoiceNotice, last.text == text, uptime - last.uptime < 15 { return }
        // The transport also delivers zero-filled silence. Wait for speech when
        // there was no explicit request to start talking.
        if let speech, !speech.contains(where: { $0 != 0 }) { return }
        lastPhoneVoiceNotice = (text, uptime)
        link.send(["t": "transcript", "who": "agent", "text": text, "final": true])
    }

    @Published private(set) var publisherConnectionID: UUID?
    var publisherAvailable: Bool { publisherConnectionID != nil }

    func sendPhoneJSON(_ payload: [String: Any], bulk: Bool = false) {
        link.send(payload, bulk: bulk)
    }

    /// Ensures the phone has enrolled this Mac's overlay signing key, sending `overlay_enroll`
    /// and waiting up to `timeout` seconds for `overlay_status` (`enrolled: true`) if needed.
    @MainActor
    func ensureOverlayEnrolled(pubkeyHex: String, macName: String, timeout: TimeInterval = 20) async -> (Bool, String?) {
        if overlayEnrolled { return (true, nil) }
        guard online else { return (false, "Violet phone is offline.") }
        link.send([
            "t": "overlay_enroll",
            "pubkey": pubkeyHex,
            "mac_name": macName,
        ])
        log("overlay_enroll sent for \(macName) (waiting up to \(Int(timeout))s for Trusted UI approval)")
        return await withCheckedContinuation { cont in
            var resumed = false
            let resumeOnce: (Bool, String?) -> Void = { ok, err in
                guard !resumed else { return }
                resumed = true
                cont.resume(returning: (ok, err))
            }
            overlayStatusWaiters.append(resumeOnce)
            DispatchQueue.main.asyncAfter(deadline: .now() + timeout) { [weak self] in
                guard !resumed else { return }
                if let self, self.overlayEnrolled {
                    resumeOnce(true, nil)
                } else {
                    resumeOnce(false, "Timed out waiting for overlay signing key approval on Violet phone. Unlock your phone and tap Allow.")
                }
            }
        }
    }

    /// Streams a signed `--release` overlay ELF to the phone using the existing `0x30` chunked bulk stream:
    /// `overlay_install` start JSON -> `0x30` chunks (4-byte LE offset + payload) -> `overlay_install_end` JSON.
    @MainActor
    func streamSignedOverlay(
        offerId: String,
        name: String,
        arch: String,
        baseHex: String,
        localSeq: Int,
        sha256Hex: String,
        sigHex: String,
        data: Data
    ) -> Bool {
        guard online else { return false }
        link.send([
            "t": "overlay_install",
            "offer_id": offerId,
            "name": name,
            "arch": arch,
            "base": baseHex,
            "local_seq": localSeq,
            "sha256": sha256Hex,
            "sig": sigHex,
            "size": data.count,
        ], bulk: true)
        var offset = 0
        while offset < data.count {
            var body = Data()
            withUnsafeBytes(of: UInt32(offset).littleEndian) { body.append(contentsOf: $0) }
            body.append(data[offset..<min(offset + Self.bulkPiece, data.count)])
            link.send(kind: 0x30, body, bulk: true)
            offset += Self.bulkPiece
        }
        link.send([
            "t": "overlay_install_end",
            "offer_id": offerId,
            "name": name,
        ], bulk: true)
        log("overlay_install streamed \(name) (\(arch), \(data.count) bytes, seq=\(localSeq))")
        return true
    }

    /// What OwnerOSInstaller needs of this phone's link.
    var ownerOSLink: OwnerOSInstaller.Link {
        OwnerOSInstaller.Link(
            ready: online && phoneHelloDone, phone: ownerOSPhone, piece: Self.bulkPiece,
            sendPiece: { [link = link!] offset, bytes in
                var body = Data()
                withUnsafeBytes(of: UInt32(offset).littleEndian) { body.append(contentsOf: $0) }
                body.append(bytes)
                link.send(kind: OwnerOSTransfer.kind, body, bulk: true)
            },
            dropPieces: { [link = link!] range in
                link.dropBulk { kind, body in
                    guard kind == OwnerOSTransfer.kind else { return false }
                    let offset = body.prefix(4).enumerated().reduce(0) { $0 | Int($1.element) << (8 * $1.offset) }
                    return range.contains(offset)
                }
            })
    }

    private func phoneMessage(_ o: [String: Any]) {
        switch o["t"] as? String {
        case "accept_offer", "dismiss_offer", "offer_status":
            let arch = phoneArch ?? phone?.architecture ?? "aarch64"
            host.promotionService.handlePhoneMessage(o, fromPhoneKey: phone?.key, targetArch: arch)
            if let key = phone?.key { host.ownerOS.receive(o, phoneKey: key) }
        case "os_need", "os_cancel":
            if let key = phone?.key { host.ownerOS.receive(o, phoneKey: key) }
        case "phone_state_changed":
            if let p = phone, p.relay != PhoneLink.emulatorRelay, host.physicalPhone?.key == p.key,
               let gen = PhoneTwinSyncEngine.parseUInt64(o["generation"]) {
                let commit = (o["base_commit"] as? String) ?? ""
                host.phoneTwinSync.handleStateChanged(phoneKey: p.key, generation: gen, baseCommit: commit)
            }
        case "twin_manifest":
            if let p = phone, p.relay != PhoneLink.emulatorRelay {
                host.phoneTwinSync.handleManifestResponse(phoneKey: p.key, json: o)
            }
        case "twin_fetch_start":
            if let p = phone, p.relay != PhoneLink.emulatorRelay {
                host.phoneTwinSync.handleFetchStart(phoneKey: p.key, json: o)
            }
        case "twin_fetch_end":
            if let p = phone, p.relay != PhoneLink.emulatorRelay {
                host.phoneTwinSync.handleFetchEnd(phoneKey: p.key, json: o)
            }
        case "overlay_status":
            if let enrolled = o["enrolled"] as? Bool { overlayEnrolled = enrolled }
            if let base = o["base"] as? String, !base.isEmpty { overlayBaseHex = base.lowercased() }
            let result = o["result"] as? String
            log("overlay_status enrolled=\(overlayEnrolled) base=\(overlayBaseHex?.prefix(12) ?? "none") result=\(result ?? "")")
            let isError = result?.trimmingCharacters(in: .whitespacesAndNewlines).lowercased().hasPrefix("error") == true
            if overlayEnrolled || isError {
                let waiters = overlayStatusWaiters
                overlayStatusWaiters.removeAll()
                for w in waiters { w(overlayEnrolled, result) }
            }
        case "glass_req":
            VioletGlassProxy.handle(o) { [weak self] payload, bulk in
                DispatchQueue.main.async {
                    self?.link.send(payload, bulk: bulk)
                }
            }
        case "publisher_proof":
            guard online, let peer = phone?.key, let id = o["id"] as? String else { return }
            MainActor.assumeIsolated { publisher.receive(peer: peer, id: id, proof: o["proof"] as? String) }
        case "hello":
            sendChatModels(force: true)
            if o["typed_status"] as? Bool == true, let scope = o["conversation_id"] as? String {
                handsetTypedPeer = true
                if (try? handsetTexts.establish(scope)) == true {
                    replayHandsetTexts(ids: o["message_ids"] as? [String] ?? [])
                    drainHandsetTexts()
                } else if o["reset_pending"] as? Bool != true, let currentScope = handsetTexts.conversation {
                    link.send(["t": "new_conversation", "conversation_id": currentScope])
                }
            }
            if online, let peer = phone?.key, o["version"] != nil {
                MainActor.assumeIsolated {
                    publisher.connect(peer: peer, workspace: o["publisher_workspace"] as? String)
                    publisherConnectionID = publisher.connectionID
                }
            }
            if let arch = o["arch"] as? String, ["aarch32", "aarch64"].contains(arch), arch != phoneArch {
                phoneArch = arch
                updateProfile { $0.architecture = arch }
            }
            if let staged = o["staged_offers"] as? Bool { phoneSupportsStagedOffers = staged }
            if let ver = o["version"] as? Int { phoneVersion = ver }
            if let enrolled = o["overlay_enrolled"] as? Bool {
                overlayEnrolled = enrolled
                if enrolled && !overlayStatusWaiters.isEmpty {
                    let waiters = overlayStatusWaiters
                    overlayStatusWaiters.removeAll()
                    for w in waiters { w(true, nil) }
                }
            }
            if let base = o["overlay_base"] as? String, !base.isEmpty {
                overlayBaseHex = base.lowercased()
            }
            if let https = o["python_https"] as? Bool { phonePythonHTTPS = https }
            if let checks = o["python_arch"] as? Bool { phoneChecksPython = checks }
            if let m = o["speech_mulaw"] as? Bool { phoneMulaw = m }
            let speakMac = o["speak_mac_replies"] as? Bool ?? false
            phoneSpeakMacReplies = speakMac
            agent.setSpeakMacReplies(speakMac)
            if let listening = o["listening"] as? Bool {
                let explicitToggle = (o["version"] == nil)
                log("phone listening=\(listening) (toggle=\(explicitToggle))")
                if listening, explicitToggle, let notice = phoneVoiceUnavailable { sendPhoneVoiceNotice(notice) }
                voiceSession.setListening(listening, explicitToggle: explicitToggle, endSession: !listening, on: agent)
            }
            // Violet Shield runs only while the phone's Settings has it on
            // (an older phone that does not say is treated as off).
            if let enabled = o["shield"] as? Bool { shield.setEnabled(enabled) }
            if let py = o["python"] as? Bool {
                phonePython = py
                if py { pythonRestartPeer = nil }
            }
            // A phone paired by reading our code is named once it says hello.
            if let rawName = o["name"] as? String, !rawName.isEmpty {
                let name = PairedPhone.normalizedName(rawName)
                if var p = phone, p.name != name {
                    p.name = name
                    host.update(p)
                }
            }
            if o["version"] != nil {
                ownerOSPhone = OwnerOSPhone(hello: o)
                phoneHello = true
                let firstHello = helloWatch.heard()
                phoneHelloDone = true
                phoneTakesBuilds = o["build_snapshot"] != nil
                tellPhoneBuilds()
                runQueuedMission()
                if let p = phone, p.relay != PhoneLink.emulatorRelay, host.physicalPhone?.key == p.key,
                   let twinSupported = o["twin"] as? Bool, twinSupported,
                   let gen = PhoneTwinSyncEngine.parseUInt64(o["state_generation"]) {
                    let baseCommit = (o["base_commit"] as? String) ?? ""
                    host.phoneTwinSync.handlePhoneHello(
                        phoneKey: p.key,
                        baseCommit: baseCommit,
                        stateGeneration: gen,
                        twinSupported: true
                    )
                }
                deliverReadyMission()
                // (an offer sent twice would take the owner's tap on the first one back)
                if firstHello, phone?.isEmulator != true, let peer = phone?.key {
                    let macName = Host.current().localizedName ?? "Your Mac"
                    let baseVersion = o["version"] as? Int ?? 0
                    host.promotionService.flushQueuedOffers(
                        forPhoneKey: peer,
                        macName: macName,
                        baseVersion: baseVersion,
                        phoneTries: ownerOSPhone?.tries == true,
                        osRefusal: ownerOSPhone?.refusal
                    )
                    host.ownerOS.phoneReady(peer)
                }
            }
        case "ensure_python":
            let peer = phone?.key
            let reply: (Bool, String) -> Void = { [weak self] ok, result in
                guard let self, let peer, self.phone?.key == peer else { return }
                self.link.send(["t": "store_python_result", "ok": ok, "restart": result == "after-restart"])
            }
            if pythonAfterRestart { reply(true, "after-restart") }
            else { installPython(reply) }
        case "shield":
            let on = o["on"] as? Bool == true
            log("Violet Shield \(on ? "on" : "off") on the phone")
            shield.setEnabled(on)
        case "speak_mac_replies":
            let on = o["on"] as? Bool == true
            phoneSpeakMacReplies = on
            log("phone speak replies to Mac messages \(on ? "on" : "off")")
            agent.setSpeakMacReplies(on)
        case "locomo_control":
            guard let app = locomoApp, let peer = phone?.key,
                  let action = o["control"] as? String, ["stop", "disarm"].contains(action) else { return }
            Task { @MainActor in
                let message: String
                do {
                    message = try await LocomoPlugin.control(app: app, action: action, owner: peer)
                } catch {
                    message = error.localizedDescription
                }
                if self.phone?.key == peer {
                    self.link.send(["t": "locomo_control_status", "message": message])
                }
            }
        case "llm":
            guard let key = phone?.key else { return }
            if appModelEnabled { appModel.receive(o, phone: key) }
            else if let id = o["id"] {
                link.send(["t": "llm_result", "id": id, "ok": false, "code": "unavailable",
                           "error": "Model access is turned off for this phone."])
            }
        case "llm_cancel":
            if let id = o["id"] as? Int { appModel.cancel(id: id, phone: phone?.key ?? "") }
        case "locomo_browse":
            receiveLocomoBrowse(o)
        case "locomo_make":
            receiveLocomo(o)
        case "locomo_favorite":
            if let raw = o["id"] as? String, let uuid = UUID(uuidString: raw) {
                Task.detached(priority: .utility) { _ = try? LocomoPlugin.toggleFavorite(uuid) }
            }
        case "dictation":
            guard let id = o["id"] as? UInt32, let action = o["action"] as? String else { return }
            let reply: ([String: Any]) -> Void = { [weak self] packet in self?.link.send(packet) }
            switch action {
            case "start": handsetDictation.begin(id, reply: reply)
            case "finish": handsetDictation.end(id, reply: reply)
            case "cancel": handsetDictation.cancel(id)
            default: break
            }
        case "chat_models":
            sendChatModels(force: true, requestID: o["request_id"] as? String)
        case "select_chat_model":
            selectHandsetChatModel(o)
        case "new_conversation":
            guard let scope = o["conversation_id"] as? String else { return }
            let changed = scope != handsetTexts.conversation
            do {
                guard try handsetTexts.reset(scope) else {
                    link.send(["t": "conversation_status", "conversation_id": scope, "status": "error", "error": "That conversation has already ended."])
                    return
                }
                if changed {
                    handsetTextTimeout?.cancel()
                    activeHandsetText = nil
                    handsetTextReplyID = nil
                    host.crossAccountBoundary()
                    modelNotice = nil
                    handsetHeld = false
                    workerAccountChanged = false
                    typedChat.setConversationContext([])
                    // Replacing the worker also invalidates every queued callback from the old chat.
                    resetVoiceBackend(to: backendKind)
                    heard = ""
                    replyText = [:]
                    if backendKind == .bro { startBro() }
                    else { startVoiceModels() }
                }
                link.send(["t": "conversation_status", "conversation_id": scope, "status": "accepted"])
            } catch {
                link.send(["t": "conversation_status", "conversation_id": scope, "status": "error", "error": "The Mac could not save the new conversation."])
            }
        case "typed":
            if let id = o["message_id"] as? String, let scope = o["conversation_id"] as? String, let text = o["text"] as? String {
                handsetTypedPeer = true
                _ = try? handsetTexts.establish(scope)
                switch handsetTexts.submit(id: id, scope: scope, text: text) {
                case .queued:
                    handsetHeld = false
                    sendHandsetReceipt(id, scope: scope)
                    DispatchQueue.main.asyncAfter(deadline: .now() + 180) { [weak self] in
                        guard let self, self.handsetTexts.conversation == scope,
                              self.handsetTexts.turns.contains(where: { $0.id == id && $0.state == "queued" }) else { return }
                        let why = self.modelDecision.refusal ?? "Could not start. Check your Mac."
                        self.handsetTexts.fail(id, why)
                        self.sendHandsetReceipt(id, scope: scope, error: why)
                        self.drainHandsetTexts()
                    }
                    drainHandsetTexts()
                case .replay(let turn): replayHandsetTurn(turn, scope: scope)
                case .rejected(let why): sendHandsetReceipt(id, scope: scope, error: why)
                }
            } else if o["message_id"] != nil || o["conversation_id"] != nil {
                sendHandsetReceipt(o["message_id"] as? String ?? "", scope: o["conversation_id"] as? String ?? "", error: "The message could not be identified. Start a new conversation to try again.")
            } else if let text = o["text"] as? String, !text.isEmpty, text.utf8.count <= 4096 {
                // Older phone builds have no receipt support. Keep their existing mission route
                // and show a useful response if the selected assistant is still starting.
                // They also cannot tell a repeated message from a new request.
                if let mission = AppMission(brief: text) { submitMission(mission, canRepeat: false) }
                else if let why = modelDecision.refusal { sendPhoneVoiceNotice(why) }
                else if canCompose { agent.text(text, origin: .phone) }
                else { sendPhoneVoiceNotice(phoneVoiceUnavailable ?? "The assistant is starting on your Mac. Try again shortly.") }
            }
        case "mic":
            if let listening = o["listening"] as? Bool {
                let endSession = o["end"] as? Bool ?? !listening
                log("home mic listening=\(listening) end=\(endSession)")
                if listening, let notice = phoneVoiceUnavailable { sendPhoneVoiceNotice(notice) }
                let refusal = backendKind == .bro ? modelDecision.refusal : nil
                if listening, let refusal { sendPhoneVoiceNotice(refusal) }
                voiceSession.setListening(listening, explicitToggle: true, endSession: endSession, allowed: refusal == nil, on: agent)
            }
        case "stop":
            log("tapped to interrupt")
            agent.interrupt()
        case "audio_report":
            if let m = o["msg"] as? [String: Any] {
                if m["type"] as? String == "stopped" { log("the phone's player stopped: \(m)") }
                agent.client(m)
            }
        case "builds_applied":
            if let sequence = o["sequence"] as? Int { missionSync.confirm(sequence) }
        case "installed":
            let name = o["name"] as? String ?? ""
            let request = (o["request"] as? String).flatMap { UUID(uuidString: $0) }
            let delivered = request.flatMap { missionReceipts.removeValue(forKey: $0) }
            if o["request"] != nil, installs[name]?.0 != request {
                // Later than Violet Agent waited. The app is on the phone all the same.
                if let delivered, o["ok"] as? Bool == true {
                    missionInstalled(delivered.number, attempt: delivered.attempt)
                    refreshPhoneApps()
                }
                return
            }
            if let (_, done) = installs.removeValue(forKey: name) {
                done(o)
            }
            deliverReadyMission()
            if o["ok"] as? Bool == true, name != "python" {
                DispatchQueue.main.asyncAfter(deadline: .now() + 0.4) { [weak self] in self?.refreshPhoneApps() }
            }
        case "apps":
            if !appLists.isEmpty { appLists.removeFirst()(o) }
        case "uninstalled":
            let name = o["name"] as? String ?? ""
            log("the phone removed \(name): \(o["ok"] ?? false)")
            removals.removeValue(forKey: name)?(o)
            if o["ok"] as? Bool == true {
                recordUninstalledPhoneApp(name: name)
                DispatchQueue.main.asyncAfter(deadline: .now() + 0.3) { [weak self] in self?.refreshPhoneApps() }
            }
        case "phone_result":
            if let id = o["id"] as? Int { phoneCalls.removeValue(forKey: id)?(o) }
        case "opened":
            let name = o["name"] as? String ?? ""
            opens.removeValue(forKey: name)?.1(o)
            if o["ok"] as? Bool == true, timing["name"] as? String == name, timing["opened_s"] == nil, let at = requestAt {
                timing["opened_s"] = round(Date().timeIntervalSince(at) * 10) / 10
                finishTiming()
            }
        case "unpair":
            log("the phone unpaired")
            if let key = phone?.key { host.forget(key) }
        default:
            break
        }
    }

    // MARK: voice tool calls for the phone

    /// open_app, list_apps, remove_app from the conversation, answered from the phone.
    private func call(_ id: Int, _ name: String, _ args: [String: Any]) {
        let worker = agent
        let answer: ([String: Any]) -> Void = { [weak self, weak worker] result in
            guard let self, let worker, self.agent === worker, self.phone != nil else { return }
            worker.answer(id, result)
        }
        if name == "publishing_allowed" {
            guard let phone, phone.allowPublishing != false else { return answer(["ok": false]) }
            return answer(["ok": true, "namespace": phone.key == host.legacyWorkspaceOwner ? "" : String(phone.key.prefix(12))])
        }
        if name == "emulator_capability" {
            guard UnifiedBuilderPolicy.shouldAllowEmulatorCapabilityCall(
                hasEmulatorCapability: host.hasEmulatorCapability || Emulator.shared.on,
                isEmulatorTarget: phone?.isEmulator == true,
                osWorkspaceAvailable: Emulator.shared.osWorkspaceURL != nil
            ) else {
                return answer(CapabilityError.forbidden("Emulator capabilities are not available on this Mac.").httpJSON)
            }
            let rawCap = (args["capability"] as? String ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
            guard let capID = CapabilityID(rawValue: rawCap) ?? CapabilityCatalog.spec(forToolName: rawCap)?.id else {
                return answer(CapabilityError.invalidArgument("Unknown emulator capability '\(rawCap)'.").httpJSON)
            }
            var paramsDict = args["params"] as? [String: Any] ?? [:]
            if capID == .screenshot && paramsDict["format"] == nil {
                paramsDict["format"] = "json"
            }
            let argsData: Data
            do {
                argsData = paramsDict.isEmpty
                    ? Data()
                    : try JSONSerialization.data(withJSONObject: paramsDict, options: [.sortedKeys])
            } catch {
                return answer(CapabilityError.invalidArgument("Invalid capability params: \(error.localizedDescription)").httpJSON)
            }
            let context = CapabilityExecutionContext(
                caller: .macChat,
                supportDirectory: Emulator.shared.supportDirectory,
                activeWorkspace: host.emulatorTenant?.workspace ?? workspace,
                localRepo: host.writableOSRepo,
                activePhoneKey: host.emulatorPhone?.key ?? phone?.key,
                isEmulatorTarget: true
            )
            Task { @MainActor in
                do {
                    let payload = try await Emulator.shared.coordinator.execute(
                        capability: capID,
                        argumentsData: argsData,
                        context: context
                    )
                    switch payload {
                    case .json(let data):
                        let obj = (try? JSONSerialization.jsonObject(with: data) as? [String: Any]) ?? ["ok": true]
                        answer(obj)
                    case .png(let data, let width, let height, let source):
                        answer([
                            "ok": true,
                            "format": "png",
                            "source": source,
                            "width": width,
                            "height": height,
                            "bytes": data.count,
                            "imageBase64": data.base64EncodedString(),
                        ])
                    }
                } catch {
                    answer(CapabilityError.from(error).httpJSON)
                }
            }
            return
        }
        guard online else { return answer(["ok": false, "reason": "The phone is offline."]) }
        switch name {
        case "list_apps":
            appLists.append { o in
                let apps = (o["apps"] as? [[String: Any]] ?? []).filter { ($0["name"] as? String) != "python" }
                answer(["ok": true, "apps": apps.map { ["name": $0["name"] ?? "", "title": $0["title"] ?? "",
                                                         "kilobytes": ($0["bytes"] as? Int ?? 0) / 1024] },
                        "free_kilobytes": (o["free"] as? Int ?? 0) / 1024, "python_installed": o["python"] as? Bool ?? false])
            }
            link.send(["t": "apps"])
            DispatchQueue.main.asyncAfter(deadline: .now() + 15) { [weak self] in
                guard let self, !self.appLists.isEmpty else { return }
                self.appLists.removeFirst()(["apps": [], "free": 0])
            }
        case "remove_app":
            let app = args["name"] as? String ?? ""
            removals[app] = { o in
                let ok = o["ok"] as? Bool ?? false
                answer(ok ? ["ok": true, "removed": app] : ["ok": false, "reason": o["error"] as? String ?? "no answer"])
            }
            link.send(["t": "uninstall", "name": app])
            log("removing \(app) from the phone")
            DispatchQueue.main.asyncAfter(deadline: .now() + 15) { [weak self] in
                if let d = self?.removals.removeValue(forKey: app) { d(["ok": false, "error": "the phone did not answer"]) }
            }
        case "open_app":
            let app = args["name"] as? String ?? ""
            guard opens[app] == nil else { return answer(["ok": false, "reason": "An open request for \(app) is already pending."]) }
            let request = UUID()
            opens[app] = (request, { o in
                let ok = o["ok"] as? Bool == true
                answer(ok ? ["ok": true, "opened": app] : ["ok": false, "reason": o["error"] as? String ?? "the phone refused the launch"])
            })
            link.send(["t": "open", "name": app])
            DispatchQueue.main.asyncAfter(deadline: .now() + 15) { [weak self] in
                guard let self, self.opens[app]?.0 == request else { return }
                self.opens.removeValue(forKey: app)?.1(["ok": false, "error": "the phone did not answer"])
            }
        case "phone":
            let id = nextPhoneCall
            nextPhoneCall += 1
            phoneCalls[id] = { o in answer(o["result"] as? [String: Any] ?? ["status": "failed"]) }
            link.send(["t": "phone", "id": id, "action": args["action"] as? String ?? "", "args": args["args"] ?? [String: Any]()])
            DispatchQueue.main.asyncAfter(deadline: .now() + 20) { [weak self] in
                self?.phoneCalls.removeValue(forKey: id)?(["result": ["status": "timeout", "reason": "the phone did not answer"]])
            }
        default:
            answer(["ok": false, "reason": "Unknown call \(name)"])
        }
    }

    /// What the window and the phone show for a finished reply: the whole reply
    /// Violet wrote, unless what is reported heard is longer (a spoken message
    /// that never streamed, such as a failure).
    static func shownReply(heard: String, full: String) -> String {
        full.count > heard.count ? full : heard
    }

    /// G.711 µ-law of s16le samples (as the phone's voice.rs `mulaw`).
    static func mulaw(_ pcm: Data) -> Data {
        var out = Data(count: pcm.count / 2)
        pcm.withUnsafeBytes { (src: UnsafeRawBufferPointer) in
            out.withUnsafeMutableBytes { (dst: UnsafeMutableRawBufferPointer) in
                for i in 0..<(pcm.count / 2) {
                    let v = Int32(Int16(littleEndian: src.loadUnaligned(fromByteOffset: i * 2, as: Int16.self)))
                    let sign: Int32 = v < 0 ? 0x80 : 0
                    let mag = UInt32(min(abs(v), 32635) + 0x84)
                    let exp = UInt32(max(0, min(7, 31 - mag.leadingZeroBitCount - 7)))
                    let mant = (mag >> (exp + 3)) & 0x0f
                    dst[i] = ~UInt8(truncatingIfNeeded: sign | Int32(exp << 4) | Int32(mant))
                }
            }
        }
        return out
    }

    private func sendSpeech(_ id: UInt32, _ pcm: Data) {
        if currentSpeechOrigin == TurnOrigin.macText.rawValue && !phoneSpeakMacReplies {
            return
        }
        var body = Data()
        withUnsafeBytes(of: id.littleEndian) { body.append(contentsOf: $0) }
        if phoneMulaw {
            body.append(Self.mulaw(pcm))
            link.send(kind: 0x24, body)
        } else {
            body.append(pcm)
            link.send(kind: 0x21, body)
        }
    }

    /// Agent state shown on the phone: listening, thinking, speaking, or building while listening.
    private func setActivity(_ a: String, origin: String? = nil) {
        var state = a == "idle" ? "listening" : a
        if state == "listening" && building != nil { state = "building" }
        activity = state
        var msg: [String: Any] = ["t": "state", "state": state]
        if handsetTypedPeer, let scope = handsetTexts.conversation { msg["conversation_id"] = scope }
        if let activeHandsetText { msg["message_id"] = activeHandsetText }
        if let origin { msg["origin"] = origin }
        link.send(msg)
        macRunner.updateAgentState(ui: hostAgentUIString(), line: hostAgentLineString())
        refreshLocalModels()
    }

    private func install(_ args: [String: Any], fromBuilder: Bool = false, _ done: @escaping (Bool, String) -> Void) {
        guard missionDelivery == nil else { return done(false, "Another app is being installed on this phone.") }
        prepareInstall(args, fromBuilder: fromBuilder) { artifact, data, error in
            guard let artifact, let data else { return done(false, error) }
            let rawPath = (args["path"] as? String ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
            let binaryURL = rawPath.isEmpty ? nil : URL(fileURLWithPath: rawPath).standardizedFileURL
            let language = data.starts(with: Data("#!".utf8)) ? "python" : "apps"
            let sourceDir = fromBuilder ? self.workspace.appendingPathComponent(language).appendingPathComponent(artifact.name) : nil
            let deployedURL = (self.building?.backend?.ok == true) ? self.building?.backend?.url : nil
            AppBuildDeployPipeline.deploy(
                AppBuildDeployPipeline.DeployRequest(
                    name: artifact.name,
                    title: artifact.title,
                    binaryData: data,
                    binaryURL: binaryURL,
                    sourceDirectory: sourceDir,
                    launch: false,
                    fromBuilder: fromBuilder,
                    deployedBackendURL: deployedURL
                ),
                on: self,
                completion: done
            )
        }
    }

    private func prepareInstall(_ args: [String: Any], fromBuilder: Bool,
                                _ done: (MissionBuild.Artifact?, Data?, String) -> Void) {
        let name = args["name"] as? String ?? ""
        let title = args["title"] as? String ?? name
        let path = URL(fileURLWithPath: args["path"] as? String ?? "").standardizedFileURL
        let artifact: Data?
        let realPath = path.resolvingSymlinksInPath().standardizedFileURL
        let output = workspace.resolvingSymlinksInPath().appendingPathComponent("target")
        if realPath.path.hasPrefix(output.path + "/") || (!fromBuilder && pendingInstallAllowed(realPath)) {
            artifact = try? Data(contentsOf: path)
        } else {
            artifact = nil
        }
        guard let data = artifact, !data.isEmpty else {
            return done(nil, nil, "That program is not in the workspace's build output.")
        }
        if fromBuilder {
            guard (try? CapabilityPathValidator.validateAppName(name)) != nil else {
                return done(nil, nil, "Use the app folder name printed by ./build.")
            }
            let language = data.starts(with: Data("#!".utf8)) ? "python" : "apps"
            let source = workspace.appendingPathComponent(language).appendingPathComponent(name)
            guard source.resolvingSymlinksInPath().path == workspace.resolvingSymlinksInPath()
                .appendingPathComponent(language).appendingPathComponent(name).path else {
                return done(nil, nil, "The app sources must be in this phone's workspace.")
            }
            let deployedURL = (building?.backend?.ok == true) ? building?.backend?.url : nil
            do {
                _ = try AppBuildDeployPipeline.validateProgram(
                    data,
                    name: name,
                    sourceDir: source,
                    expectedArch: phoneArch,
                    isEmulator: phone?.isEmulator == true,
                    deployedBackendURL: deployedURL
                )
            } catch {
                return done(nil, nil, error.localizedDescription)
            }
        }
        done(MissionBuild.Artifact(name: name, title: title), data, "")
    }

    @MainActor
    func recordPipelineInstallSuccess(
        name: String,
        title: String,
        bytes: Int,
        elapsedSeconds: Double,
        fromBuilder: Bool
    ) {
        let started = Date().addingTimeInterval(-elapsedSeconds)
        if let at = requestAt { timing["install_called_s"] = round(started.timeIntervalSince(at) * 10) / 10 }
        timing["name"] = name
        timing["bytes"] = bytes
        timing["transfer_install_s"] = round(elapsedSeconds * 10) / 10
        if let at = requestAt { timing["installed_s"] = round(Date().timeIntervalSince(at) * 10) / 10 }
        log("installed \(name) via RAM VBDL1 in \(String(format: "%.1f", elapsedSeconds)) s")
        if let key = phone?.key {
            recordInstalledPhoneApp(name: name, title: title, bytes: bytes)
            if fromBuilder {
                recordFirstApp(on: key)
            }
        }
        if !afterInstall.isEmpty {
            let next = afterInstall.removeFirst()
            DispatchQueue.main.asyncAfter(deadline: .now() + 8) { self.log("typed request: \(next)"); self.agent.text(next, origin: .macText) }
        }
    }

    func installViaPhoneLink(
        _ artifact: MissionBuild.Artifact,
        data: Data,
        args: [String: Any],
        fromBuilder: Bool,
        delivery: UUID? = nil,
        launchOnSuccess: Bool = false,
        completion done: @escaping (Bool, String) -> Void
    ) {
        installArtifact(
            artifact,
            data: data,
            args: args,
            fromBuilder: fromBuilder,
            delivery: delivery,
            launchOnSuccess: launchOnSuccess,
            done
        )
    }

    private static let unconfirmedInstall = "Your phone didn’t confirm the install, so the app may already be there."

    private func installArtifact(_ artifact: MissionBuild.Artifact, data: Data,
                                 args: [String: Any], fromBuilder: Bool,
                                 delivery: UUID? = nil, launchOnSuccess: Bool = false,
                                 _ done: @escaping (Bool, String) -> Void) {
        guard delivery == nil || missionDelivery?.token == delivery else { return }
        let (name, title) = (artifact.name, artifact.title)
        guard online else {
            if delivery != nil { return done(false, "The phone went offline.") }
            // The link can drop for a moment (a network change, a relay hiccup): wait for it before giving up.
            let deadline = (args["_wait_until"] as? Date) ?? Date().addingTimeInterval(20)
            guard Date() < deadline else { return done(false, "The phone is offline, so the app could not be installed.") }
            log("install of \(name) waits for the phone to come back")
            var retry = args
            retry["_wait_until"] = deadline
            DispatchQueue.main.asyncAfter(deadline: .now() + 1) { [weak self] in
                self?.installArtifact(artifact, data: data, args: retry, fromBuilder: fromBuilder, delivery: delivery, launchOnSuccess: launchOnSuccess, done)
            }
            return
        }
        let installPeer = phone?.key
        let started = Date()
        if let at = requestAt { timing["install_called_s"] = round(started.timeIntervalSince(at) * 10) / 10 }
        timing["name"] = name
        timing["bytes"] = data.count
        let python = data.starts(with: Data("#!/bin/python3".utf8))
        timing["language"] = python ? "python" : "rust"
        let finish: (Bool, String) -> Void = { [weak self] ok, error in
            guard let self else { return }
            let secs = Date().timeIntervalSince(started)
            self.timing["transfer_install_s"] = round(secs * 10) / 10
            if let at = self.requestAt { self.timing["installed_s"] = round(Date().timeIntervalSince(at) * 10) / 10 }
            self.log("installed \(name): \(ok) \(error) in \(String(format: "%.1f", secs)) s")
            if ok, let installPeer, installPeer == self.phone?.key {
                self.recordInstalledPhoneApp(name: name, title: title, bytes: data.count)
                if fromBuilder {
                    self.recordFirstApp(on: installPeer)
                }
                if launchOnSuccess {
                    self.openOnPhone(name)
                }
            }
            if ok, !self.afterInstall.isEmpty {
                let next = self.afterInstall.removeFirst()
                DispatchQueue.main.asyncAfter(deadline: .now() + 8) { self.log("typed request: \(next)"); self.agent.text(next, origin: .macText) }
            }
            done(ok, ok ? "Installed \(title) on the phone. It has an icon on the phone's Home screen and survives a restart; the user can tap Open \(title) in the agent."
                     : error == Self.unconfirmedInstall ? error : "The phone could not install it: \(error)")
        }
        let app = { [weak self] in
            guard let self, delivery == nil || (self.missionDelivery?.token == delivery && self.online) else { return }
            self.send(name: name, title: title, data: data, timeout: 90, request: delivery) { ok, error in finish(ok, error) }
        }
        if python && phonePython == nil {
            // Not known yet (the phone's hello may still be on its way): ask it.
            // Go on once, with the answer or after 15 s: the answer can be lost with the
            // link, and the phone's hello on reconnecting may say it first.
            var answered = false
            let proceed = { [weak self] (python: Bool?) in
                guard let self, !answered, delivery == nil || self.missionDelivery?.token == delivery else { return }
                answered = true
                if let python { self.phonePython = python }
                if self.phonePython == nil { self.phonePython = false }
                self.installArtifact(artifact, data: data, args: args, fromBuilder: fromBuilder, delivery: delivery, launchOnSuccess: launchOnSuccess, done)
            }
            appLists.append { o in
                if let https = o["python_https"] as? Bool { self.phonePythonHTTPS = https }
                proceed(o["python"] as? Bool)
            }
            link.send(["t": "apps"])
            DispatchQueue.main.asyncAfter(deadline: .now() + 15) { proceed(nil) }
            return
        }
        // Installed, but in use only after a restart: the app still goes, and the answer says so.
        let afterRestart = { (ok: Bool, error: String) in
            finish(ok, ok ? "Installed \(title) on the phone, but Python on the phone is new: ask the user to restart the phone (hold the power button) before opening \(title)." : error)
        }
        if python && pythonAfterRestart {
            send(name: name, title: title, data: data, timeout: 90, request: delivery) { ok, error in afterRestart(ok, error) }
        } else if python && (phonePython != true || (!phoneChecksPython && !pythonCurrent()) ||
                             (AppManifest.needsNetwork(data) && !(phonePythonHTTPS ?? pythonCurrent()))) {
            installPython { [weak self] ok, error in
                guard delivery == nil || self?.missionDelivery?.token == delivery else { return }
                guard ok else {
                    return finish(false, "Python could not be installed on the phone: \(error)" +
                                  (error.contains("no room") ? ". The phone's app space is full: say so; the voice agent can offer to remove apps." : ""))
                }
                if error == "after-restart" {
                    self?.send(name: name, title: title, data: data, timeout: 90, request: delivery) { ok, error in afterRestart(ok, error) }
                } else {
                    app()
                }
            }
        } else {
            app()
        }
    }

    /// The Python package for the phone's architecture (tools/build_python_package.py default_out):
    /// Older phones omit their architecture, so use the configured build target for them.
    private var pythonArch: String { phoneArch ?? ProcessInfo.processInfo.environment["VIOLET_ARCH"] ?? "aarch64" }
    private var pythonPackage: URL {
        let arch = pythonArch
        return repo.appendingPathComponent("build/python-package-https-v1-\(arch).vgz")
    }

    /// Which Python package (its SHA-256) this Mac last installed on each phone, by the phone's key.
    private var pythonSentFile: URL { support.appendingPathComponent("python-sent.json") }

    private func pythonSent() -> [String: String] {
        (try? Data(contentsOf: pythonSentFile)).flatMap { try? JSONSerialization.jsonObject(with: $0) as? [String: String] } ?? [:]
    }

    /// Whether the phone's Python is the package this Mac has now, for a phone that
    /// counts any /bin/python3 as Python: one that had another architecture's gets this one.
    private func pythonCurrent() -> Bool {
        guard let key = phone?.key, let sent = pythonSent()[key],
              let data = try? Data(contentsOf: pythonPackage) else { return false }
        return sent == sha256(data).hex
    }

    private var pythonWaiters: [String: [(Bool, String) -> Void]] = [:]

    /// Both a store download and an Agent build may need the same Python package.
    private func installPython(_ completion: @escaping (Bool, String) -> Void) {
        guard let peer = phone?.key, online else { return completion(false, "phone offline") }
        pythonWaiters[peer, default: []].append(completion)
        guard pythonWaiters[peer]?.count == 1 else { return }
        let done: (Bool, String) -> Void = { [weak self] ok, result in
            guard let self else { return }
            let waiters = self.pythonWaiters.removeValue(forKey: peer) ?? []
            for waiter in waiters {
                if self.phone?.key == peer { waiter(ok, result) } else { waiter(false, "phone changed") }
            }
        }
        let package = pythonPackage
        let arch = pythonArch
        let canBuildPackage = host.hasLocalCheckout
        log(phonePython == true ? "the phone's Python is not this Mac's package (another architecture or build): installing it again"
                                : "the phone has no Python yet: installing it first")
        DispatchQueue.global().async {
            var buildError = ""
            if !FileManager.default.fileExists(atPath: package.path) {
                guard canBuildPackage else {
                    DispatchQueue.main.async { done(false, "this phone needs a VioletOS system image with Python preinstalled") }
                    return
                }
                let p = Process()
                let py = HermeticToolchain.shared.pythonExecutable
                    ?? Emulator.python(in: self.repo)
                    ?? "/usr/bin/python3"
                p.executableURL = URL(fileURLWithPath: py)
                var env = HermeticToolchain.shared.buildEnvironment(
                    base: ProcessInfo.processInfo.environment,
                    workspace: self.workspace,
                    support: self.host.support
                )
                let home = NSHomeDirectory()
                let existingPath = env["PATH"] ?? "/usr/bin:/bin:/usr/sbin:/sbin"
                if (env["VIOLET_TOOLCHAIN_DIR"] ?? "").isEmpty {
                    env["PATH"] = "\(home)/.cargo/bin:\(home)/.local/bin:/opt/homebrew/bin:/usr/local/bin:\(existingPath)"
                } else {
                    env["PATH"] = "\(existingPath):\(home)/.cargo/bin:\(home)/.local/bin:/opt/homebrew/bin:/usr/local/bin"
                }
                env["VIOLET_ARCH"] = arch
                p.environment = env
                p.arguments = [self.repo.appendingPathComponent("tools/build_python_package.py").path, package.path]
                let errPipe = Pipe()
                p.standardOutput = FileHandle.nullDevice
                p.standardError = errPipe
                do {
                    try p.run()
                    p.waitUntilExit()
                    let errData = errPipe.fileHandleForReading.readDataToEndOfFile()
                    if p.terminationStatus != 0 {
                        buildError = (String(data: errData, encoding: .utf8) ?? "")
                            .split(whereSeparator: \.isNewline).last.map(String.init) ?? ""
                    }
                } catch {
                    DispatchQueue.main.async { done(false, "could not start the Python package builder") }
                    return
                }
            }
            let data = try? Data(contentsOf: package)
            DispatchQueue.main.async {
                guard self.phone?.key == peer, self.online else { return done(false, "phone disconnected") }
                guard let data, !data.isEmpty else {
                    let detail = buildError.isEmpty ? "tools/build_python_package.py" : buildError
                    return done(false, "the Python package is missing on the Mac (\(detail))")
                }
                let started = Date()
                self.send(name: "python", title: "Python", data: data, timeout: 600) { ok, error in
                    self.log("python package: \(ok ? (error == "after-restart" ? "installed; the phone unpacks it at its next start" : "installed") : "failed \(error)") in \(Int(Date().timeIntervalSince(started))) s")
                    guard self.phone?.key == peer else { return done(false, "phone changed") }
                    if ok {
                        if error == "after-restart" {
                            self.pythonRestartPeer = peer
                        } else {
                            self.phonePython = true
                            self.phonePythonHTTPS = true
                        }
                        var sent = self.pythonSent()
                        sent[peer] = sha256(data).hex
                        if let json = try? JSONSerialization.data(withJSONObject: sent) { try? json.write(to: self.pythonSentFile, options: .atomic) }
                    }
                    done(ok, error)
                }
            }
        }
    }

    /// Send a program (or a package) to the phone; `done` gets the phone's answer.
    /// A bulk record's payload: twelve direct-path fragments less its header.
    static let bulkPiece = 12 * 1200 - 64

    /// `request`: the delivery it belongs to, which the phone's answer names.
    private func send(name: String, title: String, data: Data, timeout: Double, request delivery: UUID? = nil, _ done: @escaping (Bool, String) -> Void) {
        guard installs[name] == nil else { return done(false, "an install for this app is already in progress") }
        let request = delivery ?? UUID()
        // Raw DEFLATE halves a Rust program; the phone's link is the slow part.
        let packed = (try? (data as NSData).compressed(using: .zlib) as Data) ?? data
        let deflated = packed.count < data.count * 9 / 10
        let wire = deflated ? packed : data
        // Bulk, in pieces of a dozen fragments: Violet's speech, stops and
        // replies go between them instead of waiting for the whole app.
        link.send(["t": "install", "name": name, "request": request.uuidString, "title": title, "size": wire.count, "bytes": data.count,
                   "encoding": deflated ? "deflate" : "none", "sha256": sha256(data).hex], bulk: true)
        var offset = 0
        while offset < wire.count {
            var body = Data()
            withUnsafeBytes(of: UInt32(offset).littleEndian) { body.append(contentsOf: $0) }
            body.append(wire[offset..<min(offset + Self.bulkPiece, wire.count)])
            link.send(kind: 0x30, body, bulk: true)
            offset += Self.bulkPiece
        }
        link.send(["t": "install_end"], bulk: true)
        log("sent \(name) (\(data.count) bytes, \(wire.count) on the wire)")
        installs[name] = (request, { o in
            let ok = o["ok"] as? Bool ?? false
            done(ok, ok && o["restart"] as? Bool == true ? "after-restart" : o["error"] as? String ?? "unknown error")
        })
        // The whole app is only queued by now, and a slow connection can still be sending it: give it 32 KB/s.
        DispatchQueue.main.asyncAfter(deadline: .now() + timeout + Double(wire.count) / 32_000) { [weak self] in
            guard self?.installs[name]?.0 == request else { return }
            if let (_, d) = self?.installs.removeValue(forKey: name) { d(["ok": false, "error": ["python", "violetfont"].contains(name) ? "the phone did not answer" : Self.unconfirmedInstall]) }
            self?.deliverReadyMission()
        }
    }

    private func saveRecording() {
        guard let pcm = recording else { return }
        var wav = Data("RIFF".utf8)
        func u32(_ v: UInt32) { withUnsafeBytes(of: v.littleEndian) { wav.append(contentsOf: $0) } }
        func u16(_ v: UInt16) { withUnsafeBytes(of: v.littleEndian) { wav.append(contentsOf: $0) } }
        u32(UInt32(36 + pcm.count)); wav.append(Data("WAVEfmt ".utf8)); u32(16); u16(1); u16(1); u32(16000); u32(32000); u16(2); u16(16)
        wav.append(Data("data".utf8)); u32(UInt32(pcm.count)); wav.append(pcm)
        try? wav.write(to: support.appendingPathComponent("mic.wav"))
    }

    /// Tests may install a program from anywhere under the checkout's build/.
    private func pendingInstallAllowed(_ path: URL) -> Bool {
        CommandLine.arguments.contains("--install") && path.path.hasPrefix(repo.resolvingSymlinksInPath().appendingPathComponent("build").path + "/")
    }

    private func finishTiming() {
        let line = (try? JSONSerialization.data(withJSONObject: timing)).flatMap { String(data: $0, encoding: .utf8) } ?? ""
        lastTiming = "\(timing["name"] ?? "app"): first open \(timing["opened_s"] ?? "?") s after the request (installed at \(timing["installed_s"] ?? "?") s)"
        log("timing \(line)")
        let file = support.appendingPathComponent("timings.jsonl")
        let lineData = Data((line + "\n").utf8)
        timingsLock.lock()
        defer { timingsLock.unlock() }
        if let h = try? FileHandle(forWritingTo: file) {
            h.seekToEndOfFile()
            h.write(lineData)
            try? h.close()
        } else {
            try? lineData.write(to: file, options: .atomic)
        }
        requestAt = nil
    }

    // MARK: status for tools and tests

    func log(_ s: String) {
        let line = "\(ISO8601DateFormatter().string(from: Date())) \(s)\n"
        let file = support.appendingPathComponent("agent.log")
        let lineData = Data(line.utf8)
        logLock.lock()
        defer { logLock.unlock() }
        if let h = try? FileHandle(forWritingTo: file) {
            h.seekToEndOfFile()
            h.write(lineData)
            try? h.close()
        } else {
            try? lineData.write(to: file, options: .atomic)
        }
    }

    private func writeStatus() {
        let summary = localModelsSummary
        let s: [String: Any] = [
            "relay": relayUp, "online": online, "phone": phone?.displayName ?? "", "codex": codexState,
            "direct": directPath ?? "", "architecture": phoneArch ?? "", "showing_code": host.showingCode != nil,
            "speech": speechState, "workspace": workspaceState, "activity": activity,
            "local_models_summary": summary.shortLabel,
            "local_models_running": summary.runningModels.map(\.name),
            "local_models_loaded": summary.loadedModels.map(\.name),
            "last_timing": lastTiming ?? "", "lines": lines.suffix(8).map { ($0.user ? "user: " : "agent: ") + $0.text },
        ]
        guard let d = try? JSONSerialization.data(withJSONObject: s, options: [.prettyPrinted, .sortedKeys]),
              d != lastWrittenStatusData else {
            return
        }
        lastWrittenStatusData = d
        let dest = support.appendingPathComponent("status.json")
        statusWriteQueue.async {
            try? d.write(to: dest, options: .atomic)
        }
    }

    // MARK: - Phone Apps & Live Control

    private struct CachedAppsPayload: Codable {
        var apps: [PhoneApp]
        var freeBytes: Int64?
        var pythonInstalled: Bool?
    }

    private func appsCacheURL(for phoneKey: String) -> URL {
        support.appendingPathComponent("apps-cache.json")
    }

    private func recordFirstApp(on phoneKey: String) {
        guard phoneKey == phone?.key, !hasMadeFirstApp else { return }
        hasMadeFirstApp = true
        host.recordFirstApp(phoneKey)
    }

    private func recognizePreviouslyBuiltApp(_ apps: [PhoneApp], on phoneKey: String) {
        guard !hasMadeFirstApp else { return }
        let resources = FileManager.default
        let found = apps.contains { app in
            guard !app.builtIn, let bytes = app.bytes, bytes > 0,
                  app.name != "example", app.name != "tally",
                  app.name.range(of: #"^[a-z0-9_-]{1,12}$"#, options: .regularExpression) != nil else { return false }
            return resources.fileExists(atPath: workspace.appendingPathComponent("python/\(app.name)/main.py").path)
                || resources.fileExists(atPath: workspace.appendingPathComponent("apps/\(app.name)/Cargo.toml").path)
        }
        if found { recordFirstApp(on: phoneKey) }
    }

    private func loadCachedPhoneApps() {
        guard let key = phone?.key,
              let data = try? Data(contentsOf: appsCacheURL(for: key)),
              let cached = try? JSONDecoder().decode(CachedAppsPayload.self, from: data) else { return }
        phoneApps = cached.apps
        phoneAppsHasSnapshot = true
        phoneAppsSyncedLive = false
        phoneAppsFreeBytes = cached.freeBytes
        phoneAppsPythonInstalled = cached.pythonInstalled
        recognizePreviouslyBuiltApp(cached.apps, on: key)
    }

    @MainActor func recordStudioInstalledApp(name: String, title: String, bytes: Int) {
        recordInstalledPhoneApp(name: name, title: title, bytes: bytes)
    }

    /// Preferred workspace for App Studio edits & builds on this phone.
    var studioWorkspaceURL: URL {
        UserAppWorkspaceHelper.isWorkspace(workspace)
            ? workspace
            : HermeticToolchain.shared.userAppStudio.studioWorkspace
    }

    private func recordInstalledPhoneApp(name: String, title: String, bytes: Int) {
        let pkg = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !pkg.isEmpty, !PhoneAppCatalog.internalPackages.contains(pkg.lowercased()) else { return }
        let cleanTitle = title.trimmingCharacters(in: .whitespacesAndNewlines)
        let app = PhoneApp(name: pkg, title: cleanTitle.isEmpty ? pkg : cleanTitle,
                           bytes: max(bytes, 1), builtIn: false, runningOnPhone: false)
        if let idx = phoneApps.firstIndex(where: { $0.name.lowercased() == pkg.lowercased() }) {
            phoneApps[idx] = app
        } else {
            phoneApps.append(app)
        }
        phoneAppsHasSnapshot = true
        saveCachedPhoneApps()
    }

    private func recordUninstalledPhoneApp(name: String) {
        let pkg = name.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !pkg.isEmpty else { return }
        phoneApps.removeAll { $0.name.lowercased() == pkg }
        saveCachedPhoneApps()
    }

    private func saveCachedPhoneApps() {
        guard let key = phone?.key else { return }
        let payload = CachedAppsPayload(apps: phoneApps, freeBytes: phoneAppsFreeBytes, pythonInstalled: phoneAppsPythonInstalled)
        if let data = try? JSONEncoder().encode(payload) {
            try? data.write(to: appsCacheURL(for: key), options: .atomic)
        }
    }

    func refreshPhoneApps() {
        guard online, !phoneAppsSyncing else { return }
        phoneAppsSyncing = true
        let activeKey = phone?.key

        var installedRaw: [(name: String, title: String, bytes: Int)] = []
        var freeBytes: Int64?
        var pyInstalled: Bool?
        var homeRaw: [(package: String, label: String)] = []
        var gotApps = false
        var receivedApps = false
        var gotHome = false

        func finishIfReady() {
            guard gotApps && gotHome else { return }
            phoneAppsSyncing = false
            guard phone?.key == activeKey else { return }
            guard receivedApps else {
                // `{"t":"apps"}` timed out: preserve any cached inventory rather than overwriting it with built-in-only data.
                phoneAppsSyncedLive = false
                return
            }
            let merged = PhoneAppCatalog.merge(homeApps: homeRaw, installed: installedRaw, running: [], installedKnown: true)
            phoneApps = merged
            phoneAppsHasSnapshot = true
            phoneAppsSyncedLive = true
            phoneAppsFreeBytes = freeBytes
            phoneAppsPythonInstalled = pyInstalled
            saveCachedPhoneApps()
            if let activeKey { recognizePreviouslyBuiltApp(merged, on: activeKey) }
            log("apps: synced \(merged.count) phone apps")
        }

        // 1. Installed package metadata (`{"t":"apps"}`)
        var handledApps = false
        appLists.append { o in
            guard !handledApps else { return }
            handledApps = true
            receivedApps = true
            let list = o["apps"] as? [[String: Any]] ?? []
            installedRaw = list.compactMap { item in
                guard let name = item["name"] as? String else { return nil }
                return (name, item["title"] as? String ?? name, item["bytes"] as? Int ?? 0)
            }
            if let f = o["free"] as? Int64 { freeBytes = f }
            else if let f = o["free"] as? Int { freeBytes = Int64(f) }
            if let py = o["python"] as? Bool { pyInstalled = py }
            gotApps = true
            finishIfReady()
        }
        link.send(["t": "apps"])
        DispatchQueue.main.asyncAfter(deadline: .now() + 8) {
            guard !handledApps else { return }
            handledApps = true
            gotApps = true
            finishIfReady()
        }

        // 2. Full `/apps/.home` listing (`list_apps`) including built-in apps (`ladybird`, `settings`, etc.)
        let listId = nextPhoneCall
        nextPhoneCall += 1
        phoneCalls[listId] = { o in
            let res = o["result"] as? [String: Any] ?? [:]
            let list = res["apps"] as? [[String: Any]] ?? []
            homeRaw = list.compactMap { item in
                guard let pkg = item["package"] as? String else { return nil }
                return (pkg, item["label"] as? String ?? pkg)
            }
            gotHome = true
            finishIfReady()
        }
        link.send(["t": "phone", "id": listId, "action": "list_apps", "args": [String: Any]()])
        DispatchQueue.main.asyncAfter(deadline: .now() + 8) { [weak self] in
            self?.phoneCalls.removeValue(forKey: listId)?(["result": ["status": "timeout"]])
        }
    }

    /// Opens an app via the lightweight `"open"` control packet without requesting screen-sharing consent.
    @MainActor
    func launchAppDirectly(_ name: String, completion: @escaping (Bool, String?) -> Void) {
        guard online else {
            completion(false, "Phone is offline.")
            return
        }
        guard opens[name] == nil else {
            completion(false, "An open request for \(name) is already pending.")
            return
        }
        log("opening \(name) on the phone")
        let request = UUID()
        opens[name] = (request, { o in
            let ok = o["ok"] as? Bool == true
            if ok {
                completion(true, nil)
            } else {
                let err = o["error"] as? String ?? "Could not launch \(name)."
                completion(false, err)
            }
        })
        link.send(["t": "open", "name": name])
        DispatchQueue.main.asyncAfter(deadline: .now() + 15) { [weak self] in
            guard let self, self.opens[name]?.0 == request else { return }
            self.opens.removeValue(forKey: name)?.1(["ok": false, "error": "Timed out launching \(name)."])
        }
    }

    func openAppOnPhone(_ name: String, completion: ((Bool, NSImage?, String?, String?) -> Void)? = nil) {
        guard online else {
            completion?(false, nil, nil, "Phone is offline.")
            return
        }
        activeMirrorError = nil
        activeMirrorStatus = "Opening \(name) on phone…"
        let callId = nextPhoneCall
        nextPhoneCall += 1
        phoneCalls[callId] = { [weak self] o in
            guard let self else { return }
            let res = o["result"] as? [String: Any] ?? [:]
            let status = res["status"] as? String ?? "failed"
            if status == "opened" {
                let obs = res["observation"] as? [String: Any] ?? [:]
                let parsed = self.applyScreenshotObservation(obs)
                completion?(true, parsed.image, parsed.package, parsed.error)
            } else {
                let reason = res["reason"] as? String ?? res["errorCode"] as? String ?? "Could not open \(name)."
                self.activeMirrorError = reason
                self.activeMirrorStatus = ""
                completion?(false, nil, nil, reason)
            }
        }
        link.send(["t": "phone", "id": callId, "action": "open_app", "args": ["app": name]])
        DispatchQueue.main.asyncAfter(deadline: .now() + 12) { [weak self] in
            self?.phoneCalls.removeValue(forKey: callId)?(["result": ["status": "timeout", "reason": "Timed out opening \(name)"]])
        }
    }

    func capturePhoneScreen(_ completion: @escaping (Bool, String?) -> Void) {
        guard online else {
            completion(false, "Phone is offline.")
            return
        }
        let callId = nextPhoneCall
        nextPhoneCall += 1
        phoneCalls[callId] = { [weak self] o in
            guard let self else { return }
            let res = o["result"] as? [String: Any] ?? [:]
            let parsed = self.applyScreenshotObservation(res)
            if parsed.image != nil {
                completion(true, nil)
            } else {
                completion(false, parsed.error ?? "Screen unavailable.")
            }
        }
        link.send(["t": "phone", "id": callId, "action": "screenshot", "args": [String: Any]()])
        DispatchQueue.main.asyncAfter(deadline: .now() + 10) { [weak self] in
            self?.phoneCalls.removeValue(forKey: callId)?(["result": ["status": "timeout", "errorCode": "Phone screenshot timed out"]])
        }
    }

    private func applyScreenshotObservation(_ obs: [String: Any]) -> (image: NSImage?, package: String?, dw: Int, dh: Int, error: String?) {
        let status = obs["status"] as? String ?? ""
        if status == "ok",
           let b64 = obs["imageBase64"] as? String,
           let data = Data(base64Encoded: b64),
           let img = NSImage(data: data) {
            let pkg = obs["packageName"] as? String
            let dw = obs["displayWidth"] as? Int ?? 720
            let dh = obs["displayHeight"] as? Int ?? 1600
            activeMirrorFrame = img
            if let pkg { activeMirrorPackage = pkg }
            activeMirrorError = nil
            activeMirrorStatus = ""
            return (img, pkg, dw, dh, nil)
        }
        let err = obs["errorCode"] as? String ?? obs["reason"] as? String ?? "Screen unavailable"
        activeMirrorError = err
        activeMirrorStatus = ""
        return (nil, nil, 720, 1600, err)
    }

    func sendPhoneGesture(points: [Int], completion: @escaping (Bool, String?) -> Void) {
        guard online else {
            completion(false, "Phone is offline.")
            return
        }
        let callId = nextPhoneCall
        nextPhoneCall += 1
        phoneCalls[callId] = { o in
            let res = o["result"] as? [String: Any] ?? [:]
            let ok = res["status"] as? String == "gesture_dispatched"
            let reason = res["reason"] as? String ?? res["errorCode"] as? String
            completion(ok, ok ? nil : (reason ?? "Gesture failed"))
        }
        link.send(["t": "phone", "id": callId, "action": "gesture", "args": ["points": points]])
        DispatchQueue.main.asyncAfter(deadline: .now() + 8) { [weak self] in
            self?.phoneCalls.removeValue(forKey: callId)?(["result": ["status": "timeout", "reason": "Gesture timed out"]])
        }
    }

    func sendPhoneHome(_ completion: ((Bool) -> Void)? = nil) {
        guard online else {
            completion?(false)
            return
        }
        let callId = nextPhoneCall
        nextPhoneCall += 1
        phoneCalls[callId] = { o in
            let res = o["result"] as? [String: Any] ?? [:]
            completion?(res["status"] as? String == "action_accepted")
        }
        link.send(["t": "phone", "id": callId, "action": "home", "args": [String: Any]()])
        DispatchQueue.main.asyncAfter(deadline: .now() + 8) { [weak self] in
            self?.phoneCalls.removeValue(forKey: callId)?(["result": ["status": "timeout"]])
        }
    }

    func uninstallPhoneApp(_ name: String, completion: @escaping (Bool, String) -> Void) {
        guard online else {
            completion(false, "Phone is offline.")
            return
        }
        removals[name] = { o in
            let ok = o["ok"] as? Bool ?? false
            completion(ok, ok ? "Removed \(name)" : (o["error"] as? String ?? "Could not uninstall \(name)"))
        }
        link.send(["t": "uninstall", "name": name])
        DispatchQueue.main.asyncAfter(deadline: .now() + 15) { [weak self] in
            if let done = self?.removals.removeValue(forKey: name) {
                done(["ok": false, "error": "The phone did not answer."])
            }
        }
    }

    func hostAgentUIString() -> String {
        let phase: String
        switch activity {
        case "speaking": phase = "speaking"
        case "thinking", "building": phase = "connecting"
        default: phase = speechState.lowercased().contains("muted") ? "muted" : (speechState.lowercased().contains("standby") ? "idle" : "listening")
        }
        return "1|\(phase)|0"
    }

    func hostAgentLineString() -> String {
        let raw = lines.last?.text ?? speechState
        return raw.replacingOccurrences(of: "\n", with: " ").trimmingCharacters(in: .whitespaces).replacingOccurrences(of: " ", with: "~")
    }

    func triggerHostAgentCommand(_ verb: String) {
        switch verb {
        case "talk":
            voiceSession.setListening(true, explicitToggle: true, endSession: false, on: agent)
        case "mute":
            voiceSession.setListening(false, explicitToggle: true, endSession: false, on: agent)
        case "barge":
            agent.interrupt()
            voiceSession.setListening(true, explicitToggle: true, endSession: false, on: agent)
        case "end":
            agent.interrupt()
            voiceSession.setListening(false, explicitToggle: true, endSession: true, on: agent)
        default:
            break
        }
        macRunner.updateAgentState(ui: hostAgentUIString(), line: hostAgentLineString())
    }
}

/// A QR code as a PNG, a few pixels per module, with its quiet zone.
func qrPNG(_ text: String, scale: CGFloat = 12) -> Data? {
    guard let f = CIFilter(name: "CIQRCodeGenerator") else { return nil }
    f.setValue(Data(text.utf8), forKey: "inputMessage")
    f.setValue("M", forKey: "inputCorrectionLevel")
    guard let img = f.outputImage?.transformed(by: CGAffineTransform(scaleX: scale, y: scale)) else { return nil }
    let rep = NSBitmapImageRep(ciImage: img)
    return rep.representation(using: .png, properties: [:])
}
