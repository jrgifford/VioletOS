// Violet with ChatGPT on this Mac: the conversation goes straight to ChatGPT through the signed-in Codex app server
// (the same sign-in the builder uses, on your ChatGPT plan), so the agent talks even with no phone paired and no
// local models. It only talks: a read-only thread with no tools. When a phone's own agent is running, that agent
// answers instead (LiveConversation).
import AppKit
import Combine
import SwiftUI

final class MacChat: ObservableObject {
    struct Line: Identifiable, Equatable, Codable {
        let id: String; let user: Bool; let text: String; let at: Date
        var proposal: String? = nil, brief: String? = nil
        var plan: [String]? = nil
        /// when it was first said, in a chat taken up again: words from another ChatGPT account are shown, never sent
        var saidAt: Date? = nil

        func source(_ key: String) -> UnifiedChatSourceLine {
            UnifiedChatSourceLine(id: id, user: user, text: text, at: at, sourceKey: key, saidAt: saidAt)
        }
        var saved: SavedLine { SavedLine(user: user, text: text, at: at, saidAt: saidAt) }
    }
    enum Status: Equatable { case off, starting, signIn, ready, failed(String) }

    static let shared = MacChat(codexHome: AppDelegate.shared.codexHome,
                                workspace: AppDelegate.shared.support.appendingPathComponent("mac-chat"))

    /// the current chat's words, kept on disk so quitting the app never loses them
    @Published private(set) var lines: [Line] = [] { didSet { if lines != oldValue { saveLines(); onConversationChanged?(lines) } } }
    var onConversationChanged: (([Line]) -> Void)?
    /// the ChatGPT account this Mac is signed in with (its email), once ChatGPT has started
    @Published private(set) var account: String?
    /// what was said in this chat, for a Codex that has not heard it: an earlier chat taken up again, or this one
    /// after its Codex ended
    private var transcript: [SavedLine] = []
    /// the Codex that runs now has heard it
    private var told = false
    @Published private(set) var streaming: String?
    @Published private(set) var thinking: Date?
    @Published private(set) var status: Status = .off
    /// The sign-in opened from here: open in the browser, or ended without signing in.
    enum SignInPhase: Equatable { case idle, waiting, failed }
    @Published private(set) var signInPhase: SignInPhase = .idle
    /// why the last sign-in ended without signing in, in a plain sentence
    @Published private(set) var signInProblem: String?
    /// ChatGPT made up for previews and tests: nothing is started and no browser opens
    private let fixture = ChatGPTFixture.from(ProcessInfo.processInfo.environment)
    @Published var queued: [QueuedMessage] = []
    /// the line whose stream just ended, so it takes the streamed words' place without a transition
    @Published private(set) var settledID: String?

    /// The reply being written and the queue behind it: on until both end, whatever ends them (`endTurn`).
    @Published private(set) var turn = ChatTurn()
    var inTurn: Bool { turn.active }
    /// a turn ended and none followed it
    var onTurnEnded: () -> Void = {}
    /// what went wrong with the last message, or another model that answered it, in one sentence
    @Published private(set) var problem: String?
    /// one more for each message sent here that ended without an answer
    @Published private(set) var failures = 0
    /// why the last turn failed, when ChatGPT said so
    private(set) var lastFailure: ModelFailure?
    /// the model this chat's Codex is too old for, though the account's list has it
    @Published private(set) var needsNewChatFor: String?

    /// Active cloud provider for this Mac chat (`.codex` for ChatGPT or `.antigravity` for Google Antigravity).
    @Published private(set) var cloudProvider: ModelProvider = .codex
    var providerName: String { cloudProvider == .antigravity ? "Google Antigravity" : "ChatGPT" }

    /// Switch between ChatGPT (`.codex`) and Google Antigravity (`.antigravity`), preserving the visible chat.
    func setCloudProvider(_ next: ModelProvider) {
        let normalized: ModelProvider = next == .antigravity ? .antigravity : .codex
        guard normalized != cloudProvider else { return }
        pause()
        cloudProvider = normalized
        account = nil
        status = .off
        problem = nil
        signInPhase = .idle
        signInProblem = nil
        if self === Self.shared {
            AgentIsolation.defaults.set(normalized.rawValue, forKey: Self.providerPreferenceKey)
        }
        start()
    }

    private static let providerPreferenceKey = "violet.macChat.cloudProvider"

    private var choices: ModelChoices { AppDelegate.shared.modelChoices }
    /// the model and thinking of the next message, read when it goes
    private var route: ModelRoute { choices.route(.typedChat, provider: cloudProvider) }

    /// What the menu shows for the active cloud provider here, and whether a message may go.
    var decision: ModelDecision {
        choices.decision(cloudProvider) {
            $0.path = .typedChat
            $0.signedIn = status == .signIn ? false : (status == .ready ? true : nil)
            $0.needsNewChatFor = needsNewChatFor
            $0.answering = turn.route
        }
    }

    /// A new choice was made: it answers from the next message on, and what waited for one goes.
    func choiceChanged() {
        problem = nil
        turn.release()
        if status == .ready, !inTurn { sayWaiting() }
        sendNext()
    }

    private let codexHome: URL
    private let workspace: URL
    private var session: (any CloudAgentSession)?
    /// said before the cloud provider was ready
    private var waiting: [String] = []
    /// Provider ended by itself after it had answered here: the next message starts it again
    private(set) var stopped = false
    /// the last whole message of a reply someone else shows
    private var asked: String?
    private var partial: [String: String] = [:]
    private var turnTools: Set<String> = []
    private var turnLineIDs: [String] = []
    private var signingIn: ChatGPTSignIn?
    private var antigravitySigningIn: AntigravitySignIn?
    /// someone else shows the answer (the preview): the words so far, then the whole answer
    private var listener: Listener?
    typealias Listener = (_ partial: String?, _ final: String?, _ failed: Bool) -> Void

    static let instructions = """
    You are Violet, the agent of the Violet phone (VioletOS, an open phone system on seL4). You are talking in the \
    Violet app on the user's Mac. Answer in a few plain sentences, as you would say them aloud: no headings, no \
    tables, no markdown. Think it through before you answer: a good answer matters more than a fast one.

    Building apps: the app shows a card with a Build button only for a line of exactly this form, as the last line \
    of your answer: BUILD: <short app name> | <one sentence: what it does and how it is used>. Without that line \
    there is no button, so never say "tap Build" or offer to build without it. Write it ONLY when you are proposing \
    an app that has not been built or installed yet: when you propose a new app for their phone (one screen, what a \
    tap does), when they change what an app you proposed should be (with the new description), when they ask you to \
    build one and you have not built or installed it with tools in this turn, and in your first answer to a message \
    that starts with "Mission:" for an app mission (for their own idea, choose one small, useful app yourself). \
    NEVER write a BUILD: line when you already built, installed, or hot-swapped the app in the same turn using \
    tools (`emulator_apps_build`, `emulator_apps_install`, `emulator_os_build_app`, `emulator_apps_hotswap`, etc.) \
    — the app is already built or installed, so a Build button would be redundant. Do not write it in answers that \
    only discuss, ask or chat, and never explain the line. The app builds on their phone or on the VioletOS \
    emulator, so never say you cannot build.

    Plans: when you plan work with them (a mission that is not an app, or when they ask how something would be \
    done), end with one line of this form, which the app shows as a plan: PLAN: <step> | <step> | <step> (three to \
    seven short steps, each a few words, in the order you would do them). Never both a BUILD and a PLAN line. \
    Be warm and direct.

    Emulator & OS control: you have direct typed tools (`emulator_status`, `emulator_os_build_app`, \
    `emulator_apps_build`, `emulator_apps_install`, `emulator_apps_hotswap`, `emulator_apps_rollback`, \
    `emulator_apps_list`, `emulator_apps_launch`, `emulator_apps_uninstall`, `emulator_screenshot`, \
    `emulator_input_tap`, `emulator_input_swipe`, `emulator_input_home`, `emulator_input_text`, \
    `emulator_input_key`, `emulator_input_multitouch`, `emulator_power_key`, `emulator_power_wake`, \
    `emulator_accel`, `emulator_shm_stats`, `emulator_logs`, `emulator_os_patch_initfs`, `emulator_os_reset`, \
    `emulator_reboot`) to inspect, drive, and modify the live VioletOS Preview emulator without touching the signed \
    `.app` bundle. Always prototype and visually verify app and OS edits in the live Preview emulator first \
    (even when paired with a physical Violet phone), and never silently push unverified or unrequested changes to \
    physical hardware. When `emulator_status` reports `canModifyOS: true` (`repoPath`, covering either a local \
    checkout or writable `os-workspace`), edit built-in OS apps such as `apps/open/home` and use \
    `emulator_os_build_app` (which builds the app and hot-swaps it live in RAM via VHSP when available, or patches \
    `initfs.cpio` + reboots otherwise) or `emulator_apps_hotswap`, then verify visually with `emulator_screenshot`. \
    For workspace user apps, use `emulator_apps_build` and `emulator_apps_install` (with `launch: true` when testing \
    on screen). Whenever you already built, installed, or hot-swapped an app with these tools in this turn, do not \
    emit a `BUILD:` line.
    """
    /// Build/install/deploy tools that suppress any redundant trailing `BUILD:` proposal card in the same turn.
    static var buildInstallTools: Set<String> { MacChatProposalPolicy.buildInstallTools }

    static func shouldSuppressProposal(forInvokedTools tools: Set<String>) -> Bool {
        MacChatProposalPolicy.shouldSuppressProposal(forInvokedTools: tools)
    }

    /// The answer without its build line, and the app it proposes, if any.
    /// When `suppressProposal` is true, any `BUILD:` line is still stripped from `text` and `proposal` is always `nil`.
    static func split(_ text: String, suppressProposal: Bool = false) -> (text: String, proposal: (title: String, brief: String)?) {
        MacChatProposalPolicy.split(text, suppressProposal: suppressProposal)
    }

    /// Convenience overload that suppresses proposals automatically when `invokedTools` contains a build/install tool.
    static func split(_ text: String, invokedTools: Set<String>) -> (text: String, proposal: (title: String, brief: String)?) {
        MacChatProposalPolicy.split(text, invokedTools: invokedTools)
    }

    /// The plan an answer ends with (its PLAN line), if any.
    static func plan(_ text: String) -> [String]? {
        guard let line = text.split(separator: "\n").last(where: { $0.trimmingCharacters(in: .whitespaces).uppercased().hasPrefix("PLAN:") }) else { return nil }
        let steps = line.trimmingCharacters(in: .whitespaces).dropFirst(5).split(separator: "|")
            .map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
        return steps.isEmpty ? nil : steps
    }

    init(codexHome: URL, workspace: URL, cloudProvider: ModelProvider? = nil) {
        self.codexHome = codexHome
        self.workspace = workspace
        if let cloudProvider {
            self.cloudProvider = cloudProvider == .antigravity ? .antigravity : .codex
        } else if let saved = AgentIsolation.defaults.string(forKey: "models.defaultCloudProvider")
                    ?? AgentIsolation.defaults.string(forKey: Self.providerPreferenceKey),
                  saved == ModelProvider.antigravity.rawValue {
            self.cloudProvider = .antigravity
        }
        // the chat that was open when the app last quit: its words again, and the cloud provider hears them with the next message
        if let data = try? Data(contentsOf: linesFile), let saved = try? JSONDecoder().decode([Line].self, from: data), !saved.isEmpty {
            lines = saved
            transcript = saved.map(\.saved)
        }
    }

    private var linesFile: URL { workspace.appendingPathComponent("current-chat.json") }

    private func saveLines() {
        try? FileManager.default.createDirectory(at: workspace, withIntermediateDirectories: true)
        try? JSONEncoder().encode(lines).write(to: linesFile, options: .atomic)
    }

    /// Starts the active cloud provider thread (once); what was said meanwhile goes when it is ready.
    func start() {
        switch status {
        case .starting, .ready: return
        default: break
        }
        let isAntigravity = cloudProvider == .antigravity
        if !isAntigravity, let fixture {
            switch fixture {
            case .signedIn: account = "you@example.com"; status = .ready
            case .missing: status = .failed("Codex isn’t on this Mac, so ChatGPT can’t answer here.")
            default: if status != .ready { account = nil; status = .signIn }
            }
            return
        }
        let binary = isAntigravity ? Antigravity.cloudBinary() : Codex.cloudBinary()
        guard let binary else {
            let why = isAntigravity
                ? "Google Antigravity CLI (`agy`) isn’t installed on this Mac."
                : "Codex isn’t on this Mac, so ChatGPT can’t answer here."
            stopped = false
            status = .failed(why)
            giveBackWaiting()
            endTurn(.startFailed, saying: why, failed: true)
            return
        }
        try? FileManager.default.createDirectory(at: workspace, withIntermediateDirectories: true)
        let localRepo: URL? = AppDelegate.shared.effectiveLocalRepo ?? Emulator.shared.osWorkspaceURL
        let chatWorkspace = localRepo ?? workspace
        let chatSandbox = localRepo != nil ? "workspace-write" : "read-only"
        let first = route
        let tools = CapabilityCatalog.codexTools(for: .macChat)
        let providerLabel = providerName

        let s: any CloudAgentSession
        let startSession: (@escaping (Bool) -> Void, @escaping (String?) -> Void) -> Void
        let onConnected: () -> Void
        if isAntigravity {
            let login = AntigravityLogin(binary: binary)
            let a = Antigravity("chat", workspace: chatWorkspace, instructions: Self.instructions, tools: tools, sandbox: chatSandbox, effort: first.effort)
            s = a
            startSession = { acct, ready in a.start(login: login, account: acct, ready: ready) }
            onConnected = { AppDelegate.shared.antigravityConnected(ChatGPTAccount(email: a.accountEmail, workspace: nil), client: a.clientVersion) }
        } else {
            let login = CodexLogin(home: codexHome, binary: binary)
            try? login.prepare()
            let c = Codex("chat", workspace: chatWorkspace, instructions: Self.instructions, tools: tools, sandbox: chatSandbox, effort: first.effort, fast: false)
            c.onReroute = { [weak self, weak c] from, to in
                guard let self, let c, self.session === c else { return }
                self.problem = ModelFailure.rerouteSentence(from: from, to: to)
            }
            s = c
            startSession = { acct, ready in c.start(login: login, account: acct, ready: ready) }
            onConnected = { AppDelegate.shared.chatGPTConnected(ChatGPTAccount(email: c.accountEmail, workspace: c.accountWorkspace), client: c.clientVersion) }
        }

        s.onLog = { AppDelegate.shared.log($0) }
        s.onTool = { [weak self] name, args, done in
            self?.recordTurnTool(name)
            Task {
                let context = await MainActor.run { () -> CapabilityExecutionContext in
                    let host = AppDelegate.shared
                    return CapabilityExecutionContext(
                        caller: .macChat,
                        supportDirectory: Emulator.shared.supportDirectory,
                        activeWorkspace: host.emulatorTenant?.workspace,
                        localRepo: host.effectiveLocalRepo ?? localRepo,
                        activePhoneKey: host.emulatorPhone?.key,
                        isEmulatorTarget: true
                    )
                }
                let result = await Emulator.shared.coordinator.executeCodexTool(name: name, arguments: args, context: context)
                await MainActor.run { done(result) }
            }
        }
        s.modelPerTurn = true
        s.use(model: first.model)
        s.onDelta = { [weak self, weak s] item, delta in
            guard let self, let s, self.session === s else { return }
            self.partial[item, default: ""] += delta
            // the build line is for the app, not for reading: it never shows while the answer streams
            let shown = Self.split(self.partial[item] ?? "").text
            if let listener = self.listener { listener(shown, nil, false); return }
            self.thinking = nil
            self.streaming = shown
        }
        s.onMessage = { [weak self, weak s] item, text in
            guard let self, let s, self.session === s else { return }
            self.partial.removeValue(forKey: item)
            let suppressProposal = Self.shouldSuppressProposal(forInvokedTools: self.turnTools)
            if self.listener != nil {
                // the whole answer goes when the turn ends: a message before a tool call is not the last one
                self.asked = suppressProposal ? Self.split(text, suppressProposal: true).text : text
                return
            }
            self.settledID = item
            self.streaming = nil
            self.thinking = nil
            let (said, proposal) = Self.split(text, suppressProposal: suppressProposal)
            self.turnLineIDs.append(item)
            self.transcript.append(SavedLine(user: false, text: said, at: Date()))
            self.lines.append(Line(id: item, user: false, text: said, at: Date(), proposal: proposal?.title, brief: proposal?.brief,
                                   plan: proposal == nil ? Self.plan(text) : nil))
        }
        s.onTurnEnd = { [weak self, weak s] ok in
            guard let self, let s, self.session === s else { return }
            if !ok, let failure = s.turnFailure { self.turnFailed(ModelFailure(codexErrorInfo: failure.info), client: s.clientVersion) }
            else { self.endTurn(.finished, saying: ok ? "" : "\(providerLabel) didn’t finish that answer.") }
        }
        s.onStop = { [weak self, weak s] in
            guard let self, let s, self.session === s else { return }
            self.session = nil
            // it stays true through a restart that fails: the next message tries once more
            if self.status == .ready { self.stopped = true }
            let why = self.stopped ? "\(providerLabel) stopped on this Mac. Send again to restart it." : "\(providerLabel) couldn’t start on this Mac."
            if self.status == .ready || self.status == .starting {
                self.status = .failed(why)
                self.giveBackWaiting()
            }
            self.endTurn(.stopped, saying: why, failed: true)
        }
        session = s
        told = false
        status = .starting
        let launch = {
            startSession({ [weak self, weak s] signedIn in
                guard let self, let s, self.session === s else { return }
                if !signedIn { self.status = .signIn; self.account = nil } else { self.account = s.accountEmail }
            }, { [weak self, weak s] error in
                guard let self, let s, self.session === s else { return }
                if let error {
                    if self.status != .signIn {
                        self.status = .failed(error)
                        self.giveBackWaiting()
                    }
                    self.session = nil
                    s.stop()
                    let signInHint = isAntigravity ? "Sign in to Google Antigravity first." : "Sign in to ChatGPT first: the model menu has Sign in."
                    self.endTurn(.startFailed, saying: self.status == .signIn ? signInHint : "\(providerLabel) couldn’t start here: \(error)", failed: true)
                    return
                }
                self.status = .ready
                onConnected()
                self.sayWaiting()
                self.sendNext()
            })
        }
        if !isAntigravity, let localRepo,
           localRepo.standardizedFileURL == Emulator.shared.osWorkspaceURL?.standardizedFileURL {
            DispatchQueue.global(qos: .userInitiated).async { [weak self, weak s] in
                _ = try? HermeticToolchain.shared.osWorkspace.ensureSeeded()
                if !FileManager.default.fileExists(atPath: localRepo.path) {
                    try? FileManager.default.createDirectory(at: localRepo, withIntermediateDirectories: true)
                }
                DispatchQueue.main.async {
                    guard let self, let s, self.session === s else { return }
                    launch()
                }
            }
        } else {
            launch()
        }
    }

    private func recordTurnTool(_ name: String) {
        turnTools.insert(name)
        guard Self.shouldSuppressProposal(forInvokedTools: turnTools), !turnLineIDs.isEmpty else { return }
        let ids = Set(turnLineIDs)
        for i in lines.indices where ids.contains(lines[i].id) && lines[i].proposal != nil {
            lines[i].proposal = nil
            lines[i].brief = nil
        }
    }

    /// What was said before ChatGPT was ready, now that it is, on the choice in force now.
    private func sayWaiting() {
        guard !waiting.isEmpty else { return }
        let said = waiting
        waiting = []
        if let why = decision.refusal {
            // what was typed here goes with the next choice; someone else's question is answered with the refusal
            waiting = said
            return endTurn(.failed(.modelUnavailable), saying: why, failed: true)
        }
        turn.begin(route, again: true)
        for text in said { say(text) }
    }

    /// Starts the turn (or adds to it) with the model and thinking it was begun on.
    private func deliver(_ text: String) {
        lastFailure = nil
        turn.begin(route)
        if status == .ready, session != nil { say(text) } else { waiting.append(text); start() }
    }

    private func say(_ text: String) {
        guard let session, let route = turn.route else { return }
        session.use(model: route.model)
        session.effort = route.effort
        // The cloud provider gets what was said before with the first message it takes, never what was said under another account
        let before = told ? "" : transcript.filter { choices.mayShare($0.said, provider: cloudProvider) }
            .map { ($0.user ? "Me: " : "You: ") + $0.text }.joined(separator: "\n")
        told = true
        transcript.append(SavedLine(user: true, text: text, at: Date()))
        session.say(before.isEmpty ? text : "Earlier in this chat:\n\(before)\n\nNow: \(text)") { [weak self, weak session] in
            // the reply it was added to had just ended: it is asked again as a turn of its own, on the choice in force
            guard let self, let session, self.session === session else { return }
            self.transcript.removeLast { $0.user && $0.text == text }
            self.takeBack([text])
            self.sendNext()
        }
    }

    /// Words ChatGPT did not get wait at the front of the line, not in the chat as if they had been sent.
    private func takeBack(_ texts: [String]) {
        for text in texts { lines.removeLast { $0.user && $0.text == text } }
        queued.takeBack(texts)
    }

    /// The only way a turn ends: its listener hears, what was streamed is kept, and the queue goes on or is held.
    private func endTurn(_ why: ChatTurn.End, saying: String = "", failed: Bool = false) {
        turnTools.removeAll()
        turnLineIDs.removeAll()
        let words = partial.values.first, left = streaming, heard = listener, whole = asked, began = turn.began
        partial = [:]
        asked = nil
        listener = nil
        thinking = nil
        streaming = nil
        guard turn.active || heard != nil else { return }
        let next = turn.end(why, queued: !queued.isEmpty)
        if let heard {
            // answered, or told that it failed: either way the question does not go again later
            waiting = []
            let final = failed ? saying : whole ?? words ?? saying
            if !failed { transcript.append(SavedLine(user: false, text: final, at: Date())) }
            // a failure never passes for the answer
            heard(nil, final, failed)
        } else {
            if failed || !saying.isEmpty { failures += 1 }
            if let left, why != .newChat {
                // words cut off belong to the account that was asked, also when another one's chat is what cut them
                let line = Line(id: UUID().uuidString, user: false, text: left, at: Date(), saidAt: began)
                transcript.append(line.saved)
                lines.append(line)
            }
        }
        if next == .sendNext { sendNext() }
        if !turn.active { onTurnEnded() }
    }

    private func turnFailed(_ why: ModelFailure, client: String?) {
        lastFailure = why
        let asked = turn.route ?? route
        var said = why.sentence(model: asked.model, effort: asked.effort, provider: cloudProvider)
        if cloudProvider == .antigravity {
            choices.antigravityRefused(why, route: asked)
        } else if choices.refused(why, route: asked, client: client) {
            needsNewChatFor = asked.model
            said = ModelFailure.newChatSentence(asked.model)
        }
        if why == .loginRequired || (cloudProvider == .antigravity && why == .antigravityLoginRequired) {
            let old = session
            session = nil
            old?.stop()
            account = nil
            status = .signIn
        }
        problem = decision.notice(said)
        endTurn(.failed(why), saying: said, failed: true)
    }

    /// An answer from ChatGPT shown by someone else (the preview, a phone); nothing is added to this chat's lines.
    /// It starts a turn of its own: callers wait for `inTurn` to end.
    func ask(_ text: String, _ update: @escaping Listener) {
        if let why = decision.refusal { return update(nil, why, true) }
        problem = nil
        listener = update
        deliver(text)
    }

    /// whether ChatGPT can answer here (Codex is on this Mac)
    static var available: Bool {
        if let fixture = ChatGPTFixture.from(ProcessInfo.processInfo.environment) { return fixture != .missing }
        return Codex.cloudBinary() != nil
    }

    static var antigravityAvailable: Bool { Antigravity.cloudBinary() != nil }

    var providerAvailable: Bool {
        cloudProvider == .antigravity ? Self.antigravityAvailable : Self.available
    }

    /// False when it may not go now: why stands under the composer, and the caller keeps the words.
    @discardableResult
    func send(_ text: String) -> Bool {
        let text = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return false }
        guard decision.canSend else { return false }
        problem = nil
        choices.clearNotice()
        turn.release()
        // the reply being written is on another model, or is someone else's: this waits for its end
        if inTurn, listener != nil || !turn.canSteer(route) {
            queued.append(QueuedMessage(text: text))
            return true
        }
        // always after what stands (a chat taken up again is dated from the moment it was)
        let at = max(Date(), (lines.last?.at ?? .distantPast).addingTimeInterval(0.001))
        lines.append(Line(id: UUID().uuidString, user: true, text: text, at: at))
        thinking = Date()
        deliver(text)
        return true
    }

    /// Whether the composer may send now, and what to say when not.
    var composer: (canCompose: Bool, hint: String) {
        let now: ChatSendRouter.MacProviderStatus
        switch status {
        case .off: now = providerAvailable ? .off : .unavailable
        case .starting: now = .starting
        case .signIn: now = .signIn
        case .ready: now = .ready
        case .failed(let why): now = stopped ? .stopped : .failed(why)
        }
        let ready = ChatSendRouter.macReadiness(for: now, providerName: providerName)
        if ready.canCompose, let why = decision.refusal { return (false, why) }
        return ready
    }

    /// Cmd-Return: after the answer being written
    func queue(_ text: String) {
        if inTurn || !send(text) { queued.append(QueuedMessage(text: text)) }
    }

    func sendNow(_ id: UUID) {
        guard let i = queued.firstIndex(where: { $0.id == id }) else { return }
        guard decision.canSend else { return }
        turn.release()
        let message = queued.remove(at: i)
        if inTurn, listener != nil || !turn.canSteer(route) { queued.insert(message, at: 0) } else { send(message.text) }
    }

    func remove(_ id: UUID) { queued.removeAll { $0.id == id } }

    /// What waits in line goes only with a new choice, or an explicit send.
    var queueHeld: Bool { turn.held && !queued.isEmpty }

    /// What waited for the phone's own agent; `held`: for a choice, and it still does.
    func take(_ messages: [QueuedMessage], held: Bool) {
        guard held, !messages.isEmpty else { return messages.forEach { queue($0.text) } }
        queued += messages
        turn.hold()
    }

    /// What waits in line, for the phone's own agent when it takes over.
    func takeQueued() -> [QueuedMessage] {
        defer { queued = [] }
        return queued
    }

    private func sendNext() {
        guard !inTurn, !turn.held, !queued.isEmpty, decision.canSend else { return }
        send(queued.removeFirst().text)
    }

    func newChat() {
        let shouldRestart = session != nil || status == .ready || status == .starting
        let previous = session
        session = nil
        previous?.interrupt()
        previous?.stop()
        // a new chat does not sign anyone in: signed out stays signed out, with its Sign in button
        if status != .signIn { status = .off }
        waiting = []
        queued = []
        endTurn(.newChat, saying: "A new chat was started.", failed: true)
        turn = ChatTurn()
        lines = []
        transcript = []
        stopped = false
        problem = nil
        needsNewChatFor = nil
        if shouldRestart {
            start()
        }
    }

    /// End this provider session without discarding the visible current chat or what waits in line.
    func pause(_ why: ChatTurn.End = .paused) {
        let previous = session
        session = nil
        previous?.interrupt()
        previous?.stop()
        if status != .signIn { status = .off }
        stopped = false
        needsNewChatFor = nil
        giveBackWaiting()
        endTurn(why, saying: "The reply was stopped. Send it again.", failed: true)
    }

    /// The Codex they waited for will not come: what was typed here goes back in line.
    private func giveBackWaiting() {
        let unsent = waiting
        waiting = []
        if listener == nil { takeBack(unsent) }
    }

    /// A private device chat receives only that device's current conversation.
    func setConversationContext(_ saved: [SavedLine]) {
        pause()
        transcript = saved
    }

    /// Another account's chat ended elsewhere: nothing of it goes on here, and what waits in line goes only when asked.
    func forget() {
        setConversationContext([])
        turn.hold()
    }

    /// Takes up an earlier chat: its words stand again and the next message carries them to ChatGPT.
    func resume(_ saved: [SavedLine]) {
        newChat()
        let now = Date()
        // dated from now, in their order: the current chat shows what was said since it began
        lines = saved.enumerated().map { i, l in
            Line(id: UUID().uuidString, user: l.user, text: l.text, at: now.addingTimeInterval(Double(i + 1) * 0.001),
                 saidAt: l.said ?? .distantPast)
        }
        transcript = lines.map(\.saved)
    }

    private struct WriterContext {
        let recipe: String
        let guide: String
        let example: String
        let design: String
        let skill: String
        let briefSkill: String
    }

    /// Signs this Mac out of the active cloud provider (`codex logout` or `agy logout`).
    func signOut() {
        let activeProvider = cloudProvider
        signedOut()
        if activeProvider == .antigravity {
            if let binary = Antigravity.cloudBinary() {
                AntigravityLogin(binary: binary).logout { AppDelegate.shared.antigravityDidSignOut() }
            }
            return
        }
        if fixture != nil { return }
        guard let binary = Codex.cloudBinary() else { return }
        let p = Process()
        p.executableURL = URL(fileURLWithPath: binary)
        p.arguments = ["logout"]
        p.environment = ProcessInfo.processInfo.environment.merging(["CODEX_HOME": codexHome.path]) { _, new in new }
        p.standardOutput = FileHandle.nullDevice
        p.standardError = FileHandle.nullDevice
        try? p.run()
        p.waitUntilExit()
        AppDelegate.shared.chatGPTDidSignOut()
    }

    /// This Mac is signed out, here or from another phone's chat: the reply ends, the words and the queue stay.
    func signedOut() {
        let previous = session
        session = nil
        previous?.stop()
        account = nil
        status = .signIn
        giveBackWaiting()
        let why: ModelFailure = cloudProvider == .antigravity ? .antigravityLoginRequired : .loginRequired
        endTurn(.signedOut, saying: why.sentence(model: nil, provider: cloudProvider), failed: true)
    }

    /// Signed in from another chat of this Mac: this one can start again, and what waited for that goes.
    func signedInElsewhere() {
        guard status == .signIn, signInPhase != .waiting else { return }
        status = .off
        turn.release()
    }

    /// Cloud provider sign-in in the browser (Codex app server or `agy login`);
    /// when it ends well, the provider starts. A Mac already signed in starts at once and no browser opens.
    func signIn() {
        // asked again while one is open (its browser tab was lost): that one ends and a new one starts
        if signInPhase == .waiting { cancelSignIn() }
        signInProblem = nil
        let finishSignIn: (Bool, String?, @escaping () -> Void) -> Void = { [weak self] already, failed, notify in
            guard let self else { return }
            if let failed { self.signInProblem = failed; self.signInPhase = .failed; return }
            self.signInPhase = .idle
            notify()
            if !already { ChatGPTBrowser.comeBack() }
            if self.status != .ready && self.status != .starting {
                let previous = self.session; self.session = nil; previous?.stop()
                self.status = .off; self.turn.release(); self.start()
            }
        }
        if cloudProvider == .antigravity {
            guard let binary = Antigravity.cloudBinary() else {
                signInProblem = "Google Antigravity CLI (`agy`) isn’t installed on this Mac."
                signInPhase = .failed
                return
            }
            let attempt = AntigravitySignIn(login: AntigravityLogin(binary: binary), openBrowser: ChatGPTBrowser.open)
            antigravitySigningIn = attempt
            signInPhase = .waiting
            attempt.start { [weak self, weak attempt] outcome in
                guard let self, let attempt, self.antigravitySigningIn === attempt else { return }
                self.antigravitySigningIn = nil
                switch outcome {
                case .signedIn(let already, _): finishSignIn(already, nil) { AppDelegate.shared.antigravityDidSignIn() }
                case .canceled: self.signInPhase = .idle
                case .failed(let why): finishSignIn(false, why) {}
                }
            }
            return
        }
        if let fixture {
            signInPhase = .waiting
            guard [.succeeds, .cancels, .fails].contains(fixture) else { return }
            DispatchQueue.main.asyncAfter(deadline: .now() + 1.2) { [weak self] in
                guard let self, self.signInPhase == .waiting else { return }
                if fixture == .succeeds {
                    AppDelegate.shared.onboarding.connectedChatGPT()
                    self.signInPhase = .idle
                    self.account = "you@example.com"
                    self.status = .ready
                } else {
                    self.signInPhase = fixture == .fails ? .failed : .idle
                    if fixture == .fails { self.signInProblem = ChatGPTSignIn.Failure.didNotFinish }
                }
            }
            return
        }
        guard let binary = Codex.cloudBinary() else {
            signInProblem = "Codex isn’t on this Mac, so ChatGPT can’t sign in here."
            signInPhase = .failed
            return
        }
        let attempt = ChatGPTSignIn(login: CodexLogin(home: codexHome, binary: binary), openBrowser: ChatGPTBrowser.open)
        signingIn = attempt
        signInPhase = .waiting
        attempt.start { [weak self, weak attempt] outcome in
            guard let self, let attempt, self.signingIn === attempt else { return }
            self.signingIn = nil
            switch outcome {
            case .signedIn(let already): finishSignIn(already, nil) { AppDelegate.shared.chatGPTDidSignIn(home: self.codexHome) }
            case .canceled: self.signInPhase = .idle
            case .failed(let why): finishSignIn(false, why) {}
            }
        }
    }

    /// Stops a sign-in that is open; the page in the browser then has nothing to come back to.
    func cancelSignIn() {
        let attempt = signingIn
        signingIn = nil
        attempt?.cancel()
        let agyAttempt = antigravitySigningIn
        antigravitySigningIn = nil
        agyAttempt?.cancel()
        signInPhase = .idle
    }

    // MARK: building without a phone

    /// An app written on this Mac while no phone can build it: Codex writes its real source in a folder of its own,
    /// and the chat shows each step and the code as it is written. It goes on the phone (or the emulator) once one
    /// is paired, built there by the phone's own builder.
    struct MacBuild: Identifiable {
        let id: String
        let jobID: UUID
        let title: String
        let brief: String
        let started: Date
        let folder: URL
        var steps: [String] = []
        var detail = "Starting the writer"
        var status: BuildCardState.Status = .running
        var position: Double = 1
        /// the source as it streams in
        var code = ""
        /// the app's folder name (python/NAME)
        var name = "app"
        /// how often the writer was asked to fix a failed check
        var fixes = 0
        /// on a phone at the end
        var installed = false
        /// paired phone key this build belongs to (nil when started before a phone was paired)
        var phoneKey: String? = nil
        /// pre-built binary path so handOff and installMacApp never run MacAppBuild.run twice
        var builtBinary: URL? = nil
    }

    @Published private(set) var builds: [MacBuild] = []
    private var writers: [String: any CloudAgentSession] = [:]

    /// installs a checked app on a paired phone: name, title, the folder it was written in, optional pre-built binary, and callback
    typealias Installer = (_ name: String, _ title: String, _ folder: URL, _ builtBinary: URL?, _ done: @escaping (Bool, String) -> Void) -> Void

    private static func normalizedAppSlug(from title: String) -> String {
        let ascii = title.lowercased().unicodeScalars.filter {
            ($0.value >= 97 && $0.value <= 122)
                || ($0.value >= 48 && $0.value <= 57)
                || $0 == "_"
                || $0 == "-"
        }
        let raw = String(String.UnicodeScalarView(ascii).prefix(12))
        let candidate = raw.isEmpty ? "app" : raw
        return (try? CapabilityPathValidator.validateAppName(candidate)) ?? "app"
    }

    func build(title: String, brief: String, phoneKey: String? = nil, install: Installer? = nil) {
        let name = Self.normalizedAppSlug(from: title)
        // Red-Team #9: dedupe active builds by normalized package slug + target workspace/phoneKey.
        guard !builds.contains(where: {
            $0.name == name && $0.phoneKey == phoneKey && ($0.status == .running || $0.status == .queued)
        }) else { return }
        let useAntigravity = cloudProvider == .antigravity
        let binary: String? = useAntigravity ? Antigravity.cloudBinary() : Codex.cloudBinary()
        guard let binary else {
            status = .failed(useAntigravity
                ? "Google Antigravity CLI (`agy`) isn’t installed on this Mac, so nothing can be written here."
                : "Codex isn’t on this Mac, so nothing can be written here.")
            return
        }
        let id = UUID().uuidString
        let jobID = UUID()
        let folder = workspace.deletingLastPathComponent().appendingPathComponent("mac-builds/\(name)-\(id.prefix(6))")
        let b = MacBuild(
            id: id,
            jobID: jobID,
            title: title,
            brief: brief,
            started: Date(),
            folder: folder,
            detail: "Queued on this Mac",
            status: .queued,
            position: 0,
            name: name,
            phoneKey: phoneKey
        )
        builds.append(b)
        installers[id] = install

        let template = AppDelegate.shared.workspaceTemplate
        let repo = AppDelegate.shared.repo
        let hostBuilds = AppDelegate.shared.buildServices.builds
        let codexHome = self.codexHome

        hostBuilds.submit(jobID) { [weak self] in
            Task { @MainActor [weak self] in
                guard let self else {
                    hostBuilds.finish(jobID)
                    return
                }
                guard let current = self.builds.first(where: { $0.id == id }), current.status == .queued else {
                    hostBuilds.finish(jobID)
                    return
                }
                self.updateBuild(id) {
                    $0.status = .running
                    $0.position = 1
                    $0.detail = "Preparing workspace"
                }

                // Copy workspaceTemplate and load writer instructions off @MainActor.
                let prepared: Result<WriterContext, Error> = await Task.detached(priority: .userInitiated) {
                    do {
                        let fm = FileManager.default
                        try fm.createDirectory(at: folder.deletingLastPathComponent(), withIntermediateDirectories: true)
                        if (try? fm.copyItem(at: template, to: folder)) == nil {
                            try fm.createDirectory(at: folder, withIntermediateDirectories: true)
                        }
                        let atlas = repo.appendingPathComponent("build/violet-font.bin")
                        let pylib = folder.appendingPathComponent("pylib/violet_font.bin")
                        if fm.fileExists(atPath: atlas.path) {
                            try? fm.createDirectory(at: pylib.deletingLastPathComponent(), withIntermediateDirectories: true)
                            try? fm.removeItem(at: pylib)
                            try? fm.copyItem(at: atlas, to: pylib)
                        }

                        let agents = (try? String(contentsOf: folder.appendingPathComponent("AGENTS.md"), encoding: .utf8))
                            ?? (try? String(contentsOf: repo.appendingPathComponent("tools/agent-workspace/AGENTS.md"), encoding: .utf8)) ?? ""
                        let recipe = agents.range(of: "## Python recipe").map { String(agents[$0.lowerBound...].prefix(2500)) } ?? ""
                        let guide = agents.range(of: "### The phone, from Python").map { String(agents[$0.lowerBound...].prefix(3500)) } ?? ""
                        let example = (try? String(contentsOf: folder.appendingPathComponent("python/tally/main.py"), encoding: .utf8))
                            ?? (try? String(contentsOf: repo.appendingPathComponent("tools/agent-workspace/pyexample/main.py"), encoding: .utf8)) ?? ""
                        let design = (try? String(contentsOf: folder.appendingPathComponent("DESIGN.md"), encoding: .utf8))
                            ?? (try? String(contentsOf: repo.appendingPathComponent("tools/agent-workspace/DESIGN.md"), encoding: .utf8)) ?? ""
                        let skillPath = ".agents/skills/violet-app-design/SKILL.md"
                        let skillText = (try? String(contentsOf: folder.appendingPathComponent(skillPath), encoding: .utf8))
                            ?? (try? String(contentsOf: repo.appendingPathComponent("tools/agent-workspace/" + skillPath), encoding: .utf8)) ?? ""
                        let skill = skillText.components(separatedBy: "\n---\n").dropFirst().joined(separator: "\n---\n")
                        let briefPath = ".agents/skills/violet-app-brief/SKILL.md"
                        let briefText = (try? String(contentsOf: folder.appendingPathComponent(briefPath), encoding: .utf8))
                            ?? (try? String(contentsOf: repo.appendingPathComponent("tools/agent-workspace/" + briefPath), encoding: .utf8)) ?? ""
                        let briefSkill = briefText.components(separatedBy: "\n---\n").dropFirst().joined(separator: "\n---\n")
                        return .success(WriterContext(
                            recipe: recipe,
                            guide: guide,
                            example: example,
                            design: design,
                            skill: skill,
                            briefSkill: briefSkill
                        ))
                    } catch {
                        return .failure(error)
                    }
                }.value

                guard let buildState = self.builds.first(where: { $0.id == id }), buildState.status == .running else {
                    self.finishBuildQueueSlot(id)
                    return
                }

                let ctx: WriterContext
                switch prepared {
                case .success(let value):
                    ctx = value
                case .failure(let error):
                    self.finishBuildQueueSlot(id)
                    self.updateBuild(id) { $0.status = .failed; $0.detail = "Workspace preparation failed: \(error.localizedDescription)" }
                    return
                }

                let writerInstructions = """
                You write one small app for VioletOS, an open phone system, as one Python file (main.py) for its phone. \
                Answer with the complete contents of main.py and nothing else: no prose, no markdown fences, no tools. \
                One screen, readable, with short comments. Use only what the guide and the working example below use. \
                It must look and behave as DESIGN.md says (its values, tiles, the one round key, pressed tiles, kept data, \
                empty states, undo): never the violet module's old dark colours (BACKGROUND, PANEL, ACCENT). \
                If it needs the internet or the Mac's model, make its first line `# caps: net` (or `# caps: llm`, or both: \
                `# caps: net llm`; the other words are audio-out, mic, camera, bluetooth), ask with violet.ask first, and \
                show a failed request on screen: the check on the Mac has no network.

                First, the brief (its result is main.py's docstring):
                \(ctx.briefSkill)

                \(ctx.design)

                Work through this before you answer:
                \(ctx.skill)

                \(ctx.recipe)

                \(ctx.guide)

                The working example, python/tally/main.py:
                \(ctx.example)
                """

                let writer: any CloudAgentSession
                let startWriter: (@escaping (String?) -> Void) -> Void
                if useAntigravity {
                    let login = AntigravityLogin(binary: binary)
                    let a = Antigravity("writer", workspace: folder, instructions: writerInstructions, tools: [], sandbox: "read-only", effort: "high")
                    writer = a
                    startWriter = { a.start(login: login, account: { _ in }, ready: $0) }
                } else {
                    let login = CodexLogin(home: codexHome, binary: binary)
                    do {
                        try login.prepare()
                    } catch {
                        self.finishBuildQueueSlot(id)
                        self.updateBuild(id) { $0.status = .failed; $0.detail = error.localizedDescription }
                        return
                    }
                    let c = Codex("writer", workspace: folder, instructions: writerInstructions, tools: [], sandbox: "read-only", effort: "high", fast: false)
                    writer = c
                    startWriter = { c.start(login: login, account: { _ in }, ready: $0) }
                }
                writer.onActivity = { [weak self] a in
                    if a == "thinking" { self?.updateBuild(id) { if $0.code.isEmpty { $0.detail = "Thinking it through" } } }
                }
                writer.onDelta = { [weak self] _, delta in
                    guard let self else { return }
                    self.pendingCode[id, default: ""] += delta
                    guard self.flushing.insert(id).inserted else { return }
                    DispatchQueue.main.asyncAfter(deadline: .now() + 0.1) { [weak self] in self?.flushCode(id) }
                }
                writer.onMessage = { [weak self] _, text in
                    self?.pendingCode[id] = nil
                    self?.updateBuild(id) { $0.code = text }
                }
                writer.onTurnEnd = { [weak self] ok in
                    guard let self else { return }
                    Task { @MainActor in await self.check(id, ok: ok) }
                }
                writer.onStop = { [weak self, weak writer] in
                    guard let self, let writer, self.writers[id] === writer else { return }
                    self.writers[id] = nil
                    self.finishBuildQueueSlot(id)
                    if let current = self.builds.first(where: { $0.id == id }),
                       current.status == .running || current.status == .queued {
                        self.updateBuild(id) {
                            $0.status = .failed
                            $0.detail = "The writer stopped unexpectedly. Try again."
                        }
                    }
                }
                self.writers[id] = writer
                self.updateBuild(id) { $0.detail = "Starting the writer" }
                startWriter { [weak self, weak writer] error in
                    guard let self else { return }
                    if let error {
                        self.finishWriter(id)
                        self.finishBuildQueueSlot(id)
                        self.updateBuild(id) { $0.status = .failed; $0.detail = error }
                        return
                    }
                    guard let active = self.builds.first(where: { $0.id == id }), active.status == .running else {
                        self.finishWriter(id)
                        self.finishBuildQueueSlot(id)
                        return
                    }
                    self.updateBuild(id) { $0.detail = "Thinking it through" }
                    writer?.say("Write this app: \(title). \(brief)", refused: nil)
                }
            }
        }
    }

    private var installers: [String: Installer] = [:]
    private var pendingCode: [String: String] = [:]
    private var flushing: Set<String> = []
    private var finishedQueueSlots: Set<String> = []

    private func finishBuildQueueSlot(_ id: String) {
        guard finishedQueueSlots.insert(id).inserted,
              let jobID = builds.first(where: { $0.id == id })?.jobID else { return }
        AppDelegate.shared.buildServices.builds.finish(jobID)
    }

    private func flushCode(_ id: String) {
        flushing.remove(id)
        guard let more = pendingCode.removeValue(forKey: id), !more.isEmpty else { return }
        updateBuild(id) { b in
            if b.code.isEmpty {
                b.detail = "Writing main.py"
                b.position = 2
            }
            b.code += more
        }
    }

    /// Saves what was written, builds and checks it here; a failed check goes back to the writer (twice at most);
    /// syncs into the target workspace while inside `buildServices.builds`, then hands off to `AppBuildDeployPipeline`.
    @MainActor private func check(_ id: String, ok: Bool) async {
        guard let b = builds.first(where: { $0.id == id }), b.status == .running else {
            finishWriter(id)
            finishBuildQueueSlot(id)
            return
        }
        let source = Self.unfenced(b.code)
        guard ok, source.contains("violet") else {
            finishWriter(id)
            finishBuildQueueSlot(id)
            return updateBuild(id) { $0.status = .failed; $0.detail = ok ? "The answer wasn’t a whole app. Try again." : "\(self.providerName) didn’t finish writing it. Try again." }
        }
        let lines = source.split(separator: "\n", omittingEmptySubsequences: false).count
        let app = b.folder.appendingPathComponent("python/\(b.name)")
        try? await Task.detached(priority: .userInitiated) {
            try FileManager.default.createDirectory(at: app, withIntermediateDirectories: true)
            try source.write(to: app.appendingPathComponent("main.py"), atomically: true, encoding: .utf8)
            try b.title.write(to: app.appendingPathComponent("app.txt"), atomically: true, encoding: .utf8)
            try? FileManager.default.removeItem(at: app.appendingPathComponent("manifest.txt"))
            if let caps = Self.caps(in: source) {
                try "caps: \(caps.joined(separator: " "))\n".write(to: app.appendingPathComponent("manifest.txt"), atomically: true, encoding: .utf8)
            }
        }.value
        updateBuild(id) { b in
            b.code = source
            if !b.steps.contains(where: { $0.hasPrefix("Wrote it") }) { b.steps.append("Wrote it: \(lines) lines of Python") }
            b.detail = "Checking it on this Mac"
            b.position = 3
        }
        let built = await MacAppBuild.run(b.name, in: b.folder)
        guard builds.first(where: { $0.id == id })?.status == .running else {
            finishWriter(id)
            finishBuildQueueSlot(id)
            return
        }
        guard built.ok, let builtPath = built.path else {
            if b.fixes < 2, let writer = writers[id] {
                updateBuild(id) { b in b.fixes += 1; b.code = ""; b.steps.append("Fixing what the check found"); b.detail = "Fixing it" }
                writer.say("The build failed with this. Answer with the corrected main.py only.\n\n\(built.error)", refused: nil)
                return
            }
            finishWriter(id)
            finishBuildQueueSlot(id)
            return updateBuild(id) { $0.status = .failed; $0.detail = "It didn’t pass its check: " + String(built.error.suffix(300)) }
        }
        finishWriter(id)

        // Sync sources & raw built artifact into the target phone's workspace inside the build queue slot
        // so YourAppsCatalog & SourcePeek stay in sync without racing AgentModel.startBuild.
        let builtURL = URL(fileURLWithPath: builtPath)
        var installFolder = b.folder
        var installBinaryURL = builtURL
        if let key = b.phoneKey ?? AppDelegate.shared.shownPhone?.key,
           let targetWorkspace = AppDelegate.shared.tenants[key]?.workspace {
            do {
                let synced = try await AppBuildDeployPipeline.syncBuiltAppToWorkspace(
                    name: b.name,
                    from: b.folder,
                    to: targetWorkspace,
                    builtBinaryURL: builtURL
                )
                installFolder = targetWorkspace
                installBinaryURL = synced.binaryURL
            } catch {
                finishBuildQueueSlot(id)
                return updateBuild(id) {
                    $0.status = .failed
                    $0.detail = "Workspace sync failed: \(error.localizedDescription)"
                }
            }
        }
        finishBuildQueueSlot(id)
        // Stopped while it was copied: it is not installed after all.
        guard builds.first(where: { $0.id == id })?.status == .running else { return }

        updateBuild(id) { b in
            b.steps.append("Checked it on this Mac")
            b.detail = ""
            b.builtBinary = installBinaryURL
        }
        guard let install = installers[id] else {
            return updateBuild(id) { $0.status = .done; $0.position = 3 }
        }
        updateBuild(id) { $0.detail = "Putting it on your phone"; $0.position = 3.6 }
        inFlightHandOff.insert(id)
        install(b.name, b.title, installFolder, installBinaryURL) { [weak self] ok, text in
            DispatchQueue.main.async {
                self?.inFlightHandOff.remove(id)
                if ok { self?.handed.insert(id) }
                self?.updateBuild(id) { b in
                    b.status = ok ? .done : .failed
                    b.position = ok ? 4 : 3.6
                    b.installed = ok
                    b.detail = ok ? "" : text
                }
            }
        }
    }

    private func finishWriter(_ id: String) {
        let w = writers.removeValue(forKey: id)
        w?.stop()
    }

    /// The source without the fences a model sometimes adds anyway.
    /// The powers a written app asks for, from a `# caps: net llm` line in its first lines: only the words the
    /// phone knows, so a stray word cannot fail the build.
    static func caps(in source: String) -> [String]? {
        let known = ["net", "audio-out", "mic", "camera", "bluetooth", "llm"]
        for line in source.split(separator: "\n").prefix(8) {
            let t = line.trimmingCharacters(in: .whitespaces)
            guard t.hasPrefix("#"), let r = t.range(of: "caps:") else { continue }
            let words = t[r.upperBound...].split(whereSeparator: { $0 == " " || $0 == "," }).map(String.init).filter(known.contains)
            return words.isEmpty ? nil : words
        }
        return nil
    }

    static func unfenced(_ text: String) -> String {
        var lines = text.split(separator: "\n", omittingEmptySubsequences: false).map(String.init)
        if lines.first?.hasPrefix("```") == true { lines.removeFirst() }
        if lines.last?.trimmingCharacters(in: .whitespaces).hasPrefix("```") == true { lines.removeLast() }
        return lines.joined(separator: "\n")
    }

    private var handed: Set<String> = []
    private var inFlightHandOff: Set<String> = []

    /// Installs the apps checked here before a phone was paired, once each.
    /// Marks `handed` only after install succeeds (Red-Team #12).
    func handOff(_ install: @escaping Installer, phoneKey: String? = nil) {
        for b in builds where b.status == .done && !b.installed && !handed.contains(b.id) && !inFlightHandOff.contains(b.id)
            && (b.phoneKey == nil || b.phoneKey == phoneKey) {
            inFlightHandOff.insert(b.id)
            let id = b.id
            let builtBinary = b.builtBinary ?? b.folder.appendingPathComponent("target/python/\(b.name)")
            updateBuild(id) {
                $0.detail = "Putting it on your phone"
                $0.status = .running
                $0.position = 3.6
                if let phoneKey { $0.phoneKey = phoneKey }
            }
            install(b.name, b.title, b.folder, builtBinary) { [weak self] ok, text in
                DispatchQueue.main.async {
                    self?.inFlightHandOff.remove(id)
                    if ok {
                        self?.handed.insert(id)
                    }
                    self?.updateBuild(id) { b in
                        b.status = ok ? .done : .failed
                        b.installed = ok
                        b.position = ok ? 4 : 3.6
                        b.detail = ok ? "" : text
                    }
                }
            }
        }
    }

    func stopBuild(_ id: String) {
        // Already on its way to the phone, which installs it.
        guard !inFlightHandOff.contains(id) else { return }
        let writer = writers.removeValue(forKey: id)
        writer?.interrupt()
        writer?.stop()
        finishBuildQueueSlot(id)
        updateBuild(id) { $0.status = .stopped; $0.detail = "Stopped." }
    }

    private func updateBuild(_ id: String, _ change: (inout MacBuild) -> Void) {
        guard let i = builds.firstIndex(where: { $0.id == id }) else { return }
        change(&builds[i])
    }

    /// what to say under the composer, if anything
    var notice: String? {
        let handoff = cloudProvider == .antigravity ? AntigravitySignIn.handoff : ChatGPTSignIn.handoff
        let didNotFinish = cloudProvider == .antigravity ? AntigravitySignIn.Failure.didNotFinish : ChatGPTSignIn.Failure.didNotFinish
        if signInPhase == .waiting { return handoff }
        if signInPhase == .failed, status != .ready { return signInProblem ?? didNotFinish }
        if let problem, status != .signIn { return problem }
        switch status {
        case .signIn: return "Sign in to \(providerName) to talk to Violet on this Mac."
        case .failed(let why): return why
        default: return nil
        }
    }

    /// The conversation's items, for the view.
    var items: [ConversationItem] { items(forPhoneKey: nil) }

    /// All conversation items across all builds, preserving each build's target `deviceID`.
    var unifiedItems: [ConversationItem] {
        buildItems(from: builds)
    }

    /// The conversation's items scoped to a selected paired phone (or unpaired when `phoneKey == nil`).
    func items(forPhoneKey phoneKey: String?) -> [ConversationItem] {
        let scopedBuilds = builds.filter { b in
            guard let key = b.phoneKey else { return true }
            return key == phoneKey
        }
        return buildItems(from: scopedBuilds)
    }

    private func buildItems(from scopedBuilds: [MacBuild]) -> [ConversationItem] {
        // only the latest proposal of each app stands in the chat, and none once that app is being built
        let latest = Dictionary(lines.compactMap { l in l.proposal.map { ($0, l.id) } }, uniquingKeysWith: { _, b in b })
        let building = Set(scopedBuilds.map(\.title))
        var out: [ConversationItem] = []
        for l in lines {
            out.append(ConversationItem(id: l.id, at: l.at, kind: .message(user: l.user, text: l.text, linkURL: nil, linkLabel: nil),
                                        saidAt: l.saidAt))
            if let steps = l.plan {
                out.append(ConversationItem(id: l.id + "-plan", at: l.at.addingTimeInterval(0.001), kind: .plan(steps)))
            }
            if let title = l.proposal, latest[title] == l.id, !building.contains(title) {
                out.append(ConversationItem(id: l.id + "-build", at: l.at.addingTimeInterval(0.001), kind: .proposal(title: title, brief: l.brief ?? title)))
            }
        }
        for b in scopedBuilds {
            let active = b.status == .running || b.status == .queued
            var card = BuildCardState(title: b.title, status: b.status, position: b.position, detail: b.detail, steps: b.steps,
                                      seconds: active ? nil : Date().timeIntervalSince(b.started),
                                      started: active ? b.started : nil, canStop: active && !inFlightHandOff.contains(b.id),
                                      retryLabel: b.status == .failed || b.status == .stopped ? "try again" : nil)
            card.code = b.code.isEmpty ? nil : Self.unfenced(b.code)
            card.installed = b.installed
            card.appName = b.name
            card.macPlan = true
            card.deviceID = b.phoneKey
            // the checked app, as ./build wrote it (the program with its manifest): one file a friend can install
            let built = b.builtBinary ?? b.folder.appendingPathComponent("target/python/\(b.name)")
            if b.status == .done, FileManager.default.fileExists(atPath: built.path) { card.file = built }
            out.append(ConversationItem(id: b.id, at: b.started, kind: .build(card)))
        }
        return out.sorted { $0.at < $1.at }
    }
}

/// Where a ChatGPT sign-in goes: the default browser, opened once per sign-in.
enum ChatGPTBrowser {
    /// Opens the sign-in page in the default browser. A test profile (`VIOLET_AGENT_PROFILE` set) can name a file
    /// in `VIOLET_SIGNIN_BROWSER_LOG` instead: each sign-in then adds one line there with the page's scheme, host,
    /// port and path (never its query, which carries the OAuth state) and no browser opens.
    static func open(_ url: URL) -> Bool {
        if let path = testLog {
            var page = URLComponents(url: url, resolvingAgainstBaseURL: false)
            page?.query = nil
            page?.fragment = nil
            guard let line = page?.string.map({ $0 + "\n" }) else { return false }
            let file = URL(fileURLWithPath: path)
            if let h = try? FileHandle(forWritingTo: file) {
                defer { try? h.close() }
                _ = try? h.seekToEnd()
                try? h.write(contentsOf: Data(line.utf8))
                return true
            }
            return (try? Data(line.utf8).write(to: file)) != nil
        }
        return NSWorkspace.shared.open(url)
    }

    /// the file a test profile logs sign-in pages to instead of opening them
    private static var testLog: String? {
        guard !Store.profile.isEmpty, let path = ProcessInfo.processInfo.environment["VIOLET_SIGNIN_BROWSER_LOG"],
              !path.isEmpty else { return nil }
        return path
    }

    /// Signed in: the browser has the focus, so Violet comes forward (not when no browser opened: a test's log).
    static func comeBack() {
        if testLog == nil { NSApp.activate(ignoringOtherApps: true) }
    }

    /// The button under the conversation for a Mac that is not signed in: sign in, cancel the open one, or try again.
    static func fix(for chat: MacChat) -> (label: String, run: () -> Void) {
        switch chat.signInPhase {
        case .waiting: return ("Cancel sign-in", { chat.cancelSignIn() })
        case .failed: return ("Try again", { chat.signIn() })
        case .idle: return ("Sign in to \(chat.providerName)", { chat.signIn() })
        }
    }
}
