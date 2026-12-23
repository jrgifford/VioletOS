// The agent's state, apart from how it is drawn: what was said, the runs and builds between the words, follow-ups
// queued while it works, and the adapter that reads all of it from an AgentModel. AgentView.swift draws it.
import AppKit
import Combine
import SwiftUI

// MARK: state

struct ConversationState {
    var agentName = "Violet"
    var phoneName = "your phone"
    var online = false
    var discreet = false
    var canCompose = false
    /// a message sent now is answered (canCompose also holds while ChatGPT is still starting)
    var chatReady = false
    var composeHint = "Available when the models are running"
    var items: [ConversationItem] = []
    /// the reply being written now
    var streaming: String?
    var live: LiveRun?
    /// what the phone's microphone is hearing now
    var heard = ""
    var queued: [QueuedMessage] = []
    var notice: String?
    /// the reply that has just finished streaming: it takes the place of the streamed words without a transition,
    /// and the ring that spoke it settles over it and fades
    var settledID: String?
    /// the minds the agent can use, for the model menu in the composer
    var models: [ModelChoice] = []
    /// the chosen provider's own models, when it has a choice of them (ChatGPT on this Mac)
    var modelOptions: ModelOptions?
    /// how hard the chosen model thinks, when it can be chosen (ChatGPT on this Mac)
    var thinking: ThinkingChoice?
    /// an old chat, read but not written in
    var readOnly = false
    /// the mission this chat took on
    var mission: Mission?
    /// one more for each message sent here that ended without an answer
    var failures = 0
    /// signed in to ChatGPT (nil: not known yet)
    var chatGPT: Bool?
    /// signed in to Google Antigravity (nil: not known yet)
    var antigravity: Bool?
    /// the phone's screen as it is now (its mirror), when the Mac has it: a build shows it beside its steps
    var screen: NSImage?
    /// the paired phone's synced or cached app inventory, used to reconcile Your apps across relaunches and chat switches
    var phoneApps: PhoneAppInventory = .unpaired
    /// the paired phone's app workspace, used to find local shareable artifacts for installed apps
    var appsWorkspace: URL? = nil
}

/// A provider's own models, for the menu under it, and what picking one does.
struct ModelOptions {
    var heading: String?
    let models: [ModelChoice]
    /// the model's part of the composer's key
    var keyLabel: String?
    var notes: [String] = []
    /// when the list was checked, or why it could not be
    var status: String?
    var refresh: (() -> Void)?
    /// the menu was opened
    var opened: () -> Void = {}
    let pick: (String) -> Void
}

extension ModelDecision {
    /// This decision as the composer's menu (nil: the provider has no models to choose from).
    func options(_ backend: ModelProvider, _ choices: ModelChoices, path: ChatPath) -> ModelOptions? {
        guard canRefresh || !notes.isEmpty else { return nil }
        let refresh: (ListGate.Why) -> Void = {
            switch backend {
            case .bro: choices.refreshBro($0)
            case .antigravity: choices.refreshAntigravityModels($0)
            default: choices.refreshModels($0)
            }
        }
        return ModelOptions(heading: heading,
                            models: rows.map { ModelChoice(id: $0.id, name: $0.name, line: $0.line, selected: $0.selected, unavailable: $0.unavailable) },
                            keyLabel: keyLabel, notes: notes, status: status, refresh: canRefresh ? { refresh(.person) } : nil,
                            opened: { refresh(.stale) }, pick: { choices.choose(backend, model: $0, path: path) })
    }
}

struct LiveRun: Equatable {
    var detail: String
    var started: Date
    var steps: [String]
}


struct ConversationItem: Identifiable {
    enum Kind {
        case message(user: Bool, text: String, linkURL: String?, linkLabel: String?)
        case run(seconds: Double, steps: [String], stopped: Bool)
        case build(BuildCardState)
        case approval(ApprovalState)
        /// an app the agent proposes to build: its name and what it is
        case proposal(title: String, brief: String)
        /// the agent's plan for a piece of work: its steps, in order
        case plan([String])
    }
    let id: String
    let at: Date
    let kind: Kind
    /// when it was first said, when a chat taken up again dates it anew
    var saidAt: Date? = nil
}

struct BuildCardState: Equatable {
    enum Status: Equatable { case queued, running, done, failed, stopped }
    static let stages = ["you say it", "the store", "it writes it", "it builds it", "on your phone", "you share it"]

    var title: String
    var status: Status
    var position: Double
    var detail: String
    var steps: [String]
    var seconds: Double?
    var started: Date?
    var canStop = false
    var retryLabel: String?
    /// the source as it is being written, when the Mac can read it
    var code: String?
    /// on the phone at the end (false: written on the Mac, waiting for a phone to install it on)
    var installed = true
    /// the app's name on the phone (python/NAME), to open it there
    var appName: String?
    /// written by the Mac chat, whose steps are always the same four
    var macPlan = false
    /// the app as one installable file, when the Mac built it: what "Share with a friend" sends
    var file: URL?
    /// the paired phone key this build belongs to, if scoped to a specific device
    var deviceID: String? = nil

    static func == (a: Self, b: Self) -> Bool {
        a.title == b.title && a.status == b.status && a.position == b.position && a.detail == b.detail && a.steps == b.steps
            && a.seconds == b.seconds && a.started == b.started && a.canStop == b.canStop && a.retryLabel == b.retryLabel
            && a.code == b.code && a.installed == b.installed && a.appName == b.appName && a.file == b.file
            && a.deviceID == b.deviceID && a.macPlan == b.macPlan
    }
}

struct ApprovalState: Equatable {
    var title: String
    var detail: String
    var reason: String
}

struct ConversationActions {
    /// False when it may not go now: the caller keeps the words.
    var send: (String) -> Bool = { _ in false }
    /// Cmd-Return: wait for the agent to finish, then send
    var queue: (String) -> Void = { _ in }
    var sendNow: (UUID) -> Void = { _ in }
    var removeQueued: (UUID) -> Void = { _ in }
    /// takes up an earlier chat (nil: earlier chats can only be read)
    var resume: (([SavedLine]) -> Void)? = nil
    /// signs in to ChatGPT, or out of it
    var signIn: (() -> Void)? = nil
    var connectCloud: (() -> Void)? = nil
    var signOut: (() -> Void)? = nil
    /// signs in to Google Antigravity, or out of it
    var connectAntigravity: (() -> Void)? = nil
    var signOutAntigravity: (() -> Void)? = nil
    /// the ChatGPT account signed in
    var accountName: String? = nil
    /// Opens an app by its name on the phone with this key (nil: the phone shown now).
    var openApp: (String, String?) -> Void = { _, _ in }
    var stopBuild: (String) -> Void = { _ in }
    /// Returns whether it started. Otherwise it could only be asked for again: that is in the message field.
    var retryBuild: (String) -> Bool = { _ in false }
    var approve: (String, Bool) -> Void = { _, _ in }
    var deny: (String) -> Void = { _ in }
    var pickModel: (String) -> Void = { _ in }
    var addModel: () -> Void = {}
    /// a new chat was opened
    var newChat: () -> Void = {}
    /// build an app on the paired phone (nil: no phone that can build yet)
    var build: ((_ title: String, _ brief: String) -> Void)?
    /// pair a phone (or the emulator)
    var pair: () -> Void = {}
    /// the one thing that would let it answer (sign in to ChatGPT), shown under the composer
    var fix: (label: String, run: () -> Void)?
}

// MARK: from the model

/// What the view keeps about a phone's conversation that the model does not: finished runs and queued follow-ups.
/// One per phone, so it outlives switching between sections.
final class ConversationLedger: ObservableObject {
    struct Run { let started: Date; let seconds: Double; let steps: [String]; let stopped: Bool }

    @Published private(set) var runs: [Run] = []
    @Published private(set) var live: LiveRun?
    @Published private var followUps = FollowUps()
    var queued: [QueuedMessage] { followUps.messages }
    /// the agent line that ended a stream
    @Published private(set) var settledID: String?
    private var streamedAt: Date?
    private var watchLines: AnyCancellable?
    private var watchStream: AnyCancellable?
    private var watchReset: AnyCancellable?
    private weak var model: AgentModel?
    private var watch: AnyCancellable?
    private static var ledgers: [ObjectIdentifier: ConversationLedger] = [:]

    static func of(_ model: AgentModel) -> ConversationLedger {
        if let ledger = ledgers[ObjectIdentifier(model)] { return ledger }
        let ledger = ConversationLedger(model)
        ledgers[ObjectIdentifier(model)] = ledger
        return ledger
    }

    static func sourceKey(for model: AgentModel) -> String {
        guard let phone = model.phone else { return "device" }
        return phone.isEmulator ? "emulator" : "physical:\(phone.key)"
    }

    private init(_ model: AgentModel) {
        self.model = model
        watch = model.$textTurnStatus.removeDuplicates().sink { [weak self] status in self?.update(status) }
        watchStream = model.$replyText.sink { [weak self] replies in
            if replies.values.contains(where: { !$0.isEmpty }) { self?.streamedAt = Date() }
        }
        watchLines = model.$lines.sink { [weak self, weak model] lines in
            guard let self else { return }
            if let model {
                let sourceKey = Self.sourceKey(for: model)
                let mapped = lines.map {
                    UnifiedChatSourceLine(
                        id: $0.id.uuidString,
                        user: $0.user,
                        text: $0.text,
                        at: $0.at,
                        sourceKey: sourceKey
                    )
                }
                ChatStore.of(model).syncSource(key: sourceKey, lines: mapped) {
                    Mission.named($0)?.name
                }
            }
            guard let last = lines.last, !last.user, let at = self.streamedAt,
                  Date().timeIntervalSince(at) < 2 else { return }
            self.settledID = last.id.uuidString
            self.streamedAt = nil
        }
        watchReset = NotificationCenter.default.publisher(
            for: HostModel.unifiedChatResetNotification,
            object: model.host
        ).sink { [weak self] _ in
            self?.resetForNewChat()
        }
    }

    func resetForNewChat() {
        followUps = FollowUps()
        live = nil
        settledID = nil
        streamedAt = nil
    }

    private func update(_ status: AgentModel.TextTurnStatus) {
        switch status {
        case .connecting, .sending:
            if live == nil { live = LiveRun(detail: status == .connecting ? "connecting" : "sending", started: Date(), steps: []) }
        case .working(let detail):
            let text = detail.trimmingCharacters(in: .whitespacesAndNewlines)
            var run = live ?? LiveRun(detail: "", started: Date(), steps: [])
            if !text.isEmpty && run.steps.last != text { run.steps.append(text) }
            run.detail = text.isEmpty ? "working" : text
            live = run
        case .idle, .interrupted:
            if let run = live {
                let seconds = Date().timeIntervalSince(run.started)
                if seconds >= 2 || !run.steps.isEmpty {
                    runs.append(Run(started: run.started, seconds: seconds, steps: run.steps, stopped: status == .interrupted))
                }
            }
            live = nil
            continueQueue()
        }
    }

    var busy: Bool { live != nil }

    func hold() { followUps.hold() }
    func releaseHold() { followUps.release() }
    func release() { followUps.release(); continueQueue() }
    func putBack(_ texts: [String]) { if !texts.isEmpty { followUps.putBack(texts) } }

    /// Return: send now, even while it works. False when it may not go.
    @discardableResult
    func send(_ text: String) -> Bool {
        guard model?.userTurn(text) == true else { return false }
        followUps.release()
        return true
    }

    /// Cmd-Return: wait in line while it works; sent when it is done.
    func queue(_ text: String) {
        if busy || !send(text) { followUps.messages.append(QueuedMessage(text: text)) }
    }

    func sendNow(_ id: UUID) {
        guard let i = queued.firstIndex(where: { $0.id == id }), send(queued[i].text) else { return }
        remove(id)
    }

    func remove(_ id: UUID) { followUps.messages.removeAll { $0.id == id } }

    /// What waits here, for the typed chat when it takes over; and the other way.
    func takeQueued() -> [QueuedMessage] { followUps.takeAll() }
    var queueHeld: Bool { followUps.held }
    func take(_ messages: [QueuedMessage], held: Bool) {
        followUps.take(messages, held: held)
        continueQueue()
    }

    func continueQueue() {
        guard let next = followUps.next(busy: busy), let model, model.takesFollowUp, model.composer.canCompose,
              !model.usesTypedChat, model.userTurn(next.text) else { return }
        remove(next.id)
    }
}

/// Observes all paired device tenants and `MacChat.shared` conversation streams so turns from Mac,
/// emulator, and physical Violet phone(s) update the single unified conversation immediately without
/// triggering 60 Hz SwiftUI redraws from the emulator framebuffer.
final class UnifiedConversationObserver: ObservableObject {
    private static var observers: [ObjectIdentifier: UnifiedConversationObserver] = [:]

    static func of(_ host: HostModel) -> UnifiedConversationObserver {
        let key = ObjectIdentifier(host)
        if let existing = observers[key] { return existing }
        let observer = UnifiedConversationObserver(host: host)
        observers[key] = observer
        return observer
    }

    private unowned let host: HostModel
    private var hostSub: AnyCancellable?
    private var macSubs: [AnyCancellable] = []
    private var tenantSubs: [String: [AnyCancellable]] = [:]

    private init(host: HostModel) {
        self.host = host
        let mac = MacChat.shared
        macSubs = [
            mac.$lines.sink { [weak self] lines in
                self?.syncMacLines(lines)
                self?.objectWillChange.send()
            },
            mac.$streaming.sink { [weak self] _ in self?.objectWillChange.send() },
            mac.$thinking.sink { [weak self] _ in self?.objectWillChange.send() },
            mac.$queued.sink { [weak self] _ in self?.objectWillChange.send() },
            mac.$builds.sink { [weak self] _ in self?.objectWillChange.send() },
            mac.$status.sink { [weak self] _ in self?.objectWillChange.send() },
            mac.$settledID.sink { [weak self] _ in self?.objectWillChange.send() },
            Emulator.shared.$state.removeDuplicates().sink { [weak self] _ in self?.objectWillChange.send() },
        ]
        hostSub = host.$tenants.sink { [weak self] tenants in
            self?.bindTenants(tenants)
            self?.objectWillChange.send()
        }
        bindTenants(host.tenants)
        syncMacLines(mac.lines)
    }

    private func syncMacLines(_ lines: [MacChat.Line]) {
        guard PreviewScreen.requested == nil, Snapshot.directory == nil else { return }
        let mapped = lines.map {
            $0.source("mac")
        }
        ChatStore.forSupport(host.support).syncSource(key: "mac", lines: mapped) {
            Mission.named($0)?.name
        }
    }

    private func bindTenants(_ tenants: [String: AgentModel]) {
        let activeKeys = Set(tenants.keys)
        for staleKey in tenantSubs.keys where !activeKeys.contains(staleKey) {
            tenantSubs.removeValue(forKey: staleKey)
        }
        for (key, tenant) in tenants {
            guard tenantSubs[key] == nil else { continue }
            let ledger = ConversationLedger.of(tenant)
            tenantSubs[key] = [
                tenant.$lines.sink { [weak self] _ in self?.objectWillChange.send() },
                tenant.$heard.sink { [weak self] _ in self?.objectWillChange.send() },
                tenant.$replyText.sink { [weak self] _ in self?.objectWillChange.send() },
                tenant.$textTurnStatus.sink { [weak self] _ in self?.objectWillChange.send() },
                tenant.$tasks.sink { [weak self] _ in self?.objectWillChange.send() },
                tenant.$missionBook.sink { [weak self] _ in self?.objectWillChange.send() },
                tenant.$missionBuildError.removeDuplicates().sink { [weak self] _ in self?.objectWillChange.send() },
                tenant.$online.sink { [weak self] _ in self?.objectWillChange.send() },
                tenant.$phoneApps.sink { [weak self] _ in self?.objectWillChange.send() },
                tenant.$phoneAppsSyncing.sink { [weak self] _ in self?.objectWillChange.send() },
                tenant.typedChat.objectWillChange.sink { [weak self] _ in self?.objectWillChange.send() },
                tenant.$backendKind.sink { [weak self] _ in self?.objectWillChange.send() },
                tenant.$agentName.sink { [weak self] _ in self?.objectWillChange.send() },
                ledger.objectWillChange.sink { [weak self] _ in self?.objectWillChange.send() },
            ]
        }
    }
}

/// The unified conversation across the Mac app, bundled emulator, and paired physical Violet phone(s).

struct LiveConversation: View {
    @ObservedObject var model: AgentModel
    @ObservedObject var ledger: ConversationLedger
    @ObservedObject var chats: ChatStore
    @ObservedObject private var observer: UnifiedConversationObserver
    /// ChatGPT on this Mac, which talks when the phone's own agent is not running here
    @ObservedObject private var mac: MacChat
    @ObservedObject private var onboarding = AppDelegate.shared.onboarding
    @ObservedObject private var host = AppDelegate.shared

    let discreet: Bool
    @Binding var draft: String
    let pair: () -> Void
    @State private var addingModel = false

    init(model: AgentModel, discreet: Bool, draft: Binding<String>, pair: @escaping () -> Void) {
        self.model = model
        self.mac = model.typedChat
        self.ledger = ConversationLedger.of(model)
        self.chats = ChatStore.of(model)
        self.observer = UnifiedConversationObserver.of(model.host)
        self.discreet = discreet
        self._draft = draft
        self.pair = pair
    }

    var body: some View {
        AgentShell(state: state, actions: actions, chats: chats, draft: $draft, phone: sidebarPhone, pair: pair) {
            if let phone = model.phone { PhoneDetails(model: model, phone: phone, pair: pair) }
        }
        .sheet(isPresented: $addingModel) { AddModelSheet(model: model, close: { addingModel = false }) }
        // ChatGPT is the one talking here: it starts now, not with the first message, so the chat is ready to be told so
        .onAppear { if useMac { model.prepareTypedChat(); mac.start() } }
         .onChange(of: useMac) { _, now in
            if now { model.prepareTypedChat(); mac.start() }
            else { model.activateVoiceConversation() }
        }
        .onChange(of: mac.status) { _, now in if useMac && now == .off { mac.start() } }
        // apps written on this Mac before the phone was paired are built on it now, once the target phone is ready
        .task(id: handoffReadinessKey) {
            let ready = model.online || (Emulator.shared.ramInspector.isAttached && model.phoneHelloDone)
            guard ready, let key = model.phone?.key else { return }
            mac.handOff(installer, phoneKey: key)
        }
    }

    private var handoffReadinessKey: String {
        let ready = model.online || (Emulator.shared.ramInspector.isAttached && model.phoneHelloDone)
        return "\(model.phone?.key ?? ""):\(ready):\(Emulator.shared.state)"

    }

    private var sidebarPhone: SidebarPhone {
        let working = model.buildingApp || (model.textTurnStatus != .idle && model.textTurnStatus != .interrupted)
        return SidebarPhone(name: model.phone?.displayName ?? "Your phone", online: model.online,
                            state: model.buildingApp ? "building" : working ? "thinking" : (model.online ? "here" : "away"),
                            working: working)
    }

    private var models: [ModelChoice] {
        AgentModelChoices.liveChoices(
            backendKind: model.backendKind,
            signedIn: model.codexSignIn == .signedIn,
            antigravitySignedIn: model.antigravitySignIn == .signedIn,
            hasBroPairToken: BroAgent.hasPairToken()
        )
    }

    private var allTenants: [AgentModel] {
        var list = host.tenants.sorted { $0.key < $1.key }.map(\.value)
        if !list.contains(where: { $0 === model }) {
            list.insert(model, at: 0)
        }
        return list
    }

    private var prioritizedTenants: [AgentModel] {
        [model] + allTenants.filter { $0 !== model }
    }

    private var state: ConversationState {
        var s = ConversationState()
        let tenants = prioritizedTenants
        let activeSpeakerTenant = tenants.first { tenant in
            !tenant.heard.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                || tenant.streamingReply != nil
                || ConversationLedger.of(tenant).live != nil
        } ?? model
        switch activeSpeakerTenant.backendKind {
        case .bro: s.agentName = "Bro"
        case .codex: s.agentName = "ChatGPT"
        case .antigravity: s.agentName = "Antigravity"
        case .local: s.agentName = activeSpeakerTenant.agentName
        }
        s.phoneName = model.phone?.displayName ?? "your phone"
        s.online = model.online || tenants.contains(where: \.online)
        s.discreet = discreet
        // one yes or no for the composer, the queue and the sendMacChat hook
        let composer = model.composer
        s.canCompose = composer.canCompose
        s.chatReady = composer.canCompose
        s.composeHint = composer.hint
        // local models alone were chosen at setup: while they arrive, say so (nothing asks for ChatGPT)
        if localOnly, !model.canCompose {
            s.composeHint = model.localSetupHint ?? (host.modelInstallSnapshot.localVoiceGroup.phase.isTerminalReady
                ? LocalWait.starting : LocalWait.waiting(host.modelInstallSnapshot).hint)
        }
        let anyHeard = tenants.map(\.heard).first { !$0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty } ?? model.heard
        let anyTenantStreaming = tenants.compactMap(\.streamingReply).first
        let anyTenantLive = tenants.compactMap { ConversationLedger.of($0).live }.first
        s.heard = anyHeard
        s.streaming = anyTenantStreaming
        s.live = anyTenantLive
        s.queued = ledger.queued
        s.settledID = ledger.settledID
        s.models = models
        s.screen = model.activeMirrorFrame
        s.phoneApps = model.phoneAppsInventory
        s.appsWorkspace = model.workspace
        let provider = ModelProvider(rawValue: model.backendKind.rawValue) ?? .local
        let path: ChatPath = useMac ? .typedChat : .voiceWorker
        let decision = model.modelDecision
        s.modelOptions = decision.options(provider, host.modelChoices, path: path)
        s.thinking = decision.thinking(provider, host.modelChoices, path: path)
        s.notice = model.modelNotice
        if useMac {
            if mac.status == .signIn, mac.signInPhase != .idle { s.composeHint = mac.notice ?? "" }
            s.streaming = mac.streaming ?? anyTenantStreaming
            s.live = mac.thinking.map { LiveRun(detail: "Thinking", started: $0, steps: []) } ?? anyTenantLive
            s.queued = mac.queued
            s.settledID = mac.settledID
            s.notice = mac.notice ?? s.notice
            s.failures = mac.failures
        } else {
            if s.streaming == nil, let macStreaming = mac.streaming {
                s.streaming = macStreaming
            }
            if s.live == nil, let macThinking = mac.thinking {
                s.live = LiveRun(detail: "Thinking", started: macThinking, steps: [])
            }
        }
        s.notice = s.notice ?? host.modelChoices.notice ?? decision.refusal
        s.chatGPT = model.codexSignIn.signedIn
        s.antigravity = model.antigravitySignIn.signedIn
        // when a cloud provider on this Mac is the one talking, its own sign-in is the one that counts
        if useMac {
            if mac.cloudProvider == .antigravity {
                s.antigravity = mac.status == .signIn ? false : (mac.account != nil || mac.status == .ready ? true : s.antigravity)
            } else {
                s.chatGPT = mac.status == .signIn ? false : (mac.account != nil || mac.status == .ready ? true : s.chatGPT)
            }
        }
        if !s.canCompose, let hint = model.localSetupHint {
            s.composeHint = hint
            s.notice = hint
        } else if !s.canCompose, model.inklingStartupError != nil {
            s.composeHint = "Set up Inkling in Settings → Models to chat locally."
            s.notice = s.composeHint
        }
        if tenants.contains(where: { $0.textTurnStatus == .interrupted }) {
            s.notice = model.modelNotice ?? "The chat disconnected before the reply arrived."
        }

        s.items = Self.unifiedLiveItems(
            tenants: allTenants,
            chats: chats,
            macItems: mac.unifiedItems,
            includeAllMac: useMac || mac.streaming != nil || mac.thinking != nil || mac.lines.contains(where: { $0.at >= chats.since })
        )
        return s
    }

    /// the phone's own agent is not running on this Mac (no voice server or local models): ChatGPT talks instead
    private var useMac: Bool { model.usesTypedChat }

    /// local models alone were chosen at setup: ChatGPT does not stand in for them
    private var localOnly: Bool { onboarding.record.path == .local }

    private var installer: MacChat.Installer {
        Self.installer(model)
    }

    private static func installer(_ model: AgentModel) -> MacChat.Installer {
        { name, title, folder, builtBinary, done in
            model.installMacApp(name: name, title: title, from: folder, builtBinary: builtBinary, done)
        }
    }

    private var actions: ConversationActions {
        var a = ConversationActions()
        if useMac {
            a.send = { mac.send($0) }
            a.queue = { mac.queue($0) }
            a.sendNow = { mac.sendNow($0) }
            a.removeQueued = { mac.remove($0) }
        } else {
            a.send = { ledger.send($0) }
            a.queue = { ledger.queue($0) }
            a.sendNow = { ledger.sendNow($0) }
            a.removeQueued = { ledger.remove($0) }
        }
        a.newChat = { MainActor.assumeIsolated { model.host.resetActiveConversationsForNewChat(from: model) } }
        // ChatGPT writes the app on this Mac and the Mac checks it; then it goes onto the paired phone (or the
        // emulator, which pairs as one). The phone's own builder needs Codex's tools, which this build can't run.
        let install: MacChat.Installer? = model.phone == nil ? nil : installer
        let targetPhoneKey = model.phone?.key
        a.build = { title, brief in
            mac.build(title: title, brief: brief, phoneKey: targetPhoneKey, install: install)
            if model.phone == nil, !Emulator.shared.on { Emulator.shared.start() }
        }
        a.pair = pair
        // A card's app opens on the phone it was built for, which need not be the one shown now.
        a.openApp = { name, phone in
            (phone == nil ? model : model.host.tenants[phone!])?.openOnPhone(name)
        }
        a.connectCloud = { model.signInToCodex() }
        a.connectAntigravity = { model.signInToAntigravity() }
        a.signOutAntigravity = { host.signOutOfAntigravity() }
        a.resume = { [weak model] savedLines in
            if useMac {
                mac.resume(savedLines)
            } else {
                model?.clearActiveChatState()
            }
        }
        if useMac {
            a.signIn = { mac.signIn() }
            a.signOut = { mac.signOut() }
            a.accountName = mac.account
            if mac.status == .signIn {
                a.fix = ChatGPTBrowser.fix(for: mac)
            }
        } else if model.backendKind == .codex, model.codexSignIn == .required {
            a.fix = ("Sign in to ChatGPT", { model.signInToCodex() })
        } else if model.backendKind == .antigravity, model.antigravitySignIn == .required {
            a.fix = ("Sign in to Google Antigravity", { model.signInToAntigravity() })
        }
        a.stopBuild = { id in
            if mac.builds.contains(where: { $0.id == id }) { mac.stopBuild(id) }
            else if let (phone, number) = mission(id) { phone.stopMission(number) }
        }
        a.addModel = { addingModel = true }
        a.pickModel = { id in
            let kind = AgentModelChoices.pickActionBackend(for: id)
            model.setBackend(kind)
            if kind == .codex, model.codexSignIn.asksOnPick { model.signInToCodex() }
            else if kind == .antigravity, model.antigravitySignIn.asksOnPick { model.signInToAntigravity() }
        }
        a.retryBuild = { id in
            if let b = mac.builds.first(where: { $0.id == id }) {
                // For the phone it was for, not the one shown now.
                let phone = b.phoneKey == nil ? model : model.host.tenants[b.phoneKey!]
                if let phone, phone.phone != nil {
                    mac.build(title: b.title, brief: b.brief, phoneKey: phone.phone?.key, install: Self.installer(phone))
                } else if b.phoneKey == nil {
                    mac.build(title: b.title, brief: b.brief, phoneKey: targetPhoneKey, install: install)
                } else {
                    draft = "Try building \(b.title) again"
                    return false
                }
            } else if let (phone, number) = mission(id) {
                phone.retryMission(number)
            } else if let title = cardTitle(id) {
                draft = "Try building \(title) again"
                return false
            }
            return true
        }
        return a
    }

    /// The phone and the build a card's button is about, whichever phone is shown.
    private func mission(_ id: String) -> (AgentModel, UInt64)? {
        for phone in model.host.tenants.values {
            guard let key = phone.phone?.key else { continue }
            for job in phone.missionBuilds where BuildCardID.mission(key, job.id) == id { return (phone, job.id) }
        }
        return nil
    }

    private func cardTitle(_ id: String) -> String? {
        for phone in model.host.tenants.values {
            guard let key = phone.phone?.key else { continue }
            for (n, task) in phone.tasks where BuildCardID.task(key, n) == id { return task["goal"] as? String }
        }
        return nil
    }

    /// Aggregates persisted/reopened lines from `ChatStore.live`, all live paired device `AgentModel`s,
    /// and `MacChat` items into one chronological unified thread without duplicating overlapping turns.
    static func unifiedLiveItems(
        tenants: [AgentModel],
        chats: ChatStore,
        macItems: [ConversationItem],
        includeAllMac: Bool
    ) -> [ConversationItem] {
        let since = chats.since
        let visibleMacItems: [ConversationItem] = macItems.filter { item in
            if includeAllMac { return true }
            switch item.kind {
            case .build, .proposal: return true
            default: return false
            }
        }

        let persisted = chats.live?.lines ?? []
        var liveMessageIDs = Set<String>()
        var liveMacMessageCounts: [String: Int] = [:]

        for tenant in tenants {
            for line in tenant.lines where line.at >= since && (line.at > .distantPast || persisted.isEmpty) {
                liveMessageIDs.insert(line.id.uuidString)
            }
        }
        for item in visibleMacItems where item.at >= since {
            if case .message(let user, let text, _, _) = item.kind {
                liveMessageIDs.insert(item.id)
                let sig = "\(user ? "U" : "A"):\(text)"
                liveMacMessageCounts[sig, default: 0] += 1
            }
        }

        var items: [ConversationItem] = []
        let baseStart = max(chats.live?.started ?? since, since)
        for (i, line) in persisted.enumerated() {
            if let lid = line.lineID, liveMessageIDs.contains(lid) {
                continue
            }
            if line.sourceKey == "mac" || line.lineID == nil {
                let sig = "\(line.user ? "U" : "A"):\(line.text)"
                if let count = liveMacMessageCounts[sig], count > 0 {
                    liveMacMessageCounts[sig] = count - 1
                    continue
                }
            }
            let rawAt = line.at ?? baseStart
            let safeAt = max(rawAt, since).addingTimeInterval(Double(i) * 0.0001)
            items.append(ConversationItem(
                id: "persisted-\(chats.live?.id.uuidString ?? "live")-\(i)",
                at: safeAt,
                kind: .message(user: line.user, text: line.text, linkURL: nil, linkLabel: nil),
                saidAt: line.said ?? .distantPast
            ))
        }

        for tenant in tenants {
            let tenantKey = tenant.phone?.key ?? "device"
            let ledger = ConversationLedger.of(tenant)
            for line in tenant.lines where line.at >= since && (line.at > .distantPast || persisted.isEmpty) {
                items.append(ConversationItem(
                    id: line.id.uuidString,
                    at: line.at,
                    kind: .message(user: line.user, text: line.text, linkURL: line.linkURL, linkLabel: line.linkLabel)
                ))
            }
            for (i, run) in ledger.runs.enumerated() where run.started >= since {
                items.append(ConversationItem(
                    id: "run-\(tenantKey)-\(i)",
                    at: run.started.addingTimeInterval(run.seconds),
                    kind: .run(seconds: run.seconds, steps: run.steps, stopped: run.stopped)
                ))
            }
            for (id, task) in tenant.tasks {
                guard var card = Self.card(task, building: tenant.buildingApp) else { continue }
                card.deviceID = tenant.phone?.key
                let started = (task["started"] as? Double).map { Date(timeIntervalSince1970: $0) } ?? Date()
                items.append(ConversationItem(id: BuildCardID.task(tenantKey, id), at: started, kind: .build(card)))
            }
            for job in tenant.missionBuilds {
                var card = Self.card(job)
                card.deviceID = tenant.phone?.key
                card.steps = tenant.missionSteps[job.id] ?? []
                if tenant.missionStoreUnreadable { card.retryLabel = nil }
                if job.stage == .building { card.code = SourcePeek.newest(in: tenant.workspace, since: job.since ?? job.created) }
                items.append(ConversationItem(id: BuildCardID.mission(tenantKey, job.id), at: job.created, kind: .build(card)))
            }
        }

        items.append(contentsOf: visibleMacItems)
        return items.sorted { $0.at < $1.at }
    }

    /// Merges persisted pre-relaunch live lines from `ChatStore.live` with live `model.lines` (at >= since)
    /// so a conversation started on a device remains intact in its history across relaunches without duplicates.
    static func mergedLiveItems(model: AgentModel, ledger: ConversationLedger, chats: ChatStore) -> [ConversationItem] {
        let liveModelLines = model.lines.filter { $0.at >= chats.since }
        let persisted = chats.live?.lines ?? []
        let incoming = liveModelLines.map { SavedLine(user: $0.user, text: $0.text) }
        let mergedLines = ChatStore.mergeLines(base: persisted, incoming: incoming)
        let prefixCount = max(0, mergedLines.count - liveModelLines.count)

        var items: [ConversationItem] = []
        let baseStart = max(chats.live?.started ?? chats.since, chats.since)
        for i in 0..<prefixCount {
            let line = mergedLines[i]
            items.append(ConversationItem(
                id: "persisted-\(chats.live?.id.uuidString ?? "live")-\(i)",
                at: max(line.at ?? baseStart, chats.since).addingTimeInterval(Double(i) * 0.0001),
                kind: .message(user: line.user, text: line.text, linkURL: nil, linkLabel: nil),
                saidAt: line.said ?? .distantPast
            ))
        }
        for line in liveModelLines {
            items.append(ConversationItem(
                id: line.id.uuidString,
                at: line.at,
                kind: .message(user: line.user, text: line.text, linkURL: line.linkURL, linkLabel: line.linkLabel)
            ))
        }
        for (i, run) in ledger.runs.enumerated() where run.started >= chats.since {
            items.append(ConversationItem(
                id: "run-\(i)",
                at: run.started.addingTimeInterval(run.seconds),
                kind: .run(seconds: run.seconds, steps: run.steps, stopped: run.stopped)
            ))
        }
        for (id, task) in model.tasks {
            guard var card = Self.card(task, building: model.buildingApp) else { continue }
            card.deviceID = model.phone?.key
            let started = (task["started"] as? Double).map { Date(timeIntervalSince1970: $0) } ?? Date()
            if started >= chats.since {
                items.append(ConversationItem(id: "task-\(id)", at: started, kind: .build(card)))
            }
        }
        for job in model.missionBuilds where job.created >= chats.since {
            var card = Self.card(job)
            card.deviceID = model.phone?.key
            card.steps = model.missionSteps[job.id] ?? []
            if model.missionStoreUnreadable { card.retryLabel = nil }
            if job.stage == .building { card.code = SourcePeek.newest(in: model.workspace, since: job.since ?? job.created) }
            items.append(ConversationItem(id: "mission-\(job.id)", at: job.created, kind: .build(card)))
        }
        return items.sorted { $0.at < $1.at }
    }

    /// A task from the voice server: builds get the stages; phone tasks a shorter card.
    static func card(_ task: [String: Any], building: Bool) -> BuildCardState? {
        let goal = (task["goal"] as? String ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        guard !goal.isEmpty else { return nil }
        let statusText = task["status"] as? String ?? ""
        let detail = (task["detail"] as? String ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        let result = (task["result"] as? String ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        let steps: [String] = (task["steps"] as? [[String: Any]] ?? []).compactMap { step in
            let actions = step["actions"] as? [[String: Any]] ?? []
            let said = actions.compactMap { ($0["result"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines) }
                .filter { !$0.isEmpty }
            return said.last ?? (step["what"] as? String)
        }
        let status: BuildCardState.Status
        switch statusText {
        case "running": status = .running
        case "done": status = .done
        case "cancelled": status = .stopped
        case "failed": status = .failed
        default: status = .queued
        }
        let installedApp = InstalledAppReceipt(task: task)
        let ms = task["ms"] as? Double ?? (task["ms"] as? Int).map(Double.init)
        return BuildCardState(
            title: installedApp?.title ?? (goal.prefix(1).uppercased() + goal.dropFirst()),
            status: status,
            position: status == .done ? 4 : stage(detail + " " + steps.joined(separator: " ")),
            detail: status == .running ? detail : (result.isEmpty ? detail : result),
            steps: steps,
            seconds: ms.map { $0 / 1000 },
            started: (task["started"] as? Double).map { Date(timeIntervalSince1970: $0) },
            canStop: false,
            retryLabel: status == .failed || status == .stopped ? "try again" : nil,
            installed: installedApp != nil,
            appName: installedApp?.name,
            file: installedApp?.artifactURL)
    }

    /// A build handed over by the phone's Missions app.
    static func card(_ job: MissionBuild) -> BuildCardState {
        let status: BuildCardState.Status
        let position: Double
        switch job.stage {
        case .queued: status = .queued; position = 0
        case .building: status = .running; position = 3
        case .ready: status = .running; position = 3.5
        case .installing: status = .running; position = 3.75
        case .installed: status = .done; position = 4
        case .failed: status = job.stopped == true ? .stopped : .failed; position = job.artifact == nil ? 3 : 4
        }
        return BuildCardState(title: job.title, status: status, position: position,
                              detail: job.detail.isEmpty ? job.stage.label : job.detail, steps: [],
                              seconds: nil, started: job.stage == .building ? job.since ?? job.created : nil,
                              canStop: job.canStop,
                              retryLabel: job.stage == .failed ? (job.artifact == nil ? "build again" : "install again") : nil,
                              installed: job.stage == .installed,
                              appName: job.artifact?.name)
    }

    /// Where a build is, read from what it last said it was doing.
    static func stage(_ text: String) -> Double {
        let t = text.lowercased()
        if t.contains("install") || t.contains("phone") && t.contains("open") { return 3.6 }
        if t.contains("build") || t.contains("compil") || t.contains("cargo") { return 3 }
        if t.contains("writ") || t.contains("edit") || t.contains("code") || t.contains("creat") { return 2 }
        if t.contains("github") || t.contains("store") || t.contains("search") || t.contains("look") { return 1 }
        return 1.5
    }
}

/// The window with no phone's agent: the same unified conversation, with ChatGPT answering from this Mac.
struct MacConversation: View {
    @ObservedObject var chat: MacChat
    @ObservedObject private var chats = ChatStore.forSupport(AppDelegate.shared.support)
    @ObservedObject private var onboarding = AppDelegate.shared.onboarding
    @ObservedObject private var host = AppDelegate.shared
    @State private var draft = ""
    let pair: () -> Void

    /// Local models alone were chosen at setup: ChatGPT does not answer here, and nothing asks for it. What stands
    /// in the chat's place is the wait: the download, then a phone (or the emulator) for the local chat to run through.
    private var localWait: (hint: String, fix: (label: String, run: () -> Void))? {
        guard onboarding.record.path == .local else { return nil }
        if host.modelInstallSnapshot.localVoiceGroup.phase.isTerminalReady {
            return (LocalWait.needsPhone, (LocalWait.startEmulator, { ShellRouter.shared.pending = .emulator }))
        }
        let wait = LocalWait.waiting(host.modelInstallSnapshot)
        return (wait.hint, (wait.label, { ShellRouter.shared.pending = .models }))
    }

    var body: some View {
        AgentShell(state: state, actions: actions, chats: chats, draft: $draft, phone: nil, pair: pair) {
            Text("No phone paired yet. Until it is, \(chat.providerName) answers from this Mac.")
                .font(Violet.text(13.5)).foregroundStyle(Violet.inkSoft)
        }
            .onAppear {
                syncUnifiedStore()
                chat.start()
            }
            .onChange(of: chat.lines) { _, _ in
                syncUnifiedStore()
            }
            .onChange(of: chat.status) { _, now in
                if now == .off && localWait == nil {
                    chat.start()
                }
            }
    }

    private func syncUnifiedStore() {
        guard PreviewScreen.requested == nil, Snapshot.directory == nil else { return }
        let mapped = chat.lines.map {
            $0.source("mac")
        }
        chats.syncSource(key: "mac", lines: mapped) { Mission.named($0)?.name }
    }

    private var state: ConversationState {
        var s = ConversationState()
        s.phoneName = "this Mac"
        s.online = true
        let composer = HostModel.macComposer(chat)
        s.canCompose = composer.canCompose
        s.composeHint = composer.hint
        if chat.status == .signIn, chat.signInPhase != .idle { s.composeHint = chat.notice ?? "" }
        s.chatReady = composer.canCompose
        if let localWait {
            s.canCompose = false
            s.chatReady = false
            s.composeHint = localWait.hint
        }
        s.items = mergedMacItems
        s.streaming = chat.streaming
        s.live = chat.thinking.map { LiveRun(detail: "Thinking", started: $0, steps: []) }
        s.queued = chat.queued
        s.settledID = chat.settledID
        s.notice = chat.notice
        s.failures = chat.failures
        let activeCloud = chat.cloudProvider
        s.chatGPT = activeCloud == .codex ? (chat.status == .signIn ? false : (chat.status == .ready ? true : nil)) : nil
        s.antigravity = activeCloud == .antigravity
            ? (chat.status == .signIn ? false : (chat.status == .ready ? true : host.antigravitySignIn.signedIn))
            : host.antigravitySignIn.signedIn
        // no phone: choose between ChatGPT and Google Antigravity on this Mac
        s.models = [
            ModelChoice(id: "codex", name: "ChatGPT", line: "Answers on your ChatGPT plan.", selected: activeCloud == .codex),
            ModelChoice(id: "antigravity", name: "Antigravity", line: "Answers on your Google Antigravity account.", selected: activeCloud == .antigravity),
        ]
        let decision = chat.decision
        s.modelOptions = decision.options(activeCloud, host.modelChoices, path: .typedChat)
        s.thinking = decision.thinking(activeCloud, host.modelChoices, path: .typedChat)
        s.notice = s.notice ?? host.modelChoices.notice ?? decision.refusal
        if localWait != nil {
            // local models alone were chosen: the picker names them, not ChatGPT
            s.models = [ModelChoice(id: "local", name: "Local", line: "Runs on this Mac.", selected: true)]
            s.modelOptions = nil
            s.thinking = nil
        }
        return s
    }

    private var mergedMacItems: [ConversationItem] {
        let since = chats.since
        let liveItems = chat.unifiedItems
        let liveMessageIDs = Set(liveItems.compactMap { item -> String? in
            guard item.at >= since else { return nil }
            if case .message = item.kind { return item.id }
            return nil
        })
        var liveMacCounts: [String: Int] = [:]
        for item in liveItems where item.at >= since {
            if case .message(let user, let text, _, _) = item.kind {
                liveMacCounts["\(user ? "U" : "A"):\(text)", default: 0] += 1
            }
        }
        var out: [ConversationItem] = []
        let baseStart = max(chats.live?.started ?? since, since)
        for (i, line) in (chats.live?.lines ?? []).enumerated() {
            if let lid = line.lineID, liveMessageIDs.contains(lid) { continue }
            if line.sourceKey == "mac" || line.lineID == nil {
                let sig = "\(line.user ? "U" : "A"):\(line.text)"
                if let count = liveMacCounts[sig], count > 0 {
                    liveMacCounts[sig] = count - 1
                    continue
                }
            }
            let safeAt = max(line.at ?? baseStart, since).addingTimeInterval(Double(i) * 0.0001)
            out.append(ConversationItem(
                id: "persisted-\(chats.live?.id.uuidString ?? "live")-\(i)",
                at: safeAt,
                kind: .message(user: line.user, text: line.text, linkURL: nil, linkLabel: nil),
                saidAt: line.said ?? .distantPast
            ))
        }
        out.append(contentsOf: liveItems)
        return out.sorted { $0.at < $1.at }
    }

    private var actions: ConversationActions {
        var a = ConversationActions()
        a.send = { chat.send($0) }
        a.queue = { chat.queue($0) }
        a.sendNow = { chat.sendNow($0) }
        a.removeQueued = { chat.remove($0) }
        a.newChat = { MainActor.assumeIsolated { host.resetActiveConversationsForNewChat() } }
        a.pair = pair
        // no phone: the app is written on this Mac, with the emulator started for when it connects
        a.build = { title, brief in
            chat.build(title: title, brief: brief)
            if !Emulator.shared.on { Emulator.shared.start() }
        }
        a.stopBuild = { chat.stopBuild($0) }
        a.resume = { chat.resume($0) }
        a.signIn = { chat.signIn() }
        a.signOut = { chat.signOut() }
        a.connectAntigravity = { host.signInToAntigravity() }
        a.signOutAntigravity = { host.signOutOfAntigravity() }
        a.pickModel = { id in
            if id == "antigravity" { chat.setCloudProvider(.antigravity) }
            else if id == "codex" || id == "chatgpt" { chat.setCloudProvider(.codex) }
        }
        a.accountName = chat.account
        a.retryBuild = { id in
            if let b = chat.builds.first(where: { $0.id == id }) { chat.build(title: b.title, brief: b.brief) }
            return true
        }
        a.addModel = { if chat.status == .signIn { chat.signIn() } else { pair() } }
        if chat.status == .signIn { a.fix = ChatGPTBrowser.fix(for: chat) }
        if let localWait { a.fix = localWait.fix }
        return a
    }
}

/// Add a model: download or import one to run on this Mac, or sign in to ChatGPT for the bigger ones.
struct AddModelSheet: View {
    @ObservedObject var model: AgentModel
    let close: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text("Add a model").font(Violet.display(28)).foregroundStyle(Violet.ink)
            Text("Models on this Mac stay private and work without an account. Cloud accounts answer with the model you choose, and write apps faster.")
                .font(Violet.text(13.5)).foregroundStyle(Violet.inkSoft).fixedSize(horizontal: false, vertical: true)
            HostLocalModelsView(host: AppDelegate.shared)
                .frame(minHeight: 260)
            if model.codexSignIn != .signedIn, let message = model.codexConnectionMessage {
                Text(message).font(Violet.text(12.5)).foregroundStyle(Violet.inkSoft)
            }
            HStack(spacing: 8) {
                if model.codexSignIn == .inBrowser {
                    Button("Cancel ChatGPT sign-in", action: model.cancelCodexSignIn).buttonStyle(Pill())
                } else if model.codexSignIn != .signedIn {
                    Button("Sign in to ChatGPT", action: model.signInToCodex).buttonStyle(Pill())
                }
                if model.antigravitySignIn == .inBrowser {
                    Button("Cancel Antigravity sign-in", action: model.cancelAntigravitySignIn).buttonStyle(Pill())
                } else if model.antigravitySignIn != .signedIn {
                    Button("Sign in to Antigravity", action: model.signInToAntigravity).buttonStyle(Pill())
                }
                Spacer()
                Button("Done", action: close).buttonStyle(Pill(kind: .dark)).keyboardShortcut(.cancelAction)
            }
        }
        .padding(24)
        .frame(width: 600)
        .background(Violet.ground)
    }
}


/// The newest source file the builder wrote in the phone's app workspace since a build began, read at most once a
/// second (the view asks for it on every redraw).
enum SourcePeek {
    private static var cache: (key: String, at: Date, text: String?)?

    static func newest(in folder: URL, since: Date) -> String? {
        let key = folder.path + "\(since.timeIntervalSince1970)"
        if let c = cache, c.key == key, Date().timeIntervalSince(c.at) < 1 { return c.text }
        let fm = FileManager.default
        var best: (URL, Date)?
        if let walk = fm.enumerator(at: folder, includingPropertiesForKeys: [.contentModificationDateKey, .isRegularFileKey],
                                     options: [.skipsHiddenFiles]) {
            for case let url as URL in walk {
                if url.pathComponents.contains("target") || url.pathComponents.contains("node_modules") { walk.skipDescendants(); continue }
                guard ["rs", "py", "toml", "js", "ts", "swift"].contains(url.pathExtension),
                      let date = try? url.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate,
                      date >= since else { continue }
                if best == nil || date > best!.1 { best = (url, date) }
            }
        }
        var text: String?
        if let (url, _) = best, let source = try? String(contentsOf: url, encoding: .utf8) {
            text = "// \(url.lastPathComponent)\n" + source
        }
        cache = (key, Date(), text)
        return text
    }
}
