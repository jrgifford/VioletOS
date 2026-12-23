// The Mac identity, pairing room and shared services live for the lifetime of the app.
// Session callbacks always belong to the AgentModel created for that public key.
import AppKit
import CryptoKit
import Combine
import Foundation
import SwiftUI

final class HostModel: ObservableObject {
    @Published private(set) var tenants: [String: AgentModel] = [:]
    @Published private(set) var saved: Saved
    @Published var scanning = false
    @Published private(set) var showingCode: String?
    @Published private(set) var relayUp = false
    @Published private(set) var issue: String?
    @Published private(set) var localModels: [LocalModelEntry] = []
    @Published private(set) var modelInstallSnapshot = ModelInstallSnapshot()
    @Published private(set) var modelResourceSnapshot = ModelResourceSnapshot()
    @Published private(set) var modelActionMessage: String?
    @Published private(set) var installingInkling = false
    @Published private(set) var importingInkling = false
    @Published private(set) var hostDownloadingVoiceModels = false
    @Published private(set) var hostLocomoInstalling = false
    private(set) var emulatorActive = false
    var localModelsSummary: LocalModelsSummary { LocalModelsSummary(entries: localModels) }
    private var emulatorShieldCancellable: AnyCancellable?
    private var locomoStateObserver: NSObjectProtocol?
    private var appActiveObserver: NSObjectProtocol?
    private var wakeObserver: NSObjectProtocol?
    private var terminateObserver: NSObjectProtocol?
    private var lastAntigravityCheckAt = Date.distantPast
    private let activeFixtureMode = ModelInstallFixtureMode.fromEnvironment()
    private var modelInstaller: ModelInstallCoordinator!
    private var resourceMonitor: ModelResourceMonitor!
    private var modelsViewVisibleCount = 0
    var isModelsViewVisible: Bool { modelsViewVisibleCount > 0 }
    /// first-run setup: what was chosen, and what follows from it
    private var setup: Onboarding!
    var onboarding: Onboarding { setup }
    /// True when the user explicitly chose Local-only mode; passive cloud logins must not override it.
    var isLocalOnlyMode: Bool { setup?.record.path == .local }

    let support: URL
    let whatsNew: WhatsNewController
    let repo: URL
    let hasLocalCheckout: Bool
    let workspaceTemplate: URL
    let localCompanionDirectory: URL
    let voiceEnvironmentTarget: URL
    let codexHome: URL
    private(set) var identity: Curve25519.Signing.PrivateKey
    @Published private(set) var pairingKeysAvailable: Bool
    @Published private(set) var pairingError: String?
    @Published private(set) var pairingConnecting = false
    @Published private(set) var pairingCompletion: UUID?
    let appModel = AppModelService()
    /// the model chosen for ChatGPT and for Bro's tasks, and the lists behind both menus: one for the whole profile
    let modelChoices = ModelChoices()
    let buildServices = HostBuildServices()
    let promotionService: PromotionService
    let simulatorBuildCoordinator: SimulatorBuildCoordinator
    private(set) lazy var ownerOS = OwnerOSInstaller(
        promotions: promotionService, support: support, log: { [weak self] in self?.log($0) },
        link: { [weak self] in self?.tenants[$0]?.ownerOSLink })
    let phoneTwinSync: PhoneTwinSyncEngine
    var legacyWorkspaceOwner: String? { saved.legacyWorkspaceOwner }
    private let logLock = NSLock()
    private let emulatorContextLock = NSLock()
    private var emulatorContextSnapshot: (workspace: URL?, phoneKey: String?) = (nil, nil)
    private let previewDirtyLock = NSLock()
    private var cachedOSOverrideActive = false
    private var cachedLiveHotSwappedOSApps: Set<String> = []
    private var previewDirtyCancellables: Set<AnyCancellable> = []

    private var local: LocalCompanion?
    private var localPort: UInt16?
    private var pairingLink: PhoneLink?
    /// The last one that paired: it stays in the pairing room a while, for a phone our answer has not reached.
    private var settledLink: PhoneLink?
    private var invitationID: UUID?
    private var timer: Timer?
    private var modelDownload: AgentModel?
    private(set) var commandTarget: String?
    private var configuredCommands = false
    private var appLogin: CodexLogin?
    private var appBackends: [String: (AppModelService.Backend, String)] = [:]
    @Published private(set) var antigravityInstalled: Bool = Antigravity.cloudBinary() != nil
    @Published private(set) var antigravitySignIn: CodexSignIn = .checking
    @Published private(set) var antigravityAccount: String?
    @Published private(set) var antigravitySignInProblem: String?
    @Published private(set) var defaultCloudProvider: CloudProviderDefault = CloudProviderDefault.saved() ?? .codex
    private var chatGPTAccountConnected = false
    private var antigravitySignInAttempt: AntigravitySignIn?

    var codexConnected: Bool {
        chatGPTAccountConnected || tenants.values.contains { $0.codexSignIn == .signedIn }
    }

    /// Active default cloud provider for builds, Mac chat, and phone app Q&A.
    /// Automatically uses Google Antigravity when only Antigravity is connected.
    var effectiveCloudProvider: CloudProviderDefault {
        CloudProviderDefault.effective(
            preferred: CloudProviderDefault.saved() ?? defaultCloudProvider,
            codexSignedIn: codexConnected,
            antigravitySignedIn: antigravitySignIn == .signedIn
        )
    }

    func setDefaultCloudProvider(_ provider: CloudProviderDefault) {
        defaultCloudProvider = provider
        AgentIsolation.defaults.set(provider.rawValue, forKey: CloudProviderDefault.preferenceKey)
        MacChat.shared.setCloudProvider(provider == .antigravity ? .antigravity : .codex)
        for tenant in tenants.values {
            tenant.syncPreferredAppBackend()
            tenant.refreshLocalModels(notifyHost: false)
        }
        refreshAppBackendSelection()
        refreshLocalModels()
        objectWillChange.send()
    }
    private let args = CommandLine.arguments
    private var commandInvitation: Invitation? {
        guard let i = args.firstIndex(of: "--pair"), i + 1 < args.count else { return nil }
        return Invitation(args[i + 1])
    }

    init() {
        let fm = FileManager.default
        let base = fm.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        let env = ProcessInfo.processInfo.environment
        let explicitSupport = AgentIsolation.requestedSupportDirectory
        let profile = Store.profile
        support = explicitSupport ?? base.appendingPathComponent(profile.isEmpty ? "Violet Agent" : "Violet Agent \(profile)")
        whatsNew = WhatsNewController(support: support)
        codexHome = env["VIOLET_AGENT_CODEX_HOME"].map { URL(fileURLWithPath: $0) }
            ?? (AgentIsolation.isIsolated ? support : base.appendingPathComponent("Violet Agent"))
                .appendingPathComponent("Codex")
        let envRepo = (env["VIOLET_REPO"] ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        let infoRepo = (Bundle.main.object(forInfoDictionaryKey: "VioletRepoPath") as? String ?? "")
            .trimmingCharacters(in: .whitespacesAndNewlines)
        let bundledRuntime = Bundle.main.resourceURL?.appendingPathComponent("violet-runtime", isDirectory: true)
        let homeRepo = fm.homeDirectoryForCurrentUser.appendingPathComponent("VioletOS", isDirectory: true)
        func hasAgentBuild(_ candidate: URL) -> Bool {
            fm.fileExists(atPath: candidate.appendingPathComponent("tools/agent_build.py").path)
        }
        if !envRepo.isEmpty, hasAgentBuild(URL(fileURLWithPath: envRepo).standardizedFileURL) {
            repo = URL(fileURLWithPath: envRepo).standardizedFileURL
            hasLocalCheckout = true
        } else if !infoRepo.isEmpty, hasAgentBuild(URL(fileURLWithPath: infoRepo).standardizedFileURL) {
            repo = URL(fileURLWithPath: infoRepo).standardizedFileURL
            hasLocalCheckout = true
        } else if let bundledRuntime, hasAgentBuild(bundledRuntime) {
            repo = bundledRuntime
            hasLocalCheckout = false
        } else if hasAgentBuild(homeRepo) {
            repo = homeRepo
            hasLocalCheckout = true
        } else {
            repo = bundledRuntime ?? support.appendingPathComponent("violet-runtime", isDirectory: true)
            hasLocalCheckout = false
        }
        workspaceTemplate = hasLocalCheckout
            ? repo.appendingPathComponent("build/agent-workspace-template", isDirectory: true)
            : support.appendingPathComponent("agent-workspace-template", isDirectory: true)
        let tcSupport = support
        let tcRepo = repo
        let tcHasLocalCheckout = hasLocalCheckout
        let tcWorkspaceTemplate = workspaceTemplate
        let tcStockRuntime = bundledRuntime.flatMap { fm.fileExists(atPath: $0.path) ? $0 : nil }
        HermeticToolchain.configureSharedContext {
            HermeticToolchainContext(
                environment: ProcessInfo.processInfo.environment,
                bundleURL: Bundle.main.bundleURL,
                support: tcSupport,
                repo: tcRepo,
                hasLocalCheckout: tcHasLocalCheckout,
                stockRuntime: tcStockRuntime,
                workspaceTemplate: tcWorkspaceTemplate
            )
        }
        let isolatedCompanion = !hasLocalCheckout
            || BundledEmulatorSource.discover() != nil
            || AgentIsolation.isIsolated
        localCompanionDirectory = isolatedCompanion
            ? support.appendingPathComponent("local-companion", isDirectory: true)
            : repo.appendingPathComponent("build/local-companion", isDirectory: true)
        voiceEnvironmentTarget = (hasLocalCheckout && !AgentIsolation.isIsolated)
            ? repo.appendingPathComponent("build/voice-env", isDirectory: true)
            : support.appendingPathComponent("voice-env", isDirectory: true)
        let stored = Store.initial
        let initial = stored ?? Saved(seed: Curve25519.Signing.PrivateKey().rawRepresentation.hex, phones: [])
        promotionService = PromotionService(supportDirectory: support)
        simulatorBuildCoordinator = SimulatorBuildCoordinator(promotionService: promotionService)
        phoneTwinSync = PhoneTwinSyncEngine(supportDirectory: support)
        pairingKeysAvailable = stored != nil
        pairingError = stored == nil ? Store.lastError : nil
        identity = Store.identity(initial)
        saved = initial
        modelChoices.onChange = { [weak self] in
            guard let self else { return }
            self.objectWillChange.send()
            // the account or its list can change what goes with the next message, without anyone choosing
            for tenant in self.tenants.values { tenant.syncChatModel() }
        }
        modelChoices.onBroOffers = { [weak self] in self?.tenants.values.forEach { $0.retryBroRoute() } }
        modelChoices.onPick = { [weak self] provider in self?.modelPicked(provider) }
        modelChoices.fetchModels = { [weak self] done in self?.fetchChatGPTModels(done) ?? {} }
        modelChoices.fetchAntigravityModels = { [weak self] done in self?.fetchAntigravityModels(done) ?? {} }
        modelChoices.fetchBro = { BroAgent.fetchTaskModels(refresh: $0, $1) }
        appModel.send = { [weak self] key, message in self?.tenants[key]?.sendModel(message) }
        appModel.phoneLog = { [weak self] key, message in self?.tenants[key]?.log(message) }
        appModel.log = { [weak self] in self?.log($0) }
        appModel.make = { [weak self] backend in
            switch backend {
            case .chat(let port):
                return ChatCompletionsAnswerer(port: port)
            case .codex:
                guard let self, let login = self.appLogin else { return nil }
                return CodexAnswerer(login: login, workspace: self.support.appendingPathComponent("app-model"),
                                     log: { [weak self] in self?.log($0) })
            case .antigravity(let binary):
                guard let self else { return nil }
                let workspace = self.support.appendingPathComponent("app-model")
                try? FileManager.default.createDirectory(at: workspace, withIntermediateDirectories: true)
                let agy = Antigravity("apps", workspace: workspace, instructions: AppModelText.instructions, tools: [], sandbox: "read-only", effort: "low")
                let login = AntigravityLogin(binary: binary)
                return CodexAnswerer(session: agy, serviceName: "Antigravity", log: { [weak self] in self?.log($0) }) { ready in
                    agy.start(login: login, account: { _ in }, ready: ready)
                }
            }
        }
        appModel.onStateChange = { [weak self] in
            guard let self else { return }
            self.tenants.values.forEach { $0.refreshLocalModels() }
            self.refreshLocalModels()
        }
        emulatorShieldCancellable = Shield.shared.ui.$modelHealth.dropFirst().sink { [weak self] _ in
            self?.refreshLocalModels()
        }
        locomoStateObserver = NotificationCenter.default.addObserver(
            forName: LocomoPlugin.runningStateDidChangeNotification,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            guard let self else { return }
            self.tenants.values.forEach { $0.refreshLocalModels(notifyHost: false) }
            self.refreshLocalModels()
        }
        appActiveObserver = NotificationCenter.default.addObserver(
            forName: NSApplication.didBecomeActiveNotification,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            guard let self else { return }
            self.tenants.values.forEach { $0.refreshLocalModels(notifyHost: false) }
            self.refreshLocalModels()
            self.recheckAntigravityAccountIfNeeded(force: false)
        }
        wakeObserver = NSWorkspace.shared.notificationCenter.addObserver(
            forName: NSWorkspace.didWakeNotification,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            self?.recheckAntigravityAccountIfNeeded(force: true)
        }
        terminateObserver = NotificationCenter.default.addObserver(
            forName: NSApplication.willTerminateNotification,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            self?.antigravitySignInAttempt?.cancel()
            self?.antigravitySignInAttempt = nil
            Antigravity.stopAll()
        }
        let executor: any ModelInstallExecutor
        if let fixture = activeFixtureMode {
            let installed: Set<ModelInstallUnit> = {
                switch fixture {
                case .ready, .stopped: return [.inkling, .speechStack]
                case .failed, .resumable, .cancelled: return [.speechStack]
                case .idle, .downloading: return []
                }
            }()
            let resumable: Set<ModelInstallUnit> = (fixture == .failed || fixture == .resumable || fixture == .cancelled) ? [.inkling] : []
            executor = FixtureModelInstallExecutor(installedUnits: installed, resumableUnits: resumable)
        } else {
            executor = LiveModelInstallExecutor(config: .init(
                repo: repo,
                support: support,
                voiceEnvironmentTarget: voiceEnvironmentTarget,
                inklingAssetsDirectory: InklingAssetProbe.assetsDirectory()
            ))
        }
        modelInstaller = ModelInstallCoordinator(executor: executor)
        modelInstaller.onChange = { [weak self] snapshot in
            guard let self else { return }
            self.modelInstallSnapshot = snapshot
            self.installingInkling = snapshot.activeUnit == .inkling || snapshot.queuedUnits.contains(.inkling)
            self.hostDownloadingVoiceModels = snapshot.activeUnit == .speechStack || snapshot.queuedUnits.contains(.speechStack)
            self.syncInstallerStateToTenants(snapshot)
            self.refreshLocalModels()
        }
        modelInstaller.onUnitInstalled = { [weak self] unit in
            guard let self else { return }
            switch unit {
            case .inkling:
                self.modelActionMessage = "Inkling 2 Mini installed."
                for tenant in self.tenants.values { tenant.localModelInstalled(.inkling) }
            case .speechStack:
                self.modelActionMessage = "Local voice models installed."
                for tenant in self.tenants.values { tenant.localModelInstalled(.speechStack) }
            }
            self.refreshLocalModels()
            self.refreshModelResources(forceDiskRescan: true)
        }
        let locomoDir = base.appendingPathComponent("com.locomomusic.mac/runtime-cpp-q8", isDirectory: true)
        resourceMonitor = ModelResourceMonitor(context: ModelResourceContext(
            inklingAssetsDirectory: InklingAssetProbe.assetsDirectory(),
            huggingFaceHubCache: ModelResourceContext.defaultHuggingFaceHubCache(environment: env),
            locomoRuntimeDirectory: locomoDir,
            shieldResourcesDirectory: Bundle.main.resourceURL,
            environment: env,
            ttsRepo: env["VIOLET_TTS"] ?? LocalModelInventory.defaultTTSRepo
        ))
        resourceMonitor.onChange = { [weak self] snapshot in
            guard let self else { return }
            self.modelResourceSnapshot = snapshot
            for tenant in self.tenants.values {
                tenant.syncHostResourceSnapshot(snapshot)
            }
        }
        if let fixture = activeFixtureMode {
            modelInstaller.applyFixture(fixture)
            modelInstallSnapshot = modelInstaller.snapshot
            modelResourceSnapshot = ModelResourceSnapshot.fixture(fixture)
            // the preview's speech process, so the page shows the one total the live monitor measures
            if fixture == .ready { modelResourceSnapshot.sharedSpeechRAM = 1_900_000_000 }
            installingInkling = modelInstallSnapshot.activeUnit == .inkling || modelInstallSnapshot.queuedUnits.contains(.inkling)
            hostDownloadingVoiceModels = modelInstallSnapshot.activeUnit == .speechStack || modelInstallSnapshot.queuedUnits.contains(.speechStack)
        }
        refreshLocalModels()
        setup = Onboarding(support: support, codexHome: codexHome, savedPhones: saved.phones.count, facts: { [weak self] in
            if let made = MacFacts.fixture(ProcessInfo.processInfo.environment) { return made }
            let installed = self?.modelInstallSnapshot.localVoiceGroup.phase.isTerminalReady ?? false
            return MacFacts.live(installed: installed, volume: InklingAssetProbe.assetsDirectory())
        })
        onboarding.startLocalInstall = { [weak self] in self?.installAllLocalVoice() }
        onboarding.selectConversationAssistant = { [weak self] path, cloudProvider in
            guard let self, let path else { return }
            // Completing setup is an explicit choice. Loading an older onboarding
            // record never invokes this callback or changes existing profiles.
            let selected: AgentBackendKind
            switch path {
            case .chatGPT:
                selected = cloudProvider == .antigravity ? .antigravity : .codex
                self.setDefaultCloudProvider(cloudProvider)
                if cloudProvider == .antigravity && self.antigravitySignIn == .signedIn {
                    let login = Antigravity.cloudBinary().map(AntigravityLogin.init(binary:))
                    self.antigravityConnected(ChatGPTAccount(email: self.antigravityAccount, workspace: nil), client: nil)
                    for tenant in self.tenants.values {
                        tenant.syncAntigravity(status: .signedIn, login: login)
                    }
                }
            case .both:
                selected = .local
                self.setDefaultCloudProvider(cloudProvider)
                if cloudProvider == .antigravity && self.antigravitySignIn == .signedIn {
                    let login = Antigravity.cloudBinary().map(AntigravityLogin.init(binary:))
                    self.antigravityConnected(ChatGPTAccount(email: self.antigravityAccount, workspace: nil), client: nil)
                    for tenant in self.tenants.values {
                        tenant.syncAntigravity(status: .signedIn, login: login)
                    }
                }
            case .local:
                selected = .local
                for tenant in self.tenants.values {
                    tenant.syncAntigravity(status: self.antigravitySignIn, login: nil)
                }
                self.refreshAppBackendSelection()
                self.refreshLocalModels()
            }
            self.saved.preferredConversationBackend = selected.rawValue
            Store.save(self.saved)
            if let key = self.shownPhone?.key, let tenant = self.tenants[key] {
                self.setConversationBackend(selected, source: tenant)
            }
        }

        promotionService.sendPhoneJSON = { [weak self] phoneKey, payload in
            guard let self, let tenant = self.tenants[phoneKey], tenant.online else { return false }
            tenant.sendPhoneJSON(payload)
            return true
        }
        _ = ownerOS // goes on with a system that was on its way when the app last ended
        phoneTwinSync.transport = self
        DispatchQueue.main.async { self.checkAntigravityAccount() }
        phoneTwinSync.applier = Emulator.shared

        let initialEmu = Emulator.shared
        let initialOSOverride = initialEmu.osStatus.layer != .stock
        let initialLiveHotSwap: Set<String> = {
            if let last = initialEmu.lastHotSwap, last.ok, !last.rolledBack {
                return [last.appName]
            }
            return []
        }()
        previewDirtyLock.withLock {
            cachedOSOverrideActive = initialOSOverride
            cachedLiveHotSwappedOSApps = initialLiveHotSwap
        }
        promotionService.reconcileStalePromotions(
            osOverrideActive: initialOSOverride,
            isCheckout: hasLocalCheckout,
            liveHotSwappedOSApps: initialLiveHotSwap
        )
        initialEmu.$osStatus
            .sink { [weak self] status in
                guard let self else { return }
                self.previewDirtyLock.withLock {
                    self.cachedOSOverrideActive = (status.layer != .stock)
                }
            }
            .store(in: &previewDirtyCancellables)
        initialEmu.$lastHotSwap
            .sink { [weak self] hotSwap in
                guard let self else { return }
                self.previewDirtyLock.withLock {
                    guard let hotSwap else {
                        self.cachedLiveHotSwappedOSApps.removeAll()
                        return
                    }
                    if hotSwap.rolledBack {
                        self.cachedLiveHotSwappedOSApps.remove(hotSwap.appName)
                    } else if hotSwap.ok {
                        self.cachedLiveHotSwappedOSApps.insert(hotSwap.appName)
                    }
                }
            }
            .store(in: &previewDirtyCancellables)
        var previousActiveIDs = Set(promotionService.activePromotions.map(\.id))
        promotionService.$items
            .dropFirst()
            .receive(on: DispatchQueue.main)
            .sink { [weak self] _ in
                guard let self else { return }
                let nextActiveIDs = Set(self.promotionService.activePromotions.map(\.id))
                let removedAny = !previousActiveIDs.subtracting(nextActiveIDs).isEmpty
                previousActiveIDs = nextActiveIDs
                if removedAny {
                    self.phoneTwinSync.retryPendingSyncIfClean()
                }
            }
            .store(in: &previewDirtyCancellables)

        phoneTwinSync.previewDirtyScope = { [weak self] in
            guard let self else { return TwinPreviewDirtyScope() }
            let (osOverrideActive, liveHotSwapped) = self.previewDirtyLock.withLock {
                (self.cachedOSOverrideActive, self.cachedLiveHotSwappedOSApps)
            }
            let targets = self.promotionService.previewDirtyTargets(
                osOverrideActive: osOverrideActive,
                isCheckout: self.hasLocalCheckout,
                liveHotSwappedOSApps: liveHotSwapped
            )
            return TwinPreviewDirtyScope(
                dirtyUserApps: targets.userApps,
                dirtyOSApps: targets.osApps,
                hasFullOSOverride: targets.hasFullOS
            )
        }
        phoneTwinSync.isPreviewDirty = { [weak self] in
            guard let self else { return false }
            return !(self.phoneTwinSync.previewDirtyScope?().isEmpty ?? self.promotionService.activePromotions.isEmpty)
        }
        phoneTwinSync.onResetToStock = { [weak self] mirroredNames in
            guard let self else { return }
            let dismissBlock = {
                self.promotionService.dismissOSEditsOnStockReset()
                if !mirroredNames.isEmpty {
                    self.promotionService.dismissAppEdits(named: Set(mirroredNames))
                }
            }
            if Thread.isMainThread {
                dismissBlock()
            } else {
                DispatchQueue.main.async(execute: dismissBlock)
            }
        }
        phoneTwinSync.onLog = { [weak self] msg in
            self?.log(msg)
        }
        promotionService.onExecuteAcceptedOffer = { [weak self] promotion, phoneKey, targetArch, done in
            guard let self else {
                done(false, "Host unavailable.")
                return
            }
            self.simulatorBuildCoordinator.executeAcceptedOffer(
                promotion: promotion,
                phoneKey: phoneKey,
                targetArch: targetArch,
                host: self,
                done: done
            )
        }
        promotionService.onRevertOSEdit = { promo in
            Task { @MainActor in
                let ctx = CapabilityExecutionContext(
                    caller: .ui,
                    supportDirectory: Emulator.shared.supportDirectory,
                    activeWorkspace: AppDelegate.shared.emulatorTenant?.workspace,
                    localRepo: AppDelegate.shared.writableOSRepo,
                    activePhoneKey: AppDelegate.shared.emulatorPhone?.key,
                    isEmulatorTarget: true
                )
                if promo.kind == .osOverlay {
                    _ = await Emulator.shared.coordinator.executeCodexTool(
                        name: "emulator_apps_rollback",
                        arguments: ["name": promo.targetName, "toStock": true, "launch": true, "persist": true],
                        context: ctx
                    )
                } else if promo.kind == .osFull {
                    _ = await Emulator.shared.coordinator.executeCodexTool(
                        name: "emulator_os_reset",
                        arguments: ["reboot": true],
                        context: ctx
                    )
                }
            }
        }
    }

    private var physicalReplacementKey: String?
    var physicalPhoneCandidates: [PairedPhone] { saved.physicalPhoneCandidates }
    var requiresPhysicalPhoneSelection: Bool { saved.requiresPhysicalPhoneSelection }
    var canPairPhysicalPhone: Bool {
        pairingKeysAvailable && (!requiresPhysicalPhoneSelection || physicalReplacementKey != nil)
            && (physicalPhone == nil || physicalReplacementKey == physicalPhone?.key)
    }

    func choosePhysicalPhone(_ key: String) {
        endPairing()
        var next = saved
        guard let phone = next.choosePhysicalPhone(key) else { return }
        guard Store.save(next, allowInteraction: true) else {
            issue = Store.lastError ?? "Could not save the phone selection. Try again."
            return
        }
        saved = next
        reconcilePhysicalBinding()
        attach(phone)
    }

    func beginPhysicalPhoneReplacement() {
        endPairing()
        physicalReplacementKey = physicalPhone?.key
            ?? (requiresPhysicalPhoneSelection ? Saved.legacyReplacementAuthorization : nil)
    }

    func cancelPhysicalPhoneReplacement() {
        cancelPairing()
        physicalReplacementKey = nil
    }

    func unpairPhysicalPhone() {
        endPairing()
        leavePairingRoom()
        physicalReplacementKey = nil
        guard let phone = physicalPhone else { return }
        if let tenant = tenants[phone.key] { tenant.unpair() }
        else { forget(phone.key) }
    }

    /// Restrict transport and sync to the binding before any replacement attaches.
    private func reconcilePhysicalBinding() {
        phoneTwinSync.selectHandset(physicalPhone?.key)
        for key in Array(tenants.keys) {
            guard let tenant = tenants[key], tenant.phone?.isEmulator == false,
                  key != physicalPhone?.key else { continue }
            tenant.sendPhoneJSON(["t": "unpair"])
            tenant.detach()
            tenants.removeValue(forKey: key)
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.3) { tenant.close() }
            configureAppModel(nil, for: key, label: "", login: nil)
        }
        if let target = commandTarget, tenants[target]?.phone?.isEmulator != true,
           target != physicalPhone?.key { commandTarget = nil }
        refreshEmulatorContextSnapshot()
    }

    /// The paired physical Violet phone, if any (never the local emulator).
    var physicalPhone: PairedPhone? {
        DeviceCoexistence.physicalPhone(in: saved.phones)
    }

    /// The paired local VioletOS emulator, if any.
    var emulatorPhone: PairedPhone? {
        DeviceCoexistence.emulatorPhone(in: saved.phones)
    }

    /// Tenant model for the paired physical Violet phone, if any.
    var physicalTenant: AgentModel? {
        physicalPhone.flatMap { tenants[$0.key] }
    }

    /// Tenant model for the paired local emulator, if any.
    var emulatorTenant: AgentModel? {
        emulatorPhone.flatMap { tenants[$0.key] }
    }

    /// Writable VioletOS repository checkout, whether started from a local repo or attached via `VIOLET_EMULATOR_ROOT` / `emulatorRoot`.
    var effectiveLocalRepo: URL? {
        hasLocalCheckout ? repo : Emulator.shared.root
    }

    /// Writable VioletOS source root for OS edits: local checkout first, else `<support>/os-workspace`.
    var writableOSRepo: URL? {
        effectiveLocalRepo ?? Emulator.shared.osWorkspaceURL
    }

    /// Login is shared only within this profile. Every stale peer verifies the
    /// account itself, including a phone that was offline during browser login.
    func chatGPTDidSignIn(home: URL, source: AgentModel? = nil) {
        guard home == codexHome else { return }
        chatGPTAccountConnected = true
        onboarding.connectedChatGPT()
        MacChat.shared.signedInElsewhere()
        for tenant in tenants.values {
            tenant.chatGPTSignedIn()
            if tenant !== source { tenant.refreshSharedChatGPTLogin() }
        }
        refreshLocalModels()
    }

    // MARK: model choices

    /// A sign-in check reported ready (the voice worker was started first): whose account it is, then its models.
    func chatGPTConnected(_ account: ChatGPTAccount, client: String?) {
        chatGPTAccountConnected = true
        modelChoices.signedIn(account, client: client)
        // nothing was said yet, so there is no chat to keep from the new account
        if modelChoices.accountChanged, MacChat.shared.lines.isEmpty, !tenants.values.contains(where: \.hasConversation) {
            modelChoices.newChat()
        }
        DispatchQueue.main.async { [weak self] in
            self?.modelChoices.refreshModels(.stale)
            self?.tenants.values.forEach { $0.chatGPTReady() }
            self?.refreshLocalModels()
        }
    }

    /// Signed out from one chat is signed out for every phone of this profile. Nothing local stops.
    func chatGPTDidSignOut() {
        chatGPTAccountConnected = false
        for tenant in tenants.values { tenant.chatGPTSignedOut() }
        if MacChat.shared.status != .signIn { MacChat.shared.signedOut() }
        refreshLocalModels()
        objectWillChange.send()
    }

    // MARK: Google Antigravity

    func installAntigravity() {
        if ChatGPTBrowser.open(AntigravityLogin.installURL) {
            antigravitySignInProblem = nil
        } else {
            antigravitySignInProblem = "Couldn’t open your browser. Install the Antigravity CLI (agy) from \(AntigravityLogin.installURL.absoluteString)"
        }
    }

    /// Re-verifies `agy login --status` on app activation or Mac wake so external sign-in,
    /// sign-out, CLI install, token revocation, or Google account switches take effect promptly.
    func recheckAntigravityAccountIfNeeded(force: Bool) {
        let nowInstalled = Antigravity.cloudBinary() != nil
        let installChanged = nowInstalled != antigravityInstalled
        if installChanged {
            antigravityInstalled = nowInstalled
            if nowInstalled { antigravitySignInProblem = nil }
        }
        guard antigravitySignInAttempt == nil, nowInstalled,
              force || installChanged || Date().timeIntervalSince(lastAntigravityCheckAt) >= 30 else { return }
        checkAntigravityAccount(notifySignOutIfPreviouslySignedIn: antigravitySignIn == .signedIn)
    }

    func checkAntigravityAccount(notifySignOutIfPreviouslySignedIn: Bool = false) {
        guard let binary = Antigravity.cloudBinary() else {
            antigravityInstalled = false
            applyAntigravity(status: .required, email: nil)
            return
        }
        antigravityInstalled = true
        lastAntigravityCheckAt = Date()
        if !notifySignOutIfPreviouslySignedIn { antigravitySignIn = .checking }
        AntigravityLogin(binary: binary).checkStatus { [weak self] st in
            guard let self else { return }
            let wasSignedIn = notifySignOutIfPreviouslySignedIn || self.antigravitySignIn == .signedIn
            self.applyAntigravity(status: st.signedIn ? .signedIn : .required, email: st.signedIn ? st.email : nil,
                                  notifySignOut: wasSignedIn && !st.signedIn, explicitUserAction: false)
        }
    }

    func signInToAntigravity() {
        antigravitySignInAttempt?.cancel()
        antigravitySignInAttempt = nil
        antigravitySignInProblem = nil
        guard let binary = Antigravity.cloudBinary() else {
            antigravitySignInProblem = AntigravitySignIn.Failure.start
            return
        }
        let attempt = AntigravitySignIn(login: AntigravityLogin(binary: binary), openBrowser: ChatGPTBrowser.open)
        antigravitySignInAttempt = attempt
        applyAntigravity(status: .inBrowser, email: antigravityAccount)
        attempt.start { [weak self, weak attempt] outcome in
            guard let self, let attempt, self.antigravitySignInAttempt === attempt else { return }
            self.antigravitySignInAttempt = nil
            switch outcome {
            case .signedIn(let already, let email):
                if !already { ChatGPTBrowser.comeBack() }
                self.antigravitySignInProblem = nil
                self.applyAntigravity(status: .signedIn, email: email, runMissions: true, explicitUserAction: true)
            case .canceled:
                self.antigravitySignInProblem = nil
                self.applyAntigravity(status: .required, email: nil)
            case .failed(let why):
                self.antigravitySignInProblem = why
                self.applyAntigravity(status: .required, email: nil)
            }
        }
    }

    func cancelAntigravitySignIn() {
        antigravitySignInAttempt?.cancel()
        antigravitySignInAttempt = nil
        if antigravitySignIn == .inBrowser { applyAntigravity(status: .required, email: nil) }
    }

    func signOutOfAntigravity() {
        antigravitySignInAttempt?.cancel()
        antigravitySignInAttempt = nil
        applyAntigravity(status: .required, email: nil, notifySignOut: true)
        if let binary = Antigravity.cloudBinary() { AntigravityLogin(binary: binary).logout() }
    }

    func antigravityDidSignIn() {
        applyAntigravity(status: .signedIn, email: antigravityAccount, runMissions: true, explicitUserAction: true)
    }
    func antigravityDidSignOut() { applyAntigravity(status: .required, email: nil, notifySignOut: true) }

    func antigravityConnected(_ account: ChatGPTAccount, client: String?) {
        modelChoices.antigravitySignedIn(account, client: client)
        if modelChoices.antigravityAccountChanged {
            if MacChat.shared.lines.isEmpty, !tenants.values.contains(where: \.hasConversation) { modelChoices.newChat() }
            else { tenants.values.forEach { $0.markAntigravityAccountChangedIfRunning() } }
        }
        DispatchQueue.main.async { [weak self] in
            self?.modelChoices.refreshAntigravityModels(.stale)
            self?.tenants.values.forEach { $0.antigravityReady() }
        }
    }

    private func applyAntigravity(status: CodexSignIn, email: String?, notifySignOut: Bool = false,
                                  runMissions: Bool = false, explicitUserAction: Bool = false) {
        let wasSignedIn = antigravitySignIn == .signedIn
        antigravitySignIn = status
        antigravityAccount = status == .signedIn ? email : nil
        let login = status == .signedIn ? Antigravity.cloudBinary().map(AntigravityLogin.init(binary:)) : nil
        if status == .signedIn {
            antigravitySignInProblem = nil
            if let setup, CloudDiscoveryPolicy.shouldLeaveLocalMode(record: setup.record, explicitUserAction: explicitUserAction) {
                setup.connectedChatGPT()
            }
            if CloudDiscoveryPolicy.shouldAutoSelectProvider(
                explicitUserAction: explicitUserAction,
                codexConnected: codexConnected,
                savedDefault: CloudProviderDefault.saved()
            ) {
                defaultCloudProvider = .antigravity
                if !MacChat.shared.inTurn && MacChat.shared.cloudProvider != .antigravity {
                    MacChat.shared.setCloudProvider(.antigravity)
                }
            }
            let canActivate = setup.map { CloudDiscoveryPolicy.shouldActivateCloud(record: $0.record, onboardingNeeded: $0.needed) } ?? true
            if canActivate {
                antigravityConnected(ChatGPTAccount(email: email, workspace: nil), client: nil)
                if !wasSignedIn && MacChat.shared.cloudProvider == .antigravity { MacChat.shared.signedInElsewhere() }
            }
        } else if notifySignOut, MacChat.shared.cloudProvider == .antigravity, MacChat.shared.status != .signIn {
            MacChat.shared.signedOut()
        }
        let tenantLogin = isLocalOnlyMode ? nil : login
        for tenant in tenants.values {
            tenant.syncAntigravity(status: status, login: tenantLogin, signedOut: notifySignOut, runMissions: runMissions)
        }
        refreshLocalModels()
        objectWillChange.send()
    }

    /// A pick reaches every agent at once, not only the phone shown.
    private func modelPicked(_ provider: ModelProvider) {
        for tenant in tenants.values { tenant.modelChoiceChanged(provider) }
        if provider == .codex || provider == .antigravity { MacChat.shared.choiceChanged() }
    }

    /// A phone started a new conversation after a cloud account changed: no other open session may carry the
    /// old account's words on either.
    func crossAccountBoundary() {
        guard modelChoices.anyCloudAccountChanged else { return }
        // first what is still being written ends, so that it is dated before the new account's time
        MacChat.shared.forget()
        for tenant in tenants.values { tenant.forgetCloudContext() }
        modelChoices.newChat()
    }

    /// The account's models from the Codex that runs the turns, over a connection of its own that then ends.
    private func fetchChatGPTModels(_ done: @escaping (FetchedModels?) -> Void) -> () -> Void {
        guard ChatGPTFixture.from(ProcessInfo.processInfo.environment) == nil, let binary = Codex.cloudBinary() else {
            done(nil)
            return {}
        }
        let login = CodexLogin(home: codexHome, binary: binary)
        do { try login.prepare() } catch { done(nil); return {} }
        let codex = Codex("models", workspace: support, instructions: "", tools: [])
        codex.start(login: login, listOnly: true, account: { _ in }, ready: { error in
            guard error == nil else { return done(nil) }
            done(FetchedModels(account: ChatGPTAccount(email: codex.accountEmail, workspace: codex.accountWorkspace),
                               client: codex.clientVersion, models: CatalogModel.list(codex.available)))
        })
        return { codex.stop() }
    }

    /// The signed-in Google Antigravity account's available models over a short-lived ACP session.
    private func fetchAntigravityModels(_ done: @escaping (FetchedModels?) -> Void) -> () -> Void {
        guard let binary = Antigravity.cloudBinary() else {
            done(nil)
            return {}
        }
        let login = AntigravityLogin(binary: binary)
        let agy = Antigravity("models", workspace: support, instructions: "", tools: [])
        agy.start(login: login, listOnly: true, account: { _ in }, ready: { error in
            guard error == nil else { return done(nil) }
            done(FetchedModels(account: ChatGPTAccount(email: agy.accountEmail, workspace: nil),
                               client: agy.clientVersion, models: CatalogModel.list(agy.available)))
        })
        return { agy.stop() }
    }

    static let unifiedChatResetNotification = Notification.Name("violet.unifiedChat.reset")

    /// Resets transient chat state and queued messages across MacChat and all paired device models.
    /// `source`: the phone whose chat it was asked in.
    @MainActor func resetActiveConversationsForNewChat(from source: AgentModel? = nil) {
        let accountChanged = modelChoices.anyCloudAccountChanged
        if accountChanged { tenants.values.forEach { $0.forgetHandsetWords() } }
        modelChoices.newChat()
        MacChat.shared.newChat()
        for tenant in tenants.values {
            if ChatSendRouter.newChatEnds(shown: tenant === source, chatGPT: tenant.backendKind == .codex || tenant.backendKind == .antigravity, accountChanged: accountChanged) {
                tenant.clearActiveChatState()
            } else { tenant.forgetCloudContext() }
            ConversationLedger.of(tenant).resetForNewChat()
        }
        NotificationCenter.default.post(name: Self.unifiedChatResetNotification, object: self)
    }

    /// Archives the active unified conversation (if non-empty) and resets every connected provider cleanly.
    @MainActor func archiveAndStartNewChat() {
        ChatStore.forSupport(support).newChatFromLive()
        resetActiveConversationsForNewChat()
    }

    /// Thread-safe snapshot of the active emulator workspace & phone key for `EmulatorControlServer`.
    func refreshEmulatorContextSnapshot() {
        let emuPhone = emulatorPhone
        let emuTenant = emuPhone.flatMap { tenants[$0.key] }
        emulatorContextLock.lock()
        emulatorContextSnapshot = (workspace: emuTenant?.workspace, phoneKey: emuPhone?.key)
        emulatorContextLock.unlock()
    }

    private func readEmulatorContextSnapshot() -> (workspace: URL?, phoneKey: String?) {
        emulatorContextLock.lock()
        defer { emulatorContextLock.unlock() }
        return emulatorContextSnapshot
    }

    /// Starts the Unix domain socket `EmulatorControlServer` backed by `Emulator.shared.coordinator`.
    @MainActor func startEmulatorControlServer() {
        refreshEmulatorContextSnapshot()
        let checkoutRepo = hasLocalCheckout ? repo : nil
        EmulatorControlServer.shared.start(
            coordinator: Emulator.shared.coordinator,
            backend: Emulator.shared,
            contextProvider: { [weak self] in
                let ctx = self?.readEmulatorContextSnapshot() ?? (workspace: nil, phoneKey: nil)
                return CapabilityExecutionContext(
                    caller: .http,
                    supportDirectory: Emulator.shared.supportDirectory,
                    activeWorkspace: ctx.workspace,
                    localRepo: checkoutRepo ?? Emulator.shared.root ?? Emulator.shared.osWorkspaceURL,
                    activePhoneKey: ctx.phoneKey,
                    isEmulatorTarget: true
                )
            }
        )
    }

    @MainActor func ensureEmulatorPythonAndFont() async throws {
        // Ask the running guest first. A bundled Python runtime needs no PhoneLink transfer.
        let ring = Emulator.shared.ramInspector.shmRing
        if ring.isGuestReady, ring.listApps().json?["pythonReady"] as? Bool == true { return }
        guard let tenant = emulatorTenant else {
            throw CapabilityError.unavailable(
                "Emulator is not paired yet; wait for the emulator to finish booting before installing Python apps."
            )
        }
        try await tenant.ensureEmulatorPythonAndFont()
    }

    @MainActor func syncEmulatorInstalledApp(
        name: String,
        title: String,
        workspace: URL?,
        artifactURL: URL?,
        bytes: Int
    ) {
        emulatorTenant?.syncEmulatorInstalledApp(
            name: name,
            title: title,
            workspace: workspace,
            artifactURL: artifactURL,
            bytes: bytes
        )
        promotionService.stage(
            kind: .app,
            targetName: name,
            title: title,
            summary: "Verified in Preview",
            artifactPath: artifactURL?.path,
            workspacePath: workspace?.path
        )
    }

    /// Offers a staged draft to the paired physical Violet phone (or queues it cleanly if offline).
    /// - `.osOverlay` / `.osFull`: always sends `staged_offer` (state `.offered`); live signed transfer runs on phone `accept_offer`.
    ///   `.osFull` only to a phone whose hello says it takes one, and from a checkout.
    /// - `.app`: sends `staged_offer` if the phone advertised `staged_offers: true` in `hello`; otherwise installs live immediately.
    func promoteDraftToPhysicalPhone(id: String, done: @escaping (Bool, String) -> Void) {
        guard let physical = DeviceCoexistence.explicitSendToVioletTarget(phones: saved.phones),
              let tenant = tenants[physical.key] else {
            done(false, "Pair a Violet phone first to send changes to it.")
            return
        }
        guard let promo = promotionService.promotion(id: id) else {
            done(false, PromotionSafetyError.promotionNotFound("Staged promotion '\(id)' not found.").localizedDescription)
            return
        }
        let macName = Host.current().localizedName ?? "Your Mac"
        let baseVersion = tenant.phoneVersion
        // A phone that is away may come back with another system: its next hello decides then.
        let osLink = tenant.ownerOSLink
        if promo.kind == .osFull, let why = OwnerOSInstaller.refusal(promo, phone: osLink.ready ? osLink.phone : nil) {
            promotionService.markFailed(id: id, error: why)
            done(false, why)
            return
        }
        if !tenant.online {
            do {
                _ = try promotionService.offerToPhone(
                    id: id,
                    phoneKey: physical.key,
                    macName: macName,
                    baseVersion: baseVersion,
                    isPhoneOnline: false
                )
                done(true, "Queued for \(physical.displayName) — will send when it connects.")
            } catch {
                done(false, error.localizedDescription)
            }
            return
        }

        let shouldOfferFirst: Bool
        switch promo.kind {
        case .osOverlay, .osFull:
            shouldOfferFirst = true
        case .app:
            shouldOfferFirst = tenant.phoneSupportsStagedOffers
        }

        if shouldOfferFirst {
            do {
                let startsBuilding = promo.kind == .osOverlay
                let offered = try promotionService.offerToPhone(
                    id: id,
                    phoneKey: physical.key,
                    macName: macName,
                    baseVersion: baseVersion,
                    isPhoneOnline: true,
                    phoneTries: osLink.phone?.tries == true,
                    initialState: startsBuilding ? "building" : "ready",
                    initialPct: startsBuilding ? 10 : 0
                )
                if offered.state == .offered {
                    if startsBuilding {
                        let arch = tenant.phoneArch ?? physical.architecture ?? "aarch64"
                        simulatorBuildCoordinator.prebuildOSOverlay(
                            promotion: offered,
                            phoneKey: physical.key,
                            targetArch: arch,
                            host: self
                        )
                        done(true, "Building \(offered.title) for \(physical.displayName)…")
                    } else if promo.kind == .osFull {
                        let choice = osLink.phone?.tries == true && offered.canTry == true ? "Choose Install or Try it first" : "Continue"
                        done(true, "\(choice) on \(physical.displayName). Your Mac then builds the system and sends it.")
                    } else {
                        done(true, "Sent offer for \(offered.title) to \(physical.displayName). Tap Install on your phone.")
                    }
                } else {
                    done(true, "Queued for \(physical.displayName) — will send when it connects.")
                }
            } catch {
                done(false, error.localizedDescription)
            }
            return
        }

        let arch = tenant.phoneArch ?? physical.architecture ?? "aarch64"
        promotionService.executeAcceptedOffer(id: id, phoneKey: physical.key, targetArch: arch, done: done)
    }

    /// Promotes all currently active staged drafts to the paired physical Violet phone (or queues them if offline).
    func promoteAllActiveToPhysicalPhone(done: @escaping (Bool, String) -> Void) {
        let active = promotionService.activePromotionsInSendOrder
        guard !active.isEmpty else {
            done(true, "Everything is already in sync.")
            return
        }
        guard let physical = DeviceCoexistence.explicitSendToVioletTarget(phones: saved.phones) else {
            done(false, "Pair a Violet phone first to send changes to it.")
            return
        }
        let group = DispatchGroup()
        var failures: [String] = []
        let lock = NSLock()
        for item in active {
            group.enter()
            promoteDraftToPhysicalPhone(id: item.id) { ok, msg in
                if !ok {
                    lock.lock()
                    failures.append("\(item.title): \(msg)")
                    lock.unlock()
                }
                group.leave()
            }
        }
        group.notify(queue: .main) {
            if failures.isEmpty {
                let online = self.physicalTenant?.online ?? false
                done(true, online ? "Sent \(active.count) item(s) to \(physical.displayName)." : "Queued \(active.count) item(s) for \(physical.displayName).")
            } else {
                done(false, failures.joined(separator: " "))
            }
        }
    }

    /// True when this Mac can boot the bundled or local-checkout VioletOS emulator.
    var hasEmulatorCapability: Bool {
        BundledEmulatorSource.discover() != nil || Emulator.shared.root != nil || Emulator.shared.on
    }

    /// Violet tab state: always represents the physical Violet (offline status if paired,
    /// pairing QR only when no physical Violet is saved).
    var violetTabState: VioletTabState {
        DeviceCoexistence.violetTabState(phones: saved.phones, physicalOnline: physicalTenant?.online ?? false)
    }

    /// Chat/build default target: always the emulator by default (even when stopped, so stopping
    /// the emulator never silently sends builds to the physical Violet).
    var shownPhone: PairedPhone? {
        DeviceCoexistence.defaultChatTarget(phones: saved.phones, hasEmulatorCapability: hasEmulatorCapability)
    }

    /// Open an app on its specific owning device (emulator vs physical Violet).
    func openApp(on target: AppOpenTarget) {
        switch target {
        case .emulator(let pkg):
            if Emulator.shared.ramInspector.shmRing.isGuestReady {
                Task { @MainActor in
                    _ = try? await Emulator.shared.launchApp(name: pkg)
                }
            } else {
                emulatorTenant?.openAppOnPhone(pkg) { _, _, _, _ in }
            }
        case .physical(let deviceID, let pkg):
            tenants[deviceID]?.openAppOnPhone(pkg) { _, _, _, _ in }
        }
    }

    /// Explicitly deliver a built app from the emulator to the paired physical Violet phone.
    /// Never routes to the emulator; refuses if no physical phone is paired.
    func sendAppToPhysicalViolet(
        name: String,
        title: String,
        fileURL: URL? = nil,
        fromWorkspace workspace: URL? = nil,
        done: @escaping (Bool, String) -> Void
    ) {
        guard let physical = DeviceCoexistence.explicitSendToVioletTarget(phones: saved.phones),
              let tenant = tenants[physical.key] else {
            done(false, "Pair a Violet phone first to send apps to it.")
            return
        }
        let resolvedFile = fileURL
            ?? YourAppsCatalog.localShareFile(for: name, in: workspace)
            ?? YourAppsCatalog.localShareFile(for: name, in: emulatorTenant?.workspace)
        guard let resolvedFile else {
            done(false, "Could not locate the built app file for \(title).")
            return
        }
        tenant.installBuiltFile(name: name, title: title, fileURL: resolvedFile, done)
    }

    /// Called by `Emulator` when the in-app emulator boots or stops, so chat targets the emulator
    /// while active and returns to any paired physical phone when stopped.
    func setEmulatorActive(_ active: Bool) {
        guard emulatorActive != active else { return }
        let before = shownPhone?.key
        emulatorActive = active
        if shownPhone?.key != before {
            ShellRouter.shared.carry = true
        }
    }

    /// Register the provisioned local emulator identity so Violet Agent connects over LocalCompanion
    /// immediately without disturbing any paired physical handset.
    func registerProvisionedEmulator(publicKeyHex: String) {
        guard pairingKeysAvailable,
              publicKeyHex.count == 64,
              Data(hex: publicKeyHex)?.count == 32 else { return }
        // Fast path: strict no-op when the emulator is already saved with matching metadata,
        // no stale emulator entries or tenants exist, and its tenant is already attached.
        // Avoids redundant `@Published` mutations and synchronous login Keychain IPC (`Store.save`).
        if saved.hasRegisteredLocalEmulator(key: publicKeyHex, relay: PhoneLink.emulatorRelay),
           tenants[publicKeyHex] != nil {
            let validKeys = Set(saved.phones.map(\.key))
            if tenants.keys.allSatisfy({ validKeys.contains($0) }) {
                return
            }
        }
        let before = shownPhone?.key
        let known = saved.phones.map(\.key)
        if before != publicKeyHex {
            // Set carry BEFORE mutating @Published `saved`/`tenants` so the incoming LiveConversation
            // preserves the open phone panel on its very first onAppear.
            ShellRouter.shared.carry = true
        }
        var updated = saved
        let phone = updated.registerLocalEmulator(key: publicKeyHex, relay: PhoneLink.emulatorRelay)
        guard Store.save(updated) else { return }
        saved = updated
        // Clean up any stale tenant for a replaced emulator key.
        let validKeys = Set(saved.phones.map(\.key))
        for staleKey in tenants.keys where !validKeys.contains(staleKey) {
            tenants[staleKey]?.close()
            tenants.removeValue(forKey: staleKey)
        }
        if AgentIsolation.isIsolated, commandTarget == nil {
            commandTarget = phone.key
        }
        attach(phone)
        refreshEmulatorContextSnapshot()
        let after = shownPhone?.key
        onboarding.paired(key: phone.key, known: known, emulator: true,
                          shown: after == phone.key, swaps: after != before)
        if after != before {
            ShellRouter.shared.carry = true
        }
    }

    func refreshLocalModels(forceProbe: Bool = false) {
        if let fixture = activeFixtureMode {
            let input = fixtureLocalModelsInput(for: fixture)
            let updated = LocalModelInventory.build(input)
            if updated != localModels {
                localModels = updated
            }
            return
        }

        let hasBroToken = BroAgent.hasPairToken()
        for tenant in tenants.values {
            let needsBroReconcile = tenant.backendKind == .bro && !hasBroToken
            let broEntryMismatch = hasBroToken != tenant.localModels.contains(where: { $0.id == "bro-voice" })
            if forceProbe || needsBroReconcile || broEntryMismatch {
                tenant.refreshLocalModels(forceProbe: forceProbe, notifyHost: false)
            }
        }

        var inventories: [[LocalModelEntry]] = saved.phones.compactMap { tenants[$0.key]?.localModels }
        let emuShield = Shield.shared.ui.snap
        let probe = InklingAssetProbe.inspect()
        let inklingSnap = NanoServer.liveSnapshot(probe: probe)
        let voiceEnv = VoiceAgent.environment(repo: repo, support: support)
        let downloaded = voiceEnv.map {
            FileManager.default.fileExists(atPath: $0.appendingPathComponent(".violet-voice-models-ready").path)
        } ?? false
        let speechEnabled = !CommandLine.arguments.contains("--no-speech") && !CommandLine.arguments.contains("--no-inference")
        let modelSetupEnabled = !CommandLine.arguments.contains("--no-speech")
        let anyVoiceReady = tenants.values.contains(where: \.voiceReady)
        let anyVoiceStarting = tenants.values.contains(where: \.voiceStarting)
        let anyBroSelected = !tenants.isEmpty && tenants.values.allSatisfy { $0.backendKind == .bro }

        modelInstaller.reconcileRuntime(ModelInstallRuntimeState(
            inklingInstalled: probe.checkpointInstalled && probe.runtimeInstalled,
            inklingReady: inklingSnap.ready,
            inklingStarting: inklingSnap.starting,
            speechInstalled: downloaded,
            speechReady: anyVoiceReady,
            speechStarting: anyVoiceStarting,
            speechEnabled: speechEnabled,
            modelSetupEnabled: modelSetupEnabled,
            voiceBackendIsBro: anyBroSelected,
            inklingHasPartialDownload: hasInklingPartialDownload()
        ))

        let locomoInstalledNow = FileManager.default.fileExists(atPath: support.appendingPathComponent("locomo-plugin").path)
            || tenants.values.contains(where: { $0.locomoApp != nil })
        let locomoRunningNow = LocomoPlugin.isAppRunning
        let shieldStates = [emuShield.modelState] + tenants.values.map(\.shield.ui.snap.modelState)
        let shieldModelLoadedNow = shieldStates.contains { state in
            let lower = state.lowercased()
            return !lower.isEmpty && lower != "off" && !lower.hasPrefix("model unavailable")
        }
        let env = ProcessInfo.processInfo.environment
        let appSupport = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        resourceMonitor.updateContext(ModelResourceContext(
            inklingAssetsDirectory: InklingAssetProbe.assetsDirectory(),
            huggingFaceHubCache: ModelResourceContext.defaultHuggingFaceHubCache(environment: env),
            locomoRuntimeDirectory: appSupport.appendingPathComponent("com.locomomusic.mac/runtime-cpp-q8", isDirectory: true),
            shieldResourcesDirectory: Bundle.main.resourceURL,
            environment: env,
            ttsRepo: env["VIOLET_TTS"] ?? LocalModelInventory.defaultTTSRepo,
            inklingInstalled: probe.checkpointInstalled && probe.runtimeInstalled,
            inklingRunning: inklingSnap.ready || inklingSnap.starting,
            inklingPID: NanoServer.liveProcessID(port: inklingSnap.port),
            speechInstalled: downloaded,
            speechLoaded: anyVoiceReady || anyVoiceStarting,
            speechRunning: anyVoiceReady || VoiceAgent.speechDaemonRunning,
            speechPID: VoiceAgent.speechDaemonPID,
            locomoInstalled: locomoInstalledNow,
            locomoRunning: locomoRunningNow,
            locomoPID: nil,
            shieldLoaded: shieldModelLoadedNow
        ))

        if inventories.isEmpty {
            let appBackendSnap: AppModelBackendSnapshot
            switch appModel.backend {
            case .chat(let port): appBackendSnap = .localChat(port: port)
            case .codex: appBackendSnap = .codex
            case .antigravity: appBackendSnap = .antigravity
            case nil: appBackendSnap = .none
            }
            let locomoInstalled = FileManager.default.fileExists(atPath: support.appendingPathComponent("locomo-plugin").path)
            let (locomoQueued, locomoStation) = MainActor.assumeIsolated {
                (LocomoPlugin.generationQueue.queued, LocomoPlugin.activeStation)
            }
            let speechInstall = modelInstallSnapshot.byModelID["voice-vad"]
            let activeSpeechModel = modelInstallSnapshot.localVoiceGroup.activeModelName
            let activeSpeechProgress = modelInstallSnapshot.activeUnit == .speechStack ? modelInstallSnapshot.localVoiceGroup.progress : nil
            let input = LocalModelsInput(
                voiceBackendIsBro: false,
                inkling: inklingSnap,
                speech: VoiceSpeechRuntimeSnapshot(
                    environmentInstalled: voiceEnv != nil,
                    modelsDownloaded: downloaded,
                    downloading: hostDownloadingVoiceModels,
                    downloadTitle: hostDownloadingVoiceModels ? (activeSpeechModel.map { "Downloading \($0)" } ?? "Downloading voice models…") : nil,
                    downloadBytes: activeSpeechProgress?.downloadedBytes.map { Int(min($0, Int64(Int.max))) },
                    downloadTotalBytes: activeSpeechProgress?.totalBytes.map { Int(min($0, Int64(Int.max))) },
                    speechEnabled: speechEnabled,
                    modelSetupEnabled: modelSetupEnabled,
                    setupError: speechInstall?.errorMessage,
                    daemonRunning: VoiceAgent.speechDaemonRunning
                ),
                bro: BroRuntimeSnapshot(
                    selected: false,
                    hasPairToken: BroAgent.hasPairToken(),
                    endpoint: BroAgent.defaultEndpointString()
                ),
                builder: LocalBuilderRuntimeSnapshot(
                    choice: AppBuilderChoice.select(
                        codexSignedIn: codexConnected,
                        antigravitySignedIn: antigravitySignIn == .signedIn,
                        defaultCloud: effectiveCloudProvider,
                        preferLocal: isLocalOnlyMode || AgentIsolation.defaults.bool(forKey: AppBuilderChoice.preferenceKey)
                    ),
                    port: inklingSnap.port,
                    modelID: inklingSnap.configuredModelID,
                    nanoReady: inklingSnap.ready,
                    nanoUnavailable: !inklingSnap.ready && (!inklingSnap.checkpointInstalled || !inklingSnap.runtimeInstalled)
                ),
                appModel: AppModelRuntimeSnapshot(
                    enabled: appModel.enabled,
                    backend: appBackendSnap,
                    activeApp: appModel.activeApp,
                    queuedCount: appModel.queuedCount,
                    modelLabel: appModel.activeModelLabel
                ),
                shield: ShieldTelemetrySnapshot(
                    modelState: emuShield.modelState,
                    computeUnits: emuShield.computeUnits,
                    linkUp: emuShield.linkUp,
                    windowsScored: emuShield.windowsScored,
                    lastLatencyMs: emuShield.lastLatencyMs,
                    shieldsSent: emuShield.shieldsSent
                ),
                locomo: LocomoRuntimeProbe.inspect(
                    appInstalled: locomoInstalled,
                    appRunning: LocomoPlugin.isAppRunning,
                    installing: hostLocomoInstalling,
                    generating: locomoStation != nil,
                    queuedJobs: locomoQueued,
                    activeStation: locomoStation
                )
            )
            inventories.append(LocalModelInventory.build(input))
        } else if emuShield.modelState != "off" {
            let emuInput = LocalModelsInput(
                shield: ShieldTelemetrySnapshot(
                    modelState: emuShield.modelState,
                    computeUnits: emuShield.computeUnits,
                    linkUp: emuShield.linkUp,
                    windowsScored: emuShield.windowsScored,
                    lastLatencyMs: emuShield.lastLatencyMs,
                    shieldsSent: emuShield.shieldsSent
                )
            )
            let shieldOnly = LocalModelInventory.build(emuInput).filter { $0.id == "violet-shield" }
            inventories.append(shieldOnly)
        }
        let merged = LocalModelInventory.mergeHost(inventories)
        if merged != localModels {
            localModels = merged
        }
    }

    private func hasInklingPartialDownload() -> Bool {
        let stage = InklingAssetProbe.assetsDirectory().appendingPathComponent(".checkpoint-download", isDirectory: true)
        guard let items = try? FileManager.default.contentsOfDirectory(at: stage, includingPropertiesForKeys: [.fileSizeKey]) else {
            return false
        }
        return items.contains { url in
            (try? url.resourceValues(forKeys: [.fileSizeKey]).fileSize ?? 0) ?? 0 > 0
        }
    }

    private func fixtureLocalModelsInput(for mode: ModelInstallFixtureMode) -> LocalModelsInput {
        var input = LocalModelsInput()
        let snap = modelInstallSnapshot
        let inklingInstalled = snap.state(for: "inkling-llm")?.phase.isTerminalReady == true
        let inklingReady = snap.state(for: "inkling-llm")?.phase == .readyToUse
        let speechInstalled = snap.state(for: "voice-vad")?.phase.isTerminalReady == true
        let speechReady = snap.state(for: "voice-vad")?.phase == .readyToUse
        input.inkling = InklingRuntimeSnapshot(
            port: 8080,
            ready: inklingReady,
            servedModels: inklingReady ? ["flint"] : [],
            configuredModelID: "flint",
            checkpointLabel: inklingInstalled ? "Inkling-2-Mini-4bit" : nil,
            checkpointInstalled: inklingInstalled,
            runtimeInstalled: inklingInstalled
        )
        input.speech = VoiceSpeechRuntimeSnapshot(
            environmentInstalled: speechInstalled,
            modelsDownloaded: speechInstalled,
            downloading: snap.activeUnit == .speechStack,
            speechEnabled: true,
            modelSetupEnabled: true,
            voiceReady: speechReady,
            daemonRunning: speechReady,
            workerRunning: speechReady,
            online: speechReady
        )
        input.builder = LocalBuilderRuntimeSnapshot(
            workerRunning: inklingReady,
            ready: inklingReady,
            port: 8080,
            modelID: "flint",
            nanoReady: inklingReady,
            nanoUnavailable: !inklingInstalled
        )
        input.appModel = AppModelRuntimeSnapshot(
            enabled: true,
            backend: inklingReady ? .localChat(port: 8080) : .none
        )
        input.locomo = LocomoRuntimeSnapshot(appInstalled: false)
        input.dictation = DictationRuntimeSnapshot(authorized: true, available: true, supportsOnDevice: true)
        return input
    }

    private func syncInstallerStateToTenants(_ snapshot: ModelInstallSnapshot) {
        for tenant in tenants.values {
            tenant.syncHostInstallSnapshot(snapshot)
        }
    }

    func syncActionFeedback(from tenant: AgentModel) {
        importingInkling = tenant.importingInkling
        modelActionMessage = tenant.modelActionMessage
    }

    func setModelsViewVisible(_ visible: Bool) {
        if visible {
            modelsViewVisibleCount += 1
        } else {
            modelsViewVisibleCount = max(0, modelsViewVisibleCount - 1)
        }
        guard activeFixtureMode == nil else { return }
        resourceMonitor.setVisible(modelsViewVisibleCount > 0)
        if visible {
            tenants.values.forEach { $0.refreshLocalModels(notifyHost: false) }
            refreshLocalModels(forceProbe: true)
        }
    }

    func refreshModelResources(forceDiskRescan: Bool = false) {
        guard activeFixtureMode == nil else { return }
        resourceMonitor.refresh(forceDiskRescan: forceDiskRescan)
    }

    func installInkling() {
        guard !importingInkling else { return }
        modelActionMessage = nil
        modelInstaller.install(modelID: "inkling-llm")
    }

    func installModel(id: String) {
        if id == "locomo-music" {
            performLocalModelAction(.installLocomo)
            return
        }
        guard !importingInkling else { return }
        modelActionMessage = nil
        if ModelInstallUnit.unit(for: id) != nil { setup?.requestedLocal() }
        modelInstaller.install(modelID: id)
    }

    func installAllLocalVoice() {
        guard !importingInkling else { return }
        modelActionMessage = nil
        setup?.requestedLocal()
        modelInstaller.installAllLocalVoice()
    }

    func cancelInstall(modelID: String? = nil) {
        // stopped by the user: a later launch does not take the download up again by itself
        setup?.pausedLocal()
        modelInstaller.cancel(modelID: modelID)
    }

    func resumeInstall(modelID: String) {
        guard !importingInkling else { return }
        modelActionMessage = nil
        setup?.requestedLocal()
        modelInstaller.resume(modelID: modelID)
    }

    func retryInstall(modelID: String) {
        if modelID == "locomo-music" {
            performLocalModelAction(.installLocomo)
            return
        }
        guard !importingInkling else { return }
        modelActionMessage = nil
        setup?.requestedLocal()
        modelInstaller.retry(modelID: modelID)
    }

    func startModel(id: String) {
        if id == "inkling-llm" || id == "local-builder" {
            performLocalModelAction(.retryInkling)
        } else if ModelInstallUnit.speechStack.modelIDs.contains(id) {
            performLocalModelAction(.startVoiceModels)
        }
    }

    func performLocalModelAction(_ action: LocalModelAction) {
        if action == .installInkling {
            installInkling()
            return
        }
        if action == .installVoiceModels {
            guard !importingInkling else { return }
            modelActionMessage = nil
            modelInstaller.install(modelID: "voice-vad")
            return
        }
        if installingInkling && action == .importInkling { return }
        if let tenant = saved.phones.first.flatMap({ tenants[$0.key] }) ?? tenants.values.first {
            tenant.performLocalModelAction(action)
            syncActionFeedback(from: tenant)
            return
        }
        switch action {
        case .installInkling, .installVoiceModels:
            return
        case .startVoiceModels:
            modelActionMessage = "Pair a phone to start the local voice server."
            refreshLocalModels()
        case .installLocomo:
            guard !hostLocomoInstalling else { return }
            hostLocomoInstalling = true
            modelActionMessage = "Downloading and verifying Locomo Music…"
            refreshLocalModels()
            let reg = support.appendingPathComponent("locomo-plugin")
            Task { @MainActor in
                defer {
                    hostLocomoInstalling = false
                    refreshLocalModels()
                }
                do {
                    let app = try await LocomoSetup.installApp()
                    if LocomoPlugin.encoder == nil {
                        modelActionMessage = "Installing ffmpeg for phone playback…"
                        try await LocomoSetup.installEncoder()
                    }
                    modelActionMessage = "Preparing Locomo’s music models…"
                    try await LocomoSetup.prepareModels(app) { self.modelActionMessage = $0 }
                    try Data().write(to: reg, options: .atomic)
                    locomoChanged(app)
                    modelActionMessage = "Locomo Music models ready."
                    refreshModelResources(forceDiskRescan: true)
                } catch {
                    modelActionMessage = error.localizedDescription
                }
            }
        case .importInkling:
            guard !importingInkling else { return }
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
            Task { @MainActor in
                let result: Result<InklingAssetInstaller.ImportResult, Error> = await Task.detached(priority: .utility) {
                    do { return .success(try InklingAssetInstaller.install(from: source)) }
                    catch { return .failure(error) }
                }.value
                importingInkling = false
                switch result {
                case .success(let outcome): modelActionMessage = outcome.summary
                case .failure(let error): modelActionMessage = error.localizedDescription
                }
                refreshLocalModels()
                refreshModelResources(forceDiskRescan: true)
            }
        case .openInklingFolder:
            let dir = InklingAssetProbe.assetsDirectory()
            do {
                try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true,
                                                        attributes: [.posixPermissions: 0o700])
                NSWorkspace.shared.open(dir)
                modelActionMessage = "Place checkpoint/ and \(InklingAssetProbe.runtimeDirectoryName)/ in \(dir.path)."
            } catch {
                modelActionMessage = "Could not open Inkling folder: \(error.localizedDescription)"
            }
        case .retryInkling:
            refreshLocalModels()
            modelActionMessage = "Pair a phone to start Inkling 2 Mini."
        }
    }

    func start() {
        guard timer == nil else { return }
        if args.contains("--unpair") {
            // Legacy automation resets its isolated single-phone test profile.
            if saved.phones.count == 1 { saved.forget(saved.phones[0].key); Store.save(saved) }
        }
        if let invitation = commandInvitation { commandTarget = invitation.phoneKey.hex }
        else if !args.contains("--show-code"), saved.phones.count == 1 { commandTarget = saved.phones[0].key }
        do {
            try FileManager.default.createDirectory(at: support, withIntermediateDirectories: true,
                                                    attributes: [.posixPermissions: 0o700])
        } catch { issue = error.localizedDescription }
        Task { @MainActor in
            _ = await buildServices.warm(repo: repo, template: workspaceTemplate, log: support.appendingPathComponent("workspace-setup.log"))
        }
        DispatchQueue.global(qos: .userInitiated).async {
            _ = try? HermeticToolchain.shared.osWorkspace.syncIfSeeded()
        }
        phoneTwinSync.selectHandset(physicalPhone?.key)
        for p in saved.phones where p.isEmulator || p.key == physicalPhone?.key {
            attach(p, refreshModels: false)
        }
        let key: URL? = ProcessInfo.processInfo.environment["VIOLET_SHIELD_KEY"].map { URL(fileURLWithPath: $0) }
            ?? (hasLocalCheckout ? repo.appendingPathComponent("build/shield/companion-signing.pem") : nil)
        Shield.shared.start(emulatorKey: key, dataDirectory: support.appendingPathComponent("phones/emulator-socks/shield"))
        local = LocalCompanion(repo: repo, directory: localCompanionDirectory, invitation: { [weak self] in self?.inviteEmulator() }) { [weak self] port in
            guard let self else { return }
            self.localPort = port
            for tenant in self.tenants.values where tenant.phone?.relay == LocalCompanion.relay {
                tenant.connect(localPort: port)
            }
        }
        local?.start()
        if let invitation = commandInvitation { pair(invitation) }
        if args.contains("--show-code") { showCode() }
        timer = Timer.scheduledTimer(withTimeInterval: 2, repeats: true) { [weak self] _ in
            guard let self else { return }
            var anyChanged = false
            for tenant in self.tenants.values {
                if tenant.tick() { anyChanged = true }
            }
            if anyChanged || self.modelsViewVisibleCount > 0 {
                self.refreshLocalModels()
            }
        }
        refreshLocalModels()
        // local models chosen at setup and not all here (the app quit mid-download): carry on, unless the user stopped it
        // never in a made-up or scripted run
        let madeUp = activeFixtureMode != nil || onboarding.fixture.fresh || Snapshot.directory != nil
            || PreviewScreen.requested != nil || args.contains(where: OnboardingLaunch.automation.contains)
        if LocalWait.resumes(record: onboarding.record, snapshot: modelInstallSnapshot, support: onboarding.support,
                             fixture: madeUp) {
            modelInstaller.installAllLocalVoice()
        } else if !madeUp, !onboarding.record.localPaused,
                  tenants.values.contains(where: { $0.backendKind == .local && $0.speechEnabled }),
                  InklingAssetProbe.needsRuntimeUpgrade() {
            installInkling()
        }
    }

    func stop() {
        timer?.invalidate()
        timer = nil
        ownerOS.appEnds()
        // a download the next launch takes up again ends with the app (its partial files stay); any other is left
        // to finish by itself, as before
        if onboarding.record.path?.wantsLocal == true, !onboarding.record.localPaused {
            modelInstaller.cancel(modelID: nil)
        }
        endPairing()
        for tenant in tenants.values { tenant.close() }
        tenants.removeAll()
        local?.stop()
    }

    private func attach(_ p: PairedPhone, refreshModels: Bool = true) {
        guard p.isEmulator || p.key == physicalPhone?.key else { return }
        guard p.key.count == 64, Data(hex: p.key)?.count == 32 else {
            issue = "A saved phone has an invalid pairing key."
            return
        }
        if let existing = tenants[p.key] {
            existing.phone = p
            configureCommands(for: existing)
            existing.connect(localPort: localPort)
            refreshEmulatorContextSnapshot()
            return
        }
        do {
            let directory = try PhoneFiles.prepare(key: p.key, support: support, legacyOwner: legacyWorkspaceOwner)
            let tenant = AgentModel(host: self, phone: p, directory: directory)
            tenants[p.key] = tenant
            // Eagerly attach ledger & chat store so phone-originated turns on non-default devices
            // (e.g. a paired physical Violet while the emulator is shown) are tracked and persisted live.
            _ = ChatStore.of(tenant)
            _ = ConversationLedger.of(tenant)
            configureCommands(for: tenant)
            tenant.connect(localPort: localPort)
            refreshEmulatorContextSnapshot()
            if refreshModels {
                refreshLocalModels()
            }
        } catch {
            issue = "Couldn’t open the profile for \(p.displayName). \(error.localizedDescription)"
        }
    }

    private func configureCommands(for tenant: AgentModel) {
        guard !configuredCommands, let key = tenant.phone?.key, key == commandTarget else { return }
        configuredCommands = true
        tenant.configureCommandLine(args)
    }

    /// Apply the unified picker to an explicit, stable set of saved device identities.
    /// Persist before restarting sessions so offline devices and future tenants
    /// receive the same selection, including a repeated pick that repairs drift.
    @discardableResult
    func setConversationBackend(_ kind: AgentBackendKind, source: AgentModel) -> String? {
        guard let key = source.phone?.key, tenants[key] === source else {
            return "Check your pairing on the Mac."
        }
        let target = kind
        // the one already chosen: send it to the phone again, which repairs one left on another, and refuse nothing
        let again = source.backendKind == target
        guard target.canUse() else {
            source.sendChatModels(force: true)
            return again ? nil : "Set up Bro on your Mac first."
        }
        var proposed = saved
        let keys = proposed.selectConversationBackend(target.rawValue, sourceKey: key)
        guard !keys.isEmpty else { return "Check your pairing on the Mac." }
        guard !keys.contains(where: { tenants[$0]?.backendKind != target && tenants[$0]?.handsetModelPickerBusy == true }) else {
            if again { source.sendChatModels(force: true); return nil }
            let error = "Try again when the reply or task ends."
            source.sendChatModels(force: true, error: error)
            return error
        }
        guard Store.save(proposed) else {
            let error = "Check storage on your Mac."
            source.sendChatModels(force: true, error: error)
            return error
        }
        saved = proposed
        for key in keys {
            guard let phone = saved.phones.first(where: { $0.key == key }),
                  let tenant = tenants[key] else { continue }
            tenant.phone = phone
            tenant.applySavedBackend(target)
            tenant.sendChatModels(force: true)
        }
        return nil
    }

    func update(_ phone: PairedPhone) {
        guard let i = saved.phones.firstIndex(where: { $0.key == phone.key }) else { return }
        var normalized = phone
        normalized.name = PairedPhone.normalizedName(phone.name)
        saved.phones[i] = normalized
        tenants[phone.key]?.phone = normalized
        Store.save(saved)
    }

    func makePrimary(_ key: String) {
        guard tenants[key] != nil else { return }
        saved.makePrimary(key)
        for p in saved.phones { tenants[p.key]?.phone = p }
        Store.save(saved)
    }

    @discardableResult
    func forget(_ key: String, notifyPhone: Bool = false) -> Bool {
        var next = saved
        next.forget(key)
        guard Store.save(next) else {
            issue = "Could not save the unpairing. Try again."
            return false
        }
        saved = next
        guard let tenant = tenants.removeValue(forKey: key) else {
            phoneTwinSync.selectHandset(physicalPhone?.key)
            return true
        }
        if notifyPhone { tenant.sendPhoneJSON(["t": "unpair"]) }
        phoneTwinSync.selectHandset(physicalPhone?.key)
        refreshEmulatorContextSnapshot()
        // Give a locally requested encrypted unpair a chance to leave via HTTP polling.
        tenant.detach()
        configureAppModel(nil, for: key, label: "", login: nil)
        refreshLocalModels()
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.3) { tenant.close() }
        return true
    }

    func locomoChanged(_ url: URL?) { tenants.values.forEach { $0.setLocomo(url) } }

    func recordFirstApp(_ key: String) {
        if saved.phonesWithFirstApp == nil { saved.phonesWithFirstApp = [] }
        saved.phonesWithFirstApp?.insert(key)
        Store.save(saved)
    }

    func configureAppModel(_ backend: AppModelService.Backend?, for key: String, label: String, login: CodexLogin?) {
        if let login { appLogin = login }
        if let backend, tenants[key] != nil { appBackends[key] = (backend, label) }
        else { appBackends.removeValue(forKey: key) }
        refreshAppBackendSelection()
    }

    private func refreshAppBackendSelection() {
        let ready = saved.phones.compactMap { appBackends[$0.key] }
        if isLocalOnlyMode {
            let localOnly = ready.first { entry in
                if case .chat = entry.0 { return true }
                return false
            }
            appModel.setBackend(localOnly?.0)
            for tenant in tenants.values { tenant.appModelChanged(label: localOnly?.1 ?? "") }
            return
        }
        // Prefer the user's effective default cloud account, then any other signed-in cloud account, then local.
        let preferAgy = effectiveCloudProvider == .antigravity
        let preferred = ready.first { entry in
            switch entry.0 {
            case .antigravity: return preferAgy
            case .codex: return !preferAgy
            case .chat: return false
            }
        }
        let anyCloud = ready.first { entry in
            switch entry.0 {
            case .codex, .antigravity: return true
            case .chat: return false
            }
        }
        let selected = preferred ?? anyCloud ?? ready.first
        appModel.setBackend(selected?.0)
        for tenant in tenants.values { tenant.appModelChanged(label: selected?.1 ?? "") }
    }

    func requestModels(for tenant: AgentModel) {
        guard tenant.modelSetupEnabled, tenant.backendKind != .bro else { return }
        // A cloud-only path was chosen at setup: pairing a phone downloads nothing
        if setup?.record.path == .chatGPT { return }
        modelInstaller.install(modelID: "voice-vad")
    }

    func modelsFinished(_ source: AgentModel) {
        guard modelDownload === source else { return }
        modelDownload = nil
        for tenant in tenants.values where tenant !== source {
            tenant.modelSetupFinished(ready: source.voiceModelsDownloaded, error: source.modelSetupMessage)
        }
        if source.voiceModelsDownloaded { source.modelsInstalled() }
    }

    private func newPairingLink(targetForCommands: Bool = false, userFacing: Bool = true) -> PhoneLink {
        endPairing()
        if userFacing { leavePairingRoom() }
        let replacement = physicalReplacementKey
        let id = UUID()
        invitationID = id
        let link = PhoneLink(identity: identity) { [weak self] event in
            guard let self, self.invitationID == id else { return }
            switch event {
            case .relay(let up):
                guard userFacing else { return }
                self.relayUp = up
                if up {
                    self.pairingError = nil
                    self.pairingConnecting = self.scanning
                } else {
                    self.pairingConnecting = false
                    self.pairingError = "The relay connection was interrupted. Check both internet connections and try again."
                }
            case .paired(let incoming):
                // This Mac changes rooms now; the phone does once our answer reaches it.
                let retiring = self.pairingLink
                self.invitationID = nil
                self.pairingLink = nil
                self.relayUp = false
                self.scanning = false
                self.clearCode()
                // a phone that already has its folder here was paired before (also before setup kept a list)
                let hadFolder = FileManager.default.fileExists(
                    atPath: self.support.appendingPathComponent("phones").appendingPathComponent(incoming.key).path)
                let known = self.saved.phones.map(\.key) + (hadFolder ? [incoming.key] : [])
                let before = self.shownPhone?.key
                self.pairingConnecting = false
                var next = self.saved
                guard let phone = next.acceptPairing(incoming, replacing: replacement) else {
                    self.pairingError = "This Mac app is already paired. Choose Replace phone to pair another Violet."
                    self.physicalReplacementKey = nil
                    retiring?.stop()
                    return
                }
                self.physicalReplacementKey = nil
                guard Store.save(next, allowInteraction: userFacing) else {
                    self.pairingError = Store.lastError ?? "Could not save this pairing. Your previous phone is still selected."
                    retiring?.stop()
                    return
                }
                self.saved = next
                self.reconcilePhysicalBinding()
                self.pairingError = nil
                if targetForCommands { self.commandTarget = phone.key }
                self.attach(phone)
                // Its folder here is kept by the phone's key, so builds from before an unpairing are in it.
                self.tenants[phone.key]?.retireMissionsForNewPairing()
                if userFacing { self.pairingCompletion = UUID() }
                self.onboarding.paired(key: phone.key, known: known, emulator: phone.relay == PhoneLink.emulatorRelay,
                                       shown: self.shownPhone?.key == phone.key, swaps: self.shownPhone?.key != before)
                self.settledLink?.stop()
                self.settledLink = retiring
                DispatchQueue.main.asyncAfter(deadline: .now() + 90) { [weak self, weak retiring] in
                    guard let self, let retiring, self.settledLink === retiring else { return }
                    self.leavePairingRoom()
                }
            default: break
            }
        }
        link.localRelayPort = localPort
        pairingLink = link
        return link
    }

    /// A view appearing may retry silently. Only a direct pairing action may ask macOS for approval.
    @discardableResult
    func preparePairing(allowInteraction: Bool) -> Bool {
        guard let restored = Store.reload(allowInteraction: allowInteraction) else {
            pairingError = Store.lastError ?? "This Mac can’t open its pairing keys. Unlock the login Keychain and try again."
            return false
        }
        if pairingKeysAvailable && restored.seed != saved.seed {
            pairingError = "This Mac’s saved identity changed while Violet was open. Quit and reopen Violet to load it safely."
            return false
        }
        // Restoring previously inaccessible tenants can replace the conversation
        // view. Keep the user on the Violet tab to see the recovered phone.
        if shownPhone?.key != DeviceCoexistence.defaultChatTarget(
            phones: restored.phones, hasEmulatorCapability: hasEmulatorCapability
        )?.key {
            ShellRouter.shared.carry = true
        }
        identity = Store.identity(restored)
        saved = restored
        pairingKeysAvailable = true
        pairingError = nil
        reconcilePhysicalBinding()
        for phone in restored.phones where tenants[phone.key] == nil { attach(phone) }
        return canPairPhysicalPhone
    }

    func beginScanning() -> Bool {
        cancelPairing()
        guard preparePairing(allowInteraction: true) else { return false }
        scanning = true
        return true
    }

    func pair(_ invitation: Invitation) {
        guard !invitation.fromMac else {
            pairingError = "Show the code from your Violet phone to this Mac’s camera."
            return
        }
        // The camera flow already loaded the identity in its explicit start action.
        if !scanning {
            guard preparePairing(allowInteraction: true) else { return }
        }
        guard canPairPhysicalPhone else { return }
        let link = newPairingLink()
        scanning = true
        pairingConnecting = true
        link.pair(invitation)
        expire(link, after: 90, message: "The phone didn’t finish connecting. Check both internet connections, then scan its current code again.")
    }

    private func inviteEmulator() -> String? {
        guard localPort != nil, pairingKeysAvailable, !scanning, pairingLink == nil else { return nil }
        let link = newPairingLink(userFacing: false)
        let code = link.invite(relay: LocalCompanion.relay, name: Host.current().localizedName ?? "Mac")
        expire(link, after: 45)
        return code
    }

    func showCode(allowInteraction: Bool = false) {
        guard preparePairing(allowInteraction: allowInteraction) else { return }
        let relay: String
        if let i = args.firstIndex(of: "--relay"), i + 1 < args.count { relay = args[i + 1] }
        else { relay = ProcessInfo.processInfo.environment["VIOLET_AGENT_RELAY"] ?? Store.productionRelay }
        let link = newPairingLink(targetForCommands: args.contains("--show-code") && !configuredCommands)
        let code = link.invite(relay: relay, name: Host.current().localizedName ?? "Mac")
        showingCode = code
        expire(link, after: 180, message: "This code expired. Try again for a new code.")
        if args.contains("--show-code") {
            try? code.write(to: support.appendingPathComponent("pairing-code.txt"), atomically: true, encoding: .utf8)
            if let png = qrPNG(code) { try? png.write(to: support.appendingPathComponent("pairing-code.png")) }
        }
    }

    func cancelCode() {
        if showingCode != nil { endPairing() }
    }

    func cancelScanning() {
        if scanning { cancelPairing() }
    }

    func cancelPairing() {
        endPairing()
        pairingError = nil
    }

    private func expire(_ link: PhoneLink, after seconds: TimeInterval, message: String? = nil) {
        DispatchQueue.main.asyncAfter(deadline: .now() + seconds) { [weak self, weak link] in
            guard let self, let link, self.pairingLink === link else { return }
            self.endPairing()
            if let message { self.pairingError = message }
        }
    }

    private func clearCode() {
        showingCode = nil
        for file in ["pairing-code.txt", "pairing-code.png"] {
            try? FileManager.default.removeItem(at: support.appendingPathComponent(file))
        }
    }

    private func leavePairingRoom() {
        settledLink?.stop()
        settledLink = nil
    }

    private func endPairing(clearReplacement: Bool = false) {
        if clearReplacement { physicalReplacementKey = nil }
        pairingConnecting = false
        scanning = false
        invitationID = nil
        pairingLink?.stop()
        pairingLink = nil
        relayUp = false
        clearCode()
    }

    func log(_ message: String) {
        let line = Data(("\(ISO8601DateFormatter().string(from: Date())) \(message)\n").utf8)
        let file = support.appendingPathComponent("host.log")
        logLock.lock()
        defer { logLock.unlock() }
        if let h = try? FileHandle(forWritingTo: file) {
            defer { try? h.close() }
            _ = try? h.seekToEnd()
            try? h.write(contentsOf: line)
        } else {
            try? line.write(to: file, options: .atomic)
        }
    }

    // MARK: - Zero-Mouse-Hijack Mac Eval Hooks

    /// Dispatches a chat message through the active conversation composer path without touching
    /// the user's mouse, keyboard, or window focus.
    @MainActor func sendMacChat(text: String, newChat: Bool = false) -> [String: Any] {
        let shown = shownPhone
        let model = shown.flatMap { tenants[$0.key] }
        let clean = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !clean.isEmpty else { return ["ok": false, "sent": false, "error": "Chat message text is empty."] }
        // a new chat can be the very thing that lets this message go
        var started = false
        if newChat, (model?.modelDecision ?? MacChat.shared.decision).needsNewChat {
            archiveAndStartNewChat()
            started = true
        }
        // the same route and the same yes or no as the composer
        let useMac = model?.usesTypedChat ?? true
        let mac = model?.typedChat ?? MacChat.shared
        if useMac, mac.status == .off {
            model?.prepareTypedChat()
            mac.start()
        }
        let composer = model?.composer ?? Self.macComposer(mac, localOnly: onboarding.record.path == .local)
        let provider = useMac ? "mac_chat" : "phone_agent"
        guard composer.canCompose else {
            return ["ok": false, "sent": false, "blocked": true,
                    "reason": composer.hint.isEmpty ? ChatSendRouter.defaultBlockedReason : composer.hint,
                    "provider": provider, "phoneKey": shown?.key ?? ""]
        }
        if newChat, !started { archiveAndStartNewChat() }
        let sent = useMac ? mac.send(clean) : model.map { ConversationLedger.of($0).send(clean) } ?? false
        var result: [String: Any] = ["ok": sent, "sent": sent, "provider": provider, "phoneKey": shown?.key ?? "", "text": clean]
        if !sent {
            result["blocked"] = true
            result["reason"] = (model?.modelDecision ?? mac.decision).refusal ?? ChatSendRouter.defaultBlockedReason
        }
        return result
    }

    /// Whether the typed chat on this Mac may send now, and what to say when not.
    static func macComposer(_ mac: MacChat, localOnly: Bool = false) -> (canCompose: Bool, hint: String) {
        localOnly ? (false, ChatSendRouter.macReadiness(for: .unavailable).hint) : mac.composer
    }

    /// Captures the Violet Agent main window to PNG using `CGWindowListCreateImage` without
    /// activating the app or hijacking mouse/keyboard focus. Falls back to view bitmap rendering
    /// if the window server image is unavailable (e.g. offscreen or headless test).
    @MainActor func captureMainWindowPNG() -> Data? {
        let candidates = NSApp.windows.filter { w in
            w.isVisible && w.frame.width >= 200 && w.frame.height >= 200 && w.level == .normal
        }
        guard let window = NSApp.mainWindow ?? candidates.first ?? NSApp.windows.first else {
            return nil
        }
        let windowID = CGWindowID(window.windowNumber)
        if windowID != kCGNullWindowID,
           let cgImage = Self.captureWindowImageViaCGWindowList(windowID: windowID) {
            let rep = NSBitmapImageRep(cgImage: cgImage)
            if let png = rep.representation(using: .png, properties: [:]) {
                return png
            }
        }
        guard let frameView = window.contentView else { return nil }
        let bounds = frameView.bounds
        guard bounds.width > 0, bounds.height > 0,
              let rep = frameView.bitmapImageRepForCachingDisplay(in: bounds) else {
            return nil
        }
        frameView.cacheDisplay(in: bounds, to: rep)
        return rep.representation(using: .png, properties: [:])
    }

    private static func captureWindowImageViaCGWindowList(windowID: CGWindowID) -> CGImage? {
        typealias CGWindowListCreateImageFn = @convention(c) (
            CGRect,
            CGWindowListOption,
            CGWindowID,
            CGWindowImageOption
        ) -> Unmanaged<CGImage>?
        guard let sym = dlsym(UnsafeMutableRawPointer(bitPattern: -2), "CGWindowListCreateImage") else {
            return nil
        }
        let fn = unsafeBitCast(sym, to: CGWindowListCreateImageFn.self)
        return fn(.null, .optionIncludingWindow, windowID, [.boundsIgnoreFraming, .bestResolution])?.takeRetainedValue()
    }
}

extension HostModel: PhoneTwinTransport {
    func sendTwinJSON(phoneKey: String, payload: [String: Any]) -> Bool {
        let sendBlock: () -> Bool = {
            guard let tenant = self.tenants[phoneKey],
                  tenant.phone?.relay != PhoneLink.emulatorRelay,
                  tenant.online else {
                return false
            }
            tenant.sendPhoneJSON(payload)
            return true
        }
        if Thread.isMainThread {
            return sendBlock()
        }
        return DispatchQueue.main.sync(execute: sendBlock)
    }
}
