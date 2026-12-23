// The shell: a sidebar flush against the window's left edge and a top bar over the current page.
// The sidebar holds New chat, phone pairing, and navigation for chats and apps.
import AppKit
import SwiftUI

/// What the window shows of the phone, for the Violet phone tab.
struct SidebarPhone {
    var name: String
    var online: Bool
    var state: String
    var working: Bool
}

enum ShellTab {
    case agent, phone
}

/// Where the agent's ring stands in a conversation; three ways to compare.
enum RingPlace: String, CaseIterable, Identifiable {
    case beside, above, named
    var id: String { rawValue }
    var name: String {
        switch self {
        case .beside: return "Beside the reply, on the left"
        case .above: return "Above the reply"
        case .named: return "Above, with the agent’s name"
        }
    }
    var short: String { self == .beside ? "Beside" : self == .above ? "Above" : "With name" }
}

/// Memoizes `AgentShell.coexistingApps` by exact input value equality so multiple reads inside
/// `AgentShell.body` and unrelated SwiftUI invalidations never re-run `YourAppsCatalog.reconcile`
/// or `FileManager.fileExists` (`localShareFile`) when build/inventory inputs have not changed.
private final class CoexistingAppsMemo {
    struct BuildDigest: Equatable {
        let id: String
        let at: Date
        let card: BuildCardState
    }

    struct Key: Equatable {
        let isCoexisting: Bool
        let shownKey: String?
        let emuKey: String?
        let physKey: String?
        let physName: String?
        let emuInventory: PhoneAppInventory
        let physInventory: PhoneAppInventory
        let singleInventory: PhoneAppInventory
        let emuWorkspace: URL?
        let physWorkspace: URL?
        let singleWorkspace: URL?
        let builds: [BuildDigest]
    }

    typealias Value = (builders: [BuilderSummary], emptyState: YourAppsCatalog.EmptyState, isOfflineCached: Bool, canOpenOnPhone: Bool)

    private var lastKey: Key?
    private var lastValue: Value?

    func resolve(key: Key, compute: () -> Value) -> Value {
        if let lastKey, let lastValue, lastKey == key {
            return lastValue
        }
        let next = compute()
        lastKey = key
        lastValue = next
        return next
    }

    static func digest(_ items: [ConversationItem]) -> [BuildDigest] {
        var out: [BuildDigest] = []
        for item in items {
            if case .build(let card) = item.kind {
                out.append(BuildDigest(id: item.id, at: item.at, card: card))
            }
        }
        return out
    }
}

struct AgentShell<PhonePage: View>: View {
    let state: ConversationState
    let actions: ConversationActions
    @ObservedObject var chats: ChatStore
    @Binding var draft: String
    let phone: SidebarPhone?
    let pair: () -> Void
    var start: AgentPlace = .current
    var startTab: ShellTab = .agent
    var showBuyVioletOverride: Bool? = nil
    @ViewBuilder var phonePage: PhonePage

    @State private var place = AgentPlace.current
    @State private var tab = ShellTab.agent
    @AppStorage("sidebar") private var sidebar = true
    @AppStorage("appearance") private var appearance: Appearance = .system
    @AppStorage("ringPlace") private var ringPlace: RingPlace = .beside
    @AppStorage("look") private var look: Look = .studio
    @AppStorage("keyTone") private var keyTone: KeyTone = .black
    @AppStorage("theme") private var theme: Theme = .aluminium
    @AppStorage("texture") private var texture: Texture = .none
    @State private var phonePanel = false
    @State private var composerFocusRequest = 0
    @State private var coexistingMemo = CoexistingAppsMemo()
    /// the phone beside the conversation; the Violet phone tab already shows the phone itself, so not there
    private var panelShown: Bool { phonePanel && tab == .agent && place != .settings && place != .buyViolet }
    @ObservedObject private var host = AppDelegate.shared

    private var showBuyViolet: Bool {
        showBuyVioletOverride ?? (!host.requiresPhysicalPhoneSelection && DeviceCoexistence.shouldShowBuyViolet(phones: host.saved.phones))
    }

    @ObservedObject private var updater = AppUpdater.shared
    @ObservedObject private var router = ShellRouter.shared
    @ObservedObject private var onboarding = AppDelegate.shared.onboarding

    /// the build running now, if any
    private var runningBuild: BuilderSummary? { builders.first { $0.build.status == .running || $0.build.status == .queued } }

    private func showPhone() {
        router.panel = true
        withAnimation(Violet.glide) { phonePanel = true }
        if !Emulator.shared.on && Snapshot.directory == nil { Emulator.shared.start() }
    }

    private func hidePhone() {
        router.panel = false
        withAnimation(Violet.glide) { phonePanel = false }
    }

    /// the current chat: what was said since the last New chat
    private var current: ConversationState {
        var s = state
        s.items = state.items.filter { $0.at >= chats.since }
        s.mission = chats.mission.flatMap(Mission.named)
        return s
    }

    private var coexistingApps: (builders: [BuilderSummary], emptyState: YourAppsCatalog.EmptyState, isOfflineCached: Bool, canOpenOnPhone: Bool) {
        let isCoexisting = PreviewScreen.requested == nil && !host.saved.phones.isEmpty
        let emuTenant = isCoexisting ? host.emulatorTenant : nil
        let physPhone = isCoexisting ? host.physicalPhone : nil
        let physTenant = isCoexisting ? host.physicalTenant : nil
        let shownKey = isCoexisting ? host.shownPhone?.key : nil
        let emuInv = emuTenant?.phoneAppsInventory ?? .unpaired
        let physInv = physTenant?.phoneAppsInventory ?? .unpaired
        let key = CoexistingAppsMemo.Key(
            isCoexisting: isCoexisting,
            shownKey: shownKey,
            emuKey: emuTenant?.phone?.key,
            physKey: physPhone?.key,
            physName: physPhone?.displayName,
            emuInventory: emuInv,
            physInventory: physInv,
            singleInventory: isCoexisting ? .unpaired : state.phoneApps,
            emuWorkspace: emuTenant?.workspace,
            physWorkspace: physTenant?.workspace,
            singleWorkspace: isCoexisting ? nil : state.appsWorkspace,
            builds: CoexistingAppsMemo.digest(state.items)
        )
        return coexistingMemo.resolve(key: key) {
            if isCoexisting {
                let emuItems = emuTenant == nil ? [] : state.items.filter {
                    guard case .build(let card) = $0.kind else { return false }
                    return card.deviceID == nil || card.deviceID == emuTenant?.phone?.key
                }
                let physItems = physTenant == nil ? [] : state.items.filter {
                    guard case .build(let card) = $0.kind, let key = physPhone?.key else { return false }
                    return card.deviceID == key
                }
                let result = BuilderSummary.reconciledCoexisting(
                    emulatorItems: emuItems,
                    emulatorInventory: emuInv,
                    emulatorWorkspace: emuTenant?.workspace,
                    physicalPhone: physPhone,
                    physicalItems: physItems,
                    physicalInventory: physInv,
                    physicalWorkspace: physTenant?.workspace
                )
                let anyOffline = result.snapshot.emulatorOfflineCached || result.snapshot.physicalOfflineCached
                let anyCanOpen = emuInv.canOpenOnPhone || physInv.canOpenOnPhone
                return (result.builders, result.snapshot.emptyState, anyOffline, anyCanOpen)
            }
            let single = BuilderSummary.reconciled(from: state.items, inventory: state.phoneApps, workspace: state.appsWorkspace)
            return (single.builders, single.snapshot.emptyState, single.snapshot.isOfflineCached, single.snapshot.canOpenOnPhone)

        }
    }

    private var builders: [BuilderSummary] { coexistingApps.builders }

    private var currentFirstUserText: String? {
        for item in current.items {
            if case .message(let user, let text, _, _) = item.kind, user { return text }
        }
        return nil
    }

    private var currentFirstAnyText: String? {
        for item in current.items {
            if case .message(_, let text, _, _) = item.kind { return text }
        }
        return nil
    }

    private var hasCurrentChat: Bool {
        !current.items.isEmpty
            || current.streaming != nil
            || current.live != nil
            || !current.heard.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    private var currentChatTitle: String {
        DeviceCoexistence.unifiedChatRowTitle(
            currentTitleOverride: chats.currentTitleOverride,
            missionName: current.mission?.name,
            firstUserText: currentFirstUserText,
            firstAnyText: currentFirstAnyText,
            heard: current.heard
        )
    }

    private var currentChatSubtitle: String {
        DeviceCoexistence.unifiedChatRowSubtitle(
            heard: current.heard,
            isReplying: current.streaming != nil || current.live != nil,
            hasMission: current.mission != nil
        )
    }

    private func openPairedApp(_ appName: String) {
        actions.openApp(appName, nil)
        if emulatorOnly { showPhone() }
    }

    private func openBuilderApp(_ b: BuilderSummary) {
        guard let pkg = b.build.appName else { return }
        switch b.origin {
        case .emulator:
            showPhone()
            host.openApp(on: .emulator(packageName: pkg))
        case .physical(let deviceID, _):
            host.openApp(on: .physical(deviceID: deviceID, packageName: pkg))
        }
    }

    /// The look, the key colour, the ground and the texture as one value. They are read as the views draw, so each
    /// part of the window is drawn again when it changes: all but Settings, which keeps its place, its scroll and
    /// its keyboard focus while you try things there, and redraws its own preview (LookBuilder.swift).
    private var stamp: String { "\(look.rawValue)-\(keyTone.rawValue)-\(theme.rawValue)-\(texture.rawValue)" }

    var body: some View {
        HStack(spacing: 0) {
            shell
        }
        // the texture lies over the window at a few percent, so the grounds read as surfaces
        .overlay { TextureLayer().id(stamp) }
        .background(Violet.ground)
        .background(WindowChrome())
        .preferredColorScheme(appearance.scheme)
        .environment(\.ringPlace, ringPlace)
        .environment(\.showPhone, showPhone)
        // when your agent starts building, the phone opens on the right to watch it arrive
        .onChange(of: runningBuild?.id) { _, id in if id != nil { showPhone() } }
        .onAppear {
            let carried = router.carry
            router.carry = false
            if carried {
                // pairing swapped the conversation under the user: they stay where they were
                if router.panel || Emulator.shared.on { phonePanel = true }
                if let last = router.last {
                    tab = last.tab
                    switch last.place {
                    case .chat, .builder, .buyViolet: place = .current   // the other conversation's own chats and builds
                    default: place = last.place
                    }
                } else {
                    place = start
                    tab = startTab
                }
            } else {
                place = start
                tab = startTab
                if start == .current, startTab == .agent, router.pending == nil,
                   PreviewScreen.requested == nil, Snapshot.directory == nil,
                   !onboarding.fixture.fresh {
                    showPhone()
                }
            }
            if CommandLine.arguments.contains("--emulator") { phonePanel = true }
            go(router.pending)
            greetNewPhone()
        }
        .onChange(of: router.pending) { _, request in go(request) }
        .onChange(of: phonePanel) { _, now in router.panel = now }
        .onChange(of: place) { _, now in router.last = (now, tab); greetNewPhone() }
        .onChange(of: tab) { _, now in router.last = (place, now); greetNewPhone() }
        .onChange(of: state.chatReady) { _, _ in greetNewPhone() }
        .onChange(of: state.live == nil && state.streaming == nil) { _, _ in greetNewPhone() }
        .onChange(of: onboarding.record.pendingChat) { _, _ in greetNewPhone() }
        .onReceive(NotificationCenter.default.publisher(for: Snapshot.show)) { note in
            guard onboarding.fixture.fresh, let scene = (note.object as? String).flatMap(OnboardingFixture.Scene.init),
                  let request = ShellRequest(scene: scene) else { return }
            go(request)
        }
        .onChange(of: builders.map(\.id)) { _, ids in
            if case .builder(let id) = place, !ids.contains(id) { place = .current }
        }
        .onChange(of: showBuyViolet) { _, shown in
            if !shown && place == .buyViolet { place = .current }
        }
        .sheet(isPresented: $updater.showUpdateSheet) {
            UpdateSheet(updater: updater)
                .preferredColorScheme(appearance.scheme)
        }
    }

    @ViewBuilder private var shell: some View {
            if sidebar {
                Sidebar(chats: chats.chats, hasCurrent: hasCurrentChat,
                        currentTitle: currentChatTitle,
                        currentSubtitle: currentChatSubtitle,
                        currentMission: current.mission, builders: builders,
                        buildsProblem: host.tenants.values.compactMap(\.missionBuildError).first, place: $place,
                        newChat: newChat, hide: toggle,
                        rename: { chats.rename($0, to: $1) },
                        delete: { id in withAnimation(Violet.spring) { chats.delete(id); if place == .chat(id) { place = .current } } },
                        renameCurrent: { chats.renameCurrent(to: $0) },
                        deleteCurrent: deleteCurrent,
                        tab: $tab, updater: updater, showBuyViolet: showBuyViolet, openModels: { go(.models) })
                    .id(stamp)
                    .transition(.move(edge: .leading))
            }
            ZStack(alignment: .top) {
                Group {
                    switch tab {
                    case .agent: content.id(place).id(place == .settings || place == .buyViolet ? "" : stamp)
                    case .phone: phoneTab.id(stamp)
                    }
                }
                .transition(.opacity)
                topBar.id(stamp)
            }
            // the conversation gives way when the phone opens beside it: the panel takes the window's right edge and
            // the conversation the room left, so nothing is ever pushed off the window
            .padding(.trailing, panelShown ? 340 : 0)
            // the room the panel leaves (or takes) changes on the panel's own glide, also when a tab hides it
            .animation(Violet.glide, value: panelShown)
            .frame(minWidth: 0, maxWidth: .infinity, maxHeight: .infinity)
            .clipped()
            .overlay(alignment: .trailing) {
                // on Violet phone the phone is the page itself, so the panel slides away; back on Agent it slides in
                ZStack {
                    if panelShown {
                        PhonePanel(emulator: Emulator.shared, close: hidePhone, pair: { tab = .phone },
                                   compact: { router.hideChat() })
                            .id(stamp)
                            .transition(.move(edge: .trailing).combined(with: .opacity))
                    }
                }
                .animation(Violet.glide, value: panelShown)
            }
            .animation(.easeOut(duration: 0.18), value: place)
            .animation(.easeOut(duration: 0.18), value: tab)
    }

    // MARK: the bar on top

    private var topBar: some View {
        topKeys
        .padding(.horizontal, 12)
        .frame(height: 52)
        // what scrolls up goes softly under the bar instead of running into it
        .background(alignment: .top) {
            ZStack {
                if Look.current != .studio { Rectangle().fill(.ultraThinMaterial) }
                LinearGradient(colors: [Violet.ground, Violet.ground.opacity(0.4)], startPoint: .top, endPoint: .bottom)
            }
            .mask(LinearGradient(stops: [.init(color: .black, location: 0), .init(color: .black, location: 0.45),
                                         .init(color: .clear, location: 1)], startPoint: .top, endPoint: .bottom))
            .frame(height: 62)
            .allowsHitTesting(false)
        }
        .animation(Violet.spring, value: sidebar)
    }

    private var topKeys: some View {
        HStack(spacing: 8) {
            if !sidebar {
                HStack(spacing: 6) {
                    Button(action: toggle) { Image(systemName: "sidebar.left") }.help("Show the sidebar  ⌃⌘S")
                        .keyboardShortcut("s", modifiers: [.command, .control])
                        .accessibilityIdentifier("sidebar.toggle.show")
                    Button(action: newChat) { Image(systemName: "square.and.pencil") }.help("New chat  ⌘N")
                        .accessibilityIdentifier("topbar.new_chat")
                }
                .buttonStyle(RoundKey(dark: false, size: 30))
                .padding(.leading, 88)
                .transition(.opacity)
            }
            Spacer(minLength: 8)
            // the phone beside the chat, opened and closed from here; the panel's own key closes it too
            if tab == .agent && place != .settings && place != .buyViolet {
                Button { if phonePanel { hidePhone() } else { showPhone() } } label: { Image(systemName: "iphone") }
                    .buttonStyle(PanelKey(on: phonePanel))
                    .help(phonePanel ? "Hide Preview" : "Show Preview")
                    .accessibilityLabel("Preview")
                    .accessibilityIdentifier("topbar.phone_panel_toggle")
                    .accessibilityAddTraits(phonePanel ? .isSelected : [])
            }
        }
    }

    // MARK: places

    @ViewBuilder private var content: some View {
        switch place {
        case .current:
            AgentScreen(state: current, actions: actions, draft: $draft, newChat: newChat, takeOn: takeOn,
                        composerFocusRequest: composerFocusRequest)
                // a new chat is a new page: it appears, nothing slides across
                .id(chats.since)
                .transition(.opacity)
        case .chat(let id):
            if let record = chats.chats.first(where: { $0.id == id }) {
                if actions.resume != nil {
                    // an earlier chat you can write in: your message takes it up again, where it left off
                    AgentScreen(state: writable(record), actions: takingUp(record), draft: $draft, newChat: newChat)
                } else {
                    AgentScreen(state: record.state, actions: ConversationActions(), draft: .constant(""), newChat: newChat)
                }
            }
        case .missions:
            MissionsPage(takeOn: takeOn)
        case .apps:
            let catalog = coexistingApps
            AppsPage(builders: catalog.builders,
                     emptyState: catalog.emptyState,
                     isOfflineCached: catalog.isOfflineCached,
                     canOpenOnPhone: catalog.canOpenOnPhone,
                     phoneName: phone?.name ?? state.phoneName,
                     physicalVioletName: host.physicalPhone?.displayName,
                     open: { place = .builder($0) },
                     openApp: { openPairedApp($0) },
                     openBuilderApp: { openBuilderApp($0) },
                     studioWorkspace: host.emulatorTenant?.studioWorkspaceURL,
                     missions: { place = .missions })
        case .buyViolet:
            BuyVioletPage(openVioletTab: { tab = .phone })
        case .settings:
            SettingsPage(look: $look, keyTone: $keyTone, appearance: $appearance, ringPlace: $ringPlace,
                         theme: $theme, texture: $texture, stamp: stamp, updater: updater,
                         cloudConnected: state.chatGPT == true, connectCloud: actions.connectCloud ?? actions.signIn,
                         signOutCloud: actions.signOut,
                         antigravityConnected: !host.isLocalOnlyMode && (state.antigravity == true || host.antigravitySignIn == .signedIn),
                         connectAntigravity: actions.connectAntigravity ?? { host.signInToAntigravity() },
                         signOutAntigravity: actions.signOutAntigravity ?? { host.signOutOfAntigravity() },
                         openUpdate: updater.beginInstallFromSidebar)
        case .builder(let id):
            let catalog = coexistingApps
            if let b = catalog.builders.first(where: { $0.id == id }) {
                let rawID = b.rawID ?? b.id
                BuilderView(builder: b,
                            canOpenOnPhone: b.canOpen,
                            phoneName: b.origin.displayLabel,
                            openOnPhone: b.build.appName != nil ? { openBuilderApp(b) } : nil,
                            studioWorkspace: host.emulatorTenant?.studioWorkspaceURL,
                            canSendToViolet: b.origin.isEmulator && b.build.installed && b.build.appName != nil && host.physicalPhone != nil,
                            stop: { actions.stopBuild(rawID) },
                            retry: {
                                if !actions.retryBuild(rawID) { place = .current }
                            },
                            share: { draft = "Share \(b.build.title) to the store"; place = .current })
            }
        }
    }

    /// Violet tab: always shows the physical Violet phone (including offline status when paired),
    /// showing a pairing QR only when no physical Violet is saved.
    private var phoneTab: some View {
        ScrollView {
            if host.requiresPhysicalPhoneSelection {
                PhysicalPhoneSelection(host: host, pair: pair)
                    .padding(.top, 100)
                    .padding(.horizontal, 40)
                    .padding(.bottom, 40)
            } else {
                switch host.violetTabState {
            case .unpairedShowQR:
                VStack(spacing: 22) {
                    PairingGuide(host: AppDelegate.shared, preview: PreviewScreen.requested != nil || onboarding.fixture.fresh)
                    // no phone in the hand: the emulator on this Mac is one, and builds go to it
                    UnpairedEmulatorHintButton { go(.emulator) }
                }
                .padding(.top, 110)
                .padding(.bottom, 60)
                .padding(.horizontal, 40)
            case .pairedPhysical(let physical, let online):
                pairedPhysicalPhone(physical, online: online)
                }
            }
        }
        .scrollIndicators(.never)
        .background(Violet.ground)
    }

    /// the phone paired is the emulator on this Mac, not a phone in your hand
    private var emulatorOnly: Bool { host.shownPhone?.isEmulator == true }

    private func pairedPhysicalPhone(_ physical: PairedPhone, online: Bool) -> some View {
            HStack(alignment: .top, spacing: 48) {
                PairedPhoneEmulatorScreen()
                    .frame(width: 290, height: 620)
                VStack(alignment: .leading, spacing: 0) {
                    Text(physical.displayName).font(Violet.display(34)).tracking(-0.34).foregroundStyle(Violet.ink)
                    HStack(spacing: 8) {
                        Circle().fill(online ? Violet.ink : Violet.inkFaint).frame(width: 7, height: 7)
                        Text(online ? "Connected" : "Offline").font(Violet.text(14)).foregroundStyle(Violet.inkSoft)
                            .accessibilityIdentifier("violet_tab.physical.status")
                    }
                    .padding(.top, 8)
                    Text("Your paired Violet. Preview on this Mac follows its Home screen.")
                        .font(Violet.text(14.5)).foregroundStyle(Violet.inkSoft).lineSpacing(3)
                        .fixedSize(horizontal: false, vertical: true)
                        .padding(.top, 14)
                    PairedPhoneEmulatorButton()
                        .padding(.top, 18)
                    section("On it") {
                        let made = builders.filter { $0.origin.isPhysical && $0.build.status == .done }
                        if made.isEmpty {
                            Text("Nothing sent to \(physical.displayName) yet. Build in the emulator, then choose Send to Violet.").font(Violet.text(13.5)).foregroundStyle(Violet.inkSoft)
                        } else {
                            LazyVGrid(columns: [GridItem(.adaptive(minimum: 64), spacing: 14, alignment: .leading)], alignment: .leading, spacing: 14) {
                                ForEach(made) { b in
                                    Button { place = .builder(b.id); tab = .agent } label: {
                                        VStack(spacing: 6) {
                                            Text(String(b.build.title.prefix(1))).font(Violet.display(24)).foregroundStyle(Violet.onChosenTile)
                                                .frame(width: 52, height: 52)
                                                .background(RoundedRectangle(cornerRadius: 13, style: .continuous).fill(Violet.chosenTile))
                                            Text(b.build.title).font(Violet.text(11.5)).foregroundStyle(Violet.inkSoft).lineLimit(1)
                                        }
                                        .frame(width: 64)
                                    }
                                    .buttonStyle(.plain)
                                }
                            }
                        }
                    }
                    section("Connection") {
                        if let physTenant = host.physicalTenant {
                            PhoneDetails(model: physTenant, phone: physical, pair: pair)
                        } else {
                            phonePage
                        }
                    }
                    section("Shield") {
                        Text("Rules on the phone say what each app may touch; a model on this Mac watches what apps do and tells you when something is off.")
                            .font(Violet.text(13.5)).foregroundStyle(Violet.inkSoft).lineSpacing(2)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
                .frame(maxWidth: 440, alignment: .leading)
            }
            .padding(.top, 84)
            .padding(.bottom, 40)
            .padding(.horizontal, 40)
            .frame(maxWidth: .infinity)
    }

    private var statusLine: String {
        if let phone { return phone.online ? "Connected · \(phone.state)" : "Not connected" }
        switch Emulator.shared.state {
        case .running: return "Not paired · the emulator is running"
        case .starting: return "Not paired · the emulator is starting"
        default: return "Not paired yet"
        }
    }

    private func section<C: View>(_ title: String, @ViewBuilder _ content: () -> C) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(title).font(Violet.text(12).weight(.medium)).foregroundStyle(Violet.inkSoft)
            content()
        }
        .padding(.top, 30)
    }

    private func toggle() { withAnimation(Violet.glide) { sidebar.toggle() } }

    /// Goes where something outside the shell asked (setup ending, the sidebar's models item, a fix under the chat).
    private func go(_ request: ShellRequest?) {
        guard let request else { return }
        DispatchQueue.main.async { if router.pending == request { router.pending = nil } }
        switch request {
        case .violetTab: tab = .phone
        case .models:
            router.openModels = true
            router.modelsAsked += 1
            place = .settings
            tab = .agent
        case .missions: place = .missions; tab = .agent
        case .home: place = .current; tab = .agent
        case .emulator:
            // the emulator pairs itself, which it cannot do while a code for a phone is up
            AppDelegate.shared.cancelCode()
            place = .current
            tab = .agent
            showPhone()
        }
    }

    /// A newly paired phone's one new chat: started when the chat can answer, and opened only if that does not take
    /// the user from what they are reading.
    private func greetNewPhone() {
        let spot: ShellSpot = tab == .phone ? .violetTab : (place == .current ? .chatHome : .elsewhere)
        switch NewChatRule.step(pending: onboarding.record.pendingChat, shown: phone == nil ? nil : AppDelegate.shared.shownPhone?.key, chatReady: state.chatReady,
                                busy: state.live != nil || state.streaming != nil, spot: spot) {
        case .nothing, .wait: return
        case .create(let open):
            onboarding.clearPendingChat()
            // something already waits in an empty chat (a mission taken on, words being typed): that is the new chat
            if current.items.isEmpty && chats.live == nil, !draft.isEmpty || chats.mission != nil { return }
            if !current.items.isEmpty || chats.live != nil { chats.newChat(from: current.items) }
            actions.newChat()
            draft = ""
            if open { withAnimation(.easeOut(duration: 0.18)) { place = .current; tab = .agent } }
        }
    }

    /// A mission taken on: a chat of its own starts with it, and the agent is told what it is.
    private func takeOn(_ m: Mission) {
        withAnimation(.easeOut(duration: 0.18)) {
            if !current.items.isEmpty || chats.live != nil { chats.newChat(from: current.items); actions.newChat() }
            chats.takeOn(m.id, missionTitle: m.name)
            draft = ""
            place = .current
            tab = .agent
        }
        // nothing can answer yet (local models still arriving): the mission waits in the composer, unsent
        guard state.canCompose else { draft = m.brief; return }
        if !actions.send(m.brief) { draft = m.brief }
        // an app mission is built at once where a phone can build it (your phone, or the emulator paired)
        if m.kind == .apps, !m.openEnded, let build = actions.build {
            build(m.appTitle, m.text + " " + m.more)
            showPhone()
        }
    }

    private func writable(_ record: ChatRecord) -> ConversationState {
        var s = record.state
        s.readOnly = false
        s.canCompose = true
        s.chatGPT = current.chatGPT
        return s
    }

    /// The actions of an earlier chat: whatever you send first makes it the current chat again, then is sent.
    private func takingUp(_ record: ChatRecord) -> ConversationActions {
        var a = actions
        let resume = { [actions] in
            if !current.items.isEmpty || chats.live != nil { chats.newChat(from: current.items); actions.newChat() }
            if let r = chats.reopen(record.id, missionTitle: record.mission.flatMap(Mission.named)?.name) {
                actions.resume?(r.lines)
            }
            place = .current
        }
        // the place changes with it, so words that cannot go wait in the composer there
        let send: (String) -> Void = { [actions] text in resume(); if !actions.send(text) { draft = text } }
        a.send = { send($0); return true }
        a.queue = send
        return a
    }

    private func newChat() {
        withAnimation(.easeOut(duration: 0.18)) {
            if !current.items.isEmpty || chats.live != nil { chats.newChat(from: current.items) }
            actions.newChat()
            draft = ""
            place = .current
            tab = .agent
            composerFocusRequest += 1
        }
        showPhone()
    }

    private func deleteCurrent() {
        withAnimation(Violet.spring) {
            chats.deleteCurrent()
            actions.newChat()
            draft = ""
            place = .current
            tab = .agent
            composerFocusRequest += 1
        }
    }
}

struct Sidebar: View {
    private enum RenameTarget {
        case current
        case saved(ChatRecord)
    }

    let chats: [ChatRecord]
    let hasCurrent: Bool
    let currentTitle: String
    var currentSubtitle: String = "Now"
    var currentMission: Mission? = nil
    let builders: [BuilderSummary]
    /// The saved builds could not all be read, or saved.
    var buildsProblem: String? = nil
    @Binding var place: AgentPlace
    let newChat: () -> Void
    let hide: () -> Void
    let rename: (UUID, String) -> Void
    let delete: (UUID) -> Void
    var renameCurrent: (String) -> Void = { _ in }
    var deleteCurrent: () -> Void = {}
    @Binding var tab: ShellTab
    @ObservedObject var updater: AppUpdater = .shared
    var showBuyViolet: Bool = false
    var openModels: () -> Void = {}
    @State private var renaming: RenameTarget?
    @State private var newTitle = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            // the window's own buttons sit at the left of this row
            HStack {
                Spacer()
                Button(action: hide) { Image(systemName: "sidebar.left") }
                    .buttonStyle(RoundKey(dark: false, size: 28))
                    .help("Hide the sidebar  ⌃⌘S")
                    .keyboardShortcut("s", modifiers: [.command, .control])
                    .accessibilityIdentifier("sidebar.toggle.hide")
            }
            .frame(height: 52)
            row(selected: place == .missions, action: { place = .missions }) {
                Image(systemName: "flag").font(.system(size: 12.5)).frame(width: 16)
                Text("Missions")
            }
            .accessibilityIdentifier("sidebar.nav.missions")
            row(selected: place == .apps, action: { place = .apps }) {
                Image(systemName: "square.grid.2x2").font(.system(size: 12.5)).frame(width: 16)
                Text("Your apps")
                Spacer(minLength: 4)
                if !builders.isEmpty {
                    Text("\(builders.count)").font(Violet.text(12).monospacedDigit()).foregroundStyle(Violet.inkFaint)
                }
            }
            .accessibilityIdentifier("sidebar.nav.apps")
            // what is being made now, or needs you, stands under it; the rest is on its page
            ForEach(builders.filter { $0.build.status != .done && $0.build.status != .stopped }) { b in
                row(selected: place == .builder(b.id), action: { place = .builder(b.id) }) {
                    VStack(alignment: .leading, spacing: 5) {
                        HStack(spacing: 6) {
                            Text(b.build.title).lineLimit(1)
                            Spacer(minLength: 6)
                            BuilderGlyph(status: b.build.status)
                        }
                        if b.build.status == .running || b.build.status == .queued {
                            BuildProgress(position: b.build.position)
                            Text(b.stage).font(Violet.text(11.5)).lineLimit(1).foregroundStyle(Violet.inkFaint)
                        }
                    }
                    .padding(.leading, 26)
                }
                .help("Open it to follow it, stop it or try again.")
                .transition(.opacity)
            }
            if let buildsProblem {
                Text(buildsProblem).font(Violet.text(11.5)).foregroundStyle(Violet.inkSoft)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.leading, 38).padding(.trailing, 12).padding(.vertical, 4)
                    .accessibilityIdentifier("sidebar.builds_problem")
            }
            Spacer().frame(height: 16)
            ScrollView {
                VStack(alignment: .leading, spacing: 2) {
                    HStack {
                        Text("Chats").font(Violet.text(12).weight(.medium)).foregroundStyle(Violet.inkSoft)
                        Spacer()
                        Button(action: newChat) {
                            Image(systemName: "square.and.pencil")
                                .font(.system(size: 13))
                                .foregroundStyle(Violet.inkSoft)
                                .frame(width: 28, height: 28)
                                .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel("New chat")
                        .accessibilityIdentifier("sidebar.new_chat")
                        .help("New chat  ⌘N")
                        .keyboardShortcut("n", modifiers: .command)
                    }
                    .padding(.leading, 12)
                    .padding(.trailing, 4)
                    if hasCurrent {
                        row(selected: place == .current, action: { place = .current }) {
                            VStack(alignment: .leading, spacing: 2) {
                                Text(currentTitle).lineLimit(1)
                                Text(currentSubtitle).font(Violet.text(11.5)).foregroundStyle(Violet.inkFaint)
                            }
                            Spacer(minLength: 0)
                            if currentMission != nil { Image(systemName: "flag").font(.system(size: 10.5)).foregroundStyle(Violet.inkSoft) }
                        }
                        .contextMenu {
                            Button("Rename…") { newTitle = currentTitle; renaming = .current }
                            Button("Delete chat", role: .destructive) { deleteCurrent() }
                        }
                    }
                    ForEach(chats) { chat in
                        row(selected: place == .chat(chat.id), action: { place = .chat(chat.id) }) {
                            VStack(alignment: .leading, spacing: 2) {
                                Text(chat.title).lineLimit(1)
                                Text((chat.mission != nil ? "Mission · " : "") + chat.ended.formatted(.relative(presentation: .named)))
                                    .font(Violet.text(11.5)).foregroundStyle(Violet.inkFaint)
                            }
                            Spacer(minLength: 0)
                            if chat.mission != nil { Image(systemName: "flag").font(.system(size: 10.5)).foregroundStyle(Violet.inkSoft) }
                        }
                        .contextMenu {
                            Button("Rename…") { newTitle = chat.title; renaming = .saved(chat) }
                            Button("Delete chat", role: .destructive) { delete(chat.id) }
                        }
                    }
                }
            }
            .scrollIndicators(.never)
            // small update item above the last two rows, only when a newer compatible build is available
            SidebarUpdateItem(updater: updater)
            // the local models while they arrive, and once when local chat is ready; it opens Settings → Models
            SidebarModelsItem(host: AppDelegate.shared, onboarding: AppDelegate.shared.onboarding, open: openModels)
            if showBuyViolet {
                row(selected: place == .buyViolet, action: { place = .buyViolet }) {
                    Image(systemName: "bag").font(.system(size: 13)).frame(width: 16)
                    Text("Buy Violet")
                }
                .transition(.opacity)
            }
            row(selected: true, destination: .phone, action: {}) {
                Image(systemName: "iphone").font(.system(size: 13)).frame(width: 16)
                Text("Violet")
            }
            .accessibilityIdentifier("sidebar.nav.violet_tab")
            row(selected: place == .settings, action: { place = .settings }) {
                Image(systemName: "gearshape").font(.system(size: 13)).frame(width: 16)
                Text("Settings")
            }
            .accessibilityIdentifier("sidebar.nav.settings")
        }
        .padding(.horizontal, 10)
        // Violet and Settings close the sidebar: the same rows as the rest, the side's own margin under them
        .padding(.bottom, 10)
        .frame(width: 248)
        .frame(maxHeight: .infinity, alignment: .top)
        .background(Violet.side)
        .overlay(alignment: .trailing) { Rectangle().fill(Violet.line).frame(width: 1) }
        .alert("Rename chat", isPresented: Binding(get: { renaming != nil }, set: { if !$0 { renaming = nil } })) {
            TextField("Name", text: $newTitle)
            Button("Rename") {
                switch renaming {
                case .current:
                    renameCurrent(newTitle)
                case .saved(let chat):
                    rename(chat.id, newTitle)
                case nil:
                    break
                }
                renaming = nil
            }
            Button("Cancel", role: .cancel) { renaming = nil }
        }
    }

    /// A row; the chosen one carries a fill that slides from row to row.
    private func row<Label: View>(selected: Bool, destination: ShellTab = .agent, action: @escaping () -> Void, @ViewBuilder label: () -> Label) -> some View {
        Button {
            // the place changes at once: the fill turns on where you clicked, nothing slides
            action()
            tab = destination
        } label: {
            HStack(spacing: 10) { label() }
                // moves as one when rows above it come or go
                .geometryGroup()
                .font(Violet.text(13.5))
                .foregroundStyle(Violet.ink)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, 12)
                .padding(.vertical, 8)
                .background {
                    if selected && tab == destination {
                        RoundedRectangle(cornerRadius: 11, style: .continuous).fill(Violet.fillSelected)
                    }
                }
                .contentShape(Rectangle())
        }
        .buttonStyle(SidebarRow())
    }
}

/// The round key for a panel beside the page: as the bar's other keys at rest, darker and in ink while its panel is open.
private struct PanelKey: ButtonStyle {
    let on: Bool
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.system(size: 13, weight: .semibold))
            .foregroundStyle(on ? Violet.ink : Violet.inkSoft)
            .frame(width: 30, height: 30)
            .background(Violet.round.fill(on ? Violet.fillSelected : Violet.fill))
            .contentShape(Violet.round)
            .scaleEffect(configuration.isPressed ? 0.94 : 1)
            .animation(Violet.press, value: configuration.isPressed)
    }
}

/// A list row: nothing at rest, a fill under the pointer, 0.98 when pressed.
struct SidebarRow: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View { RowBody(configuration: configuration) }
    private struct RowBody: View {
        let configuration: Configuration
        @State private var hover = false
        var body: some View {
            configuration.label
                // the hover's animation on the tint alone, never on the row's words
                .background(RoundedRectangle(cornerRadius: 11, style: .continuous).fill(hover ? (Look.current == .studio ? Violet.hoverTint : Violet.fill) : .clear)
                    .animation(Violet.hover, value: hover))
                .scaleEffect(configuration.isPressed ? 0.98 : 1)
                .animation(Violet.press, value: configuration.isPressed)
                .onHover { hover = $0 }
        }
    }
}

/// A row that is a key: a fill at rest, a stronger one under the pointer.
struct FilledRow: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View { RowBody(configuration: configuration) }
    private struct RowBody: View {
        let configuration: Configuration
        @State private var hover = false
        var body: some View {
            configuration.label
                .background(RoundedRectangle(cornerRadius: 11, style: .continuous).fill(hover ? Violet.fillHover : Violet.fill)
                    .animation(Violet.hover, value: hover))
                .scaleEffect(configuration.isPressed ? 0.98 : 1)
                .animation(Violet.press, value: configuration.isPressed)
                .onHover { hover = $0 }
        }
    }
}

/// How far a build has come, from what you said to on your phone: a thin bar that fills as it goes.
struct BuildProgress: View {
    let position: Double
    var body: some View {
        GeometryReader { g in
            Capsule().fill(Violet.fill).overlay(alignment: .leading) {
                Capsule().fill(Violet.live).frame(width: max(4, g.size.width * min(max(position, 0.3), 4.6) / 4.6))
            }
        }
        .frame(height: 3)
        .animation(Violet.glide, value: position)
    }
}

/// A builder's state: the ring's comet while it runs, a check when done, a dot when it needs you.
struct BuilderGlyph: View {
    let status: BuildCardState.Status
    var body: some View {
        switch status {
        case .running, .queued: AgentRing(mode: .build).frame(width: 20, height: 20)
        case .done: Image(systemName: "checkmark").font(.system(size: 10, weight: .semibold)).foregroundStyle(Violet.inkSoft).frame(width: 20)
        case .failed:
            Text("Needs you").font(Violet.text(11))
                .foregroundStyle(Look.current == .studio ? Violet.ink : Violet.onLive)
                .padding(.horizontal, 7).frame(height: 18)
                .background(Violet.pill.fill(Look.current == .studio ? Violet.chosenTile : Violet.live))
        case .stopped: Image(systemName: "pause").font(.system(size: 9, weight: .semibold)).foregroundStyle(Violet.inkFaint).frame(width: 20)
        }
    }
}

private struct RingPlaceKey: EnvironmentKey { static let defaultValue = RingPlace.beside }
extension EnvironmentValues {
    var ringPlace: RingPlace {
        get { self[RingPlaceKey.self] }
        set { self[RingPlaceKey.self] = newValue }
    }
}

/// Violet's settings: the look, the talk key's colour, light or dark, and where the ring stands.
private struct SettingsPage: View {
    @Binding var look: Look
    @Binding var keyTone: KeyTone
    @Binding var appearance: Appearance
    @Binding var ringPlace: RingPlace
    @Binding var theme: Theme
    @Binding var texture: Texture
    /// changes with the look, the key colour, the ground and the texture (AgentShell.stamp)
    let stamp: String
    @ObservedObject var updater: AppUpdater = .shared
    let cloudConnected: Bool
    let connectCloud: (() -> Void)?
    /// signs this Mac out of ChatGPT, when it can be done from here
    var signOutCloud: (() -> Void)? = nil
    var antigravityConnected: Bool = false
    var connectAntigravity: (() -> Void)? = nil
    var signOutAntigravity: (() -> Void)? = nil
    let openUpdate: () -> Void
    @ObservedObject private var host = AppDelegate.shared

    private enum Section: String, CaseIterable {
        case look = "Look"
        case models = "Models"
        case updates = "Updates"
    }

    @State private var section: Section = (PreviewScreen.requested == .models || ProcessInfo.processInfo.environment["VIOLET_SETTINGS_SECTION"] == "models" || ShellRouter.shared.openModels) ? .models : .look
    @ObservedObject private var router = ShellRouter.shared

    var body: some View {
        HStack(spacing: 0) {
            VStack(alignment: .leading, spacing: 2) {
                Text("Settings")
                    .font(Violet.text(12).weight(.medium))
                    .foregroundStyle(Violet.inkSoft)
                    .padding(.horizontal, 12)
                    .padding(.bottom, 4)
                    .accessibilityAddTraits(.isHeader)
                ForEach(Section.allCases, id: \.self) { item in
                    Button { section = item } label: {
                        Text(item.rawValue)
                            .font(Violet.text(13.5))
                            .foregroundStyle(Violet.ink)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .padding(.horizontal, 12)
                            .padding(.vertical, 8)
                            .background {
                                if section == item {
                                    RoundedRectangle(cornerRadius: 11).fill(Violet.fillSelected)
                                }
                            }
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(SidebarRow())
                    .accessibilityIdentifier("settings.section.\(item.rawValue.lowercased())")
                    .accessibilityAddTraits(section == item ? .isSelected : [])
                }
            }
            .padding(.horizontal, 10)
            .padding(.top, 72)
            .frame(width: 148)
            .frame(maxHeight: .infinity, alignment: .top)
            .background(Violet.side)
            .overlay(alignment: .trailing) { Rectangle().fill(Violet.line).frame(width: 1) }

            if section == .look {
                // the look is a builder with a page of its own: a live preview and the choices (LookBuilder.swift)
                LookBuilder(theme: $theme, texture: $texture, look: $look, keyTone: $keyTone,
                            appearance: $appearance, ringPlace: $ringPlace, stamp: stamp)
            } else {
                ScrollView {
                    VStack(alignment: .leading, spacing: section == .models ? 26 : 22) {
                        Text(section.rawValue)
                            .font(Violet.display(34)).tracking(-0.34).foregroundStyle(Violet.ink)
                            .accessibilityAddTraits(.isHeader)
                        if section == .models {
                            cloudModels
                            localModels
                        } else {
                            UpdateSettingsSection(updater: updater, onOpenUpdate: openUpdate)
                        }
                    }
                    .padding(.top, 72)
                    .padding(.bottom, 40)
                    .padding(.horizontal, 24)
                    .frame(maxWidth: Violet.column, alignment: .leading)
                    .frame(maxWidth: .infinity)
                }
                .id("\(section.rawValue)-\(stamp)")
                .scrollIndicators(.never)
            }
        }
        .background(Violet.ground)
        // asked for from outside (the sidebar's models item) while Settings is already open, or about to be
        .onChange(of: router.modelsAsked) { _, _ in section = .models; router.openModels = false }
        .onAppear { router.openModels = false }
    }

    private var cloudModels: some View {
        let effective = host.effectiveCloudProvider
        let bothConnected = cloudConnected && antigravityConnected
        let agyProblem = host.antigravitySignInProblem
        let agySubtitle = agyProblem
            ?? (host.antigravityInstalled
                ? "Gemini and partner models for chat, voice, and app builds"
                : "Requires the Antigravity CLI (agy), separate from the desktop app")
        return VStack(alignment: .leading, spacing: 8) {
            ModelsSectionHeading("Cloud accounts")
                .frame(minHeight: 22)
            ModelsAccountRow(
                connected: cloudConnected,
                isDefault: cloudConnected && effective == .codex,
                makeDefault: bothConnected ? { host.setDefaultCloudProvider(.codex) } : nil,
                connect: connectCloud,
                signOut: signOutCloud
            )
            ModelsAccountRow(
                title: "Google Antigravity",
                subtitle: agySubtitle,
                subtitleIsProblem: agyProblem != nil,
                connected: antigravityConnected,
                isDefault: antigravityConnected && effective == .antigravity,
                makeDefault: bothConnected ? { host.setDefaultCloudProvider(.antigravity) } : nil,
                connect: host.antigravityInstalled ? connectAntigravity : nil,
                installTitle: "Install CLI",
                installHint: "Opens the Antigravity CLI (agy) installation instructions in your browser",
                install: host.antigravityInstalled ? nil : { host.installAntigravity() },
                signOut: signOutAntigravity
            )
        }
    }

    private var localModels: some View {
        HostLocalModelsView(host: AppDelegate.shared, scrolls: false, heading: "On this Mac")
    }
}

/// A keyboard shortcut, shown quietly beside what it does.
struct Shortcut: View {
    let keys: String
    init(_ keys: String) { self.keys = keys }
    var body: some View {
        Text(keys).font(.system(size: 11.5)).foregroundStyle(Violet.inkFaint).monospacedDigit()
    }
}

/// Isolated `Emulator` observers for the Violet phone tab so `AgentShell` never re-evaluates on emulator state changes.
private struct PairedPhoneEmulatorScreen: View {
    @ObservedObject private var emulator = Emulator.shared
    var body: some View {
        EmulatorScreen(emulator: emulator, still: !emulator.on, accessibilityScope: "violet_tab.preview")
    }
}

private struct PairedPhoneEmulatorButton: View {
    @ObservedObject private var emulator = Emulator.shared
    var body: some View {
        HStack(spacing: 6) {
            if emulator.on {
                Button("Turn the emulator off") { emulator.stop() }.buttonStyle(Pill(height: 34))
                    .accessibilityIdentifier("violet_tab.emulator.toggle")
            } else {
                Button("Start the emulator") { emulator.start() }.buttonStyle(Pill(kind: .dark, height: 34))
                    .accessibilityIdentifier("violet_tab.emulator.toggle")
            }
        }
    }
}

private struct UnpairedEmulatorHintButton: View {
    @ObservedObject private var emulator = Emulator.shared
    let action: () -> Void
    var body: some View {
        if !emulator.on {
            Button("No phone? Start the emulator", action: action)
                .buttonStyle(.plain).font(Violet.text(12.5)).foregroundStyle(Violet.inkSoft)
        }
    }
}
