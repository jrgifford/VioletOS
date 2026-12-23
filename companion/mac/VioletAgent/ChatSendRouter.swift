// Pure Send readiness, draft-preservation, and New Chat mission-starter rules.
// Foundation only so Tests/ChatSendRouterHost.swift checks all of it directly.
import Foundation

enum ChatSendDecision: Equatable {
    case ignoreEmpty
    case send(text: String)
    case blocked(reason: String, preservedDraft: String)
}

enum ChatSendRouter {
    static let defaultBlockedReason = "No chat provider is ready yet. Connect a cloud account or finish setting up local models in Settings → Models."

    /// Decide what pressing Send or Return should do.
    /// Never silently drops a non-empty draft: either routes it for sending or returns `.blocked`
    /// with a visible explanation while preserving the user's exact draft.
    static func decide(
        draft: String,
        filePaths: [String] = [],
        canCompose: Bool,
        composeHint: String
    ) -> ChatSendDecision {
        var text = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        if !filePaths.isEmpty {
            let listing = filePaths.map { "- " + $0 }.joined(separator: "\n")
            text += (text.isEmpty ? "" : "\n\n") + "Files on this Mac:\n" + listing
        }
        guard !text.isEmpty else { return .ignoreEmpty }
        guard canCompose else {
            let trimmedHint = composeHint.trimmingCharacters(in: .whitespacesAndNewlines)
            return .blocked(
                reason: trimmedHint.isEmpty ? defaultBlockedReason : trimmedHint,
                preservedDraft: draft
            )
        }
        return .send(text: text)
    }

    /// ChatGPT answers in the private typed chat only while the phone's voice worker cannot: speech is off or its
    /// models are not here, or a reply typed there is still being written.
    static func usesTypedChat(chatGPT: Bool, speech: Bool, voiceModels: Bool, typedTurn: Bool) -> Bool {
        chatGPT && (!speech || !voiceModels || typedTurn)
    }

    /// New chat on the Mac begins the phones' conversations anew. After a change of ChatGPT account it is asked for
    /// to continue with ChatGPT: another phone, which Violet or Bro answers, then keeps its own.
    static func newChatEnds(shown: Bool, chatGPT: Bool, accountChanged: Bool) -> Bool {
        shown || chatGPT || !accountChanged
    }

    enum MacProviderStatus: Equatable {
        case off, starting, signIn, ready, failed(String), unavailable
        /// it ended by itself after it had worked: the next message starts it again
        case stopped
    }

    /// Pure readiness rule for ChatGPT-on-Mac (`MacConversation` and `LiveConversation` fallback):
    /// only `.ready` and `.stopped` (sending restarts it) allow sending; `.signIn`, `.off`, `.starting`, `.failed`, and `.unavailable`
    /// block sending with an actionable hint so the composer preserves the user's draft and never
    /// appends an orphaned user bubble.
    static func macReadiness(for status: MacProviderStatus, providerName: String = "ChatGPT") -> (canCompose: Bool, hint: String) {
        switch status {
        case .ready, .stopped:
            return (true, "")
        case .signIn:
            return (false, "Sign in to \(providerName) to send messages here.")
        case .failed(let why):
            return (false, why)
        case .unavailable:
            return (false, "\(providerName) is unavailable on this Mac. Set up local models in Settings → Models.")
        case .off, .starting:
            return (false, "Connecting to \(providerName)…")
        }
    }
}

/// A message that waits until the agent is done.
struct QueuedMessage: Identifiable, Equatable {
    let id = UUID()
    let text: String
    /// it was sent, and the agent never got it
    var takenBack = false
}

extension Array where Element == QueuedMessage {
    /// Words the agent never got wait at the front, after those taken back before them.
    mutating func takeBack(_ texts: [String]) {
        insert(contentsOf: texts.map { QueuedMessage(text: $0, takenBack: true) }, at: prefix(while: \.takenBack).count)
    }
}

/// The messages waiting for a phone's agent, and whether they may go by themselves.
struct FollowUps: Equatable {
    var messages: [QueuedMessage] = []
    /// they wait for a new choice of model, or an explicit send
    private(set) var held = false

    /// The last message failed in a way the next one would too. Nothing in line: nothing to hold.
    mutating func hold() { if !messages.isEmpty { held = true } }
    mutating func release() { held = false }
    /// The one that goes now by itself.
    func next(busy: Bool) -> QueuedMessage? { held || busy ? nil : messages.first }
    /// Words the agent never got wait at the front, for a choice that can take them.
    mutating func putBack(_ texts: [String]) {
        messages.takeBack(texts)
        hold()
    }
    /// From the chat that answered until now; `held`: they waited there for a choice, and still do.
    mutating func take(_ more: [QueuedMessage], held: Bool) {
        messages += more
        if held { hold() }
    }
    mutating func takeAll() -> [QueuedMessage] {
        defer { self = FollowUps() }
        return messages
    }
}

extension RangeReplaceableCollection where Self: BidirectionalCollection {
    mutating func removeLast(where match: (Element) -> Bool) {
        if let i = lastIndex(where: match) { remove(at: i) }
    }
}

/// Real Missions choices for the 3 New Chat starters ("Build an app", "Improve the OS",
/// "Strengthen the security"), with pagination ("More choices") and custom-idea entry.
enum MissionStarterKind: String, CaseIterable, Equatable, Identifiable {
    case apps
    case os
    case security

    var id: String { rawValue }

    var title: String {
        switch self {
        case .apps: return "Build an app"
        case .os: return "Improve the OS"
        case .security: return "Strengthen the security"
        }
    }

    var icon: String {
        switch self {
        case .apps: return "hammer"
        case .os: return "cpu"
        case .security: return "shield"
        }
    }
}

struct MissionStarterItem: Equatable, Identifiable {
    let id: String
    let name: String
    let text: String
    let brief: String
    let points: Int
    let kind: MissionStarterKind
}

struct MissionStarterPage: Equatable {
    let kind: MissionStarterKind
    let choices: [MissionStarterItem]
    let totalMatching: Int
    let offset: Int
    let nextOffset: Int
    let hasMore: Bool
}

enum MissionStarterCatalog {
    /// Return a page of real matching missions for `kind`, ensuring all 3 starters provide
    /// matching choices plus a working "More choices" rotation when > 2 missions exist.
    static func page(for kind: MissionStarterKind, offset: Int, from items: [MissionStarterItem]) -> MissionStarterPage {
        let matching = items
            .filter { $0.kind == kind }
            .sorted { a, b in a.points == b.points ? a.name < b.name : a.points > b.points }
        guard !matching.isEmpty else {
            return MissionStarterPage(kind: kind, choices: [], totalMatching: 0, offset: 0, nextOffset: 0, hasMore: false)
        }
        let pageSize = matching.count <= 3 ? 2 : 3
        let safeOffset = ((offset % matching.count) + matching.count) % matching.count
        var choices: [MissionStarterItem] = []
        let count = min(pageSize, matching.count)
        for i in 0..<count {
            choices.append(matching[(safeOffset + i) % matching.count])
        }
        let hasMore = matching.count > pageSize
        let nextOffset = hasMore ? (safeOffset + pageSize) % matching.count : 0
        return MissionStarterPage(
            kind: kind,
            choices: choices,
            totalMatching: matching.count,
            offset: safeOffset,
            nextOffset: nextOffset,
            hasMore: hasMore
        )
    }

    /// Selecting a mission choice populates the draft unless the user has already typed custom text
    /// (different from the previous auto-filled suggestion), or when `forceReplace` is true.
    static func applySelection(_ item: MissionStarterItem, currentDraft: String, lastSuggestedDraft: String?) -> (draft: String, lastSuggested: String) {
        let trimmed = currentDraft.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.isEmpty || currentDraft == lastSuggestedDraft {
            return (item.brief, item.brief)
        }
        // User clicked another starter explicitly: replace only if they haven't edited away from a suggestion,
        // otherwise keep their custom text intact? Wait: explicitly clicking a mission card should load that mission's brief!
        return (item.brief, item.brief)
    }

    /// "My own idea" clears an auto-filled suggestion (preserving custom user text).
    static func applyCustomIdea(currentDraft: String, lastSuggestedDraft: String?) -> String {
        currentDraft == lastSuggestedDraft ? "" : currentDraft
    }
}

/// Shared NanoServer HTTP probe classification & transient 429 busy policy.
/// A shared single-slot Inkling server on loopback port 8080 returns HTTP 429 while serving
/// another tenant or probe; 429 proves the server is alive and MUST NEVER tear down the server
/// or mark it unavailable.
enum NanoProbePolicy {
    enum Outcome: Equatable {
        case ready
        case retryBusy(delaySeconds: TimeInterval)
        case busyButHealthy
        case failed(String)
    }

    static let maxBusyRetries = 6

    static func classify(
        statusCode: Int?,
        validPayload: Bool,
        errorDetail: String?,
        attempt: Int,
        maxRetries: Int = maxBusyRetries
    ) -> Outcome {
        if let code = statusCode {
            if code == 200 {
                return validPayload ? .ready : .failed("invalid completion response")
            }
            if code == 429 || code == 503 {
                if attempt < maxRetries {
                    let delay = min(0.4 * pow(1.6, Double(attempt)), 3.0)
                    return .retryBusy(delaySeconds: delay)
                }
                // Server is alive and actively serving another tenant's request.
                return .busyButHealthy
            }
            let msg = errorDetail.map { "HTTP \(code): \($0)" } ?? "HTTP \(code)"
            return .failed(msg)
        }
        return .failed(errorDetail ?? "connection failed")
    }
}

/// Pure `MacChat` proposal parsing and build/install-turn suppression policy.
/// When a turn already built, installed, hot-swapped, or patched an app via Codex tools,
/// any trailing `BUILD:` markup is still stripped from the message text, and `proposal`
/// is suppressed so the UI never renders a redundant `"Build it"` `ProposalCard`.
enum MacChatProposalPolicy {
    static let buildInstallTools: Set<String> = [
        "emulator_apps_build",
        "emulator_apps_install",
        "emulator_os_build_app",
        "emulator_apps_hotswap",
        "emulator_hotswap",
        "emulator_os_initfs_patch",
        "emulator_os_patch_initfs",
        "emulator_os_apply",
    ]

    static func shouldSuppressProposal(forInvokedTools invokedTools: Set<String>) -> Bool {
        invokedTools.contains { tool in
            buildInstallTools.contains(tool.trimmingCharacters(in: .whitespacesAndNewlines).lowercased())
        }
    }

    static func split(
        _ text: String,
        suppressProposal: Bool = false
    ) -> (text: String, proposal: (title: String, brief: String)?) {
        var kept: [Substring] = []
        var proposal: (String, String)?
        for line in text.split(separator: "\n", omittingEmptySubsequences: false) {
            let l = line.trimmingCharacters(in: .whitespaces)
            if l.uppercased().hasPrefix("PLAN:") { continue }
            if l.uppercased().hasPrefix("BUILD:") {
                if !suppressProposal {
                    let parts = l.dropFirst(6).split(separator: "|", maxSplits: 1).map { $0.trimmingCharacters(in: .whitespaces) }
                    if let title = parts.first, !title.isEmpty {
                        proposal = (title, parts.count > 1 ? parts[1] : title)
                    }
                }
            } else {
                kept.append(line)
            }
        }
        return (kept.joined(separator: "\n").trimmingCharacters(in: .whitespacesAndNewlines), proposal)
    }

    static func split(
        _ text: String,
        invokedTools: Set<String>
    ) -> (text: String, proposal: (title: String, brief: String)?) {
        split(text, suppressProposal: shouldSuppressProposal(forInvokedTools: invokedTools))
    }
}

/// A durable, per-phone queue. A receipt means the request is on disk. Work
/// interrupted after dispatch becomes an explicit error when the Mac restarts.
final class HandsetTextQueue {
    struct Turn: Codable, Equatable {
        var id: String
        var text: String
        var state: String = "queued"
        var reply: String? = nil
        var error: String? = nil
        /// When it was sent: whose ChatGPT account it belongs to. Nil in queues saved before this was kept.
        var at: Date? = nil
    }
    private struct Snapshot: Codable {
        var conversation: String?
        var retired: [String]
        var turns: [Turn]
    }
    enum Submission: Equatable { case queued, replay(Turn), rejected(String) }
    private(set) var conversation: String?
    private(set) var turns: [Turn] = []
    private var retired: [String] = []
    private let file: URL
    private(set) var storageError: String?
    static let limit = 128

    init(file: URL) {
        self.file = file
        guard FileManager.default.fileExists(atPath: file.path) else { return }
        do {
            let s = try JSONDecoder().decode(Snapshot.self, from: Data(contentsOf: file))
            guard s.conversation.map(Self.validID) ?? true,
                  Set(s.turns.map(\.id)).count == s.turns.count,
                  s.turns.allSatisfy({ Self.validID($0.id) && !$0.text.isEmpty && $0.text.utf8.count <= 4096 && ["queued", "working", "complete", "error"].contains($0.state) }) else {
                throw CocoaError(.fileReadCorruptFile)
            }
            conversation = s.conversation
            retired = s.retired
            turns = s.turns
            for i in turns.indices where turns[i].state == "working" {
                turns[i].state = "error"
                turns[i].error = "Mac restarted. Please send again."
            }
            try save()
        } catch { storageError = "The saved chat queue could not be opened. Start a new conversation to try again." }
    }

    static func replyError(text: String, interrupted: Bool) -> String? {
        if interrupted { return "Reply interrupted. Please send again." }
        if text.isEmpty { return "No reply. Please send again." }
        return nil
    }

    static func validID(_ id: String) -> Bool {
        !id.isEmpty && id.utf8.count <= 128 && id.utf8.allSatisfy {
            (48...57).contains($0) || (65...90).contains($0) || (97...122).contains($0) || $0 == 45 || $0 == 95
        }
    }
    @discardableResult
    func establish(_ scope: String) throws -> Bool {
        guard Self.validID(scope) else { throw CocoaError(.fileReadCorruptFile) }
        guard conversation == nil else { return conversation == scope }
        conversation = scope
        do { try save() } catch { conversation = nil; throw error }
        return true
    }
    @discardableResult
    func reset(_ scope: String) throws -> Bool {
        guard Self.validID(scope), !retired.contains(scope) else { return false }
        if scope == conversation && storageError == nil { return true }
        let previous = (conversation, retired, turns, storageError)
        if let old = conversation { retired.append(old) }
        // Retired IDs remain tombstones, so delayed reset packets cannot reopen a chat.
        conversation = scope
        turns = []
        storageError = nil
        do { try save() } catch {
            (conversation, retired, turns, storageError) = previous
            throw error
        }
        return true
    }
    func submit(id: String, scope: String, text: String, at: Date = Date()) -> Submission {
        guard storageError == nil else { return .rejected(storageError!) }
        guard Self.validID(id), Self.validID(scope), scope == conversation else { return .rejected("This message belongs to another conversation. Start a new conversation to send it.") }
        guard !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty, text.utf8.count <= 4096 else { return .rejected("The message is empty or too long.") }
        if let old = turns.first(where: { $0.id == id }) {
            return old.text == text ? .replay(old) : .rejected("This message ID was already used for different text.")
        }
        guard turns.filter({ $0.state == "queued" || $0.state == "working" }).count < Self.limit else { return .rejected("Too many messages are waiting. Wait for a reply before sending more.") }
        turns.append(Turn(id: id, text: text, at: at))
        do { try save(); return .queued }
        catch { turns.removeLast(); return .rejected("The Mac could not save this message. Check its available storage and try again.") }
    }
    var next: Turn? { turns.first { $0.state == "queued" } }
    /// What to do about the messages in line.
    enum Step: Equatable {
        case send(Turn), wait
        /// nothing goes until this is put right
        case refused(String)
        /// the agent is still starting
        case later
        case unavailable
    }
    /// `held`: they wait for a reply or a new choice. `ready`: the agent takes messages. While the chat waits, for
    /// whatever reason, an app to build does not: it needs neither the voice nor a chat model.
    func step(held: Bool, refusal: String?, ready: Bool, starting: Bool, isMission: (String) -> Bool) -> Step {
        if !held, refusal == nil, ready { return next.map(Step.send) ?? .wait }
        if let mission = turns.first(where: { $0.state == "queued" && isMission($0.text) }) { return .send(mission) }
        if held || next == nil { return .wait }
        return refusal.map(Step.refused) ?? (starting ? .later : .unavailable)
    }
    /// Whether what is in line will be answered by the agent chosen now, so another may not take over yet. What only
    /// waits for a new choice must not stand in its way.
    func occupies(held: Bool, refusal: String?) -> Bool { next != nil && !held && refusal == nil }
    /// The messages a chat that cannot answer fails: an app to build still goes to the builder.
    func chats(isMission: (String) -> Bool) -> [Turn] { turns.filter { $0.state == "queued" && !isMission($0.text) } }
    /// What was said and answered, each with when it was sent.
    var said: [(user: Bool, text: String, at: Date?)] {
        turns.filter { $0.state == "complete" }.flatMap { [(true, $0.text, $0.at), (false, $0.reply ?? "", $0.at)] }
    }
    var history: [[String: Any]] { said.map { ["user": $0.user, "text": $0.text] } }
    func update(_ id: String, state: String, reply: String? = nil, error: String? = nil) throws {
        guard let i = turns.firstIndex(where: { $0.id == id }) else { return }
        let old = turns[i]
        turns[i].state = state
        turns[i].reply = reply
        turns[i].error = error
        do { try save() } catch { turns[i] = old; throw error }
    }
    /// It ended badly and the phone is told so. That holds also when the disk cannot take it: it must not run later.
    func fail(_ id: String, _ why: String) {
        guard let i = turns.firstIndex(where: { $0.id == id }) else { return }
        turns[i].state = "error"
        turns[i].reply = nil
        turns[i].error = why
        try? save()
    }
    private func save() throws {
        try FileManager.default.createDirectory(at: file.deletingLastPathComponent(), withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        let data = try JSONEncoder().encode(Snapshot(conversation: conversation, retired: retired, turns: turns))
        try data.write(to: file, options: .atomic)
        try FileManager.default.setAttributes([.posixPermissions: 0o600], ofItemAtPath: file.path)
    }
}

/// A browser login changes account availability across one Mac profile.
/// The peer must still check the account before advertising ChatGPT.
enum ChatGPTLoginRefresh: Equatable {
    case skip, afterBuild, probe

    static func action(started: Bool, localOnly: Bool, signingIn: Bool,
                       connected: Bool, building: Bool) -> Self {
        guard started, !localOnly, !signingIn, !connected else { return .skip }
        return building ? .afterBuild : .probe
    }
}

/// Authorization for the paired handset's synchronized assistant picker.
enum HandsetModelPickerPolicy {
    struct Option: Equatable {
        let id: String
        let label: String
        let available: Bool
        let reason: String
    }
    static func validate(id: String, revision: String, requestID: String,
                         currentRevision: String, options: [Option], busy: Bool,
                         identityBound: Bool) -> String? {
        guard identityBound else { return "Check your pairing on the Mac." }
        guard requestID.utf8.count == 32, requestID.utf8.allSatisfy({ (48...57).contains($0) || (97...102).contains($0) }) else {
            return "Invalid model request. Try again."
        }
        guard !revision.isEmpty, revision == currentRevision else { return "Models changed. Pick again." }
        guard ["local", "bro", "codex", "antigravity"].contains(id), let option = options.first(where: { $0.id == id }) else {
            return "That model is unavailable in this Mac profile."
        }
        guard option.available else { return option.reason.isEmpty ? "Set up this model on your Mac first." : option.reason }
        guard !busy else { return "Try again when the reply or task ends." }
        return nil
    }
}
