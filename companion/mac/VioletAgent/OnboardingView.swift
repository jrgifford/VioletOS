// First-run setup as it is drawn: one screen that asks which models to use, then the app. Nothing here asks for a
// phone: setup ends on the Violet tab, where pairing already is, and Missions and the emulator are open from there.
// The rules are in Onboarding.swift.
import AppKit
import Combine
import SwiftUI

/// Somewhere the shell is asked to go from outside it (setup ending, the sidebar's models item, a fix under the chat).
enum ShellRequest: Equatable {
    case violetTab, models, missions, home, emulator

    /// a snapshot's scene, once setup is past
    init?(scene: OnboardingFixture.Scene) {
        switch scene {
        case .violet: self = .violetTab
        case .missions: self = .missions
        case .models: self = .models
        case .home: self = .home
        case .choose, .connecting, .failed: return nil
        }
    }
}

/// Carries those requests to whichever shell is showing, and where the user was across the change of shell that
/// pairing brings (the window swaps the Mac's conversation for the phone's).
final class ShellRouter: ObservableObject {
    static let shared = ShellRouter()
    @Published var pending: ShellRequest?
    @Published private(set) var previewOnly = OnboardingLaunch.previewOnly(CommandLine.arguments)
    private var normalWindowFrame: CGRect?

    @MainActor func hideChat() {
        normalWindowFrame = NSApp.keyWindow?.frame
        previewOnly = true
    }

    @MainActor func showChat() {
        let window = NSApp.keyWindow
        let frame = window.flatMap { window in
            window.screen.map {
                OnboardingLaunch.restoredPreviewFrame(compact: window.frame,
                    previous: normalWindowFrame, visible: $0.visibleFrame)
            }
        }
        previewOnly = false
        // Let SwiftUI restore the normal content-size constraints before sizing
        // the window. Its minimum width alone can leave the chat clipped.
        if let window, let frame {
            DispatchQueue.main.async { window.setFrame(frame, display: true) }
        }
    }
    /// Settings opens on Models (read as the page is made), and turns to it when already open
    var openModels = false
    @Published var modelsAsked = 0
    var last: (place: AgentPlace, tab: ShellTab)?
    /// the phone was open beside the conversation
    var panel = false
    /// the next shell to appear takes up where the last one was
    var carry = false
}

/// First-run setup's state for the app: whether the choice is still to be made, what was chosen, and what follows
/// from it later (the download taken up again, the one new chat of a newly paired phone).
final class Onboarding: ObservableObject {
    @Published private(set) var record: OnboardingRecord
    /// the choice is still to be made: the window shows it in place of the app
    @Published private(set) var needed: Bool
    @Published var pick: ModelPath?
    @Published var cloudProvider: CloudProviderDefault = .codex
    @Published private(set) var support: LocalSupport
    let fixture: OnboardingFixture
    /// starts the local models' install (the host's)
    var startLocalInstall: () -> Void = {}
    var selectConversationAssistant: (ModelPath?, CloudProviderDefault) -> Void = { _, _ in }
    private let store: OnboardingStore
    private let facts: () -> MacFacts

    init(support folder: URL, codexHome: URL, savedPhones: Int,
         environment: [String: String] = ProcessInfo.processInfo.environment,
         arguments: [String] = CommandLine.arguments, facts: @escaping () -> MacFacts) {
        fixture = .from(environment)
        self.facts = facts
        support = LocalSupport.check(facts())
        let file = OnboardingStore(file: folder.appendingPathComponent("onboarding.json"))
        let memory = OnboardingStore(file: nil)
        let onDisk = fixture.fresh ? nil : file.load()
        let signals = ExistingSignals.gather(support: folder, codexHome: codexHome, savedPhones: savedPhones)
        switch OnboardingLaunch.decide(record: onDisk, signals: signals, arguments: arguments, fresh: fixture.fresh) {
        case .show:
            store = fixture.fresh ? memory : file
            record = onDisk ?? OnboardingRecord()
            needed = true
            // begun: a relaunch before the choice is made shows it again, even if ChatGPT was signed in meanwhile
            if onDisk == nil { store.save(record) }
        case .skip:
            store = onDisk == nil ? memory : file
            record = onDisk ?? .existingUser
            needed = false
        case .migrate:
            store = file
            record = .existingUser
            needed = false
            store.save(record)
        }
        pick = record.path ?? fixture.pick
        cloudProvider = record.cloudProvider ?? CloudProviderDefault.saved() ?? .codex
    }

    private func change(_ edit: (inout OnboardingRecord) -> Void) {
        var next = record
        edit(&next)
        guard next != record else { return }
        record = next
        store.save(next)
    }

    /// free space changes while the app is open: asked again when the window comes forward
    func refreshSupport() {
        let now = LocalSupport.check(facts())
        if now != support { support = now }
    }

    /// Setup ends: the choice is kept, the local models start arriving if they were chosen, and the app opens on
    /// the Violet tab. No path (nil) is "set up later" with nothing to choose from.
    func complete(_ path: ModelPath?, cloudProvider chosenCloud: CloudProviderDefault? = nil) {
        let provider = chosenCloud ?? cloudProvider
        change {
            $0.path = path
            if path?.wantsCloud == true { $0.cloudProvider = provider }
            $0.done = true
        }
        needed = false
        selectConversationAssistant(path, provider)
        ShellRouter.shared.pending = .violetTab
        if path?.wantsLocal == true { startLocalInstall() }
    }

    /// ChatGPT was connected after a local-only choice: both are in use now.
    func connectedChatGPT() {
        guard record.done, record.path == .local else { return }
        change { $0.path = .both }
    }

    /// A local install was asked for (at setup, or in Settings → Models).
    func requestedLocal() {
        guard record.done, record.path != nil else { return }
        change { if $0.path == .chatGPT { $0.path = .both }; $0.localPaused = false }
    }

    /// The user cancelled the local install: a launch does not take it up again.
    func pausedLocal() {
        guard record.done, record.path?.wantsLocal == true else { return }
        change { $0.localPaused = true }
    }

    func acknowledge(_ level: Int) {
        guard level > record.acknowledged else { return }
        change { $0.acknowledged = level }
    }

    /// A phone was paired. A new one that the window now shows is owed its one new chat; either way the next shell
    /// takes up where this one was, so pairing never throws the user back to the start.
    func paired(key: String, known: [String], emulator: Bool, shown: Bool, swaps: Bool) {
        // only a pairing that changes which conversation the window shows carries the place across
        if swaps { ShellRouter.shared.carry = true }
        guard shown, NewChatRule.owes(known: known, greeted: record.greeted, incoming: key, emulator: emulator) else { return }
        change { $0.greeted.append(key); $0.pendingChat = key }
    }

    func clearPendingChat() { change { $0.pendingChat = nil } }
}

// MARK: the choice

/// First run: which models Violet thinks with. One screen; ChatGPT's sign-in happens on it.
struct OnboardingView: View {
    @ObservedObject var onboarding: Onboarding
    @ObservedObject var chat: MacChat
    @ObservedObject var host: HostModel
    @AppStorage("appearance") private var appearance: Appearance = .system
    @AppStorage("look") private var look: Look = .studio
    @AppStorage("keyTone") private var keyTone: KeyTone = .black
    @AppStorage("theme") private var theme: Theme = .aluminium
    @AppStorage("texture") private var texture: Texture = .none
    /// the user asked to connect a cloud provider: setup ends when it is signed in
    @State private var connecting = false
    @State private var antigravityDidFail = false
    @Namespace private var cloudSegmentNamespace

    private var chatGPT: ChatGPTState {
        if !MacChat.available { return .unavailable }
        if chat.cloudProvider == .codex {
            if chat.signInPhase == .waiting { return .waiting }
            if chat.account != nil || chat.status == .ready { return .signedIn(chat.account) }
            if chat.signInPhase == .failed { return .didNotFinish }
            switch chat.status {
            // between the browser coming back and ChatGPT answering, the sign-in still stands
            case .off, .starting: return connecting ? .waiting : .unknown
            default: return .signedOut
            }
        }
        return .signedOut
    }

    private var antigravity: ChatGPTState {
        if !host.antigravityInstalled { return .unavailable }
        switch host.antigravitySignIn {
        case .inBrowser: return .waiting
        case .signedIn: return .signedIn(host.antigravityAccount)
        case .checking: return connecting ? .waiting : .unknown
        case .required: return (antigravityDidFail || host.antigravitySignInProblem != nil) ? .didNotFinish : .signedOut
        }
    }

    private var screen: OnboardingScreen {
        let state = chatGPT
        let agyState = antigravity
        let resolvedCloud = OnboardingScreen.resolveCloud(onboarding.cloudProvider, chatGPT: state, antigravity: agyState)
        let resolved = OnboardingScreen.resolve(onboarding.pick, support: onboarding.support, chatGPT: state, antigravity: agyState)
        return OnboardingScreen(support: onboarding.support, chatGPT: state, antigravity: agyState,
                                cloudProvider: resolvedCloud,
                                pick: resolved,
                                localInstalled: host.modelInstallSnapshot.localVoiceGroup.phase.isTerminalReady)
    }

    var body: some View {
        let screen = screen
        VStack(alignment: .leading, spacing: 0) {
            Text("Choose your models")
                .font(Violet.display(34)).tracking(-0.34).foregroundStyle(Violet.ink)
                .accessibilityAddTraits(.isHeader)
            VStack(spacing: 10) {
                ForEach(ModelPath.allCases, id: \.self) { tile($0, screen) }
            }
            .padding(.top, 32)
            // a sign-in or CLI install open that ended for a reason this Mac can name says so
            message(screen.cloudProvider == .antigravity && (screen.antigravity == .didNotFinish || screen.primary == .install)
                    ? host.antigravitySignInProblem.map { .init(text: $0, problem: true) } ?? screen.message
                    : (screen.cloudProvider == .codex && screen.chatGPT == .didNotFinish
                       ? chat.signInProblem.map { .init(text: $0, problem: true) } ?? screen.message : screen.message))
                .padding(.top, 18)
            HStack(spacing: 10) {
                if screen.offersLater {
                    Button("Set up later") { onboarding.complete(screen.laterPath, cloudProvider: screen.cloudProvider) }
                        .buttonStyle(.plain).font(Violet.text(13)).foregroundStyle(Violet.inkSoft)
                        .help("Open Violet Agent now and connect a model in Settings → Models")
                }
                Spacer()
                Button(screen.primaryTitle) { press(screen) }
                    .buttonStyle(Pill(kind: .dark, height: 38))
                    .keyboardShortcut(screen.primary == .cancel ? .cancelAction : .defaultAction)
                    .disabled(!screen.primaryEnabled)
            }
            .padding(.top, 16)
        }
        .frame(width: 468)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        // the same ground, chrome and look as the app this gives way to
        .overlay { TextureLayer() }
        .id("\(look.rawValue)-\(keyTone.rawValue)-\(theme.rawValue)-\(texture.rawValue)")
        .background(Violet.ground)
        .background(WindowChrome())
        .preferredColorScheme(appearance.scheme)
        // no conversation is up yet to ask ChatGPT or Antigravity whether this Mac is signed in
        .onAppear { chat.start(); host.checkAntigravityAccount(); onboarding.refreshSupport() }
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
            onboarding.refreshSupport()
            host.recheckAntigravityAccountIfNeeded(force: true)
        }
        .onReceive(NotificationCenter.default.publisher(for: Snapshot.show)) { note in
            // a snapshot's scenes: the sign-in opened, or setup finished with what is chosen and the app at a place
            guard onboarding.fixture.fresh, let scene = (note.object as? String).flatMap(OnboardingFixture.Scene.init) else { return }
            switch scene {
            case .choose: break
            case .connecting, .failed: if self.screen.primary == .connect { press(self.screen) }
            case .violet, .missions, .models, .home:
                onboarding.complete(self.screen.pick, cloudProvider: self.screen.cloudProvider)
                ShellRouter.shared.pending = ShellRequest(scene: scene)
            }
        }
        .onChange(of: chatGPT) { _, now in
            guard connecting, self.screen.cloudProvider == .codex else { return }
            if now.signedIn {
                // the browser keeps the focus when it is done: come forward, and into the app
                connecting = false
                ChatGPTBrowser.comeBack()
                onboarding.complete(self.screen.pick, cloudProvider: .codex)
            } else if now == .didNotFinish || now == .signedOut {
                connecting = false
            }
        }
        .onChange(of: antigravity) { _, now in
            guard connecting, self.screen.cloudProvider == .antigravity else { return }
            if now.signedIn {
                connecting = false
                antigravityDidFail = false
                ChatGPTBrowser.comeBack()
                onboarding.complete(self.screen.pick, cloudProvider: .antigravity)
            } else if now == .didNotFinish || now == .signedOut {
                connecting = false
            }
        }
    }

    private func cloudProviderSegment(_ screen: OnboardingScreen) -> some View {
        let isStudio = Look.current == .studio
        let trackFill = Violet.onChosenTile.opacity(isStudio ? 0.07 : 0.14)
        let activeFill = isStudio ? Violet.ground : Violet.onChosenTile
        let activeText = isStudio ? Violet.ink : Violet.chosenTile
        let segmentRadius: CGFloat = Look.current == .violet ? 6 : 9
        let trackRadius: CGFloat = segmentRadius + 3

        return HStack(spacing: 3) {
            ForEach(CloudProviderDefault.allCases, id: \.self) { provider in
                let selected = screen.cloudProvider == provider
                let enabled = screen.cloudEnabled(provider)
                let signedIn = provider == .antigravity ? screen.antigravity.signedIn : screen.chatGPT.signedIn
                Button {
                    withAnimation(Violet.spring) { onboarding.cloudProvider = provider }
                } label: {
                    HStack(spacing: 6) {
                        if signedIn {
                            Circle()
                                .fill(LocalModelState.ready.dotColor)
                                .frame(width: 6, height: 6)
                        }
                        Text(provider.displayName)
                            .font(Violet.text(13).weight(selected ? .medium : .regular))
                            .foregroundStyle(selected ? activeText : Violet.onChosenTile.opacity(0.68))
                            .lineLimit(1)
                    }
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, 8)
                    .padding(.horizontal, 10)
                    .background {
                        if selected {
                            RoundedRectangle(cornerRadius: segmentRadius, style: .continuous)
                                .fill(activeFill)
                                .shadow(color: Color.black.opacity(isStudio ? 0.08 : 0.16), radius: 2.5, x: 0, y: 1)
                                .matchedGeometryEffect(id: "onboarding.cloudSegment", in: cloudSegmentNamespace)
                        }
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .disabled(!enabled)
                .opacity(enabled ? 1 : 0.4)
                .accessibilityLabel(provider.displayName)
                .accessibilityAddTraits(selected ? .isSelected : [])
            }
        }
        .padding(3)
        .background(RoundedRectangle(cornerRadius: trackRadius, style: .continuous).fill(trackFill))
    }

    private func press(_ screen: OnboardingScreen) {
        switch screen.primary {
        case .go: onboarding.complete(screen.pick, cloudProvider: screen.cloudProvider)
        case .install: host.installAntigravity()
        case .connect:
            connecting = true
            if screen.cloudProvider == .antigravity {
                antigravityDidFail = false
                host.signInToAntigravity()
            } else {
                chat.setCloudProvider(.codex)
                chat.signIn()
            }
        case .cancel:
            connecting = false
            if screen.cloudProvider == .antigravity {
                host.cancelAntigravitySignIn()
            } else {
                chat.cancelSignIn()
            }
        }
    }

    private func name(_ path: ModelPath) -> String {
        switch path {
        case .local: return "Local"
        case .chatGPT: return "Cloud"
        case .both: return "Both"
        }
    }

    private func tile(_ path: ModelPath, _ screen: OnboardingScreen) -> some View {
        let chosen = screen.pick == path
        let enabled = screen.enabled(path)
        let showsCloudPicker = chosen && path.wantsCloud && screen.anyCloudAvailable
        return VStack(alignment: .leading, spacing: 14) {
            Button {
                withAnimation(Violet.spring) { onboarding.pick = path }
            } label: {
                HStack(alignment: .center, spacing: 14) {
                    VStack(alignment: .leading, spacing: 5) {
                        Text(name(path)).font(Violet.text(15.5).weight(.medium))
                            .foregroundStyle(chosen ? Violet.onChosenTile : Violet.ink)
                        Text(screen.line(for: path)).font(Violet.text(13))
                            .foregroundStyle(chosen ? Violet.onChosenTile.opacity(0.72) : Violet.inkSoft)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    Spacer(minLength: 10)
                    Image(systemName: chosen ? "checkmark.circle.fill" : "circle")
                        .font(.system(size: 17, weight: .light))
                        .foregroundStyle(chosen ? Violet.onChosenTile : Violet.inkFaint)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .disabled(!enabled)
            .accessibilityLabel("\(name(path)). \(screen.line(for: path))")
            .accessibilityAddTraits(chosen ? .isSelected : [])

            if showsCloudPicker {
                cloudProviderSegment(screen)
            }
        }
        .padding(.horizontal, 20)
        .padding(.vertical, 18)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: Violet.tile, style: .continuous).fill(chosen ? Violet.chosenTile : Violet.raised))
        .contentShape(RoundedRectangle(cornerRadius: Violet.tile, style: .continuous))
        .onTapGesture {
            guard enabled, !chosen else { return }
            withAnimation(Violet.spring) { onboarding.pick = path }
        }
        .opacity(screen.available(path) ? 1 : 0.4)
    }

    /// The one line under the choices. Its room is kept when there is nothing to say, so the button never moves.
    private func message(_ message: OnboardingScreen.Message?) -> some View {
        HStack(alignment: .top, spacing: 8) {
            if let message {
                if message.busy { AgentRing(mode: .load).frame(width: 15, height: 15).padding(.top, 1) }
                Text(message.text)
                    .font(Violet.text(12.5)).lineSpacing(2)
                    .foregroundStyle(message.problem ? Violet.problemInk : Violet.inkSoft)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .frame(maxWidth: .infinity, minHeight: 36, alignment: .topLeading)
        .padding(.horizontal, 16)
    }
}

// MARK: the sidebar's item

/// The local models, quietly, above Settings: how far the download is, that it stopped, that local chat is ready.
/// A click opens Settings → Models; the download itself is followed, retried and resumed there.
struct SidebarModelsItem: View {
    @ObservedObject var host: HostModel
    @ObservedObject var onboarding: Onboarding
    let open: () -> Void

    private var badge: LocalModelsBadge {
        LocalModelsBadge.from(snapshot: host.modelInstallSnapshot, record: onboarding.record,
                              hasPhone: !host.tenants.isEmpty,
                              localChatRunning: host.tenants.values.contains { $0.canCompose })
    }

    var body: some View {
        let badge = badge
        ZStack {
            if badge != .hidden {
                Button {
                    onboarding.acknowledge(badge.acknowledges)
                    open()
                } label: {
                    VStack(alignment: .leading, spacing: 6) {
                        HStack(spacing: 10) {
                            glyph(badge).frame(width: 16)
                            Text(badge.title).lineLimit(1)
                            Spacer(minLength: 4)
                            if let trailing = badge.trailing {
                                Text(trailing).font(Violet.text(11.5).monospacedDigit())
                                    .foregroundStyle(badge == .failed ? Violet.problemInk : Violet.inkSoft)
                                    .lineLimit(1)
                                    .contentTransition(.numericText())
                            }
                        }
                        if case .working(let percent?, _) = badge {
                            bar(Double(percent) / 100).padding(.leading, 26)
                        }
                    }
                    .font(Violet.text(13.5))
                    .foregroundStyle(Violet.ink)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 12)
                    .padding(.vertical, 8)
                    .contentShape(Rectangle())
                }
                .buttonStyle(SidebarRow())
                .help(badge.help)
                .accessibilityLabel([badge.title, badge.trailing].compactMap { $0 }.joined(separator: ", "))
                .transition(.opacity)
            }
        }
        .animation(.easeOut(duration: 0.18), value: badge == .hidden)
        .onChange(of: badge) { _, now in
            guard let words = now.announcement else { return }
            NSAccessibility.post(element: NSApp as Any, notification: .announcementRequested,
                                 userInfo: [.announcement: words, .priority: NSAccessibilityPriorityLevel.medium.rawValue])
        }
    }

    @ViewBuilder private func glyph(_ badge: LocalModelsBadge) -> some View {
        switch badge {
        case .working, .starting:
            AgentRing(mode: .load).frame(width: 15, height: 15)
        case .failed:
            Image(systemName: "exclamationmark.circle.fill").font(.system(size: 12.5)).foregroundStyle(Violet.problemInk)
        case .paused:
            Image(systemName: "pause.circle").font(.system(size: 13)).foregroundStyle(Violet.inkSoft)
        case .installed, .ready, .hidden:
            Circle().fill(Violet.live).frame(width: 7, height: 7)
        }
    }

    private func bar(_ fraction: Double) -> some View {
        GeometryReader { g in
            Capsule().fill(Violet.fill).overlay(alignment: .leading) {
                Capsule().fill(Violet.live).frame(width: max(4, g.size.width * min(max(fraction, 0), 1)))
            }
        }
        .frame(height: 3)
        .animation(Violet.spring, value: fraction)
    }
}
