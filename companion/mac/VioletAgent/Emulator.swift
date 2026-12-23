// The VioletOS emulator inside the app: runs the bundled QEMU phone via `emulator-supervisor`
// (or a local checkout via `tools/run.py`), inspects/drives guest RAM directly via
// `EmulatorRAMInspector`, manages layered OS overrides & boot watchdog via `EmulatorOSStore`,
// and embeds `PhonePanel` + `EmulatorScreen` with Studio controls.
import AppKit
import Combine
import Foundation
import Metal
import QuartzCore
import SwiftUI

enum EmulatorControlError: Error, LocalizedError, CapabilityErrorConvertible {
    case invalidRequest(String)
    case notFound(String)
    case conflict(String)
    case unavailable(String)
    case internalError(String)

    var httpStatus: Int {
        switch self {
        case .invalidRequest: return 400
        case .notFound: return 404
        case .conflict: return 409
        case .unavailable: return 503
        case .internalError: return 500
        }
    }

    var errorDescription: String? {
        switch self {
        case .invalidRequest(let msg),
             .notFound(let msg),
             .conflict(let msg),
             .unavailable(let msg),
             .internalError(let msg):
            return msg
        }
    }

    var asCapabilityError: CapabilityError {
        switch self {
        case .invalidRequest(let msg): return .invalidArgument(msg)
        case .notFound(let msg): return .notFound(msg)
        case .conflict(let msg): return .conflict(msg)
        case .unavailable(let msg): return .unavailable(msg)
        case .internalError(let msg): return .internalError(msg)
        }
    }
}

struct EmulatorBootMetrics: Codable, Equatable {
    var accel: String
    var firstFrameMs: Int?
    var homeStartedMs: Int?
    var bootHealthyMs: Int?
}

/// Coarse, equatable display summary shown in `PhonePanel.line`.
/// Mutating high-frequency telemetry counters never triggers SwiftUI invalidation unless
/// one of these user-visible states actually changes.
struct EmulatorDisplayStatus: Equatable {
    var vshmReady = false
    var locked = false
    var asleep = false
    var fgApp = ""
}

/// High-frequency emulator telemetry observed exclusively by the modal `EmulatorControlsView`
/// inspector sheet so `Emulator.shared` never broadcasts 10–16 Hz `@Published` invalidations
/// to the main chat shell or phone panel at idle.
final class EmulatorDiagnostics: ObservableObject {
    @Published var compositorTelemetry: EmulatorCompositorTelemetry?
    @Published var powerState: EmulatorPowerState?
    @Published var shmTelemetry: ShmTelemetry?
    @Published var vhspReady = false
    @Published var audioTelemetry: EmulatorAudioTelemetry = .empty

    private var observerCount = 0
    private var refreshTimer: Timer?
    private var refreshHandler: (() -> Void)?

    var isObserving: Bool { observerCount > 0 }

    func beginObserving(refresh: @escaping () -> Void) {
        observerCount += 1
        refreshHandler = refresh
        refresh()
        guard refreshTimer == nil else { return }
        refreshTimer = Timer.scheduledTimer(withTimeInterval: 0.5, repeats: true) { [weak self] _ in
            self?.refreshHandler?()
        }
    }

    func endObserving() {
        observerCount = max(0, observerCount - 1)
        if observerCount == 0 {
            refreshTimer?.invalidate()
            refreshTimer = nil
            refreshHandler = nil
        }
    }

    func reset() {
        compositorTelemetry = nil
        powerState = nil
        shmTelemetry = nil
        audioTelemetry = .empty
        if vhspReady { vhspReady = false }
    }
}

final class Emulator: ObservableObject, CapabilityControlBackend, @unchecked Sendable {
    enum State: Equatable { case off, missing, starting, running, failed(String) }

    static let shared = Emulator()
    static let width = 720, height = 1600
    static let ramSize: off_t = EmulatorRAMInspector.ramSize

    @Published private(set) var state: State = .off {
        didSet { syncInputChannelAccepting() }
    }
    private(set) var frame: CGImage?
    private final class WeakLayer {
        weak var layer: CALayer?
        init(_ layer: CALayer) { self.layer = layer }
    }
    private var surfaceLayers: [ObjectIdentifier: WeakLayer] = [:]
    private let framebufferPipeline = EmulatorFramebufferPipeline()
    var isLegacyRenderer: Bool { framebufferPipeline.effectiveTier == .legacyCGImage }

    private let doorbellQueue = DispatchQueue(label: "violet.emulator.doorbell", qos: .userInteractive)
    private lazy var doorbellSession = FrameDoorbellSession(queue: doorbellQueue)
    private var activeDoorbellURL: URL?
    private var activeDoorbellNeedsCleanup = false

    private let snapshotQueue = DispatchQueue(label: "violet.emulator.snapshot", qos: .utility)
    private var activeSnapshotKey: String?
    private var activeStorage: EmulatorStorage.Prepared?
    private var snapshotCaptureInFlight = false
    private var snapshotCapturedForGen = -1
    private var snapshotRestoredThisBoot = false
    let diagnostics = EmulatorDiagnostics()
    @Published private(set) var displayStatus = EmulatorDisplayStatus()
    @Published private(set) var osStatus: EmulatorOSStatus
    var compositorTelemetry: EmulatorCompositorTelemetry? {
        get { diagnostics.compositorTelemetry }
        set { diagnostics.compositorTelemetry = newValue }
    }
    var powerState: EmulatorPowerState? {
        get { diagnostics.powerState }
        set { diagnostics.powerState = newValue }
    }
    var shmTelemetry: ShmTelemetry? {
        get { diagnostics.shmTelemetry }
        set { diagnostics.shmTelemetry = newValue }
    }
    private(set) var audioTelemetry: EmulatorAudioTelemetry {
        get { diagnostics.audioTelemetry }
        set { diagnostics.audioTelemetry = newValue }
    }
    @Published private(set) var audioMuted: Bool = false
    @Published private(set) var audioVolume: Float = 1.0
    @Published private(set) var lastActionError: String?
    @Published private(set) var activeAccelerator: EmulatorAccelerator = .tcg
    @Published private(set) var configuredAccelPolicy: EmulatorAccelPolicy = .auto
    @Published private(set) var accelFallbackReason: String?
    /// Rolling presented frame rate (non-@Published so per-frame updates never trigger 60 Hz SwiftUI diffs).
    private(set) var pollFPS: Double = 0
    @Published private(set) var bootMetrics: EmulatorBootMetrics?
    @Published private(set) var lastHotSwap: EmulatorHotSwapResult?
    @Published private(set) var hotswapRollbackNotice: String?
    var vhspReady: Bool {
        get { diagnostics.vhspReady }
        set {
            if diagnostics.vhspReady != newValue {
                diagnostics.vhspReady = newValue
            }
        }
    }
    @Published var watchdogBannerDismissed = false
    private var timerInterval: TimeInterval = 0
    private var cachedRootComputed = false
    private var cachedRootURL: URL?
    private var rootDefaultsObserver: NSObjectProtocol?

    let supportDirectory: URL
    let processGuard: EmulatorProcessGuard
    let osStore: EmulatorOSStore
    let hvfStore: EmulatorHVFStore
    let ramInspector = EmulatorRAMInspector()
    let audioEngine = EmulatorAudioEngine()
    lazy var coordinator = CapabilityCoordinator(backend: self)

    private static let audioMutedDefaultsKey = "violet.emulator.audio.muted"
    private static let audioVolumeDefaultsKey = "violet.emulator.audio.volume"

    var socketPath: String? {
        EmulatorControlServer.shared.socketPath ?? controlSocketURL.path
    }
    var imageWidth: Int { Self.width }
    var imageHeight: Int { Self.height }

    var logsDirectory: URL { supportDirectory.appendingPathComponent("emulator/logs", isDirectory: true) }
    var serialLogURL: URL { logsDirectory.appendingPathComponent("serial.log") }
    var runtimeLogURL: URL { logsDirectory.appendingPathComponent("runtime.log") }
    var qemuLogURL: URL { logsDirectory.appendingPathComponent("qemu.log") }
    var controlSocketURL: URL {
        AgentIsolation.shortSocketURL(
            preferred: supportDirectory.appendingPathComponent("emulator/control.sock"),
            prefix: "va"
        )
    }
    var controlManifestURL: URL {
        supportDirectory.appendingPathComponent("emulator/control.json")
    }

    private struct InputChannelState {
        var acceptingInput: Bool = false
        var touchFD: Int32 = -1
        var generation: UInt64 = 0
    }

    private let stateLock = NSLock()
    private let inputLock = NSLock()
    private var inputChannel = InputChannelState()

    private var process: Process?
    private var leashWriteHandle: FileHandle?
    private var folder: URL?
    private var ramPath: String?
    private var primaryTouchDown = false
    private var lastTouchX = 0
    private var lastTouchY = 0
    private var activeQMPURL: URL?
    private var activeQMPNeedsCleanup = false
    private var activeSessionUUID: String?
    private var activePIDRecord: EmulatorProcessGuard.PIDRecord?
    private var activeUsesSupervisor = false
    private var activeLayer: EmulatorOSLayer = .stock
    private var netRelay: EmulatorNetRelay?
    private var timer: Timer?
    private var lastSeq: UInt32 = .max
    private var lastFull = Date.distantPast
    private var lastSlowPoll = Date.distantPast
    private var lastHotswapPoll = Date.distantPast
    private var stopping = false {
        didSet { syncInputChannelAccepting() }
    }
    private var intentionalRestart = false
    private var awaitingProvisioning = false
    private var bootHealthyRecorded = false
    private var bootStartUptime: DispatchTime = .now()
    private var firstFrameAtUptime: DispatchTime?
    private var serialLogStartOffset: UInt64 = 0
    private var runtimeLogStartOffset: UInt64 = 0
    private var qemuLogStartOffset: UInt64 = 0
    private var launchBootPendingVerify = false
    private var launchHasHomeInInitfs = true
    private var launchHasAgentInInitfs = true
    private var launchHasProvisionedState = false
    private var homeStartedAtUptime: DispatchTime?
    private var bootHealthyAtUptime: DispatchTime?
    private var launchGeneration = 0
    private var twinAppliedLaunchGeneration = -1
    private var lastTwinApplyAllPersisted = false
    private var stopEpoch: UInt64 = 0
    private var watchdogDispatchedForGen = -1
    private var activeResolved: ResolvedEmulatorSource?
    private var activeHVFFingerprint: EmulatorHVFStore.Fingerprint?
    private var effectiveLaunchPolicy: EmulatorAccelPolicy = .auto
    private var fallbackAttemptedForSession = false
    private var pollFrameTimestampsNs: [UInt64] = []
    private var isStoppingSnapshot = false
    private var bootedOSDigest: String?
    private var cachedEmulatorTenantSupportDir: URL?
    private var cachedEmulatorWorkspace: URL?
    private var cachedEmulatorPhoneKey: String?
    private var cachedEmulatorOnline = false
    private var cachedEmulatorPaired = false
    private var cachedPhysicalPhonePaired = false
    private var lastWritten = Date.distantPast

    private struct PendingHotSwapPatch {
        let generation: UInt64
        let appName: String
        let elfData: Data
        let title: String?
        let bundled: BundledEmulatorSource?
        let fallbackInitfs: URL?
    }

    private let initfsSyncQueue: OperationQueue = {
        let q = OperationQueue()
        q.name = "org.violet.emulator.initfs-sync"
        q.maxConcurrentOperationCount = 1
        q.qualityOfService = .utility
        return q
    }()
    private let hotswapStateLock = NSLock()
    private var hotswapGeneration: UInt64 = 0
    private var pendingHotSwapPatches: [String: PendingHotSwapPatch] = [:]
    private var rolledBackHotSwapGenerations: Set<UInt64> = []
    private var latestHotSwapGenerationByApp: [String: UInt64] = [:]
    private var lastObservedRollbackSeq: UInt32 = 0

    private static let bootTimeoutSeconds: TimeInterval = 45.0
    private static let maxLogFileBytes: Int = 2 * 1024 * 1024

    private init() {
        let support = AgentIsolation.effectiveSupportDirectory()
        self.supportDirectory = support
        self.processGuard = EmulatorProcessGuard(supportDirectory: support)
        self.osStore = EmulatorOSStore(supportDirectory: support)
        self.hvfStore = EmulatorHVFStore(supportDirectory: support)
        let policy = EmulatorAccelPolicy.resolvePolicy(defaults: AgentIsolation.defaults)
        self.configuredAccelPolicy = policy
        let b = BundledEmulatorSource.discover()
        let resolved = osStore.resolve(
            bundled: b,
            envRoot: Self.envRootURL(),
            chosenRoot: Self.chosenRootURL(),
            localCheckout: nil
        )
        self.osStatus = osStore.status(bundled: b, resolved: resolved)
        if policy == .tcg {
            self.activeAccelerator = .tcg
        } else if let r = resolved, r.usesBundledQemu {
            self.activeAccelerator = EmulatorHVFPreflight.check(qemuBinary: r.qemuBinary).supported ? .hvf : .tcg
        } else {
            self.activeAccelerator = EmulatorHVFPreflight.isHostHypervisorSupported ? .hvf : .tcg
        }
        let defaults = AgentIsolation.defaults
        let savedMuted = defaults.bool(forKey: Self.audioMutedDefaultsKey)
        let savedVolume: Float
        if let rawVol = defaults.object(forKey: Self.audioVolumeDefaultsKey) as? NSNumber {
            savedVolume = max(0.0, min(1.0, rawVol.floatValue))
        } else {
            savedVolume = 1.0
        }
        self.audioMuted = savedMuted
        self.audioVolume = savedVolume
        self.audioEngine.setMuted(savedMuted)
        self.audioEngine.setVolume(savedVolume)
        self.audioTelemetry = self.audioEngine.telemetrySnapshotSync()

        _ = self.coordinator

        if !Self.isNonDaemonInvocation {
            DispatchQueue.main.async { [weak self] in
                guard let self else { return }
                self.refreshOSStatus()
                self.startControlServerIfNeeded()
                NotificationCenter.default.addObserver(
                    forName: NSApplication.willTerminateNotification,
                    object: nil,
                    queue: .main
                ) { _ in
                    EmulatorControlServer.shared.stop()
                }
            }
        }
    }

    private static var isNonDaemonInvocation: Bool {
        let args = CommandLine.arguments
        return args.contains("--ring-frames")
            || args.contains("--app-icon")
            || args.contains("--preview")
            || Snapshot.directory != nil
    }

    /// Bundled read-only emulator shipped inside the app (`Contents/Resources/Emulator` + `Contents/Helpers/emulator`).
    var bundled: BundledEmulatorSource? {
        BundledEmulatorSource.discover()
    }

    private static func envRootURL() -> URL? {
        guard let raw = ProcessInfo.processInfo.environment["VIOLET_EMULATOR_ROOT"]?.trimmingCharacters(in: .whitespacesAndNewlines),
              !raw.isEmpty else {
            return nil
        }
        return URL(fileURLWithPath: raw, isDirectory: true).standardizedFileURL
    }

    private static func chosenRootURL() -> URL? {
        guard let raw = AgentIsolation.defaults.string(forKey: "emulatorRoot")?.trimmingCharacters(in: .whitespacesAndNewlines),
              !raw.isEmpty else {
            return nil
        }
        return URL(fileURLWithPath: raw, isDirectory: true).standardizedFileURL
    }

    /// A VioletOS checkout with the emulator built (`build/sel4/qemu-aarch64`): `VIOLET_EMULATOR_ROOT`,
    /// the one chosen by the user, or the local checkout if this app is running from one.
    var root: URL? {
        if cachedRootComputed {
            return cachedRootURL
        }
        if rootDefaultsObserver == nil {
            rootDefaultsObserver = NotificationCenter.default.addObserver(
                forName: UserDefaults.didChangeNotification,
                object: AgentIsolation.defaults,
                queue: .main
            ) { [weak self] _ in
                self?.cachedRootComputed = false
            }
        }
        let fm = FileManager.default
        let localCheckout = AppDelegate.shared.hasLocalCheckout ? AppDelegate.shared.repo : nil
        let resolved = [Self.envRootURL(), Self.chosenRootURL(), localCheckout].compactMap { $0 }.first {
            fm.fileExists(atPath: $0.appendingPathComponent("tools/run.py").path)
                && fm.fileExists(atPath: $0.appendingPathComponent("build/sel4/qemu-aarch64/qemu64.json").path)
        }
        cachedRootURL = resolved
        cachedRootComputed = true
        return resolved
    }

    func beginObservingDiagnostics() {
        diagnostics.beginObserving { [weak self] in
            self?.refreshDiagnosticsNow()
        }
    }

    func endObservingDiagnostics() {
        diagnostics.endObserving()
    }

    private func refreshDiagnosticsNow() {
        guard ramInspector.isAttached else {
            diagnostics.reset()
            return
        }
        diagnostics.compositorTelemetry = ramInspector.readCompositorTelemetry()
        diagnostics.powerState = ramInspector.readPowerState()
        let shm = ramInspector.shmRing.readTelemetry()
        diagnostics.shmTelemetry = shm
        diagnostics.audioTelemetry = audioEngine.telemetrySnapshot()
        updateDisplayStatus(from: shm)
        pollVHSPStateAndHandleRollback()
    }

    private func updateDisplayStatus(from telemetry: ShmTelemetry?) {
        let next: EmulatorDisplayStatus
        if let telemetry {
            next = EmulatorDisplayStatus(
                vshmReady: true,
                locked: telemetry.locked,
                asleep: telemetry.asleep,
                fgApp: telemetry.fgApp
            )
        } else {
            next = EmulatorDisplayStatus(
                vshmReady: ramInspector.shmRing.isDisplayReady,
                locked: false,
                asleep: false,
                fgApp: ""
            )
        }
        if displayStatus != next {
            displayStatus = next
        }
    }

    private func scheduleTimer(interval: TimeInterval) {
        if timer != nil, abs(timerInterval - interval) < 0.001 { return }
        timer?.invalidate()
        timerInterval = interval
        timer = Timer.scheduledTimer(withTimeInterval: interval, repeats: true) { [weak self] _ in
            self?.tick()
        }
    }

    func resolveSource() -> ResolvedEmulatorSource? {
        let localCheckout = AppDelegate.shared.hasLocalCheckout ? AppDelegate.shared.repo : nil
        return osStore.resolve(
            bundled: bundled,
            envRoot: Self.envRootURL(),
            chosenRoot: Self.chosenRootURL(),
            localCheckout: localCheckout
        )
    }

    func refreshOSStatus() {
        let b = bundled
        let resolved = resolveSource()
        let updated = osStore.status(bundled: b, resolved: resolved)
        if Thread.isMainThread {
            osStatus = updated
        } else {
            DispatchQueue.main.async { [weak self] in
                self?.osStatus = updated
            }
        }
    }

    func currentOSStatus() -> EmulatorOSStatus {
        osStore.status(bundled: bundled, resolved: resolveSource())
    }

    var on: Bool { !stopping && (state == .starting || state == .running) }

    var stateName: String {
        switch state {
        case .off: return "off"
        case .missing: return "missing"
        case .starting: return "starting"
        case .running: return "running"
        case .failed: return "failed"
        }
    }

    var failureMessage: String? {
        if case .failed(let msg) = state { return msg }
        return nil
    }

    /// A Python new enough for the build tools: the hermetic toolchain first, then the checkout's venv, uv, Homebrew, or system Python.
    static func python(in root: URL?) -> String? {
        if let hermetic = HermeticToolchain.shared.pythonExecutable { return hermetic }
        let home = NSHomeDirectory()
        let candidates: [String?] = [root.map { $0.appendingPathComponent("build/sel4/venv/bin/python3").path },
                                     home + "/.local/bin/python3.12", home + "/.local/bin/python3.13",
                                     "/opt/homebrew/bin/python3.12", "/opt/homebrew/bin/python3",
                                     "/usr/local/bin/python3", "/usr/bin/python3"]
        return candidates.compactMap { $0 }.first { FileManager.default.isExecutableFile(atPath: $0) }
    }

    /// Writable VioletOS workspace for editing & rebuilding OS components: local checkout when present,
    /// else `<support>/os-workspace` when bundled runtime sources or an existing `os-workspace` exist.
    var osWorkspaceURL: URL? {
        let ws = HermeticToolchain.shared.osWorkspace
        if ws.canModify { return ws.root }
        let appsOpen = ws.root.appendingPathComponent("apps/open", isDirectory: true)
        var isDir: ObjCBool = false
        if FileManager.default.fileExists(atPath: appsOpen.path, isDirectory: &isDir), isDir.boolValue {
            return ws.root
        }
        return nil
    }

    /// Best writable VioletOS repository or `<support>/os-workspace` path for capability execution.
    var resolvedOSWorkspaceURL: URL? {
        AppDelegate.shared.effectiveLocalRepo
            ?? (AppDelegate.shared.hasLocalCheckout ? AppDelegate.shared.repo : nil)
            ?? osWorkspaceURL
            ?? root
    }

    // MARK: - Capability Backend & Thread-Safe Snapshots

    func acquireInstanceLock() throws -> Bool {
        try processGuard.acquireInstanceLock()
    }

    func startControlServerIfNeeded() {
        guard !Self.isNonDaemonInvocation else { return }
        if Thread.isMainThread {
            refreshCachedHostMetadata()
        }
        EmulatorControlServer.shared.start(
            coordinator: coordinator,
            backend: self,
            contextProvider: { [weak self] in
                self?.makeExecutionContext(caller: .http) ?? CapabilityExecutionContext(
                    caller: .http,
                    supportDirectory: AgentIsolation.effectiveSupportDirectory(),
                    isEmulatorTarget: true
                )
            }
        )
    }

    func makeExecutionContext(
        caller: CapabilityAudience,
        activeWorkspace: URL? = nil,
        activePhoneKey: String? = nil
    ) -> CapabilityExecutionContext {
        let localRepo = resolvedOSWorkspaceURL
        let snap = snapshotHostMetadata()
        return CapabilityExecutionContext(
            caller: caller,
            supportDirectory: supportDirectory,
            activeWorkspace: activeWorkspace ?? snap.workspace,
            localRepo: localRepo,
            activePhoneKey: activePhoneKey ?? snap.phoneKey,
            isEmulatorTarget: true
        )
    }

    @MainActor
    func runUICapability(_ capability: CapabilityID, inputData: Data = Data()) async throws -> CapabilityResponsePayload {
        lastActionError = nil
        do {
            return try await coordinator.execute(
                capability: capability,
                argumentsData: inputData,
                context: makeExecutionContext(caller: .ui)
            )
        } catch {
            lastActionError = error.localizedDescription
            throw error
        }
    }

    func setAccelPolicy(_ policy: EmulatorAccelPolicy, clearFallbackCache: Bool = true) {
        let apply: () -> Void = { [weak self] in
            guard let self else { return }
            AgentIsolation.defaults.set(policy.rawValue, forKey: EmulatorAccelPolicy.defaultsKey)
            self.configuredAccelPolicy = EmulatorAccelPolicy.resolvePolicy(defaults: AgentIsolation.defaults)
            self.accelFallbackReason = nil
            if clearFallbackCache && policy != .tcg {
                self.hvfStore.clear()
            }
        }
        if Thread.isMainThread {
            apply()
        } else {
            DispatchQueue.main.async(execute: apply)
        }
    }

    @MainActor
    func retryWithHVF() async throws {
        setAccelPolicy(.auto, clearFallbackCache: true)
        if on || process != nil {
            try await reboot(accelOverride: .auto)
        } else {
            try await startAndReport(accelOverride: .auto)
        }
    }

    private func refreshCachedHostMetadata() {
        let host = AppDelegate.shared
        let tenant = host.emulatorTenant
        let phone = host.emulatorPhone
        let phys = host.physicalPhone
        stateLock.lock()
        cachedEmulatorTenantSupportDir = tenant?.support
        cachedEmulatorWorkspace = tenant?.workspace
        cachedEmulatorPhoneKey = phone?.key
        cachedEmulatorOnline = tenant?.online ?? false
        cachedEmulatorPaired = tenant != nil
        cachedPhysicalPhonePaired = phys != nil
        stateLock.unlock()
    }

    private func snapshotHostMetadata() -> (
        tenantSupportDir: URL?,
        workspace: URL?,
        phoneKey: String?,
        online: Bool,
        paired: Bool,
        physicalPaired: Bool
    ) {
        stateLock.lock()
        defer { stateLock.unlock() }
        return (
            cachedEmulatorTenantSupportDir,
            cachedEmulatorWorkspace,
            cachedEmulatorPhoneKey,
            cachedEmulatorOnline,
            cachedEmulatorPaired,
            cachedPhysicalPhonePaired
        )
    }

    private func currentLaunchGeneration() -> Int {
        stateLock.lock()
        defer { stateLock.unlock() }
        return launchGeneration
    }

    @discardableResult
    private func bumpLaunchGeneration() -> Int {
        stateLock.lock()
        launchGeneration += 1
        let gen = launchGeneration
        stateLock.unlock()
        return gen
    }

    private func setStoppingSnapshot(_ value: Bool) {
        stateLock.lock()
        isStoppingSnapshot = value
        stateLock.unlock()
    }

    private func currentIsStoppingSnapshot() -> Bool {
        stateLock.lock()
        defer { stateLock.unlock() }
        return isStoppingSnapshot
    }

    private func isLaunchCancelled(expectedGen: Int) -> Bool {
        stateLock.lock()
        defer { stateLock.unlock() }
        return launchGeneration != expectedGen || isStoppingSnapshot
    }

    private func currentStopEpoch() -> UInt64 {
        stateLock.lock()
        defer { stateLock.unlock() }
        return stopEpoch
    }

    @discardableResult
    private func bumpStopEpoch() -> UInt64 {
        stateLock.lock()
        stopEpoch &+= 1
        let next = stopEpoch
        stateLock.unlock()
        return next
    }

    private func setBootedOSDigest(_ digest: String?) {
        stateLock.lock()
        bootedOSDigest = digest
        stateLock.unlock()
    }

    private func currentBootedOSDigest() -> String? {
        stateLock.lock()
        defer { stateLock.unlock() }
        return bootedOSDigest
    }

    private func computeOSDigest(imageURL: URL, initfsURL: URL) -> String? {
        guard let imgHash = coordinator.digestCache.sha256Hex(for: imageURL),
              let initHash = coordinator.digestCache.sha256Hex(for: initfsURL) else {
            return nil
        }
        return "\(imgHash):\(initHash)"
    }

    private func currentDiskOSDigest() -> String? {
        guard let resolved = resolveSource() else { return nil }
        return computeOSDigest(imageURL: resolved.imageBinary, initfsURL: resolved.initfs)
    }

    private func isBootedDigestMatchingDisk() -> Bool {
        guard let booted = currentBootedOSDigest(),
              let onDisk = currentDiskOSDigest() else {
            return false
        }
        return booted == onDisk
    }

    // MARK: - Lifecycle Serialization (CapabilityCoordinator.lifecycleLane)

    func start() {
        let capturedEpoch = currentStopEpoch()
        Task { @MainActor [weak self] in
            guard let self else { return }
            try? await self.coordinator.lifecycleLane.run {
                try await self.startUnlocked(expectedStopEpoch: capturedEpoch)
            }
        }
    }

    func startAndReport(accelOverride: EmulatorAccelPolicy? = nil) async throws {
        let capturedEpoch = currentStopEpoch()
        try await coordinator.lifecycleLane.run {
            try await self.startUnlocked(expectedStopEpoch: capturedEpoch, accelOverride: accelOverride)
        }
    }

    @MainActor
    private func startUnlocked(expectedStopEpoch: UInt64?, accelOverride: EmulatorAccelPolicy? = nil) async throws {
        if let expectedStopEpoch, currentStopEpoch() != expectedStopEpoch {
            return
        }
        startControlServerIfNeeded()
        if stopping {
            await stopAndWaitUnlocked(deactivateHost: true)
        }
        if let expectedStopEpoch, currentStopEpoch() != expectedStopEpoch {
            return
        }
        if on { return }
        startNow(accelOverride: accelOverride)
        if case .failed(let why) = state {
            throw EmulatorControlError.internalError(why)
        }
        if state == .missing {
            throw EmulatorControlError.unavailable("No VioletOS emulator image is available.")
        }
    }

    @MainActor
    private func startNow(accelOverride: EmulatorAccelPolicy? = nil) {
        guard !on else { return }
        lastActionError = nil
        guard let resolved = resolveSource() else {
            state = .missing
            refreshOSStatus()
            return
        }
        if resolved.usesBundledQemu {
            startWithResolved(resolved, accelOverride: accelOverride)
        } else if let checkoutRoot = resolved.checkoutRoot {
            startFromCheckout(checkoutRoot, resolved: resolved, accelOverride: accelOverride)
        } else {
            state = .missing
            refreshOSStatus()
        }
    }

    // MARK: - Direct Metal/IOSurface & CALayer presentation

    func configureMetalLayer(_ layer: CAMetalLayer, scale: CGFloat) {
        framebufferPipeline.configureMetalLayer(layer, scale: scale)
    }

    func attachSurface(_ layer: CALayer, isVisible: Bool = true, drawableSize: CGSize = .zero) {
        let id = ObjectIdentifier(layer)
        surfaceLayers[id] = WeakLayer(layer)
        if let metalLayer = layer as? CAMetalLayer, !isLegacyRenderer {
            framebufferPipeline.attachSurface(layer: metalLayer, isVisible: isVisible, drawableSize: drawableSize)
            return
        }
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        layer.contents = frame
        CATransaction.commit()
    }

    func attachDisplayLink(for view: NSView, layer: CAMetalLayer, isVisible: Bool) -> CADisplayLink? {
        framebufferPipeline.attachDisplayLink(for: view, layer: layer, isVisible: isVisible)
    }

    func updateSurfaceVisibility(layer: CALayer, isVisible: Bool, displayLink: CADisplayLink?) {
        framebufferPipeline.updateVisibility(layer: layer, isVisible: isVisible, displayLink: displayLink)
    }

    func updateSurfaceDrawableSize(layer: CAMetalLayer, drawableSize: CGSize, preferredLayerDevice: MTLDevice?) {
        framebufferPipeline.updateDrawableSize(layer: layer, drawableSize: drawableSize, preferredLayerDevice: preferredLayerDevice)
    }

    func syncPresentIfReady(layer: CAMetalLayer) {
        framebufferPipeline.syncPresentIfReady(layer: layer)
    }

    func detachSurface(_ layer: CALayer) {
        surfaceLayers.removeValue(forKey: ObjectIdentifier(layer))
        framebufferPipeline.detachSurface(layer: layer)
    }

    private func pushFrameToSurfaces(_ image: CGImage?) {
        guard isLegacyRenderer || image == nil else { return }
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        var stale: [ObjectIdentifier] = []
        for (id, weakBox) in surfaceLayers {
            if let layer = weakBox.layer {
                if !(layer is CAMetalLayer) || isLegacyRenderer {
                    layer.contents = image
                }
            } else {
                stale.append(id)
            }
        }
        CATransaction.commit()
        for id in stale {
            surfaceLayers.removeValue(forKey: id)
        }
    }

    func stop() {
        _ = bumpStopEpoch()
        setStoppingSnapshot(true)
        Task { @MainActor [weak self] in
            guard let self else { return }
            await self.coordinator.lifecycleLane.run {
                await self.stopAndWaitUnlocked(deactivateHost: true)
            }
        }
    }

    /// Bounded synchronous teardown for `applicationWillTerminate`, ensuring QEMU and its
    /// net relay are cleanly reaped before the app exits.
    func stopForTermination() {
        _ = bumpStopEpoch()
        stopping = true
        setStoppingSnapshot(true)
        framebufferPipeline.stopForTermination(timeoutSeconds: 0.1)
        let oldProcess = process
        teardown(deactivateHost: true)
        state = .off
        if let oldProcess, oldProcess.isRunning {
            oldProcess.terminationHandler = nil
            oldProcess.terminate()
        }
    }

    func stopAndWait(deactivateHost: Bool = true) async {
        _ = bumpStopEpoch()
        setStoppingSnapshot(true)
        await coordinator.lifecycleLane.run {
            await self.stopAndWaitUnlocked(deactivateHost: deactivateHost)
        }
    }

    @MainActor
    private func stopAndWaitUnlocked(deactivateHost: Bool) async {
        if deactivateHost {
            _ = bumpStopEpoch()
        }
        pollVHSPStateAndHandleRollback()
        await drainInitfsSyncQueue(cancelPending: false)
        guard let p = process else {
            teardown(deactivateHost: deactivateHost)
            state = .off
            stopping = false
            setStoppingSnapshot(false)
            return
        }
        stopping = true
        setStoppingSnapshot(true)
        intentionalRestart = !deactivateHost
        let activePID = p.processIdentifier
        let pidRec = activePIDRecord ?? processGuard.readPIDRecord()
        let qmpURL = activeQMPURL
        let hadSupervisorLeash = activeUsesSupervisor

        if p.isRunning {
            let exitSemaphore = DispatchSemaphore(value: 0)
            p.terminationHandler = { _ in
                exitSemaphore.signal()
            }
            closeTouchFD()
            closeLeashPipe()
            if !p.isRunning {
                exitSemaphore.signal()
            }
            await withCheckedContinuation { (cont: CheckedContinuation<Void, Never>) in
                DispatchQueue.global(qos: .userInitiated).async {
                    // Stage 1 (1.5s): QMP quit directly if unsupervised, or wait for supervisor's QMP quit via leash EOF.
                    if !hadSupervisorLeash, let qmpURL {
                        _ = EmulatorQMP.quit(socketURL: qmpURL, timeout: 1.5)
                    }
                    var exited = exitSemaphore.wait(timeout: .now() + 1.5) == .success

                    // Stage 2 (1.5s): SIGTERM
                    if !exited && p.isRunning {
                        p.terminate()
                        exited = exitSemaphore.wait(timeout: .now() + 1.5) == .success
                    }

                    // Stage 3 (1.0s): SIGKILL + wait until dead
                    if !exited && p.isRunning {
                        if activePID > 1 {
                            _ = Darwin.kill(activePID, SIGKILL)
                        }
                        if let pidRec, pidRec.qemuPid > 1 {
                            _ = Darwin.kill(pidRec.qemuPid, SIGKILL)
                        }
                        _ = exitSemaphore.wait(timeout: .now() + 1.0)
                    }
                    if let pidRec, pidRec.qemuPid > 1 {
                        _ = EmulatorProcessGuard.waitUntilDead(
                            pid: pidRec.qemuPid,
                            expectedStartTimeUsec: pidRec.qemuStartTimeUsec,
                            timeout: 1.0
                        )
                    } else if activePID > 1 {
                        _ = EmulatorProcessGuard.waitUntilDead(pid: activePID, timeout: 1.0)
                    }
                    cont.resume()
                }
            }
        } else {
            p.terminationHandler = nil
            closeTouchFD()
            closeLeashPipe()
        }
        teardown(deactivateHost: deactivateHost)
        state = .off
        stopping = false
        setStoppingSnapshot(false)
        intentionalRestart = false
    }

    func reboot(accelOverride: EmulatorAccelPolicy? = nil) async throws {
        try await coordinator.lifecycleLane.run {
            try await self.rebootUnlocked(accelOverride: accelOverride)
        }
    }

    @MainActor
    private func rebootUnlocked(accelOverride: EmulatorAccelPolicy? = nil) async throws {
        pollVHSPStateAndHandleRollback()
        await drainInitfsSyncQueue(cancelPending: false)
        let wasRunning = on || process != nil
        if wasRunning {
            await stopAndWaitUnlocked(deactivateHost: false)
        }
        startNow(accelOverride: accelOverride)
        if case .failed(let why) = state {
            throw EmulatorControlError.internalError(why)
        }
        if state == .missing {
            throw EmulatorControlError.unavailable("No VioletOS emulator image is available.")
        }
    }

    func hardReset() async throws {
        try await coordinator.lifecycleLane.run {
            try await self.hardResetUnlocked()
        }
    }

    @MainActor
    private func hardResetUnlocked() async throws {
        guard on, let qmpURL = activeQMPURL else {
            throw EmulatorControlError.conflict("Emulator is not running with an active QMP socket.")
        }
        let targetRamURL = ramPath.map { URL(fileURLWithPath: $0) }
        ramInspector.shmRing.rotateSessionBeforeReset(ramURL: targetRamURL)
        audioEngine.rotateSessionBeforeReset(ramURL: targetRamURL)
        shmTelemetry = nil
        pollVHSPStateAndHandleRollback()
        await drainInitfsSyncQueue(cancelPending: false)
        ramInspector.clearVHSPForReset()
        lastObservedRollbackSeq = 0
        vhspReady = false
        lastHotSwap = nil
        let ok = await Task.detached(priority: .userInitiated) {
            EmulatorQMP.systemReset(socketURL: qmpURL, timeout: 3.0)
        }.value
        guard ok else {
            throw EmulatorControlError.internalError("QMP system_reset failed or timed out.")
        }
        launchGeneration += 1
        watchdogDispatchedForGen = -1
        lastSeq = .max
        bootHealthyRecorded = false
        bootStartUptime = .now()
        firstFrameAtUptime = nil
        homeStartedAtUptime = nil
        bootHealthyAtUptime = nil
        pollFrameTimestampsNs.removeAll()
        pollFPS = 0
        bootMetrics = EmulatorBootMetrics(accel: activeAccelerator.rawValue, firstFrameMs: nil, homeStartedMs: nil, bootHealthyMs: nil)
        serialLogStartOffset = Self.currentFileSize(serialLogURL)
        runtimeLogStartOffset = Self.currentFileSize(runtimeLogURL)
        qemuLogStartOffset = Self.currentFileSize(qemuLogURL)
        launchHasProvisionedState = EmulatorProvisioner.loadState(in: supportDirectory.appendingPathComponent("emulator", isDirectory: true)) != nil
        // Red-Team #17: NEVER overwrite `bootedOSDigest` on hardReset (QMP system_reset replays cached RAM).
        // Only track pendingVerify if the booted RAM image still matches the active OS on disk.
        let matchesDisk = isBootedDigestMatchingDisk()
        if matchesDisk {
            osStore.recordBootLaunch(layer: activeLayer)
        }
        let refreshedStatus = osStore.status(bundled: bundled, resolved: resolveSource())
        launchBootPendingVerify = matchesDisk && refreshedStatus.bootState.pendingVerify
        state = .starting
        osStatus = refreshedStatus
    }

    func resetOS(rebootIfRunning: Bool = true) async throws -> (status: EmulatorOSStatus, rebooted: Bool) {
        try await coordinator.lifecycleLane.run {
            try await self.resetOSUnlocked(rebootIfRunning: rebootIfRunning)
        }
    }

    @MainActor
    private func resetOSUnlocked(rebootIfRunning: Bool = true) async throws -> (status: EmulatorOSStatus, rebooted: Bool) {
        await drainInitfsSyncQueue(cancelPending: true)
        hotswapRollbackNotice = nil
        lastHotSwap = nil
        let wasRunning = on || process != nil
        if wasRunning && rebootIfRunning {
            await stopAndWaitUnlocked(deactivateHost: false)
        }
        let bundledSource = bundled
        let osWorkspace = HermeticToolchain.shared.osWorkspace
        try await Task.detached(priority: .userInitiated) { [osStore] in
            try osStore.resetOS(bundled: bundledSource)
            if !osWorkspace.isCheckout, osWorkspace.stockRoot != nil {
                try osWorkspace.resetToStock()
            }
        }.value
        hvfStore.clearTransientFailure()
        coordinator.digestCache.invalidate()
        watchdogBannerDismissed = false
        lastActionError = nil
        AppDelegate.shared.promotionService.dismissOSEditsOnStockReset()
        refreshOSStatus()
        var didReboot = false
        if wasRunning && rebootIfRunning {
            startNow()
            didReboot = true
            if case .failed(let why) = state {
                throw EmulatorControlError.internalError(why)
            }
        }
        return (osStore.status(bundled: bundled, resolved: resolveSource()), didReboot)
    }

    func factoryResetDisk(restartIfWasRunning: Bool = false) async throws -> Bool {
        try await coordinator.lifecycleLane.run {
            try await self.factoryResetDiskUnlocked(restartIfWasRunning: restartIfWasRunning)
        }
    }

    @MainActor
    private func factoryResetDiskUnlocked(restartIfWasRunning: Bool = false) async throws -> Bool {
        _ = bumpStopEpoch()
        await drainInitfsSyncQueue(cancelPending: true)
        hotswapRollbackNotice = nil
        lastHotSwap = nil
        let wasRunning = on || process != nil
        if wasRunning {
            await stopAndWaitUnlocked(deactivateHost: true)
        }
        let diskURL = supportDirectory.appendingPathComponent("emulator/emulator.disk")
        let reap = processGuard.reapOrphanIfNeeded(expectedDiskURL: diskURL)
        if reap == .skippedOwnedByLiveInstance {
            throw EmulatorControlError.conflict("Another Violet Agent instance owns this emulator disk.")
        }
        // Disconnect and forget ONLY the emulator pairing (never any paired physical handset).
        if let emuPhone = AppDelegate.shared.emulatorPhone, emuPhone.isEmulator {
            AppDelegate.shared.forget(emuPhone.key)
        }
        try EmulatorOSStore.factoryResetDisk(supportDirectory: supportDirectory)
        hvfStore.clear()
        coordinator.digestCache.invalidate()
        lastActionError = nil
        AppDelegate.shared.promotionService.dismissAllOnFactoryReset()
        refreshOSStatus()
        if restartIfWasRunning && wasRunning {
            startNow()
            return true
        }
        return false
    }

    func applyOS(
        initfsSource: URL?,
        imageSource: URL?,
        planSource: URL?,
        rollbackFloorSource: URL?,
        description: String?,
        rebootIfRunning: Bool = true
    ) async throws -> (status: EmulatorOSStatus, rebooted: Bool) {
        try await coordinator.lifecycleLane.run {
            try await self.applyOSUnlocked(
                initfsSource: initfsSource,
                imageSource: imageSource,
                planSource: planSource,
                rollbackFloorSource: rollbackFloorSource,
                description: description,
                rebootIfRunning: rebootIfRunning
            )
        }
    }

    @MainActor
    private func applyOSUnlocked(
        initfsSource: URL?,
        imageSource: URL?,
        planSource: URL?,
        rollbackFloorSource: URL?,
        description: String?,
        rebootIfRunning: Bool = true
    ) async throws -> (status: EmulatorOSStatus, rebooted: Bool) {
        await drainInitfsSyncQueue(cancelPending: true)
        hotswapRollbackNotice = nil
        lastHotSwap = nil
        let bundledSource = bundled
        let envRoot = Self.envRootURL()
        let chosenRoot = Self.chosenRootURL()
        let localCheckout = AppDelegate.shared.hasLocalCheckout ? AppDelegate.shared.repo : nil
        let status = try await Task.detached(priority: .userInitiated) { [osStore] in
            try osStore.applyOverride(
                initfsSource: initfsSource,
                imageSource: imageSource,
                planSource: planSource,
                rollbackFloorSource: rollbackFloorSource,
                description: description,
                bundled: bundledSource,
                envRoot: envRoot,
                chosenRoot: chosenRoot,
                localCheckout: localCheckout
            )
        }.value
        coordinator.digestCache.invalidate()
        watchdogBannerDismissed = false
        lastActionError = nil
        osStatus = status

        let wasRunning = on || process != nil
        var didReboot = false
        if wasRunning && rebootIfRunning {
            await stopAndWaitUnlocked(deactivateHost: false)
            startNow()
            didReboot = true
            if case .failed(let why) = state {
                throw EmulatorControlError.internalError(why)
            }
        }
        let freshStatus = osStore.status(bundled: bundled, resolved: resolveSource())
        osStatus = freshStatus
        return (freshStatus, didReboot)
    }

    func patchInitfs(
        base: String = "active",
        operation: EmulatorCPIO.PatchOperation,
        rebootIfRunning: Bool = true
    ) async throws -> (status: EmulatorOSStatus, entryCount: Int, byteCount: Int, rebooted: Bool) {
        try await coordinator.lifecycleLane.run {
            try await self.patchInitfsUnlocked(base: base, operation: operation, rebootIfRunning: rebootIfRunning)
        }
    }

    @MainActor
    private func patchInitfsUnlocked(
        base: String = "active",
        operation: EmulatorCPIO.PatchOperation,
        rebootIfRunning: Bool = true
    ) async throws -> (status: EmulatorOSStatus, entryCount: Int, byteCount: Int, rebooted: Bool) {
        await drainInitfsSyncQueue(cancelPending: true)
        hotswapRollbackNotice = nil
        lastHotSwap = nil
        let bundledSource = bundled
        let envRoot = Self.envRootURL()
        let chosenRoot = Self.chosenRootURL()
        let localCheckout = AppDelegate.shared.hasLocalCheckout ? AppDelegate.shared.repo : nil
        let patchResult = try await Task.detached(priority: .userInitiated) { [osStore] in
            try osStore.patchInitfs(
                base: base,
                operation: operation,
                bundled: bundledSource,
                envRoot: envRoot,
                chosenRoot: chosenRoot,
                localCheckout: localCheckout
            )
        }.value
        coordinator.digestCache.invalidate()
        watchdogBannerDismissed = false
        lastActionError = nil
        osStatus = patchResult.status

        let wasRunning = on || process != nil
        var didReboot = false
        if wasRunning && rebootIfRunning {
            await stopAndWaitUnlocked(deactivateHost: false)
            startNow()
            didReboot = true
            if case .failed(let why) = state {
                throw EmulatorControlError.internalError(why)
            }
        }
        let freshStatus = osStore.status(bundled: bundled, resolved: resolveSource())
        osStatus = freshStatus
        return (freshStatus, patchResult.entryCount, patchResult.byteCount, didReboot)
    }

    /// Rebuilds one editable `apps/open/<name>` component using the hermetic toolchain, patches
    /// `apps/<name>` inside `initfs.cpio`, and reboots the emulator cleanly when running.
    @MainActor
    func rebuildAndApplyOSComponent(name: String) async throws -> (build: HermeticBuildResult, entryCount: Int, byteCount: Int, rebooted: Bool) {
        let clean = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard EmulatorOSWorkspace.isValidComponent(clean) else {
            throw EmulatorControlError.invalidRequest("Invalid OS component name '\(name)'.")
        }
        let build = await Task.detached(priority: .userInitiated) {
            HermeticToolchain.shared.osWorkspace.rebuild(component: clean)
        }.value
        guard build.ok, let path = build.path else {
            let reason = build.tail.isEmpty ? "Build failed for \(clean)." : build.tail
            throw EmulatorControlError.internalError(reason)
        }
        let elfData = try Data(contentsOf: URL(fileURLWithPath: path))
        guard !elfData.isEmpty else {
            throw EmulatorControlError.internalError("Built binary for \(clean) at \(path) is empty.")
        }
        if on && ramInspector.isVHSPAvailable(),
           let res = try? await hotSwapApp(name: clean, binaryData: elfData, title: nil, launch: true, persist: true),
           res.ok && !res.rolledBack {
            return (build, 0, elfData.count, false)
        }
        let op = EmulatorCPIO.PatchOperation(setFiles: [(path: "apps/\(clean)", data: elfData, mode: 0o100755)])
        let patched = try await patchInitfs(base: "active", operation: op, rebootIfRunning: true)
        return (build, patched.entryCount, patched.byteCount, patched.rebooted)
    }

    // MARK: - Launch Paths

    private func chooseAccelerator(
        for resolved: ResolvedEmulatorSource,
        policy: EmulatorAccelPolicy,
        forcedAccelerator: EmulatorAccelerator?,
        existingFallbackReason: String?
    ) -> (accel: EmulatorAccelerator?, fingerprint: EmulatorHVFStore.Fingerprint?, fallbackReason: String?, failureReason: String?) {
        let cores = max(1, resolved.plan.cores ?? resolved.manifest.cores)
        if let forcedAccelerator {
            let fp = (forcedAccelerator == .hvf)
                ? EmulatorHVFStore.makeFingerprint(
                    qemuBinary: resolved.qemuBinary,
                    imageBinary: resolved.imageBinary,
                    initfs: resolved.initfs,
                    cores: cores,
                    manifestDigests: resolved.manifest.sha256,
                    usesStockImageDigests: resolved.layer == .stock
                )
                : nil
            return (forcedAccelerator, fp, existingFallbackReason, nil)
        }
        if policy == .tcg {
            return (.tcg, nil, nil, nil)
        }

        let preflight = EmulatorHVFPreflight.check(qemuBinary: resolved.qemuBinary)
        if !preflight.supported {
            let reason = preflight.reason ?? "Apple Hypervisor (HVF) is unavailable."
            if policy == .hvf {
                return (nil, nil, nil, reason)
            }
            return (.tcg, nil, reason, nil)
        }

        let fp = EmulatorHVFStore.makeFingerprint(
            qemuBinary: resolved.qemuBinary,
            imageBinary: resolved.imageBinary,
            initfs: resolved.initfs,
            cores: cores,
            manifestDigests: resolved.manifest.sha256,
            usesStockImageDigests: resolved.layer == .stock
        )
        if policy == .auto {
            let skip = hvfStore.shouldSkipHVF(for: fp)
            if skip.skip {
                return (.tcg, fp, skip.reason ?? "Previous HVF boot failed for this image.", nil)
            }
        }
        return (.hvf, fp, nil, nil)
    }

    private func startWithResolved(
        _ resolved: ResolvedEmulatorSource,
        forcedAccelerator: EmulatorAccelerator? = nil,
        fallbackReason: String? = nil,
        accelOverride: EmulatorAccelPolicy? = nil,
        isFallbackRetry: Bool = false
    ) {
        let policy = accelOverride ?? EmulatorAccelPolicy.resolvePolicy(defaults: AgentIsolation.defaults)
        configuredAccelPolicy = EmulatorAccelPolicy.resolvePolicy(defaults: AgentIsolation.defaults)
        if !isFallbackRetry {
            fallbackAttemptedForSession = false
        }

        let selection = chooseAccelerator(
            for: resolved,
            policy: policy,
            forcedAccelerator: forcedAccelerator,
            existingFallbackReason: fallbackReason
        )
        guard let chosenAccel = selection.accel else {
            activeAccelerator = .tcg
            accelFallbackReason = nil
            state = .failed(selection.failureReason ?? "HVF is unavailable.")
            return
        }

        let fm = FileManager.default
        let sessionUUID = UUID().uuidString
        let dir = fm.temporaryDirectory.appendingPathComponent("violet-emulator-\(sessionUUID.prefix(8))")
        do {
            let expectedDiskURL = supportDirectory
                .appendingPathComponent("emulator", isDirectory: true)
                .appendingPathComponent("emulator.disk")
            let reap = processGuard.reapOrphanIfNeeded(expectedDiskURL: expectedDiskURL)
            if reap == .skippedOwnedByLiveInstance {
                state = .failed("Another Violet Agent instance is using this emulator disk.")
                return
            }

            let storage = try EmulatorStorage(supportDirectory: supportDirectory).prepare()
            if storage.upgradedLegacyDisk {
                NSLog("Violet emulator: upgraded legacy emulator.disk to 1 GiB sparse disk and reset provisioning state.")
            }

            try fm.createDirectory(at: dir, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
            try fm.createDirectory(at: logsDirectory, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
            Self.rotateLogIfNeeded(serialLogURL, maxBytes: Self.maxLogFileBytes)
            Self.rotateLogIfNeeded(qemuLogURL, maxBytes: Self.maxLogFileBytes)
            Self.rotateLogIfNeeded(runtimeLogURL, maxBytes: Self.maxLogFileBytes)
            Self.ensureLogFile(serialLogURL)
            Self.ensureLogFile(qemuLogURL)
            serialLogStartOffset = Self.currentFileSize(serialLogURL)
            runtimeLogStartOffset = Self.currentFileSize(runtimeLogURL)
            qemuLogStartOffset = Self.currentFileSize(qemuLogURL)
            let initfsEntries = (try? EmulatorCPIO.summarizeHeaderOnly(at: resolved.initfs)) ?? []
            launchHasHomeInInitfs = initfsEntries.contains { $0.path == "apps/home" || $0.path.hasPrefix("apps/home/") }
            launchHasAgentInInitfs = initfsEntries.contains { $0.path == "apps/agent" || $0.path.hasPrefix("apps/agent/") }
            launchHasProvisionedState = (EmulatorProvisioner.loadState(in: storage.directory) != nil)
            firstFrameAtUptime = nil
            homeStartedAtUptime = nil
            bootHealthyAtUptime = nil
            pollFrameTimestampsNs.removeAll()
            pollFPS = 0
            watchdogDispatchedForGen = -1
            let launchedOSDigest = computeOSDigest(imageURL: resolved.imageBinary, initfsURL: resolved.initfs)

            let macPubHex = AppDelegate.shared.identity.publicKey.rawRepresentation.hex
            let existingState = EmulatorProvisioner.loadState(in: storage.directory)
            let needsProvisioning = AppDelegate.shared.pairingKeysAvailable
                && (existingState == nil || existingState?.macPublicKeyHex != macPubHex)
            if !needsProvisioning, let existingState {
                AppDelegate.shared.registerProvisionedEmulator(publicKeyHex: existingState.emulatorPublicKeyHex)
            }

            // Prepare same-volume session directory for APFS CoW snapshot clonefile(2).
            let sessionInfo = try? EmulatorSnapshot.makeSessionDirectory(in: storage.directory)
            let sessionDir = sessionInfo?.dir ?? dir
            let ramURL = sessionInfo?.ramURL ?? dir.appendingPathComponent("guest.ram")

            // Check if a valid HVF APFS CoW snapshot exists for instant-resume.
            var snapshotKeyForSession: String? = nil
            var snapshotVMStateToRestore: URL? = nil
            if resolved.layer == .stock,
               !needsProvisioning,
               chosenAccel == .hvf,
               resolved.usesBundledQemu,
               let stockSource = bundled,
               let computed = try? EmulatorSnapshot.computeSnapshotKey(
                   source: stockSource,
                   storage: storage,
                   accelerator: chosenAccel
               ) {
                snapshotKeyForSession = computed.key
                if case .valid(_, _, let snapRAM, let snapVMState) = EmulatorSnapshot.validate(
                    in: storage.directory,
                    snapshotKey: computed.key,
                    storage: storage,
                    expectedRamSize: UInt64(Self.ramSize)
                ) {
                    do {
                        try EmulatorSnapshot.cloneRAMFile(from: snapRAM, to: ramURL)
                        snapshotVMStateToRestore = snapVMState
                        NSLog("Violet emulator: APFS CoW snapshot hit (%@) — restoring instant-resume", computed.key)
                    } catch {
                        NSLog("Violet emulator: snapshot RAM clone failed (%@); falling back to cold boot", error.localizedDescription)
                        try? fm.removeItem(at: ramURL)
                    }
                }
            }

            let isSnapshotRestore = (snapshotVMStateToRestore != nil)
            if !isSnapshotRestore {
                let ramFD = Darwin.open(ramURL.path, O_RDWR | O_CREAT | O_EXCL | O_CLOEXEC, 0o600)
                guard ramFD >= 0 else { throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO) }
                let truncRes = ftruncate(ramFD, Self.ramSize)
                Darwin.close(ramFD)
                guard truncRes == 0 else { throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO) }
                _ = EmulatorShmRing.prepareGuestRAMBeforeLaunch(ramURL: ramURL)
                _ = EmulatorAudioEngine.prepareGuestRAMBeforeLaunch(
                    ramURL: ramURL,
                    muted: audioMuted,
                    volume: audioVolume
                )
            }

            let relay = EmulatorNetRelay(ramURL: ramURL, localCompanionDirectory: AppDelegate.shared.localCompanionDirectory)
            try relay.start(resetOrphanedSlots: isSnapshotRestore, startPaused: isSnapshotRestore)
            netRelay = relay

            let preferredQMP = sessionDir.appendingPathComponent("power.sock")
            let qmpURL = AgentIsolation.shortSocketURL(preferred: preferredQMP, prefix: "vq")
            let qmpRelocated = qmpURL.standardizedFileURL != preferredQMP.standardizedFileURL
            if qmpRelocated {
                try? fm.removeItem(at: qmpURL)
            }

            // Bind event-driven BEL1 frame doorbell listener on a short AF_UNIX socket.
            let preferredBell = sessionDir.appendingPathComponent("bell.sock")
            let bellURL = AgentIsolation.shortSocketURL(preferred: preferredBell, prefix: "vb")
            let bellRelocated = bellURL.standardizedFileURL != preferredBell.standardizedFileURL
            let bellListener = try? DoorbellSocketListener(socketURL: bellURL)
            let effectiveBellURL: URL? = (bellListener != nil) ? bellURL : nil

            let qemuArgs = BundledEmulatorCommand.arguments(
                resolved: resolved,
                storage: storage,
                ramURL: ramURL,
                qmpSocketURL: qmpURL,
                doorbellSocketURL: effectiveBellURL,
                accelerator: chosenAccel,
                incomingDefer: isSnapshotRestore
            )

            let p = Process()
            var readEndToCloseInParent: FileHandle?
            let usingSupervisor: Bool

            if let supervisorBin = resolved.supervisorBinary {
                usingSupervisor = true
                let touchFIFO = dir.appendingPathComponent("touch.fifo")
                guard Darwin.mkfifo(touchFIFO.path, 0o600) == 0 else {
                    throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO)
                }
                let fd = Darwin.open(touchFIFO.path, O_RDWR | O_NONBLOCK | O_CLOEXEC | O_NOFOLLOW)
                guard fd >= 0 else {
                    throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO)
                }
                AgentIsolation.setCloseOnExec(fd)
                setTouchFD(fd)

                let leash = Pipe()
                AgentIsolation.setCloseOnExec(leash.fileHandleForReading.fileDescriptor)
                AgentIsolation.setCloseOnExec(leash.fileHandleForWriting.fileDescriptor)
                leashWriteHandle = leash.fileHandleForWriting
                readEndToCloseInParent = leash.fileHandleForReading

                p.executableURL = supervisorBin
                p.arguments = [
                    "--parent-pid", String(getpid()),
                    "--qmp-socket", qmpURL.path,
                    "--serial-log", serialLogURL.path,
                    "--qemu-log", qemuLogURL.path,
                    "--touch-fifo", touchFIFO.path,
                    "--pid-file", processGuard.pidFileURL.path,
                    "--disk-path", storage.diskURL.path,
                    "--session-dir", dir.path,
                    "--session-uuid", sessionUUID,
                    "--",
                    resolved.qemuBinary.path,
                ] + qemuArgs
                p.standardInput = leash
                p.standardOutput = FileHandle.nullDevice
                p.standardError = try Self.openLogHandleForAppend(qemuLogURL)
            } else {
                usingSupervisor = false
                let stdinPipe = Pipe()
                let writeFD = Darwin.dup(stdinPipe.fileHandleForWriting.fileDescriptor)
                guard writeFD >= 0 else {
                    throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO)
                }
                AgentIsolation.setCloseOnExec(writeFD)
                setTouchFD(writeFD)
                try? stdinPipe.fileHandleForWriting.close()

                p.executableURL = resolved.qemuBinary
                p.arguments = qemuArgs
                p.standardInput = stdinPipe
                p.standardOutput = try Self.openLogHandleForAppend(serialLogURL)
                p.standardError = try Self.openLogHandleForAppend(qemuLogURL)
            }

            p.currentDirectoryURL = storage.directory
            p.environment = [
                "HOME": NSHomeDirectory(),
                "TMPDIR": fm.temporaryDirectory.path,
                "PATH": "/usr/bin:/bin:/usr/sbin:/sbin",
            ]

            let gen = bumpLaunchGeneration()
            let logURLForExit = qemuLogURL

            p.terminationHandler = { [weak self] exitedProc in
                DispatchQueue.main.async {
                    guard let self,
                          self.currentLaunchGeneration() == gen,
                          !self.currentIsStoppingSnapshot(),
                          self.process === exitedProc else { return }
                    self.handleProcessExited(
                        gen: gen,
                        exitCode: exitedProc.terminationStatus,
                        fallbackLogURL: logURLForExit
                    )
                }
            }

            try p.run()
            try? readEndToCloseInParent?.close()

            process = p
            folder = sessionDir
            ramPath = ramURL.path
            activeQMPURL = qmpURL
            activeQMPNeedsCleanup = qmpRelocated
            activeDoorbellURL = effectiveBellURL
            activeDoorbellNeedsCleanup = bellRelocated
            activeSnapshotKey = snapshotKeyForSession
            activeStorage = storage
            snapshotRestoredThisBoot = isSnapshotRestore
            activeSessionUUID = sessionUUID
            activeUsesSupervisor = usingSupervisor
            activeLayer = resolved.layer
            activeResolved = resolved
            activeHVFFingerprint = selection.fingerprint
            activeAccelerator = chosenAccel
            effectiveLaunchPolicy = policy
            accelFallbackReason = selection.fallbackReason
            bootMetrics = EmulatorBootMetrics(accel: chosenAccel.rawValue, firstFrameMs: nil, homeStartedMs: nil, bootHealthyMs: nil)
            awaitingProvisioning = needsProvisioning
            bootHealthyRecorded = false
            bootStartUptime = .now()
            setBootedOSDigest(launchedOSDigest)
            setStoppingSnapshot(false)
            stopping = false
            intentionalRestart = false
            state = .starting
            refreshCachedHostMetadata()

            framebufferPipeline.prepareForGeneration(gen, ramPath: ramURL.path, folder: sessionDir)

            if isSnapshotRestore {
                audioEngine.pauseForVMStop()
            }

            if let bellListener {
                let expectedPID: pid_t? = usingSupervisor ? nil : p.processIdentifier
                doorbellQueue.async { [weak self] in
                    guard let self else { return }
                    self.doorbellSession.onDoorbell = { [weak self] in
                        guard let self else { return }
                        self.framebufferPipeline.noteDoorbellWake(fromDoorbell: true)
                        if self.isLegacyRenderer {
                            DispatchQueue.main.async {
                                self.tick()
                            }
                        } else {
                            DispatchQueue.main.async {
                                if self.state == .starting {
                                    self.tick()
                                }
                            }
                        }
                    }
                    self.doorbellSession.onAudioWakeCheck = { [weak self] in
                        self?.audioEngine.wakeFromDoorbell()
                    }
                    self.doorbellSession.start(listener: bellListener, expectedPeerPID: expectedPID)
                }
            }

            if let vmstateURL = snapshotVMStateToRestore, let snapKey = snapshotKeyForSession {
                let qmpURLSnap = qmpURL
                let ramURLSnap = ramURL
                let storageDirSnap = storage.directory
                snapshotQueue.async { [weak self] in
                    guard let self else { return }
                    let qmp = EmulatorQMP(socketURL: qmpURLSnap)
                    defer { qmp.close() }
                    do {
                        try qmp.connect(timeout: 3.0)
                        try qmp.setMigrateCapability("x-ignore-shared", enabled: true, timeout: 1.5)
                        try qmp.migrateIncoming(fromFile: vmstateURL, timeout: 3.0)
                        _ = EmulatorSnapshot.writeResumeInfo(ramURL: ramURLSnap)
                        try qmp.cont(timeout: 1.5)
                        relay.resume()
                        self.audioEngine.resumeAfterVMCont(fastForward: true)
                        DispatchQueue.main.async {
                            guard self.currentLaunchGeneration() == gen, !self.stopping else { return }
                            let nowUp = DispatchTime.now()
                            self.firstFrameAtUptime = nowUp
                            self.bootMetrics?.firstFrameMs = Self.elapsedMs(from: self.bootStartUptime, to: nowUp)
                            self.state = .running
                            NSLog("Violet emulator: APFS CoW instant-resume complete (%d ms)", self.bootMetrics?.firstFrameMs ?? -1)
                            self.tick()
                        }
                    } catch {
                        NSLog("Violet emulator: instant-resume failed (%@); purging snapshot and falling back to cold boot", error.localizedDescription)
                        EmulatorSnapshot.deleteSnapshot(in: storageDirSnap, key: snapKey)
                        DispatchQueue.main.async {
                            guard self.currentLaunchGeneration() == gen, !self.stopping else { return }
                            Task { @MainActor [weak self] in
                                guard let self else { return }
                                await self.stopAndWait(deactivateHost: false)
                                self.startNow(accelOverride: policy)
                            }
                        }
                    }
                }
            }

            if !usingSupervisor {
                let qPid = p.processIdentifier
                let record = EmulatorProcessGuard.PIDRecord(
                    supervisorPid: 0,
                    qemuPid: qPid,
                    qemuPgid: Darwin.getpgid(qPid),
                    qemuStartTimeUsec: EmulatorProcessGuard.processStartTimeUsec(pid: qPid) ?? 0,
                    diskPath: storage.diskURL.path,
                    qmpSocketPath: qmpURL.path,
                    sessionDir: dir.path,
                    sessionUUID: sessionUUID
                )
                try? processGuard.writePIDRecord(record)
                activePIDRecord = record
            } else {
                activePIDRecord = nil
            }

            _ = ramInspector.attach(ramURL: ramURL)
            audioEngine.attach(ramURL: ramURL, resetStaleToWrite: isSnapshotRestore)
            osStore.recordBootLaunch(layer: resolved.layer)
            let bootStatus = osStore.status(bundled: bundled, resolved: resolved)
            launchBootPendingVerify = bootStatus.bootState.pendingVerify
            osStatus = bootStatus
            AppDelegate.shared.setEmulatorActive(true)
            scheduleTimer(interval: 1.0 / 60)

            if needsProvisioning {
                let desired = EmulatorProvisioner.makeState(existing: existingState, macPublicKeyHex: macPubHex)
                let macName = Host.current().localizedName ?? "Mac"
                let runtimeLogURLSnapshot = runtimeLogURL
                let runtimeOffsetSnapshot = runtimeLogStartOffset
                DispatchQueue.global(qos: .userInitiated).async { [weak self] in
                    let isCancelled: () -> Bool = {
                        guard let self else { return true }
                        return self.isLaunchCancelled(expectedGen: gen)
                    }
                    NSLog("Violet emulator: provisioning virtual Wi-Fi (%@) and local Mac pairing", desired.wifiSSID)
                    let wifiOK = EmulatorProvisioner.pushData(
                        ramURL: ramURL,
                        name: "data/networks",
                        data: EmulatorProvisioner.networksPayload(ssid: desired.wifiSSID),
                        cancelled: isCancelled
                    )
                    let agentOK = wifiOK && EmulatorProvisioner.pushData(
                        ramURL: ramURL,
                        name: "data/agent",
                        data: EmulatorProvisioner.agentPayload(state: desired, macName: macName),
                        cancelled: isCancelled
                    )
                    if wifiOK && agentOK {
                        // Poll runtimeLogURL / OLOG for "usb data-push saved /data/agent" up to 1.5s (min 150ms settle).
                        let minSettleDeadline = Date().addingTimeInterval(0.15)
                        let maxWaitDeadline = Date().addingTimeInterval(1.5)
                        while Date() < maxWaitDeadline {
                            if isCancelled() { break }
                            if let self, self.ramInspector.isAttached {
                                self.ramInspector.drainRuntimeLog(to: runtimeLogURLSnapshot, maxLogBytes: Self.maxLogFileBytes)
                            }
                            if Date() >= minSettleDeadline,
                               Self.logContains(
                                   at: runtimeLogURLSnapshot,
                                   fromOffset: runtimeOffsetSnapshot,
                                   substring: "usb data-push saved /data/agent"
                               ) {
                                break
                            }
                            Thread.sleep(forTimeInterval: 0.05)
                        }
                        guard !isCancelled() else { return }
                        try? EmulatorProvisioner.saveState(desired, in: storage.directory)
                        DispatchQueue.main.async {
                            guard let self, !self.isLaunchCancelled(expectedGen: gen), !self.stopping else { return }
                            NSLog("Violet emulator: provisioning saved; rebooting into paired session")
                            AppDelegate.shared.registerProvisionedEmulator(publicKeyHex: desired.emulatorPublicKeyHex)
                            self.refreshCachedHostMetadata()
                            Task { @MainActor [weak self] in
                                guard let self, !self.isLaunchCancelled(expectedGen: gen), !self.stopping else { return }
                                await self.performProvisioningReboot(gen: gen)
                            }
                        }
                    } else {
                        NSLog("Violet emulator: first-boot provisioning skipped or timed out (wifi=%d agent=%d)", wifiOK ? 1 : 0, agentOK ? 1 : 0)
                        DispatchQueue.main.async {
                            guard let self, self.currentLaunchGeneration() == gen else { return }
                            self.awaitingProvisioning = false
                        }
                    }
                }
            }
        } catch {
            teardown()
            state = .failed("The emulator couldn’t start: \(error.localizedDescription)")
        }
    }

    private func performProvisioningReboot(gen: Int) async {
        await coordinator.lifecycleLane.run {
            await self.performProvisioningRebootUnlocked(gen: gen)
        }
    }

    @MainActor
    private func performProvisioningRebootUnlocked(gen: Int) async {
        guard !isLaunchCancelled(expectedGen: gen), !stopping else { return }
        let priorPolicy = effectiveLaunchPolicy
        await stopAndWaitUnlocked(deactivateHost: false)
        startNow(accelOverride: priorPolicy)
    }

    private func startFromCheckout(_ root: URL, resolved: ResolvedEmulatorSource, accelOverride: EmulatorAccelPolicy? = nil) {
        let fm = FileManager.default
        if !AgentIsolation.isIsolated {
            // Only symlink repo/build/local-companion when running non-isolated against a local checkout.
            let mine = AppDelegate.shared.localCompanionDirectory
            let theirs = root.appendingPathComponent("build/local-companion")
            if theirs.standardizedFileURL != mine.standardizedFileURL,
               (try? fm.destinationOfSymbolicLink(atPath: theirs.path)) != mine.path {
                try? fm.createDirectory(at: mine, withIntermediateDirectories: true)
                if (try? theirs.checkResourceIsReachable()) == true, (try? fm.destinationOfSymbolicLink(atPath: theirs.path)) == nil {
                    try? fm.moveItem(at: theirs, to: theirs.appendingPathExtension("own"))
                }
                try? fm.removeItem(at: theirs)
                try? fm.createSymbolicLink(at: theirs, withDestinationURL: mine)
            }
        }
        let sessionUUID = UUID().uuidString
        let dir = fm.temporaryDirectory.appendingPathComponent("violet-emulator-\(sessionUUID.prefix(8))")
        do {
            try fm.createDirectory(at: dir, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
            try fm.createDirectory(at: logsDirectory, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
            Self.rotateLogIfNeeded(qemuLogURL, maxBytes: Self.maxLogFileBytes)
            Self.ensureLogFile(qemuLogURL)

            let pipe = dir.appendingPathComponent("touch")
            guard mkfifo(pipe.path, 0o600) == 0 else { throw CocoaError(.fileWriteUnknown) }
            let viewer = dir.appendingPathComponent("viewer")
            try """
            #!/bin/sh
            # Violet Agent is the viewer: the RAM path to the app, the app's touches to run.py.
            printf '%s' "$1" > "$VIOLET_VIEWER_RAM"
            exec cat "$VIOLET_VIEWER_TOUCH"
            """.write(to: viewer, atomically: true, encoding: .utf8)
            try fm.setAttributes([.posixPermissions: 0o700], ofItemAtPath: viewer.path)
            let fd = Darwin.open(pipe.path, O_RDWR | O_NONBLOCK | O_CLOEXEC | O_NOFOLLOW)
            guard fd >= 0 else { throw CocoaError(.fileWriteUnknown) }
            AgentIsolation.setCloseOnExec(fd)
            setTouchFD(fd)

            let p = Process()
            if let python = Self.python(in: root) {
                p.executableURL = URL(fileURLWithPath: python)
                p.arguments = ["tools/run.py", viewer.path]
            } else {
                p.executableURL = URL(fileURLWithPath: "/usr/bin/env")
                p.arguments = ["python3", "tools/run.py", viewer.path]
            }
            p.currentDirectoryURL = root
            let policy = accelOverride ?? EmulatorAccelPolicy.resolvePolicy(defaults: AgentIsolation.defaults)
            configuredAccelPolicy = EmulatorAccelPolicy.resolvePolicy(defaults: AgentIsolation.defaults)
            var env = HermeticToolchain.shared.buildEnvironment(base: ProcessInfo.processInfo.environment)
            let parts = (env["PATH"] ?? "/usr/bin:/bin").split(separator: ":").map(String.init)
            let extras = ["/opt/homebrew/bin", "/usr/local/bin"].filter { !parts.contains($0) }
            if !extras.isEmpty {
                env["PATH"] = ((env["VIOLET_TOOLCHAIN_DIR"] ?? "").isEmpty ? extras + parts : parts + extras).joined(separator: ":")
            }
            env["PYTHONDONTWRITEBYTECODE"] = "1"
            env["VIOLET_PHONE_BAND"] = "1"
            env["VIOLET_VIEWER_RAM"] = dir.appendingPathComponent("ram-path").path
            env["VIOLET_VIEWER_TOUCH"] = pipe.path
            env["VIOLET_EMULATOR_ACCEL"] = policy.rawValue
            p.environment = env
            p.standardError = try Self.openLogHandleForAppend(qemuLogURL)
            p.standardOutput = FileHandle.nullDevice

            let gen = bumpLaunchGeneration()
            let logURLForExit = qemuLogURL
            let launchedOSDigest = computeOSDigest(imageURL: resolved.imageBinary, initfsURL: resolved.initfs)
            p.terminationHandler = { [weak self] exitedProc in
                DispatchQueue.main.async {
                    guard let self,
                          self.currentLaunchGeneration() == gen,
                          !self.currentIsStoppingSnapshot(),
                          self.process === exitedProc else { return }
                    self.handleProcessExited(
                        gen: gen,
                        exitCode: exitedProc.terminationStatus,
                        fallbackLogURL: logURLForExit
                    )
                }
            }
            try p.run()
            process = p
            folder = dir
            ramPath = nil
            activeQMPURL = nil
            activeQMPNeedsCleanup = false
            activeSessionUUID = sessionUUID
            activeUsesSupervisor = false
            activeLayer = resolved.layer
            activeResolved = resolved
            activeHVFFingerprint = nil
            effectiveLaunchPolicy = policy
            fallbackAttemptedForSession = false
            let checkoutAccel: EmulatorAccelerator = (policy == .tcg) ? .tcg : (EmulatorHVFPreflight.isHostHypervisorSupported ? .hvf : .tcg)
            activeAccelerator = checkoutAccel
            accelFallbackReason = nil
            bootMetrics = EmulatorBootMetrics(accel: checkoutAccel.rawValue, firstFrameMs: nil, homeStartedMs: nil, bootHealthyMs: nil)
            awaitingProvisioning = false
            bootHealthyRecorded = false
            bootStartUptime = .now()
            firstFrameAtUptime = nil
            bootHealthyAtUptime = nil
            pollFrameTimestampsNs.removeAll()
            pollFPS = 0
            watchdogDispatchedForGen = -1
            serialLogStartOffset = Self.currentFileSize(serialLogURL)
            runtimeLogStartOffset = Self.currentFileSize(runtimeLogURL)
            qemuLogStartOffset = Self.currentFileSize(qemuLogURL)
            let initfsEntries = (try? EmulatorCPIO.summarizeHeaderOnly(at: resolved.initfs)) ?? []
            launchHasHomeInInitfs = initfsEntries.contains { $0.path == "apps/home" || $0.path.hasPrefix("apps/home/") }
            launchHasAgentInInitfs = initfsEntries.contains { $0.path == "apps/agent" || $0.path.hasPrefix("apps/agent/") }
            launchHasProvisionedState = EmulatorProvisioner.loadState(in: supportDirectory.appendingPathComponent("emulator", isDirectory: true)) != nil
            homeStartedAtUptime = nil
            setBootedOSDigest(launchedOSDigest)
            setStoppingSnapshot(false)
            stopping = false
            intentionalRestart = false
            state = .starting
            refreshCachedHostMetadata()
            osStore.recordBootLaunch(layer: resolved.layer)
            let bootStatus = osStore.status(bundled: bundled, resolved: resolved)
            launchBootPendingVerify = bootStatus.bootState.pendingVerify
            osStatus = bootStatus
            AppDelegate.shared.setEmulatorActive(true)
            scheduleTimer(interval: 1.0 / 60)
        } catch {
            teardown()
            state = .failed("The emulator couldn’t start: \(error.localizedDescription)")
        }
    }

    // MARK: - Touch & Gestures

    /// A touch on the screen, normalized x and y from 0 to 1; up when `down` is false.
    func touch(x: Double, y: Double, down: Bool) {
        let px = max(0, min(Self.width - 1, Int(x * Double(Self.width))))
        let py = max(0, min(Self.height - 1, Int(y * Double(Self.height))))
        _ = touchPixel(x: px, y: py, down: down)
    }

    @discardableResult
    func touchPixel(x: Int, y: Int, down: Bool) -> Bool {
        framebufferPipeline.noteDoorbellWake(fromDoorbell: false)
        let px = max(0, min(Self.width - 1, x))
        let py = max(0, min(Self.height - 1, y))
        if ramInspector.shmRing.isDisplayReady {
            inputLock.lock()
            let accepting = inputChannel.acceptingInput
            let state: UInt8
            let tx: Int
            let ty: Int
            if down {
                state = primaryTouchDown ? 2 : 1
                tx = px
                ty = py
                lastTouchX = px
                lastTouchY = py
                primaryTouchDown = true
            } else {
                state = 3
                tx = (x == 0 && y == 0) ? lastTouchX : px
                ty = (x == 0 && y == 0) ? lastTouchY : py
                primaryTouchDown = false
            }
            inputLock.unlock()
            guard accepting else { return false }
            let contact = ShmTouchContact(x: tx, y: ty, slotId: 0, state: state)
            return ramInspector.shmRing.sendTouchFrame(contacts: [contact], resetAll: !down).ok
        }
        var report = [UInt8](repeating: 0, count: 6)
        if down {
            report = [9, UInt8(px >> 4), UInt8(py >> 4), UInt8(((px & 15) << 4) | (py & 15)), 1, 1]
        }
        inputLock.lock()
        defer { inputLock.unlock() }
        guard inputChannel.acceptingInput, inputChannel.touchFD >= 0 else { return false }
        let fd = inputChannel.touchFD
        return report.withUnsafeBytes { raw in
            guard let base = raw.baseAddress else { return false }
            var off = 0
            while off < raw.count {
                let n = Darwin.write(fd, base.advanced(by: off), raw.count - off)
                if n > 0 { off += n }
                else if n < 0 && errno == EINTR { continue }
                else { return false }
            }
            return true
        }
    }

    @discardableResult
    func sendMultiTouch(contacts: [ShmTouchContact], resetAll: Bool = false) -> (ok: Bool, seq: UInt32) {
        guard on, ramInspector.shmRing.isDisplayReady else { return (false, 0) }
        framebufferPipeline.noteDoorbellWake(fromDoorbell: false)
        return ramInspector.shmRing.sendTouchFrame(contacts: contacts, resetAll: resetAll)
    }

    func sendText(_ text: String) async throws -> ShmCmdResult {
        guard on, ramInspector.shmRing.isGuestReady else {
            throw EmulatorControlError.unavailable("Emulator VSHM command ring is not ready.")
        }
        framebufferPipeline.noteDoorbellWake(fromDoorbell: false)
        return await Task.detached(priority: .userInteractive) { [ramInspector] in
            ramInspector.shmRing.pushText(text)
        }.value
    }

    func sendKey(code: UInt16, action: UInt32 = 2) async throws -> ShmCmdResult {
        guard on, ramInspector.shmRing.isGuestReady else {
            throw EmulatorControlError.unavailable("Emulator VSHM command ring is not ready.")
        }
        return await Task.detached(priority: .userInteractive) { [ramInspector] in
            ramInspector.shmRing.sendKey(code: code, action: action)
        }.value
    }

    // Text, corrections and Return must reach the guest in the same order as the Mac events.
    private let keyboardQueue = DispatchQueue(label: "violet.preview.keyboard", qos: .userInitiated)

    private func enqueueKeyboardInput(_ send: @escaping @Sendable (EmulatorShmRing) -> Void) {
        guard on, ramInspector.shmRing.isGuestReady else { return }
        let epoch = currentStopEpoch()
        keyboardQueue.async { [weak self] in
            guard let self, self.currentStopEpoch() == epoch, self.ramInspector.shmRing.isGuestReady else { return }
            send(self.ramInspector.shmRing)
        }
    }

    func sendTextAsync(_ text: String) {
        enqueueKeyboardInput { _ = $0.pushText(text) }
    }

    func sendKeyAsync(_ code: UInt16, action: UInt32 = 2) {
        enqueueKeyboardInput { _ = $0.sendKey(code: code, action: action) }
    }

    private func currentInputSnapshot() -> (accepting: Bool, generation: UInt64) {
        inputLock.lock()
        defer { inputLock.unlock() }
        return (inputChannel.acceptingInput && inputChannel.touchFD >= 0, inputChannel.generation)
    }

    private func isInputChannelActive(expectedGeneration: UInt64) -> Bool {
        inputLock.lock()
        defer { inputLock.unlock() }
        return inputChannel.acceptingInput && inputChannel.touchFD >= 0 && inputChannel.generation == expectedGeneration
    }

    func tap(x: Int, y: Int, holdMs: Int = 60) async throws {
        let snap = currentInputSnapshot()
        guard snap.accepting else { throw EmulatorControlError.conflict("Emulator is not running.") }
        guard touchPixel(x: x, y: y, down: true) else {
            throw EmulatorControlError.unavailable("Touch channel is not ready.")
        }
        let ms = max(10, min(2000, holdMs))
        try? await Task.sleep(for: .milliseconds(ms))
        if isInputChannelActive(expectedGeneration: snap.generation) {
            _ = touchPixel(x: 0, y: 0, down: false)
        }
    }

    func swipe(x1: Int, y1: Int, x2: Int, y2: Int, durationMs: Int = 350) async throws {
        let snap = currentInputSnapshot()
        guard snap.accepting else { throw EmulatorControlError.conflict("Emulator is not running.") }
        let clampedMs = max(60, min(3000, durationMs))
        let steps = max(4, min(24, clampedMs / 25))
        guard touchPixel(x: x1, y: y1, down: true) else {
            throw EmulatorControlError.unavailable("Touch channel is not ready.")
        }
        let stepNs = clampedMs / steps
        for i in 1...steps {
            try? await Task.sleep(for: .milliseconds(stepNs))
            guard isInputChannelActive(expectedGeneration: snap.generation) else {
                throw EmulatorControlError.conflict("Emulator stopped during swipe.")
            }
            let t = Double(i) / Double(steps)
            let cx = Int((Double(x1) + Double(x2 - x1) * t).rounded())
            let cy = Int((Double(y1) + Double(y2 - y1) * t).rounded())
            _ = touchPixel(x: cx, y: cy, down: true)
        }
        try? await Task.sleep(for: .milliseconds(25))
        if isInputChannelActive(expectedGeneration: snap.generation) {
            _ = touchPixel(x: 0, y: 0, down: false)
        }
    }

    func homeGesture() async throws {
        let snap = currentInputSnapshot()
        guard snap.accepting else { throw EmulatorControlError.conflict("Emulator is not running.") }
        if ramInspector.shmRing.isGuestReady {
            let res = await Task.detached(priority: .userInteractive) { [ramInspector] in
                ramInspector.shmRing.goHome()
            }.value
            if !res.ok {
                throw EmulatorControlError.internalError(res.errorMessage ?? "Failed to go Home via VSHM.")
            }
            let telem = ramInspector.shmRing.readTelemetry()
            await MainActor.run { self.shmTelemetry = telem }
            return
        }
        // Matches `targets/qemu/faceplate_viewer.py::swipe_home`.
        guard touchPixel(x: 359, y: 1586, down: true) else {
            throw EmulatorControlError.unavailable("Touch channel is not ready.")
        }
        try? await Task.sleep(for: .milliseconds(100))
        for y in [1520, 1450, 1350, 1200, 1000, 840] {
            guard isInputChannelActive(expectedGeneration: snap.generation) else {
                throw EmulatorControlError.conflict("Emulator stopped during home gesture.")
            }
            _ = touchPixel(x: 359, y: y, down: true)
            try? await Task.sleep(for: .milliseconds(35))
        }
        if isInputChannelActive(expectedGeneration: snap.generation) {
            _ = touchPixel(x: 0, y: 0, down: false)
        }
    }

    // MARK: - Power, Screenshots, Logs, Apps & Data

    func pressPowerKey(holdMs: Int = 120) -> Bool {
        framebufferPipeline.noteDoorbellWake(fromDoorbell: false)
        if holdMs < 400, ramInspector.shmRing.isGuestReady {
            let ok = ramInspector.shmRing.power(op: 2).ok
            let shm = ramInspector.shmRing.readTelemetry()
            shmTelemetry = shm
            updateDisplayStatus(from: shm)
            publishPowerState(ramInspector.readPowerState())
            return ok
        }
        let ok = ramInspector.pressPowerKey(holdMs: holdMs)
        publishPowerState(ramInspector.readPowerState())
        return ok
    }

    func pressPowerKeyAsync(holdMs: Int = 120) async -> Bool {
        framebufferPipeline.noteDoorbellWake(fromDoorbell: false)
        let ok = await ramInspector.pressPowerKeyAsync(holdMs: holdMs)
        publishPowerState(ramInspector.readPowerState())
        return ok
    }

    func wake() -> Bool {
        framebufferPipeline.noteDoorbellWake(fromDoorbell: false)
        var ok = false
        if ramInspector.shmRing.isGuestReady {
            ok = ramInspector.shmRing.power(op: 0).ok
            let shm = ramInspector.shmRing.readTelemetry()
            shmTelemetry = shm
            updateDisplayStatus(from: shm)
        }
        ok = ramInspector.wake() || ok
        publishPowerState(ramInspector.readPowerState())
        return ok
    }

    func setBattery(percent: Int) -> Bool {
        let ok = ramInspector.setBattery(percent: percent)
        publishPowerState(ramInspector.readPowerState())
        return ok
    }

    private func publishPowerState(_ next: EmulatorPowerState?) {
        if Thread.isMainThread {
            powerState = next
        } else {
            DispatchQueue.main.async { [weak self] in
                self?.powerState = next
            }
        }
    }

    func captureScreenshotPNG() -> Data? {
        ramInspector.framebufferPNG()
    }

    @MainActor
    func capturePhoneLinkScreenshotPNG() async throws -> Data {
        guard let tenant = AppDelegate.shared.emulatorTenant, tenant.online else {
            throw EmulatorControlError.unavailable("Emulator PhoneLink is not online.")
        }
        return try await withCheckedThrowingContinuation { cont in
            tenant.capturePhoneScreen { ok, err in
                if ok,
                   let img = tenant.activeMirrorFrame,
                   let tiff = img.tiffRepresentation,
                   let rep = NSBitmapImageRep(data: tiff),
                   let png = rep.representation(using: .png, properties: [:]) {
                    cont.resume(returning: png)
                } else {
                    cont.resume(throwing: EmulatorControlError.unavailable(err ?? "PhoneLink screen unavailable."))
                }
            }
        }
    }

    func readLogsSync(source: String, tail: Int = 200) throws -> (path: String, lines: [String], text: String) {
        let clampedTail = max(1, min(5000, tail))
        let url: URL
        switch source {
        case "serial":
            url = serialLogURL
        case "runtime":
            if ramInspector.isAttached {
                ramInspector.drainRuntimeLog(to: runtimeLogURL, maxLogBytes: Self.maxLogFileBytes)
            }
            url = runtimeLogURL
        case "qemu":
            url = qemuLogURL
        case "host":
            url = supportDirectory.appendingPathComponent("host.log")
        case "agent":
            let tenantSupport: URL?
            if Thread.isMainThread {
                let s = AppDelegate.shared.emulatorTenant?.support
                stateLock.lock()
                cachedEmulatorTenantSupportDir = s
                stateLock.unlock()
                tenantSupport = s
            } else {
                tenantSupport = snapshotHostMetadata().tenantSupportDir
            }
            if let tenantSupport {
                url = tenantSupport.appendingPathComponent("agent.log")
            } else {
                url = supportDirectory.appendingPathComponent("agent.log")
            }
        default:
            throw EmulatorControlError.invalidRequest("Unknown log source '\(source)'. Expected serial|runtime|qemu|host|agent.")
        }

        let lines = Self.readTrailingLines(from: url, count: clampedTail)
        let text = lines.isEmpty ? "" : lines.joined(separator: "\n") + "\n"
        return (url.path, lines, text)
    }

    private func listInitfsSync(base: String = "active") throws -> (path: String, entries: [CPIOEntrySummary]) {
        let initfsURL: URL
        if base == "stock" {
            guard let bundled else { throw EmulatorControlError.unavailable("Stock bundled initfs.cpio is not available.") }
            initfsURL = bundled.initfs
        } else {
            guard let resolved = resolveSource() else {
                throw EmulatorControlError.unavailable("No active emulator OS source found.")
            }
            initfsURL = resolved.initfs
        }
        let entries = try EmulatorCPIO.summarizeHeaderOnly(at: initfsURL)
        return (initfsURL.path, entries)
    }

    @MainActor
    func listAppsSync() -> (online: Bool, freeBytes: Int64?, pythonInstalled: Bool?, apps: [PhoneApp], initfsApps: [(name: String, title: String)]) {
        let initfsApps = Self.readInitfsHomeApps(initfsURL: resolveSource()?.initfs)
        let tenant = AppDelegate.shared.emulatorTenant
        if ramInspector.shmRing.isGuestReady {
            let res = ramInspector.shmRing.listApps()
            if res.ok, let json = res.json, let rawApps = json["apps"] as? [[String: Any]] {
                let initNames = Set(initfsApps.map(\.name))
                let parsed: [PhoneApp] = rawApps.compactMap { row in
                    guard let name = row["name"] as? String else { return nil }
                    let title = (row["title"] as? String) ?? name
                    let running = (row["running"] as? Bool) ?? false
                    let builtIn = name == "home" || name == "settings" || name == "agent" || initNames.contains(name)
                    return PhoneApp(name: name, title: title, bytes: nil, builtIn: builtIn, runningOnPhone: running)
                }
                return (
                    online: true,
                    freeBytes: tenant?.phoneAppsFreeBytes,
                    pythonInstalled: (json["pythonReady"] as? Bool) ?? parsed.contains(where: { $0.name == "python" }),
                    apps: parsed,
                    initfsApps: initfsApps
                )
            }
        }
        if let tenant, tenant.online, tenant.phoneApps.isEmpty && !tenant.phoneAppsSyncing {
            tenant.refreshPhoneApps()
        }
        return (
            online: tenant?.online ?? false,
            freeBytes: tenant?.phoneAppsFreeBytes,
            pythonInstalled: tenant?.phoneAppsPythonInstalled,
            apps: tenant?.phoneApps ?? [],
            initfsApps: initfsApps
        )
    }

    @MainActor
    func launchApp(name: String) async throws -> String? {
        if ramInspector.shmRing.isGuestReady {
            let res = await Task.detached(priority: .userInteractive) { [ramInspector] in
                ramInspector.shmRing.launchApp(name: name)
            }.value
            shmTelemetry = ramInspector.shmRing.readTelemetry()
            if res.ok {
                return (res.json?["path"] as? String) ?? "/apps/\(name)"
            }
            if res.status == -2 || res.status == -22 || res.status == -5 {
                throw EmulatorControlError.notFound(res.errorMessage ?? "Could not launch \(name).")
            }
        }
        guard let tenant = AppDelegate.shared.emulatorTenant, tenant.online else {
            throw EmulatorControlError.unavailable("Emulator PhoneLink is not online yet.")
        }
        return try await withCheckedThrowingContinuation { cont in
            tenant.launchAppDirectly(name) { ok, reason in
                if ok {
                    cont.resume(returning: name)
                } else {
                    cont.resume(throwing: EmulatorControlError.internalError(reason ?? "Could not launch \(name)."))
                }
            }
        }
    }

    @MainActor
    func uninstallApp(name: String) async throws -> String {
        if ramInspector.shmRing.isGuestReady {
            let res = await Task.detached(priority: .userInitiated) { [ramInspector] in
                ramInspector.shmRing.uninstallApp(name: name)
            }.value
            if res.ok {
                AppDelegate.shared.emulatorTenant?.refreshPhoneApps()
                return "Uninstalled \(name)"
            }
            if res.status == -1 || res.status == -22 {
                throw EmulatorControlError.invalidRequest(res.errorMessage ?? "Could not uninstall \(name).")
            }
        }
        guard let tenant = AppDelegate.shared.emulatorTenant, tenant.online else {
            throw EmulatorControlError.unavailable("Emulator PhoneLink is not online yet.")
        }
        return try await withCheckedThrowingContinuation { cont in
            tenant.uninstallPhoneApp(name) { ok, msg in
                if ok {
                    cont.resume(returning: msg)
                } else {
                    cont.resume(throwing: EmulatorControlError.internalError(msg))
                }
            }
        }
    }

    func pushData(relativePath: String, data: Data) throws -> String {
        let trimmed = relativePath.trimmingCharacters(in: .whitespacesAndNewlines)
        let stripped = trimmed.hasPrefix("/") ? String(trimmed.dropFirst()) : trimmed
        let cleanRel = stripped.hasPrefix("data/") ? String(stripped.dropFirst("data/".count)) : stripped
        let segments = cleanRel.split(separator: "/", omittingEmptySubsequences: false)
        guard !cleanRel.isEmpty,
              !cleanRel.hasPrefix("."),
              !cleanRel.contains("\0"),
              segments.allSatisfy({ !$0.isEmpty && $0 != "." && $0 != ".." }) else {
            throw EmulatorControlError.invalidRequest("Unsafe /data relative path '\(relativePath)'.")
        }
        let pushName = "data/\(cleanRel)"
        guard pushName.utf8.count < 192 else {
            throw EmulatorControlError.invalidRequest("Destination path '\(pushName)' exceeds 191 bytes.")
        }
        guard ramInspector.isAttached else {
            throw EmulatorControlError.conflict("Emulator must be running with RAM attached to push /data files.")
        }
        if ramInspector.shmRing.isGuestReady {
            let res = ramInspector.shmRing.pushData(relativePath: cleanRel, data: data)
            guard res.ok else {
                throw EmulatorControlError.internalError(res.errorMessage ?? "Failed to push '\(pushName)' over VSHM.")
            }
            return pushName
        }
        guard ramInspector.pushData(name: pushName, data: data) else {
            throw EmulatorControlError.internalError("Failed to push '\(pushName)' over shared RAM.")
        }
        return pushName
    }

    // MARK: - Checkout Choose / Build

    /// Choose a VioletOS checkout that has the emulator built.
    func choose() {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.prompt = "Use this folder"
        panel.message = "Choose a VioletOS checkout with the emulator built (build/sel4/qemu-aarch64)."
        guard panel.runModal() == .OK, let url = panel.url else { return }
        AgentIsolation.defaults.set(url.path, forKey: "emulatorRoot")
        state = .off
        refreshOSStatus()
        start()
    }

    /// `make qemu-image` in Terminal, when running from a local VioletOS checkout.
    func build() {
        guard AppDelegate.shared.hasLocalCheckout else { choose(); return }
        let repo = AppDelegate.shared.repo
        let script = FileManager.default.temporaryDirectory.appendingPathComponent("Build the VioletOS emulator.command")
        let quoted = "'" + repo.path.replacingOccurrences(of: "'", with: "'\\''") + "'"
        let python = Self.python(in: nil).map { " PYTHON='\($0)'" } ?? ""
        try? "#!/bin/sh\ncd \(quoted) && export PATH=/opt/homebrew/bin:$PATH && make qemu-image\(python)\n".write(to: script, atomically: true, encoding: .utf8)
        try? FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: script.path)
        NSWorkspace.shared.open(script)
    }

    // MARK: - Frame & Watchdog Tick

    private static let frameDumpEnvPath: String? = {
        guard let raw = ProcessInfo.processInfo.environment["VIOLET_EMULATOR_FRAME"], !raw.isEmpty else { return nil }
        return raw
    }()

    private static func elapsedMs(from start: DispatchTime, to end: DispatchTime) -> Int {
        guard end >= start else { return 0 }
        let ns = end.uptimeNanoseconds &- start.uptimeNanoseconds
        return Int(ns / 1_000_000)
    }

    private func recordPresentedFrameTimestamp() {
        let nowNs = DispatchTime.now().uptimeNanoseconds
        pollFrameTimestampsNs.append(nowNs)
        let windowNs: UInt64 = 2_000_000_000
        let cutoff = nowNs > windowNs ? nowNs - windowNs : 0
        pollFrameTimestampsNs.removeAll { $0 < cutoff }
        if pollFrameTimestampsNs.count >= 2,
           let first = pollFrameTimestampsNs.first,
           nowNs > first {
            let spanSec = Double(nowNs - first) / 1_000_000_000.0
            if spanSec > 0.05 {
                pollFPS = Double(pollFrameTimestampsNs.count - 1) / spanSec
            }
        } else {
            pollFPS = Double(pollFrameTimestampsNs.count)
        }
    }

    private func decayIdlePollFPS() {
        let nowNs = DispatchTime.now().uptimeNanoseconds
        let windowNs: UInt64 = 2_000_000_000
        let cutoff = nowNs > windowNs ? nowNs - windowNs : 0
        pollFrameTimestampsNs.removeAll { $0 < cutoff }
        if pollFrameTimestampsNs.isEmpty {
            if pollFPS != 0 { pollFPS = 0 }
        }
    }

    private func dispatchWatchdogFailure(reason: String, serialTail: String, gen: Int) {
        guard watchdogDispatchedForGen != gen else { return }
        watchdogDispatchedForGen = gen
        let expectedStop = currentStopEpoch()
        Task { @MainActor [weak self] in
            await self?.handleWatchdogFailure(
                reason: reason,
                serialTail: serialTail,
                gen: gen,
                expectedStopEpoch: expectedStop
            )
        }
    }

    private func tick() {
        if awaitingProvisioning {
            if Date().timeIntervalSince(lastSlowPoll) >= 0.5 {
                lastSlowPoll = Date()
                if ramInspector.isAttached {
                    ramInspector.drainRuntimeLog(to: runtimeLogURL, maxLogBytes: Self.maxLogFileBytes)
                }
                let gen = launchGeneration
                if let refusal = scanSerialForBootRefusal() {
                    let tail = Self.readTrailingLines(from: serialLogURL, count: 40).joined(separator: "\n")
                    dispatchWatchdogFailure(reason: refusal, serialTail: tail, gen: gen)
                    return
                }
                let elapsedNs = DispatchTime.now().uptimeNanoseconds &- bootStartUptime.uptimeNanoseconds
                let limitNs = UInt64(Self.bootTimeoutSeconds * 1_000_000_000)
                if DispatchTime.now() >= bootStartUptime && elapsedNs >= limitNs {
                    let tail = Self.readTrailingLines(from: serialLogURL, count: 40).joined(separator: "\n")
                    dispatchWatchdogFailure(
                        reason: "Emulator boot timed out after \(Int(Self.bootTimeoutSeconds))s.",
                        serialTail: tail,
                        gen: gen
                    )
                }
            }
            return
        }

        if !ramInspector.isAttached {
            attachRAMIfReady()
        }

        let now = Date()
        let needsLegacyPoll = isLegacyRenderer || state == .starting || frame == nil
        if needsLegacyPoll {
            let force = now.timeIntervalSince(lastFull) > 0.5
            if let polled = ramInspector.pollFramebufferIfChanged(
                lastSeq: lastSeq,
                force: force,
                requireVisibleContent: state == .starting
            ) {
                let hadFrame = (frame != nil)
                lastSeq = polled.seq
                lastFull = now
                frame = polled.image
                pushFrameToSurfaces(polled.image)
                if !hadFrame {
                    objectWillChange.send()
                }
                if polled.seqChanged {
                    recordPresentedFrameTimestamp()
                }
                if state == .starting {
                    state = .running
                    let firstAt = firstFrameAtUptime ?? .now()
                    firstFrameAtUptime = firstAt
                    bootMetrics?.firstFrameMs = Self.elapsedMs(from: bootStartUptime, to: firstAt)
                    NSLog("Violet emulator: first frame (%@, %d ms)", activeAccelerator.rawValue, bootMetrics?.firstFrameMs ?? -1)
                }
                if let out = Self.frameDumpEnvPath,
                   now.timeIntervalSince(lastWritten) > 3 {
                    lastWritten = now
                    let rep = NSBitmapImageRep(cgImage: polled.image)
                    if let pngData = rep.representation(using: .png, properties: [:]) {
                        try? Self.writeDataAtomically(pngData, to: URL(fileURLWithPath: out), permissions: 0o644)
                    }
                }
            }
        }

        if ramInspector.isAttached, (diagnostics.isObserving || lastHotSwap != nil),
           now.timeIntervalSince(lastHotswapPoll) >= 0.25 {
            lastHotswapPoll = now
            pollVHSPStateAndHandleRollback()
        }

        if now.timeIntervalSince(lastSlowPoll) >= 0.5 {
            lastSlowPoll = now
            decayIdlePollFPS()
            refreshCachedHostMetadata()
            if ramInspector.isAttached {
                ramInspector.drainRuntimeLog(to: runtimeLogURL, maxLogBytes: Self.maxLogFileBytes)
                let shm = ramInspector.shmRing.readTelemetry()
                updateDisplayStatus(from: shm)
                if diagnostics.isObserving {
                    diagnostics.compositorTelemetry = ramInspector.readCompositorTelemetry()
                    diagnostics.powerState = ramInspector.readPowerState()
                    diagnostics.shmTelemetry = shm
                } else if !bootHealthyRecorded {
                    diagnostics.compositorTelemetry = ramInspector.readCompositorTelemetry()
                }
                let bootGen = currentLaunchGeneration()
                if !awaitingProvisioning, state == .running, ramInspector.shmRing.isGuestReady, twinAppliedLaunchGeneration != bootGen {
                    twinAppliedLaunchGeneration = bootGen
                    Task.detached(priority: .utility) {
                        await AppDelegate.shared.phoneTwinSync.reapplyCachedMirrorIfNeeded()
                    }
                }
            }
            if !bootHealthyRecorded {
                checkBootWatchdog()
            }
            maybeCaptureSnapshotAfterHealthyBoot()

            // Once Metal is running and boot is healthy, step down from 60 Hz to a 1 Hz housekeeping tick.
            if !isLegacyRenderer && state == .running && !awaitingProvisioning && bootHealthyRecorded {
                scheduleTimer(interval: 1.0)
            }
        }
    }

    private func maybeCaptureSnapshotAfterHealthyBoot() {
        let gen = currentLaunchGeneration()
        guard bootHealthyRecorded,
              state == .running,
              !stopping,
              !awaitingProvisioning,
              activeAccelerator == .hvf,
              activeLayer == .stock,
              !snapshotRestoredThisBoot,
              !snapshotCaptureInFlight,
              snapshotCapturedForGen != gen,
              let snapKey = activeSnapshotKey,
              let storage = activeStorage,
              let qmpURL = activeQMPURL,
              let ramPathStr = ramPath,
              EmulatorSnapshot.hasSufficientDiskSpace(at: storage.directory) else {
            return
        }
        snapshotCaptureInFlight = true
        snapshotCapturedForGen = gen
        let ramURL = URL(fileURLWithPath: ramPathStr)
        let relayRef = netRelay
        snapshotQueue.async { [weak self] in
            defer {
                DispatchQueue.main.async {
                    self?.snapshotCaptureInFlight = false
                }
            }
            guard let self, !self.isLaunchCancelled(expectedGen: gen) else { return }
            let fm = FileManager.default
            let stagingDir = storage.directory.appendingPathComponent("snapshots/.staging-\(UUID().uuidString.prefix(8))", isDirectory: true)
            let qmp = EmulatorQMP(socketURL: qmpURL)
            var vmPaused = false
            defer {
                if vmPaused {
                    try? qmp.cont(timeout: 1.5)
                    relayRef?.resume()
                    self.audioEngine.resumeAfterVMCont(fastForward: false)
                }
                qmp.close()
                try? fm.removeItem(at: stagingDir)
            }
            do {
                try EmulatorSnapshot.ensureDirectories(in: storage.directory)
                try fm.createDirectory(at: stagingDir, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
                try qmp.connect(timeout: 2.0)
                try qmp.stop(timeout: 1.5)
                vmPaused = true
                relayRef?.pause()
                self.audioEngine.pauseForVMStop()

                let stagingVMState = stagingDir.appendingPathComponent("state.vmstate")
                let stagingRAM = stagingDir.appendingPathComponent("ram.bin")
                try qmp.setMigrateCapability("x-ignore-shared", enabled: true, timeout: 1.5)
                try qmp.migrate(toFile: stagingVMState, timeout: 5.0)
                try EmulatorSnapshot.cloneRAMFile(from: ramURL, to: stagingRAM)

                let vmstateSHA = try EmulatorSnapshot.sha256Hex(of: stagingVMState)
                let diskSHA = try EmulatorSnapshot.sha256Hex(of: storage.diskURL)
                let pkgSHA = try EmulatorSnapshot.sha256Hex(of: storage.packagesURL)
                let vmstateBytes = ((try? fm.attributesOfItem(atPath: stagingVMState.path)[.size]) as? NSNumber)?.uint64Value ?? 0

                try qmp.cont(timeout: 1.5)
                relayRef?.resume()
                self.audioEngine.resumeAfterVMCont(fastForward: false)
                vmPaused = false

                let diskBytes = ((try? fm.attributesOfItem(atPath: storage.diskURL.path)[.size]) as? NSNumber)?.uint64Value ?? 0
                let pkgBytes = ((try? fm.attributesOfItem(atPath: storage.packagesURL.path)[.size]) as? NSNumber)?.uint64Value ?? 0

                let meta = EmulatorSnapshot.Metadata(
                    schemaVersion: EmulatorSnapshot.schemaVersion,
                    snapshotKey: snapKey,
                    accel: EmulatorAccelerator.hvf.rawValue,
                    diskSHA256: diskSHA,
                    diskBytes: diskBytes,
                    packagesSHA256: pkgSHA,
                    packagesBytes: pkgBytes,
                    vmstateSHA256: vmstateSHA,
                    vmstateBytes: vmstateBytes,
                    ramSize: UInt64(Self.ramSize),
                    createdAtUnix: Int64(Date().timeIntervalSince1970)
                )
                let metaURL = stagingDir.appendingPathComponent("meta.json")
                try JSONEncoder().encode(meta).write(to: metaURL, options: .atomic)
                let targetDir = EmulatorSnapshot.snapshotDirectory(in: storage.directory, key: snapKey)
                try EmulatorSnapshot.publishAtomically(stagingDir: stagingDir, to: targetDir)
                EmulatorSnapshot.pruneStaleSnapshots(in: storage.directory, keepingKey: snapKey)
                NSLog("Violet emulator: captured APFS CoW snapshot (%@, vmstate=%llu bytes)", snapKey, vmstateBytes)
            } catch {
                NSLog("Violet emulator: snapshot capture skipped (%@)", error.localizedDescription)
            }
        }
    }

    private func attachRAMIfReady() {
        let path: String?
        if let direct = ramPath {
            path = direct
        } else if let folder,
                  let reported = try? String(contentsOf: folder.appendingPathComponent("ram-path"), encoding: .utf8)
                      .trimmingCharacters(in: .whitespacesAndNewlines),
                  !reported.isEmpty {
            path = reported
        } else {
            path = nil
        }
        guard let path else { return }
        let pathURL = URL(fileURLWithPath: path)
        _ = ramInspector.attach(ramURL: pathURL)
        audioEngine.attach(ramURL: pathURL, resetStaleToWrite: snapshotRestoredThisBoot)
        framebufferPipeline.updateRamPath(path, generation: currentLaunchGeneration())
    }

    private func checkBootWatchdog() {
        let gen = currentLaunchGeneration()
        if let refusal = scanSerialForBootRefusal() {
            let tail = Self.readTrailingLines(from: serialLogURL, count: 40).joined(separator: "\n")
            dispatchWatchdogFailure(reason: refusal, serialTail: tail, gen: gen)
            return
        }

        let runtimeText = readLogText(at: runtimeLogURL, fromOffset: runtimeLogStartOffset)
        let homeStarted = runtimeText.contains("started /apps/home as pid ")
        if homeStarted && homeStartedAtUptime == nil {
            let nowUp = DispatchTime.now()
            homeStartedAtUptime = nowUp
            bootMetrics?.homeStartedMs = Self.elapsedMs(from: bootStartUptime, to: nowUp)
        }

        if !bootHealthyRecorded {
            let displayAlive = (state == .running)
                || (ramInspector.readDirtyState()?.hasMagic == true)
                || ramInspector.hasVisiblePixels()
            let emulatorOnline = AppDelegate.shared.emulatorTenant?.online ?? false

            if launchBootPendingVerify {
                if !launchHasHomeInInitfs {
                    let tail = Self.readTrailingLines(from: serialLogURL, count: 40).joined(separator: "\n")
                    dispatchWatchdogFailure(reason: "initfs.cpio missing apps/home", serialTail: tail, gen: gen)
                    return
                }

                let serialText = readLogText(at: serialLogURL, fromOffset: serialLogStartOffset)
                if let failureReason = detectUserspaceBootFailure(runtimeText: runtimeText, serialText: serialText) {
                    let tail = Self.readTrailingLines(from: serialLogURL, count: 40).joined(separator: "\n")
                    dispatchWatchdogFailure(reason: failureReason, serialTail: tail, gen: gen)
                    return
                }

                let requiresOnlineAgent = launchHasAgentInInitfs && launchHasProvisionedState
                let livenessSatisfied: Bool
                if requiresOnlineAgent {
                    livenessSatisfied = emulatorOnline && homeStarted && displayAlive
                } else if state == .running,
                          !awaitingProvisioning,
                          ramInspector.hasOLOGActivity(),
                          homeStarted,
                          (compositorTelemetry?.frames ?? 0) > 5,
                          let frameAt = firstFrameAtUptime {
                    let dwellNs = DispatchTime.now().uptimeNanoseconds &- frameAt.uptimeNanoseconds
                    livenessSatisfied = DispatchTime.now() >= frameAt && dwellNs >= 4_000_000_000
                } else {
                    livenessSatisfied = false
                }

                if livenessSatisfied {
                    let nowUp = DispatchTime.now()
                    bootHealthyRecorded = true
                    bootHealthyAtUptime = nowUp
                    bootMetrics?.bootHealthyMs = Self.elapsedMs(from: bootStartUptime, to: nowUp)
                    launchBootPendingVerify = false
                    if activeAccelerator == .hvf, let fp = activeHVFFingerprint {
                        hvfStore.recordHealthy(fingerprint: fp)
                    }
                    // Red-Team #17: only mark disk OS healthy if the running QEMU matches the active disk OS.
                    if isBootedDigestMatchingDisk() {
                        osStore.recordBootHealthy()
                        refreshOSStatus()
                    }
                    return
                }
            } else {
                let guestAlive = ramInspector.hasOLOGActivity() || emulatorOnline
                if displayAlive && guestAlive {
                    let nowUp = DispatchTime.now()
                    bootHealthyRecorded = true
                    bootHealthyAtUptime = nowUp
                    bootMetrics?.bootHealthyMs = Self.elapsedMs(from: bootStartUptime, to: nowUp)
                    if activeAccelerator == .hvf, let fp = activeHVFFingerprint {
                        hvfStore.recordHealthy(fingerprint: fp)
                    }
                    if isBootedDigestMatchingDisk() {
                        osStore.recordBootHealthy()
                        refreshOSStatus()
                    }
                    return
                }
            }

            let elapsedNs = DispatchTime.now().uptimeNanoseconds &- bootStartUptime.uptimeNanoseconds
            let limitNs = UInt64(Self.bootTimeoutSeconds * 1_000_000_000)
            if DispatchTime.now() >= bootStartUptime && elapsedNs >= limitNs {
                let tail = Self.readTrailingLines(from: serialLogURL, count: 40).joined(separator: "\n")
                dispatchWatchdogFailure(
                    reason: "Emulator boot timed out after \(Int(Self.bootTimeoutSeconds))s.",
                    serialTail: tail,
                    gen: gen
                )
            }
        }
    }

    private func detectUserspaceBootFailure(runtimeText: String, serialText: String) -> String? {
        if !launchHasHomeInInitfs {
            return "initfs.cpio missing apps/home"
        }
        if serialText.contains("VioletOS loader: boot refused") {
            return "VioletOS loader: boot refused"
        }
        if runtimeText.contains("could not start Home:") || runtimeText.contains("could not start /apps/home") {
            return "Custom initfs.cpio failed to launch /apps/home."
        }
        if launchHasAgentInInitfs && launchHasProvisionedState && runtimeText.contains("could not start the agent:") {
            return "Custom initfs.cpio failed to launch /apps/agent."
        }
        for line in runtimeText.split(separator: "\n") {
            if line.contains("/apps/home (pid ")
                && (line.contains("exited with status") || line.contains("fault ") || line.contains("bad memory access") || line.contains(": closed")) {
                return "Custom /apps/home terminated unexpectedly during boot."
            }
        }
        return nil
    }

    private func readLogText(at url: URL, fromOffset offset: UInt64) -> String {
        guard let fh = try? FileHandle(forReadingFrom: url) else { return "" }
        defer { try? fh.close() }
        let fileSize = (try? fh.seekToEnd()) ?? 0
        guard fileSize > offset else { return "" }
        try? fh.seek(toOffset: offset)
        let chunk = (try? fh.read(upToCount: 256 * 1024)) ?? Data()
        return String(decoding: chunk, as: UTF8.self)
    }

    @MainActor
    private func performHVFFallbackToTCG(
        expectedGen: Int,
        expectedStopEpoch: UInt64,
        resolved: ResolvedEmulatorSource,
        policy: EmulatorAccelPolicy,
        reason: String
    ) async {
        guard !isLaunchCancelled(expectedGen: expectedGen),
              currentStopEpoch() == expectedStopEpoch,
              !stopping,
              !intentionalRestart else {
            return
        }
        await coordinator.lifecycleLane.run {
            await self.performHVFFallbackToTCGUnlocked(
                expectedGen: expectedGen,
                expectedStopEpoch: expectedStopEpoch,
                resolved: resolved,
                policy: policy,
                reason: reason
            )
        }
    }

    @MainActor
    private func performHVFFallbackToTCGUnlocked(
        expectedGen: Int,
        expectedStopEpoch: UInt64,
        resolved: ResolvedEmulatorSource,
        policy: EmulatorAccelPolicy,
        reason: String
    ) async {
        guard !isLaunchCancelled(expectedGen: expectedGen),
              currentStopEpoch() == expectedStopEpoch,
              !stopping,
              !intentionalRestart else {
            return
        }
        fallbackAttemptedForSession = true
        let fbReason = "HVF unavailable (\(reason)); running on TCG."
        NSLog("Violet emulator: %@", fbReason)
        startWithResolved(
            resolved,
            forcedAccelerator: .tcg,
            fallbackReason: fbReason,
            accelOverride: policy,
            isFallbackRetry: true
        )
    }

    @MainActor
    private func handleWatchdogFailure(
        reason: String,
        serialTail: String,
        gen: Int,
        expectedStopEpoch: UInt64
    ) async {
        guard !isLaunchCancelled(expectedGen: gen),
              currentStopEpoch() == expectedStopEpoch,
              !stopping,
              !intentionalRestart,
              !bootHealthyRecorded else {
            return
        }
        await coordinator.lifecycleLane.run {
            await self.handleWatchdogFailureUnlocked(
                reason: reason,
                serialTail: serialTail,
                gen: gen,
                expectedStopEpoch: expectedStopEpoch
            )
        }
    }

    @MainActor
    private func handleWatchdogFailureUnlocked(
        reason: String,
        serialTail: String,
        gen: Int,
        expectedStopEpoch: UInt64
    ) async {
        guard !isLaunchCancelled(expectedGen: gen),
              currentStopEpoch() == expectedStopEpoch,
              !stopping,
              !intentionalRestart,
              !bootHealthyRecorded else {
            return
        }

        if activeAccelerator == .hvf,
           effectiveLaunchPolicy == .auto,
           !fallbackAttemptedForSession,
           let resolvedForRetry = activeResolved {
            let fp = activeHVFFingerprint
            let pendingVerify = launchBootPendingVerify
            let policy = effectiveLaunchPolicy
            await stopAndWaitUnlocked(deactivateHost: false)
            guard !isLaunchCancelled(expectedGen: gen),
                  currentStopEpoch() == expectedStopEpoch,
                  !stopping,
                  !intentionalRestart else {
                return
            }
            if let fp {
                let kind: EmulatorHVFStore.FailureKind = reason.contains("timed out")
                    ? .watchdogTimeout
                    : (reason.contains("boot refused") ? .bootRefusal : .bootFailure)
                hvfStore.recordFailure(
                    fingerprint: fp,
                    kind: kind,
                    reason: reason,
                    isOverridePendingVerify: pendingVerify
                )
            }
            fallbackAttemptedForSession = true
            let fbReason = "HVF boot failed (\(reason)); fell back to TCG."
            NSLog("Violet emulator: %@", fbReason)
            startWithResolved(
                resolvedForRetry,
                forcedAccelerator: .tcg,
                fallbackReason: fbReason,
                accelOverride: policy,
                isFallbackRetry: true
            )
            return
        }

        let matchesDisk = isBootedDigestMatchingDisk()
        await stopAndWaitUnlocked(deactivateHost: true)
        var reverted = false
        if matchesDisk {
            reverted = osStore.recordBootFailure(reason: reason, serialTail: serialTail, maxAttempts: 2)
            if reverted {
                hvfStore.clearTransientFailure()
                coordinator.digestCache.invalidate()
                watchdogBannerDismissed = false
            }
        }
        refreshOSStatus()
        state = .failed(reverted ? "\(reason) (auto-reverted to previous/stock OS)" : reason)
    }

    @MainActor
    private func handleProcessExited(gen: Int, exitCode: Int32, fallbackLogURL: URL) {
        guard currentLaunchGeneration() == gen, !currentIsStoppingSnapshot() else { return }

        if ramInspector.isAttached {
            ramInspector.drainRuntimeLog(to: runtimeLogURL, maxLogBytes: Self.maxLogFileBytes)
        }

        let wasStopping = stopping
        let wasIntentional = intentionalRestart
        let wasHealthy = bootHealthyRecorded
        let matchesDisk = isBootedDigestMatchingDisk()
        let refusal = scanSerialForBootRefusal()
        let serialTail = Self.readTrailingLines(from: serialLogURL, count: 40).joined(separator: "\n")
        let qemuText = readLogText(at: fallbackLogURL, fromOffset: qemuLogStartOffset)
        var qemuLines = qemuText.components(separatedBy: "\n").filter { !$0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
        if qemuLines.count > 4 { qemuLines = Array(qemuLines.suffix(4)) }
        let qemuTail = qemuLines.joined(separator: " ")

        let canFallbackToTCG = (activeAccelerator == .hvf)
            && !wasHealthy
            && !wasStopping
            && !wasIntentional
            && effectiveLaunchPolicy == .auto
            && !fallbackAttemptedForSession
            && activeResolved != nil

        if canFallbackToTCG, let resolvedForRetry = activeResolved {
            let expectedStop = currentStopEpoch()
            let fp = activeHVFFingerprint
            let pendingVerify = launchBootPendingVerify
            let policy = effectiveLaunchPolicy
            let reason: String
            if let refusal {
                reason = refusal
            } else if !qemuTail.isEmpty {
                reason = String(qemuTail.prefix(220))
            } else {
                reason = "HVF exited (status \(exitCode))."
            }
            if let fp {
                hvfStore.recordFailure(
                    fingerprint: fp,
                    kind: refusal != nil ? .bootRefusal : .hypervisorExit,
                    reason: reason,
                    isOverridePendingVerify: pendingVerify
                )
            }
            teardown(deactivateHost: false)
            stopping = false
            intentionalRestart = false
            state = .starting
            Task { @MainActor [weak self] in
                await self?.performHVFFallbackToTCG(
                    expectedGen: gen,
                    expectedStopEpoch: expectedStop,
                    resolved: resolvedForRetry,
                    policy: policy,
                    reason: reason
                )
            }
            return
        }

        teardown(deactivateHost: !wasIntentional)

        if wasStopping || wasIntentional {
            state = .off
            stopping = false
            setStoppingSnapshot(false)
            intentionalRestart = false
            return
        }

        let reason: String
        if let refusal {
            reason = refusal
        } else if !qemuTail.isEmpty {
            reason = String(qemuTail.prefix(220))
        } else {
            reason = "The emulator stopped unexpectedly (status \(exitCode))."
        }

        var reverted = false
        if !wasHealthy && matchesDisk {
            reverted = osStore.recordBootFailure(reason: reason, serialTail: serialTail, maxAttempts: 2)
            if reverted {
                hvfStore.clearTransientFailure()
                coordinator.digestCache.invalidate()
                watchdogBannerDismissed = false
            }
        }
        refreshOSStatus()
        state = .failed(reverted ? "\(reason) (auto-reverted to previous/stock OS)" : reason)
        stopping = false
        setStoppingSnapshot(false)
        intentionalRestart = false
    }

    private func scanSerialForBootRefusal() -> String? {
        guard let fh = try? FileHandle(forReadingFrom: serialLogURL) else { return nil }
        defer { try? fh.close() }
        let fileSize = (try? fh.seekToEnd()) ?? 0
        guard fileSize > serialLogStartOffset else { return nil }
        try? fh.seek(toOffset: serialLogStartOffset)
        let chunk = (try? fh.read(upToCount: 256 * 1024)) ?? Data()
        let text = String(decoding: chunk, as: UTF8.self)
        for line in text.split(separator: "\n") where line.contains("VioletOS loader: boot refused") {
            return String(line).trimmingCharacters(in: .whitespacesAndNewlines)
        }
        return nil
    }

    // MARK: - Helpers & Teardown

    private func syncInputChannelAccepting() {
        let shouldAccept = !stopping && (state == .starting || state == .running)
        inputLock.lock()
        inputChannel.acceptingInput = shouldAccept
        inputLock.unlock()
    }

    private func setTouchFD(_ fd: Int32) {
        ramInspector.shmRing.setDoorbellFD(fd)
        inputLock.lock()
        let old = inputChannel.touchFD
        inputChannel.touchFD = fd
        inputChannel.generation &+= 1
        primaryTouchDown = false
        inputLock.unlock()
        if old >= 0 {
            Darwin.close(old)
        }
    }

    private func closeTouchFD() {
        inputLock.lock()
        inputChannel.acceptingInput = false
        let old = inputChannel.touchFD
        inputChannel.touchFD = -1
        inputChannel.generation &+= 1
        inputLock.unlock()
        if old >= 0 {
            Darwin.close(old)
        }
    }

    private func closeLeashPipe() {
        try? leashWriteHandle?.close()
        leashWriteHandle = nil
    }

    private func teardown(deactivateHost: Bool = true) {
        timer?.invalidate()
        timer = nil
        timerInterval = 0
        displayStatus = EmulatorDisplayStatus()
        doorbellQueue.async { [weak self] in
            self?.doorbellSession.stop()
        }
        framebufferPipeline.resetGeneration()
        if activeDoorbellNeedsCleanup, let bell = activeDoorbellURL {
            try? FileManager.default.removeItem(at: bell)
        }
        activeDoorbellURL = nil
        activeDoorbellNeedsCleanup = false
        activeSnapshotKey = nil
        activeStorage = nil
        snapshotRestoredThisBoot = false
        if ramInspector.isAttached {
            ramInspector.drainRuntimeLog(to: runtimeLogURL, maxLogBytes: Self.maxLogFileBytes)
        }
        ramInspector.detach()
        audioEngine.detachSync()
        audioTelemetry = .empty
        lastObservedRollbackSeq = 0
        vhspReady = false
        netRelay?.stop()
        netRelay = nil
        frame = nil
        pushFrameToSurfaces(nil)
        compositorTelemetry = nil
        powerState = nil
        pollFPS = 0
        pollFrameTimestampsNs.removeAll()
        shmTelemetry = nil
        closeTouchFD()
        closeLeashPipe()
        process = nil
        ramPath = nil
        awaitingProvisioning = false
        setBootedOSDigest(nil)
        if activeQMPNeedsCleanup, let qmp = activeQMPURL {
            try? FileManager.default.removeItem(at: qmp)
            let parent = qmp.deletingLastPathComponent()
            if (try? FileManager.default.contentsOfDirectory(atPath: parent.path))?.isEmpty == true {
                try? FileManager.default.removeItem(at: parent)
            }
        }
        activeQMPURL = nil
        activeQMPNeedsCleanup = false
        activeUsesSupervisor = false
        if let sid = activeSessionUUID {
            processGuard.removePIDRecord(matchingSessionUUID: sid)
        }
        activeSessionUUID = nil
        activePIDRecord = nil
        if let folder {
            try? FileManager.default.removeItem(at: folder)
        }
        folder = nil
        lastSeq = .max
        if deactivateHost {
            activeResolved = nil
            activeHVFFingerprint = nil
            fallbackAttemptedForSession = false
            AppDelegate.shared.setEmulatorActive(false)
        }
    }

    private static func ensureLogFile(_ url: URL) {
        let fm = FileManager.default
        if !fm.fileExists(atPath: url.path) {
            fm.createFile(atPath: url.path, contents: nil, attributes: [.posixPermissions: 0o600])
        }
    }

    private static func rotateLogIfNeeded(_ url: URL, maxBytes: Int) {
        let fm = FileManager.default
        guard let attrs = try? fm.attributesOfItem(atPath: url.path),
              let size = (attrs[.size] as? NSNumber)?.intValue,
              size > maxBytes else {
            return
        }
        let rotated = url.appendingPathExtension("1")
        try? fm.removeItem(at: rotated)
        if (try? fm.moveItem(at: url, to: rotated)) == nil {
            try? fm.removeItem(at: url)
        }
    }

    private static func currentFileSize(_ url: URL) -> UInt64 {
        let attrs = try? FileManager.default.attributesOfItem(atPath: url.path)
        return (attrs?[.size] as? NSNumber)?.uint64Value ?? 0
    }

    private static func openLogHandleForAppend(_ url: URL) throws -> FileHandle {
        let fd = Darwin.open(url.path, O_WRONLY | O_CREAT | O_APPEND | O_CLOEXEC, 0o600)
        guard fd >= 0 else {
            throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO)
        }
        AgentIsolation.setCloseOnExec(fd)
        return FileHandle(fileDescriptor: fd, closeOnDealloc: true)
    }

    private static func readTrailingLines(from url: URL, count: Int) -> [String] {
        guard let fh = try? FileHandle(forReadingFrom: url) else { return [] }
        defer { try? fh.close() }
        let fileSize = (try? fh.seekToEnd()) ?? 0
        guard fileSize > 0 else { return [] }
        let maxRead: UInt64 = 512 * 1024
        let start = fileSize > maxRead ? (fileSize - maxRead) : 0
        try? fh.seek(toOffset: start)
        let data = (try? fh.readToEnd()) ?? Data()
        var text = String(decoding: data, as: UTF8.self)
        if start > 0, let firstNL = text.firstIndex(of: "\n") {
            text = String(text[text.index(after: firstNL)...])
        }
        var lines = text.components(separatedBy: "\n")
        if lines.last == "" { lines.removeLast() }
        if lines.count <= count { return lines }
        return Array(lines.suffix(count))
    }

    private static func readInitfsHomeApps(initfsURL: URL?) -> [(name: String, title: String)] {
        guard let initfsURL,
              let home = try? EmulatorCPIO.readEntry(named: "apps/.home", in: initfsURL),
              let text = String(data: home.data, encoding: .utf8) else {
            return []
        }
        var out: [(name: String, title: String)] = []
        for line in text.split(separator: "\n", omittingEmptySubsequences: true) {
            let parts = line.split(separator: "\t", maxSplits: 1, omittingEmptySubsequences: false)
            guard parts.count == 2 else { continue }
            out.append((String(parts[0]), String(parts[1])))
        }
        return out
    }

    private static func isBuiltInInitfsApp(name: String, initfsURL: URL) -> Bool {
        guard let entries = try? EmulatorCPIO.summarizeHeaderOnly(at: initfsURL) else { return false }
        return entries.contains { $0.path == "apps/\(name)" || $0.path.hasPrefix("apps/\(name)/") }
    }

    func listInitfsAppNames() -> [String] {
        guard let initfsURL = resolveSource()?.initfs,
              let entries = try? EmulatorCPIO.summarize(at: initfsURL) else {
            return []
        }
        var names: [String] = []
        for entry in entries where !entry.isDirectory && entry.isExecutable && entry.path.hasPrefix("apps/") {
            let tail = String(entry.path.dropFirst("apps/".count))
            guard !tail.isEmpty, !tail.contains("/"), !tail.hasPrefix(".") else { continue }
            names.append(tail)
        }
        return names.sorted()
    }

    @MainActor
    func clearHotSwapNotice() {
        hotswapRollbackNotice = nil
    }

    @MainActor
    func hotSwapApp(
        name: String,
        binaryData: Data,
        title: String? = nil,
        launch: Bool = true,
        persist: Bool = true
    ) async throws -> EmulatorHotSwapResult {
        let cleanName = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !cleanName.isEmpty,
              !cleanName.contains("/"),
              !cleanName.contains(".."),
              !cleanName.contains("\t"),
              !cleanName.contains("\n"),
              !cleanName.hasPrefix(".") else {
            throw EmulatorControlError.invalidRequest("Invalid hot-swap app name '\(name)'.")
        }
        guard on, ramInspector.isAttached else {
            throw EmulatorControlError.conflict("Emulator must be running with RAM attached for live hot-swap.")
        }

        let gen = allocateHotSwapGeneration(for: cleanName)
        let inspector = ramInspector
        let result: EmulatorHotSwapResult
        do {
            result = try await Task.detached(priority: .userInitiated) {
                try inspector.hotSwap(name: cleanName, elfData: binaryData, launch: launch)
            }.value
        } catch let err as EmulatorHotSwapError {
            switch err {
            case .notAttached, .guestNotReady:
                throw EmulatorControlError.conflict(err.localizedDescription)
            case .invalidAppName, .payloadTooLarge, .invalidBinary:
                throw EmulatorControlError.invalidRequest(err.localizedDescription)
            case .timedOut:
                throw EmulatorControlError.internalError(err.localizedDescription)
            }
        }

        if result.rollbackSeq > lastObservedRollbackSeq {
            lastObservedRollbackSeq = result.rollbackSeq
        }
        vhspReady = ramInspector.isVHSPAvailable()
        lastHotSwap = result

        if result.rolledBack {
            markHotSwapGenerationRolledBack(appName: cleanName, generation: gen)
            let msg = result.detail.isEmpty
                ? "Live hot-swap for '\(cleanName)' crashed and rolled back to last good version."
                : result.detail
            hotswapRollbackNotice = msg
            return result
        }

        guard result.ok else {
            return result
        }

        hotswapRollbackNotice = nil
        lastActionError = nil
        if persist {
            enqueueInitfsPersistence(
                generation: gen,
                appName: cleanName,
                elfData: binaryData,
                title: title,
                resultTimestamp: result.timestamp
            )
        }
        return result
    }

    @MainActor
    func rollbackHotSwap(name: String? = nil, toStock: Bool = true) async throws -> EmulatorHotSwapResult {
        let rawName = name?.trimmingCharacters(in: .whitespacesAndNewlines)
        let targetName: String
        if let rawName, !rawName.isEmpty {
            targetName = rawName
        } else if let prev = lastHotSwap?.appName, !prev.isEmpty {
            targetName = prev
        } else {
            throw EmulatorControlError.invalidRequest("Specify an app name to roll back.")
        }
        guard !targetName.contains("/"),
              !targetName.contains(".."),
              !targetName.contains("\t"),
              !targetName.contains("\n"),
              !targetName.hasPrefix(".") else {
            throw EmulatorControlError.invalidRequest("Invalid hot-swap app name '\(targetName)'.")
        }

        let liveVHSP = on && ramInspector.isAttached && ramInspector.isVHSPAvailable()
        if !liveVHSP {
            let osWorkspace = HermeticToolchain.shared.osWorkspace
            let hasOverride = (osStatus.layer == .override)
            let hasDirtyManagedWorkspace = toStock && osWorkspace.hasDirtyComponentInManagedWorkspace(targetName)
            guard hasOverride || hasDirtyManagedWorkspace else {
                throw EmulatorControlError.conflict("Emulator is not running with VHSP ready and no OS override exists.")
            }
            markLatestHotSwapRolledBack(appName: targetName)
            await drainInitfsSyncQueue(cancelPending: false)
            let bundledSource = bundled
            let (status, didResetWorkspace) = try await Task.detached(priority: .userInitiated) { [osStore] in
                let st = hasOverride
                    ? try osStore.revertHotSwappedApp(name: targetName, toStock: toStock, bundled: bundledSource)
                    : osStore.status(bundled: bundledSource, resolved: nil)
                let resetWS = toStock ? (try osWorkspace.resetComponentToStockIfManaged(targetName)) : false
                return (st, resetWS)
            }.value
            osStatus = status
            if toStock {
                AppDelegate.shared.promotionService.dismissOSEditIfActive(targetName: targetName)
            }
            let detail: String
            if hasOverride && didResetWorkspace {
                detail = "Reverted '\(targetName)' in initfs override and os-workspace while emulator was stopped."
            } else if hasOverride {
                detail = "Reverted '\(targetName)' in initfs override while emulator was stopped."
            } else {
                detail = "Reverted '\(targetName)' sources in os-workspace to stock."
            }
            let offlineResult = EmulatorHotSwapResult(
                appName: targetName,
                ok: true,
                rolledBack: true,
                status: 1,
                statusLabel: "rolled_back",
                newPID: 0,
                rollbackSeq: lastObservedRollbackSeq,
                hostMs: 0,
                guestSwapMs: 0,
                guestFirstFrameMs: 0,
                frameAdvanced: false,
                persisted: true,
                detail: detail,
                timestamp: Date()
            )
            lastHotSwap = offlineResult
            hotswapRollbackNotice = offlineResult.detail
            return offlineResult
        }

        markLatestHotSwapRolledBack(appName: targetName)
        let inspector = ramInspector
        var result: EmulatorHotSwapResult
        do {
            result = try await Task.detached(priority: .userInitiated) {
                try inspector.rollbackHotSwap(appName: targetName, toStock: toStock)
            }.value
        } catch let err as EmulatorHotSwapError {
            switch err {
            case .notAttached, .guestNotReady:
                throw EmulatorControlError.conflict(err.localizedDescription)
            case .invalidAppName, .payloadTooLarge, .invalidBinary:
                throw EmulatorControlError.invalidRequest(err.localizedDescription)
            case .timedOut:
                throw EmulatorControlError.internalError(err.localizedDescription)
            }
        }

        if result.rollbackSeq > lastObservedRollbackSeq {
            lastObservedRollbackSeq = result.rollbackSeq
        }
        vhspReady = ramInspector.isVHSPAvailable()

        let bundledSource = bundled
        enqueueInitfsRevert(appName: targetName, toStock: toStock, bundled: bundledSource)
        await drainInitfsSyncQueue(cancelPending: false)
        if toStock {
            AppDelegate.shared.promotionService.dismissOSEditIfActive(targetName: targetName)
        }
        result.persisted = true
        lastHotSwap = result
        hotswapRollbackNotice = result.detail.isEmpty
            ? "Reverted '\(targetName)' to \(toStock ? "stock" : "last-known-good")."
            : result.detail
        return result
    }

    private func allocateHotSwapGeneration(for appName: String) -> UInt64 {
        hotswapStateLock.lock()
        defer { hotswapStateLock.unlock() }
        hotswapGeneration &+= 1
        let gen = hotswapGeneration
        latestHotSwapGenerationByApp[appName] = gen
        return gen
    }

    private func markHotSwapGenerationRolledBack(appName: String, generation: UInt64) {
        hotswapStateLock.lock()
        rolledBackHotSwapGenerations.insert(generation)
        if let pending = pendingHotSwapPatches[appName], pending.generation <= generation {
            pendingHotSwapPatches.removeValue(forKey: appName)
        }
        hotswapStateLock.unlock()
    }

    private func markLatestHotSwapRolledBack(appName: String) {
        hotswapStateLock.lock()
        if let gen = latestHotSwapGenerationByApp[appName] {
            rolledBackHotSwapGenerations.insert(gen)
        }
        pendingHotSwapPatches.removeValue(forKey: appName)
        hotswapStateLock.unlock()
    }

    private func enqueueInitfsPersistence(
        generation: UInt64,
        appName: String,
        elfData: Data,
        title: String?,
        resultTimestamp: Date
    ) {
        let fallback = resolveSource()?.initfs
        let bundledSource = bundled
        hotswapStateLock.lock()
        pendingHotSwapPatches[appName] = PendingHotSwapPatch(
            generation: generation,
            appName: appName,
            elfData: elfData,
            title: title,
            bundled: bundledSource,
            fallbackInitfs: fallback
        )
        hotswapStateLock.unlock()

        initfsSyncQueue.addOperation { [weak self] in
            guard let self else { return }
            self.hotswapStateLock.lock()
            guard let patch = self.pendingHotSwapPatches[appName], patch.generation == generation else {
                self.hotswapStateLock.unlock()
                return
            }
            if self.rolledBackHotSwapGenerations.contains(generation) {
                self.pendingHotSwapPatches.removeValue(forKey: appName)
                self.hotswapStateLock.unlock()
                return
            }
            self.pendingHotSwapPatches.removeValue(forKey: appName)
            self.hotswapStateLock.unlock()

            do {
                let status = try self.osStore.persistHotSwappedApp(
                    name: patch.appName,
                    elfData: patch.elfData,
                    title: patch.title,
                    bundled: patch.bundled,
                    fallbackBaseInitfs: patch.fallbackInitfs
                )
                DispatchQueue.main.async { [weak self] in
                    guard let self else { return }
                    self.osStatus = status
                    if var cur = self.lastHotSwap,
                       cur.appName == patch.appName,
                       cur.timestamp == resultTimestamp,
                       !cur.rolledBack {
                        cur.persisted = true
                        self.lastHotSwap = cur
                    }
                }
            } catch {
                DispatchQueue.main.async { [weak self] in
                    self?.lastActionError = error.localizedDescription
                }
            }
        }
    }

    private func enqueueInitfsRevert(appName: String, toStock: Bool, bundled: BundledEmulatorSource?) {
        let store = self.osStore
        let osWorkspace = HermeticToolchain.shared.osWorkspace
        initfsSyncQueue.addOperation { [weak self] in
            var firstError: Error?
            do {
                let status = try store.revertHotSwappedApp(
                    name: appName,
                    toStock: toStock,
                    bundled: bundled
                )
                DispatchQueue.main.async { [weak self] in
                    self?.osStatus = status
                }
            } catch {
                firstError = error
            }
            if toStock {
                do {
                    _ = try osWorkspace.resetComponentToStockIfManaged(appName)
                } catch {
                    if firstError == nil {
                        firstError = error
                    }
                }
            }
            if let firstError {
                DispatchQueue.main.async { [weak self] in
                    self?.lastActionError = firstError.localizedDescription
                }
            }
        }
    }

    private func pollVHSPStateAndHandleRollback() {
        guard ramInspector.isAttached else {
            vhspReady = false
            return
        }
        guard let st = ramInspector.readHotSwapState() else {
            vhspReady = false
            return
        }
        vhspReady = st.magicValid && st.ready
        guard st.magicValid, st.rollbackSeq > lastObservedRollbackSeq else {
            return
        }
        lastObservedRollbackSeq = st.rollbackSeq
        let rawRolled = st.rollbackApp.isEmpty ? st.appName : st.rollbackApp
        let rolledApp = rawRolled.trimmingCharacters(in: .whitespacesAndNewlines)
        let detail = st.detail.isEmpty
            ? "Hot-swap for '\(rolledApp.isEmpty ? "app" : rolledApp)' crashed during probation and rolled back on guest."
            : st.detail
        hotswapRollbackNotice = detail
        if var cur = lastHotSwap, rolledApp.isEmpty || cur.appName == rolledApp {
            cur = EmulatorHotSwapResult(
                appName: cur.appName,
                ok: false,
                rolledBack: true,
                status: st.status,
                statusLabel: cur.statusLabel,
                newPID: st.newPID,
                rollbackSeq: st.rollbackSeq,
                hostMs: cur.hostMs,
                guestSwapMs: cur.guestSwapMs,
                guestFirstFrameMs: cur.guestFirstFrameMs,
                frameAdvanced: cur.frameAdvanced,
                persisted: false,
                detail: detail,
                timestamp: cur.timestamp
            )
            lastHotSwap = cur
        }
        guard !rolledApp.isEmpty else { return }
        markLatestHotSwapRolledBack(appName: rolledApp)
        enqueueInitfsRevert(appName: rolledApp, toStock: false, bundled: bundled)
    }

    private func resetPendingHotSwapPatches() {
        hotswapStateLock.lock()
        hotswapGeneration &+= 1
        pendingHotSwapPatches.removeAll()
        hotswapStateLock.unlock()
    }

    @MainActor
    private func drainInitfsSyncQueue(cancelPending: Bool) async {
        if cancelPending {
            resetPendingHotSwapPatches()
        }
        let queue = initfsSyncQueue
        await withCheckedContinuation { (cont: CheckedContinuation<Void, Never>) in
            DispatchQueue.global(qos: .userInitiated).async {
                queue.waitUntilAllOperationsAreFinished()
                cont.resume()
            }
        }
    }

    private static func writeDataAtomically(_ data: Data, to destination: URL, permissions: Int = 0o600) throws {
        let fm = FileManager.default
        let parent = destination.deletingLastPathComponent()
        try fm.createDirectory(at: parent, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
        let tmp = parent.appendingPathComponent(".\(destination.lastPathComponent).\(UUID().uuidString).tmp")
        defer { try? fm.removeItem(at: tmp) }
        guard fm.createFile(atPath: tmp.path, contents: data, attributes: [.posixPermissions: permissions]) else {
            throw CocoaError(.fileWriteUnknown)
        }
        if Darwin.rename(tmp.path, destination.path) != 0 {
            throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO)
        }
    }

    private static func logContains(at url: URL, fromOffset offset: UInt64, substring: String) -> Bool {
        guard let fh = try? FileHandle(forReadingFrom: url) else { return false }
        defer { try? fh.close() }
        let fileSize = (try? fh.seekToEnd()) ?? 0
        guard fileSize > 0 else { return false }
        let startOffset = fileSize > offset ? offset : 0
        try? fh.seek(toOffset: startOffset)
        let chunk = (try? fh.read(upToCount: 512 * 1024)) ?? Data()
        return String(decoding: chunk, as: UTF8.self).contains(substring)
    }
}

// MARK: - CapabilityControlBackend Conformance

extension Emulator {
    func statusSnapshot() async throws -> CapabilityStatusSnapshot {
        let mainSnap = await MainActor.run { () -> (
            state: String,
            on: Bool,
            running: Bool,
            error: String?,
            emuPaired: Bool,
            emuOnline: Bool,
            physPaired: Bool,
            repoPath: String?,
            accel: String,
            accelPolicy: String,
            accelFallbackReason: String?,
            pollFPS: Double,
            bootMetrics: EmulatorBootMetrics?,
            vhspReady: Bool,
            lastHotSwap: EmulatorHotSwapResult?,
            hotswapNotice: String?
        ) in
            self.refreshCachedHostMetadata()
            let host = AppDelegate.shared
            let localRepo = host.effectiveLocalRepo ?? self.osWorkspaceURL ?? (host.hasLocalCheckout ? host.repo : self.root)
            return (
                self.stateName,
                self.on,
                self.state == .running,
                self.failureMessage,
                host.emulatorPhone != nil,
                host.emulatorTenant?.online ?? false,
                host.physicalPhone != nil,
                localRepo?.path,
                self.activeAccelerator.rawValue,
                self.configuredAccelPolicy.rawValue,
                self.accelFallbackReason,
                self.pollFPS,
                self.bootMetrics,
                self.vhspReady,
                self.lastHotSwap,
                self.hotswapRollbackNotice
            )
        }
        let os = currentOSStatus()
        let osJSON = try Self.encodeCapabilityJSON(os)
        let powerJSON = ramInspector.readPowerState().flatMap { try? Self.encodeCapabilityJSON($0) }
        let cmps = ramInspector.readCompositorTelemetry()
        let cmpsJSON = cmps.flatMap { try? Self.encodeCapabilityJSON($0) }
        let cmpsMsJSON: Data? = cmps.flatMap {
            try? Self.encodeCapabilityJSONObject([
                "lastMs": $0.lastFrameMs,
                "avgMs": $0.avgFrameMs,
                "maxMs": $0.maxFrameMs,
            ])
        }
        let bootMetricsJSON = mainSnap.bootMetrics.flatMap { try? Self.encodeCapabilityJSON($0) }
        let shmJSON = try? Self.encodeCapabilityJSONObject(ramInspector.shmRing.statsSnapshot())
        let audioJSON = audioEngine.statsJSONData()
        let vhspState = ramInspector.readHotSwapState()
        var hsDict: [String: Any] = ["ready": mainSnap.vhspReady]
        if let vhspState {
            hsDict["reqSeq"] = vhspState.reqSeq
            hsDict["ackSeq"] = vhspState.ackSeq
            hsDict["rollbackSeq"] = vhspState.rollbackSeq
            hsDict["status"] = vhspState.status
            if !vhspState.appName.isEmpty { hsDict["appName"] = vhspState.appName }
            if !vhspState.rollbackApp.isEmpty { hsDict["rollbackApp"] = vhspState.rollbackApp }
        }
        if let lastHS = mainSnap.lastHotSwap,
           let lastObj = try? JSONSerialization.jsonObject(with: try Self.encodeCapabilityJSON(lastHS)) {
            hsDict["last"] = lastObj
        }
        if let notice = mainSnap.hotswapNotice {
            hsDict["rollbackNotice"] = notice
        }
        let hotswapJSON = try? Self.encodeCapabilityJSONObject(hsDict)
        let pidJSON = processGuard.readPIDRecord().flatMap { try? Self.encodeCapabilityJSON($0) }
        let glassSnap = VioletGlassDaemon.shared.statusSnapshot
        return CapabilityStatusSnapshot(
            pid: getpid(),
            supportDir: supportDirectory.path,
            socketPath: socketPath ?? controlSocketURL.path,
            state: mainSnap.state,
            on: mainSnap.on,
            running: mainSnap.running,
            ramAttached: ramInspector.isAttached,
            emulatorPaired: mainSnap.emuPaired,
            emulatorOnline: mainSnap.emuOnline,
            physicalPhonePaired: mainSnap.physPaired,
            error: mainSnap.error,
            repoPath: mainSnap.repoPath,
            osJSON: osJSON,
            powerJSON: powerJSON,
            compositorJSON: cmpsJSON,
            pidRecordJSON: pidJSON,
            glass: CapabilityGlassSnapshot(
                running: glassSnap.running,
                ready: glassSnap.ready,
                port: Int(glassSnap.port),
                baseURL: glassSnap.baseURL,
                pid: glassSnap.pid.map(Int.init)
            ),
            accel: mainSnap.accel,
            accelPolicy: mainSnap.accelPolicy,
            accelFallbackReason: mainSnap.accelFallbackReason,
            pollFPS: mainSnap.pollFPS,
            bootMetricsJSON: bootMetricsJSON,
            compositorMsJSON: cmpsMsJSON,
            shmJSON: shmJSON,
            vhspReady: mainSnap.vhspReady,
            hotswapJSON: hotswapJSON,
            audioJSON: audioJSON
        )
    }

    func shmStatsJSON() async throws -> Data {
        var stats = ramInspector.shmRing.statsSnapshot()
        if let audioData = audioEngine.statsJSONData(),
           let audioObj = try? JSONSerialization.jsonObject(with: audioData) {
            stats["audio"] = audioObj
        }
        stats["ok"] = true
        return try Self.encodeCapabilityJSONObject(stats)
    }

    @MainActor
    func setAudioMuted(_ muted: Bool) {
        audioMuted = muted
        AgentIsolation.defaults.set(muted, forKey: Self.audioMutedDefaultsKey)
        audioEngine.setMuted(muted)
        audioTelemetry = audioEngine.telemetrySnapshotSync()
    }

    @MainActor
    func toggleAudioMuted() {
        setAudioMuted(!audioMuted)
    }

    @MainActor
    func setAudioVolume(_ volume: Float) {
        let clamped = max(0.0, min(1.0, volume))
        audioVolume = clamped
        AgentIsolation.defaults.set(Double(clamped), forKey: Self.audioVolumeDefaultsKey)
        audioEngine.setVolume(clamped)
        audioTelemetry = audioEngine.telemetrySnapshotSync()
    }

    /// Read live VioletOS semantic UI tree (`violet.ui_tree.v1`) via VSHM `CMD_SHELL_SYS ui-tree`
    /// and merge live `ShmTelemetry` + `EmulatorRAMInspector` dirty/compositor frame counters.
    func uiTreeJSON() async throws -> Data {
        var dict: [String: Any]
        if ramInspector.shmRing.isGuestReady {
            let res = ramInspector.shmRing.shellQuery("ui-tree", timeoutMs: 2500)
            if res.ok,
               let parsed = try? JSONSerialization.jsonObject(with: res.data) as? [String: Any] {
                dict = parsed
                dict["transport"] = "vshm"
                dict["roundTripUs"] = res.roundTripUs
            } else {
                let telem = ramInspector.shmRing.readTelemetry()
                dict = [
                    "ok": true,
                    "schema": "violet.ui_tree.v1",
                    "transport": "vshm_telemetry_fallback",
                    "active_app": (telem?.fgApp.isEmpty == false) ? telem!.fgApp : "home",
                    "focused": telem?.focused ?? true,
                    "locked": telem?.locked ?? false,
                    "covers": telem?.covers ?? false,
                    "asleep": telem?.asleep ?? false,
                    "frame_seq": Int(telem?.presentCount ?? 0),
                    "screen": [Emulator.width, Emulator.height],
                ]
            }
        } else {
            throw CapabilityError.unavailable("Emulator VSHM ring is not ready; start the emulator first.")
        }

        if let dirty = ramInspector.readDirtyState() {
            dict["dirtySeq"] = Int(dirty.seq)
        }
        if let cmps = ramInspector.readCompositorTelemetry() {
            dict["compositorFrames"] = Int(cmps.frames)
        }
        dict["ok"] = true
        return try Self.encodeCapabilityJSONObject(dict)
    }

    private func resolveUIElementRect(from obj: [String: Any]) async throws -> (rect: [Int], element: [String: Any]?) {
        if let rawRect = obj["rect"] as? [Int], rawRect.count == 4 {
            return (rawRect, nil)
        }
        let wantId = (obj["element"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines)
        let wantPkg = (obj["package"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines)
        let wantLabel = (obj["label"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines)
        guard (wantId?.isEmpty == false) || (wantPkg?.isEmpty == false) || (wantLabel?.isEmpty == false) else {
            throw CapabilityError.invalidArgument("Provide 'element', 'package', 'label', or 'rect'.")
        }
        let treeData = try await uiTreeJSON()
        guard let root = try? JSONSerialization.jsonObject(with: treeData) as? [String: Any] else {
            throw CapabilityError.internalError("Failed to decode live UI tree.")
        }
        if (root["locked"] as? Bool) == true || (root["asleep"] as? Bool) == true || (root["covers"] as? Bool) == true {
            throw CapabilityError.conflict("VioletOS screen is locked, asleep, or covered by system UI.")
        }
        let elements = (root["tree"] as? [String: Any])?["elements"] as? [[String: Any]] ?? []
        for el in elements {
            let idMatch = wantId.map { (el["id"] as? String) == $0 } ?? false
            let pkgMatch = wantPkg.map { (el["package"] as? String) == $0 } ?? false
            let labelMatch = wantLabel.map { (el["label"] as? String) == $0 } ?? false
            if idMatch || pkgMatch || labelMatch {
                guard let rect = el["rect"] as? [Int], rect.count == 4 else {
                    throw CapabilityError.internalError("Matched UI element lacks valid [x,y,w,h] rect.")
                }
                if (el["visible"] as? Bool) == false {
                    throw CapabilityError.conflict("Matched UI element is currently off-screen (rect=\(rect)).")
                }
                return (rect, el)
            }
        }
        throw CapabilityError.notFound("UI element not found in active_app='\(root["active_app"] ?? "")'.")
    }

    func uiRegionColorJSON(argumentsData: Data) async throws -> Data {
        guard let obj = try? JSONSerialization.jsonObject(with: argumentsData) as? [String: Any] else {
            throw CapabilityError.invalidArgument("Expected JSON object.")
        }
        let resolved = try await resolveUIElementRect(from: obj)
        let r = resolved.rect
        guard let sample = ramInspector.sampleRegionColor(x: r[0], y: r[1], w: r[2], h: r[3]) else {
            throw CapabilityError.conflict("Emulator framebuffer RAM is not attached or region is empty.")
        }
        var out: [String: Any] = [
            "ok": true,
            "rect": r,
            "dominantHue": sample.dominantHue,
            "medianHueDeg": sample.medianHueDeg,
            "medianSaturation": sample.medianSaturation,
            "medianValue": sample.medianValue,
            "dominantFraction": sample.dominantFraction,
            "medianHex": sample.medianHex,
            "sampleCount": sample.sampleCount,
        ]
        if let el = resolved.element {
            out["element"] = el
        }
        return try Self.encodeCapabilityJSONObject(out)
    }

    func captureMacWindowScreenshotPNG() async throws -> Data {
        let png: Data? = await MainActor.run {
            AppDelegate.shared.captureMainWindowPNG()
        }
        guard let png, !png.isEmpty else {
            throw CapabilityError.unavailable("No visible Violet Agent window available to capture.")
        }
        return png
    }

    func twinStatusJSON() async throws -> Data {
        let snap = AppDelegate.shared.phoneTwinSync.statusSnapshot()
        let enc = JSONEncoder()
        enc.outputFormatting = [.sortedKeys]
        enc.dateEncodingStrategy = .iso8601
        return try enc.encode(snap)
    }

    func osStatusJSON() async throws -> Data {
        try Self.encodeCapabilityJSON(currentOSStatus())
    }

    func captureScreenshotPNG(source: String) async throws -> Data {
        switch source {
        case "ram":
            guard let data = captureScreenshotPNG() else {
                throw CapabilityError.conflict("Emulator framebuffer RAM is not attached.")
            }
            return data
        case "phonelink":
            return try await capturePhoneLinkScreenshotPNG()
        default:
            throw CapabilityError.invalidArgument("Unsupported screenshot source '\(source)'. Expected ram|phonelink.")
        }
    }

    func readLogs(source: String, tail: Int) async throws -> CapabilityLogsSnapshot {
        let res = try readLogsSync(source: source, tail: tail)
        return CapabilityLogsSnapshot(
            source: source,
            path: res.path,
            tail: max(1, min(5000, tail)),
            lines: res.lines,
            text: res.text
        )
    }

    func listInitfs(base: String) async throws -> CapabilityInitfsSnapshot {
        let res = try listInitfsSync(base: base)
        let entries = res.entries.map {
            CapabilityInitfsEntry(
                path: $0.path,
                size: $0.size,
                mode: $0.mode,
                isDirectory: $0.isDirectory,
                isExecutable: $0.isExecutable
            )
        }
        return CapabilityInitfsSnapshot(path: res.path, entries: entries)
    }

    func listApps() async throws -> CapabilityAppsSnapshot {
        let snap = await MainActor.run { self.listAppsSync() }
        let apps = snap.apps.map {
            CapabilityAppEntry(
                name: $0.name,
                title: $0.title,
                bytes: $0.bytes,
                builtIn: $0.builtIn,
                runningOnPhone: $0.runningOnPhone
            )
        }
        let initfsApps = snap.initfsApps.map {
            CapabilityInitfsAppEntry(name: $0.name, title: $0.title)
        }
        let initfsAppNames = listInitfsAppNames()
        return CapabilityAppsSnapshot(
            online: snap.online,
            freeBytes: snap.freeBytes,
            pythonInstalled: snap.pythonInstalled,
            apps: apps,
            initfsApps: initfsApps,
            initfsAppNames: initfsAppNames
        )
    }

    func glassStatus() async throws -> CapabilityGlassSnapshot {
        let snap = VioletGlassDaemon.shared.statusSnapshot
        return CapabilityGlassSnapshot(
            running: snap.running,
            ready: snap.ready,
            port: Int(snap.port),
            baseURL: snap.baseURL,
            pid: snap.pid.map(Int.init)
        )
    }

    func execute(
        capability: CapabilityID,
        argumentsData: Data,
        context: CapabilityExecutionContext
    ) async throws -> CapabilityResponsePayload {
        switch capability {
        case .start:
            let input = try Self.decodeCapabilityInput(AccelLaunchInput.self, from: argumentsData)
            let accelOverride: EmulatorAccelPolicy?
            if let raw = input.accel?.trimmingCharacters(in: .whitespacesAndNewlines), !raw.isEmpty {
                guard let parsed = EmulatorAccelPolicy.parse(raw) else {
                    throw CapabilityError.invalidArgument("Invalid accel '\(raw)'. Expected auto|hvf|tcg.")
                }
                accelOverride = parsed
            } else {
                accelOverride = nil
            }
            try await startUnlocked(expectedStopEpoch: nil, accelOverride: accelOverride)
            return try await encodedStatusPayload()

        case .stop:
            await stopAndWaitUnlocked(deactivateHost: true)
            return .json(try Self.encodeCapabilityJSONObject(["ok": true, "state": "off"]))

        case .reboot:
            let input = try Self.decodeCapabilityInput(AccelLaunchInput.self, from: argumentsData)
            let accelOverride: EmulatorAccelPolicy?
            if let raw = input.accel?.trimmingCharacters(in: .whitespacesAndNewlines), !raw.isEmpty {
                guard let parsed = EmulatorAccelPolicy.parse(raw) else {
                    throw CapabilityError.invalidArgument("Invalid accel '\(raw)'. Expected auto|hvf|tcg.")
                }
                accelOverride = parsed
            } else {
                accelOverride = nil
            }
            try await rebootUnlocked(accelOverride: accelOverride)
            return try await encodedStatusPayload()

        case .accel:
            let input = try Self.decodeCapabilityInput(AccelControlInput.self, from: argumentsData)
            if input.retryHVF == true || input.action?.lowercased() == "retry" {
                setAccelPolicy(.auto, clearFallbackCache: true)
                let wasRunning = await MainActor.run { self.on || self.process != nil }
                if wasRunning {
                    try await rebootUnlocked(accelOverride: .auto)
                } else {
                    try await startUnlocked(expectedStopEpoch: nil, accelOverride: .auto)
                }
                return try await encodedStatusPayload()
            }
            if let rawPolicy = (input.policy ?? input.accel)?.trimmingCharacters(in: .whitespacesAndNewlines), !rawPolicy.isEmpty {
                guard let parsed = EmulatorAccelPolicy.parse(rawPolicy) else {
                    throw CapabilityError.invalidArgument("Invalid accel policy '\(rawPolicy)'. Expected auto|hvf|tcg.")
                }
                setAccelPolicy(parsed, clearFallbackCache: input.clearFallbackCache ?? true)
                if input.reboot == true {
                    let wasRunning = await MainActor.run { self.on || self.process != nil }
                    if wasRunning {
                        try await rebootUnlocked(accelOverride: parsed)
                    }
                }
                return try await encodedStatusPayload()
            }
            if input.clearFallbackCache == true {
                hvfStore.clear()
                await MainActor.run { self.accelFallbackReason = nil }
                return try await encodedStatusPayload()
            }
            throw CapabilityError.invalidArgument("Provide 'policy'/'accel' (auto|hvf|tcg), 'retryHVF': true, or 'clearFallbackCache': true.")

        case .hardReset:
            try await hardResetUnlocked()
            return try await encodedStatusPayload()

        case .powerKey:
            let input = try Self.decodeCapabilityInput(PowerKeyInput.self, from: argumentsData)
            guard ramInspector.isAttached else {
                throw CapabilityError.conflict("Emulator RAM is not attached.")
            }
            let act = input.action.lowercased()
            let ok: Bool
            switch act {
            case "sleep":
                ok = ramInspector.shmRing.power(op: 1).ok
            case "toggle":
                ok = ramInspector.shmRing.power(op: 2).ok
            case "off":
                ok = ramInspector.shmRing.power(op: 3).ok
            case "reboot":
                ok = ramInspector.shmRing.power(op: 4).ok
            default:
                ok = await pressPowerKeyAsync(holdMs: input.holdMs)
            }
            guard ok else {
                throw CapabilityError.conflict("Power register is unavailable.")
            }
            return .json(try powerActionResponse(action: act))

        case .powerWake:
            guard ramInspector.isAttached else {
                throw CapabilityError.conflict("Emulator RAM is not attached.")
            }
            guard wake() else {
                throw CapabilityError.conflict("Power register is unavailable.")
            }
            return .json(try powerActionResponse(action: "wake"))

        case .powerBattery:
            let input = try Self.decodeCapabilityInput(PowerBatteryInput.self, from: argumentsData)
            guard ramInspector.isAttached else {
                throw CapabilityError.conflict("Emulator RAM is not attached.")
            }
            guard setBattery(percent: input.percent) else {
                throw CapabilityError.conflict("Power register is unavailable.")
            }
            return .json(try powerActionResponse(action: "battery"))

        case .inputTouch:
            let input = try Self.decodeCapabilityInput(TouchInput.self, from: argumentsData)
            guard touchPixel(x: input.x, y: input.y, down: input.down) else {
                throw CapabilityError.conflict("Emulator touch channel is not running.")
            }
            return .json(try Self.encodeCapabilityJSONObject(["ok": true]))

        case .inputTap:
            let input = try Self.decodeCapabilityInput(TapInput.self, from: argumentsData)
            try await tap(x: input.x, y: input.y, holdMs: input.holdMs)
            return .json(try Self.encodeCapabilityJSONObject(["ok": true]))

        case .inputSwipe:
            let input = try Self.decodeCapabilityInput(SwipeInput.self, from: argumentsData)
            try await swipe(x1: input.x1, y1: input.y1, x2: input.x2, y2: input.y2, durationMs: input.durationMs)
            return .json(try Self.encodeCapabilityJSONObject(["ok": true]))

        case .inputHome:
            try await homeGesture()
            return .json(try Self.encodeCapabilityJSONObject(["ok": true]))

        case .inputText:
            let input = try Self.decodeCapabilityInput(InputTextInput.self, from: argumentsData)
            let res = try await sendText(input.text)
            guard res.ok else {
                throw CapabilityError.internalError(res.errorMessage ?? "VSHM text injection failed.")
            }
            return .json(try Self.encodeCapabilityJSONObject([
                "ok": true,
                "count": res.arg0,
                "roundTripUs": res.roundTripUs,
            ]))

        case .inputKey:
            let input = try Self.decodeCapabilityInput(InputKeyInput.self, from: argumentsData)
            let res = try await sendKey(code: UInt16(clamping: input.code), action: UInt32(clamping: input.action))
            guard res.ok else {
                throw CapabilityError.internalError(res.errorMessage ?? "VSHM key event failed.")
            }
            return .json(try Self.encodeCapabilityJSONObject([
                "ok": true,
                "roundTripUs": res.roundTripUs,
            ]))

        case .inputMultitouch:
            guard let obj = try? JSONSerialization.jsonObject(with: argumentsData) as? [String: Any],
                  let rawContacts = obj["contacts"] as? [[String: Any]], !rawContacts.isEmpty else {
                throw CapabilityError.invalidArgument("Missing non-empty 'contacts' array.")
            }
            var contacts: [ShmTouchContact] = []
            for item in rawContacts.prefix(6) {
                guard let id = item["id"] as? Int,
                      let x = item["x"] as? Int,
                      let y = item["y"] as? Int else {
                    throw CapabilityError.invalidArgument("Each contact requires integer 'id', 'x', 'y'.")
                }
                let phaseStr = (item["phase"] as? String)?.lowercased() ?? "down"
                let state: UInt8
                switch phaseStr {
                case "down": state = 1
                case "move": state = 2
                case "up", "cancel": state = 3
                default:
                    if let s = item["state"] as? Int { state = UInt8(clamping: s) } else { state = 1 }
                }
                contacts.append(ShmTouchContact(x: x, y: y, slotId: UInt8(clamping: id), state: state))
            }
            let resetAll = (obj["resetAll"] as? Bool) ?? false
            let res = sendMultiTouch(contacts: contacts, resetAll: resetAll)
            guard res.ok else {
                throw CapabilityError.unavailable("VSHM display touch ring is not ready.")
            }
            return .json(try Self.encodeCapabilityJSONObject(["ok": true, "seq": res.seq]))

        case .uiTap:
            guard let obj = try? JSONSerialization.jsonObject(with: argumentsData) as? [String: Any] else {
                throw CapabilityError.invalidArgument("Expected JSON object.")
            }
            let resolved = try await resolveUIElementRect(from: obj)
            let r = resolved.rect
            let cx = max(0, min(Emulator.width - 1, r[0] + r[2] / 2))
            let cy = max(0, min(Emulator.height - 1, r[1] + r[3] / 2))
            let holdMs = (obj["holdMs"] as? Int) ?? 60
            try await tap(x: cx, y: cy, holdMs: holdMs)
            var out: [String: Any] = ["ok": true, "x": cx, "y": cy, "rect": r]
            if let el = resolved.element {
                out["element"] = el
            }
            return .json(try Self.encodeCapabilityJSONObject(out))

        case .uiMacSendChat:
            guard let obj = try? JSONSerialization.jsonObject(with: argumentsData) as? [String: Any],
                  let text = obj["text"] as? String else {
                throw CapabilityError.invalidArgument("Expected JSON object with 'text' string.")
            }
            let newChat = (obj["newChat"] as? Bool) ?? false
            let result: [String: Any] = await MainActor.run {
                AppDelegate.shared.sendMacChat(text: text, newChat: newChat)
            }
            return .json(try Self.encodeCapabilityJSONObject(result))

        case .twinSync:
            let obj = (try? JSONSerialization.jsonObject(with: argumentsData) as? [String: Any]) ?? [:]
            let force = (obj["force"] as? Bool) ?? false
            guard let phoneKey = await MainActor.run(body: { AppDelegate.shared.physicalPhone?.key }) else {
                throw CapabilityError.unavailable("No paired physical Violet phone available for Phone Twin sync.")
            }
            let status = try await AppDelegate.shared.phoneTwinSync.syncNow(phoneKey: phoneKey, force: force)
            let enc = JSONEncoder()
            enc.outputFormatting = [.sortedKeys]
            enc.dateEncodingStrategy = .iso8601
            return .json(try enc.encode(status))

        case .twinResetStock:
            let status = try await AppDelegate.shared.phoneTwinSync.resetToStock()
            let enc = JSONEncoder()
            enc.outputFormatting = [.sortedKeys]
            enc.dateEncodingStrategy = .iso8601
            return .json(try enc.encode(status))

        case .osInitfsPatch:
            let input = try Self.decodeCapabilityInput(PatchInitfsInput.self, from: argumentsData)
            let pathCtx = context.pathValidatorContext
            var setFiles: [(path: String, data: Data, mode: UInt32)] = []
            for item in input.set {
                let data: Data
                if let sourcePath = item.sourcePath?.trimmingCharacters(in: .whitespacesAndNewlines),
                   !sourcePath.isEmpty {
                    data = try CapabilityPathValidator.readValidatedFile(
                        at: sourcePath,
                        maxBytes: EmulatorCPIO.maxArchiveBytes,
                        context: pathCtx,
                        label: item.path
                    )
                } else if let b64 = item.dataBase64 {
                    guard let decoded = Data(base64Encoded: b64),
                          decoded.count <= EmulatorCPIO.maxArchiveBytes else {
                        throw CapabilityError.invalidArgument("Invalid or oversized base64 payload for \(item.path).")
                    }
                    data = decoded
                } else {
                    throw CapabilityError.invalidArgument("Provide 'sourcePath' or 'dataBase64' for \(item.path).")
                }
                let mode: UInt32
                if let m = item.mode, m > 0 {
                    mode = m
                } else {
                    let isExec = item.path.hasPrefix("apps/") && !item.path.hasPrefix("apps/.")
                    mode = isExec ? 0o100755 : 0o100644
                }
                setFiles.append((path: item.path, data: data, mode: mode))
            }
            let op = EmulatorCPIO.PatchOperation(
                setFiles: setFiles,
                removePaths: input.remove,
                homeTitles: input.titles
            )
            let res = try await patchInitfsUnlocked(base: input.base, operation: op, rebootIfRunning: input.reboot)
            let statusObj = try JSONSerialization.jsonObject(with: try Self.encodeCapabilityJSON(res.status))
            return .json(try Self.encodeCapabilityJSONObject([
                "ok": true,
                "entryCount": res.entryCount,
                "byteCount": res.byteCount,
                "rebooted": res.rebooted,
                "status": statusObj,
            ]))

        case .osApply:
            let input = try Self.decodeCapabilityInput(ApplyOSInput.self, from: argumentsData)
            let pathCtx = context.pathValidatorContext
            let initfsURL = try Self.optionalValidatedFile(
                input.initfsPath,
                maxBytes: EmulatorCPIO.maxArchiveBytes,
                context: pathCtx,
                label: "initfsPath"
            )
            let imageURL = try Self.optionalValidatedFile(
                input.imagePath,
                maxBytes: 256 * 1024 * 1024,
                context: pathCtx,
                label: "imagePath"
            )
            let planURL = try Self.optionalValidatedFile(
                input.planPath,
                maxBytes: 1024 * 1024,
                context: pathCtx,
                label: "planPath"
            )
            let floorURL = try Self.optionalValidatedFile(
                input.rollbackFloorPath,
                maxBytes: 64 * 1024,
                context: pathCtx,
                label: "rollbackFloorPath"
            )
            let res = try await applyOSUnlocked(
                initfsSource: initfsURL,
                imageSource: imageURL,
                planSource: planURL,
                rollbackFloorSource: floorURL,
                description: input.description,
                rebootIfRunning: input.reboot
            )
            let statusObj = try JSONSerialization.jsonObject(with: try Self.encodeCapabilityJSON(res.status))
            var applied: [String: Any] = ["ok": true, "rebooted": res.rebooted, "status": statusObj]
            let (staged, note) = await stageForPhone(files: [initfsURL, imageURL].compactMap { $0 },
                                                     localRepo: context.localRepo, description: input.description)
            applied["phoneStaged"] = staged
            applied["phoneNote"] = note
            return .json(try Self.encodeCapabilityJSONObject(applied))

        case .osReset:
            let input = try Self.decodeCapabilityInput(OSResetInput.self, from: argumentsData)
            let res = try await resetOSUnlocked(rebootIfRunning: input.reboot)
            let statusObj = try JSONSerialization.jsonObject(with: try Self.encodeCapabilityJSON(res.status))
            return .json(try Self.encodeCapabilityJSONObject([
                "ok": true,
                "rebooted": res.rebooted,
                "status": statusObj,
            ]))

        case .diskReset:
            let input = try Self.decodeCapabilityInput(DiskResetInput.self, from: argumentsData)
            guard input.confirm else {
                throw CapabilityError.invalidArgument("Factory disk reset requires {\"confirm\": true}.")
            }
            let restarted = try await factoryResetDiskUnlocked(restartIfWasRunning: input.reboot)
            return .json(try Self.encodeCapabilityJSONObject(["ok": true, "rebooted": restarted]))

        case .osBuildApp:
            let input = try Self.decodeCapabilityInput(OSBuildAppInput.self, from: argumentsData)
            return .json(try await executeOSBuildAppBuildPhase(input: input, context: context))

        case .appsBuild:
            let input = try Self.decodeCapabilityInput(AppBuildInput.self, from: argumentsData)
            return .json(try await executeAppsBuild(input: input, context: context))

        case .appsInstall:
            let input = try Self.decodeCapabilityInput(AppInstallInput.self, from: argumentsData)
            return .json(try await executeAppsInstall(input: input, context: context))

        case .appsHotswap:
            let input = try Self.decodeCapabilityInput(AppHotSwapInput.self, from: argumentsData)
            let data: Data
            if let binPath = input.binaryPath?.trimmingCharacters(in: .whitespacesAndNewlines), !binPath.isEmpty {
                data = try CapabilityPathValidator.readValidatedFile(
                    at: binPath,
                    maxBytes: 24 * 1024 * 1024,
                    context: context.pathValidatorContext,
                    label: "binaryPath"
                )
            } else if let b64 = input.dataBase64, let decoded = Data(base64Encoded: b64) {
                data = decoded
            } else {
                throw CapabilityError.invalidArgument("Provide 'binaryPath' or 'dataBase64' for hot-swap.")
            }
            let res = try await hotSwapApp(
                name: input.name,
                binaryData: data,
                title: input.title,
                launch: input.launch,
                persist: input.persist
            )
            await MainActor.run {
                _ = AppDelegate.shared.promotionService.stage(
                    kind: .osOverlay,
                    targetName: input.name,
                    title: input.title ?? input.name.capitalized,
                    summary: "Verified in Preview (hot-swap)",
                    workspacePath: AppDelegate.shared.effectiveLocalRepo?.path ?? self.osWorkspaceURL?.path
                )
            }
            return .json(try Self.encodeCapabilityJSON(res))

        case .appsRollback:
            let input = try Self.decodeCapabilityInput(AppRollbackInput.self, from: argumentsData)
            let res = try await rollbackHotSwap(
                name: input.name,
                toStock: input.toStock
            )
            return .json(try Self.encodeCapabilityJSON(res))

        case .appsLaunch:
            let input = try Self.decodeCapabilityInput(AppNameInput.self, from: argumentsData)
            let pkg = try await launchApp(name: input.name)
            var out: [String: Any] = ["ok": true, "name": input.name]
            if let pkg { out["package"] = pkg }
            return .json(try Self.encodeCapabilityJSONObject(out))

        case .appsUninstall:
            let input = try Self.decodeCapabilityInput(AppNameInput.self, from: argumentsData)
            let obj = (try? JSONSerialization.jsonObject(with: argumentsData) as? [String: Any]) ?? [:]
            let target = (obj["target"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() ?? "preview"
            let message: String
            if target == "phone" {
                let phone = await MainActor.run { AppDelegate.shared.physicalTenant }
                guard let phone else {
                    throw CapabilityError.unavailable("No paired physical Violet phone available.")
                }
                let cleanName = try CapabilityPathValidator.validateAppName(input.name)
                message = try await withCheckedThrowingContinuation { cont in
                    Task { @MainActor in
                        phone.uninstallPhoneApp(cleanName) { ok, msg in
                            if ok {
                                cont.resume(returning: msg)
                            } else {
                                cont.resume(throwing: EmulatorControlError.internalError(msg))
                            }
                        }
                    }
                }
            } else {
                message = try await uninstallApp(name: input.name)
            }
            return .json(try Self.encodeCapabilityJSONObject([
                "ok": true,
                "name": input.name,
                "target": target,
                "message": message,
            ]))

        case .dataPush:
            let input = try Self.decodeCapabilityInput(DataPushInput.self, from: argumentsData)
            let data: Data
            if let sourcePath = input.sourcePath?.trimmingCharacters(in: .whitespacesAndNewlines),
               !sourcePath.isEmpty {
                data = try CapabilityPathValidator.readValidatedFile(
                    at: sourcePath,
                    maxBytes: 16 * 1024 * 1024,
                    context: context.pathValidatorContext,
                    label: input.relPath
                )
            } else if let b64 = input.dataBase64,
                      let decoded = Data(base64Encoded: b64),
                      decoded.count <= 16 * 1024 * 1024 {
                data = decoded
            } else {
                throw CapabilityError.invalidArgument("Provide 'sourcePath' or valid 'dataBase64' for \(input.relPath).")
            }
            let pushedPath = try pushData(relativePath: input.relPath, data: data)
            return .json(try Self.encodeCapabilityJSONObject([
                "ok": true,
                "path": pushedPath,
                "bytes": data.count,
            ]))

        case .status, .osStatus, .osInitfsList, .screenshot, .logs, .appsList, .glassStatus, .shmStats, .capabilitiesList, .uiTree, .uiRegionColor, .uiMacWindowScreenshot, .twinStatus:
            throw CapabilityError.internalError("Fast-read capability '\(capability.rawValue)' routed to execute().")
        }
    }

    // MARK: - Build & Install Capability Implementations

    private func executeOSBuildAppBuildPhase(
        input: OSBuildAppInput,
        context: CapabilityExecutionContext
    ) async throws -> Data {
        let cleanName = try CapabilityPathValidator.validateAppName(input.name)
        let arch = input.arch.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard arch == "aarch64" || arch == "aarch32" else {
            throw CapabilityError.invalidArgument("Unsupported arch '\(input.arch)'. Expected aarch64 or aarch32.")
        }

        let localRepo = context.localRepo
            ?? AppDelegate.shared.effectiveLocalRepo
            ?? (AppDelegate.shared.hasLocalCheckout ? AppDelegate.shared.repo : (root ?? osWorkspaceURL))
        guard let localRepo else {
            throw CapabilityError.unavailable("No local VioletOS checkout or OS workspace is available to build OS app '\(cleanName)'.")
        }
        if let wsURL = osWorkspaceURL,
           localRepo.standardizedFileURL == wsURL.standardizedFileURL {
            try? HermeticToolchain.shared.osWorkspace.ensureSeeded()
        }

        let appDir = localRepo.appendingPathComponent("apps/open/\(cleanName)", isDirectory: true)
        var isDir: ObjCBool = false
        guard FileManager.default.fileExists(atPath: appDir.path, isDirectory: &isDir), isDir.boolValue else {
            throw CapabilityError.notFound("Built-in OS app '\(cleanName)' not found at \(appDir.path).")
        }

        let violetEmuScript = localRepo.appendingPathComponent("tools/violet_emu.py")
        guard FileManager.default.fileExists(atPath: violetEmuScript.path) else {
            throw CapabilityError.unavailable("tools/violet_emu.py not found in \(localRepo.path).")
        }

        // Preflight Command Line Tools only when no hermetic toolchain is active.
        if !HermeticToolchain.shared.isAvailable {
            let clt = try? await Self.runSubprocess(
                executableURL: URL(fileURLWithPath: "/usr/bin/xcode-select"),
                arguments: ["-p"],
                currentDirectoryURL: nil,
                environment: ["PATH": "/usr/bin:/bin"]
            )
            guard let clt,
                  clt.exitCode == 0,
                  !clt.stdout.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
                throw CapabilityError.unavailable(
                    "Xcode Command Line Tools are not installed (xcode-select -p failed) and no hermetic toolchain is available."
                )
            }
        }

        var baseEnv = ProcessInfo.processInfo.environment
        baseEnv["PATH"] = "/opt/homebrew/bin:/usr/local/bin:" + (baseEnv["PATH"] ?? "/usr/bin:/bin:/usr/sbin:/sbin")
        let env = HermeticToolchain.shared.buildEnvironment(
            base: baseEnv,
            workspace: context.activeWorkspace,
            support: context.supportDirectory
        )
        let hermeticPython = env["VIOLET_HOST_PYTHON"].flatMap { FileManager.default.isExecutableFile(atPath: $0) ? $0 : nil }
        let pythonPath = hermeticPython ?? Self.python(in: localRepo) ?? "/usr/bin/python3"
        var args = [violetEmuScript.path, "build-app", cleanName, "--arch", arch, "--profile", "emu-fast"]
        if input.offline {
            args.append("--offline")
        }

        let res = try await Self.runSubprocess(
            executableURL: URL(fileURLWithPath: pythonPath),
            arguments: args,
            currentDirectoryURL: localRepo,
            environment: env
        )
        let parsed = Self.parseLastJSONLine(from: res.stdout)
        guard res.exitCode == 0,
              let parsed,
              (parsed["ok"] as? Bool) != false,
              let builtPath = parsed["path"] as? String,
              !builtPath.isEmpty else {
            let tail = Self.tailSummary(res.stderr.isEmpty ? res.stdout : res.stderr)
            throw CapabilityError.internalError(
                "Building built-in OS app '\(cleanName)' failed (exit \(res.exitCode))\(tail.isEmpty ? "." : ": \(tail)")"
            )
        }

        let builtData = try Data(contentsOf: URL(fileURLWithPath: builtPath), options: .mappedIfSafe)
        if arch == "aarch64" {
            try EmulatorCPIO.validateAArch64ELF(builtData)
        }
        return try Self.encodeCapabilityJSONObject(parsed)
    }

    private func executeAppsBuild(
        input: AppBuildInput,
        context: CapabilityExecutionContext
    ) async throws -> Data {
        let cleanName = try CapabilityPathValidator.validateAppName(input.name)
        let rawWS = input.workspacePath?.trimmingCharacters(in: .whitespacesAndNewlines)
        let candidateWS: String? = (rawWS?.isEmpty == false)
            ? rawWS
            : (context.activeWorkspace?.path ?? snapshotHostMetadata().workspace?.path)
        guard let candidateWS, !candidateWS.isEmpty else {
            throw CapabilityError.unavailable("No managed emulator workspace is available.")
        }

        let validatedWS = try CapabilityPathValidator.validateWorkspacePath(
            candidateWS,
            context: context.pathValidatorContext
        )

        let repoCandidates: [URL?] = [
            context.localRepo,
            AppDelegate.shared.effectiveLocalRepo,
            AppDelegate.shared.hasLocalCheckout ? AppDelegate.shared.repo : nil,
            root,
            osWorkspaceURL,
            AppDelegate.shared.repo,
        ]
        guard let localRepo = repoCandidates.compactMap({ $0 }).first(where: {
            FileManager.default.fileExists(atPath: $0.appendingPathComponent("tools/agent_build.py").path)
        }) else {
            throw CapabilityError.unavailable("No local VioletOS checkout or runtime with tools/agent_build.py is available for apps.build.")
        }
        let agentBuildScript = localRepo.appendingPathComponent("tools/agent_build.py")

        var baseEnv = ProcessInfo.processInfo.environment
        baseEnv["PATH"] = "/opt/homebrew/bin:/usr/local/bin:" + (baseEnv["PATH"] ?? "/usr/bin:/bin:/usr/sbin:/sbin")
        var env = HermeticToolchain.shared.buildEnvironment(
            base: baseEnv,
            workspace: validatedWS,
            support: context.supportDirectory
        )
        env["VIOLET_AGENT_WORKSPACE"] = validatedWS.path
        let hermeticPython = env["VIOLET_HOST_PYTHON"].flatMap { FileManager.default.isExecutableFile(atPath: $0) ? $0 : nil }
        let pythonPath = hermeticPython ?? Self.python(in: localRepo) ?? "/usr/bin/python3"

        let res = try await Self.runSubprocess(
            executableURL: URL(fileURLWithPath: pythonPath),
            arguments: [agentBuildScript.path, "build", cleanName, validatedWS.path],
            currentDirectoryURL: localRepo,
            environment: env
        )
        let parsed = Self.parseLastJSONLine(from: res.stdout)
        guard res.exitCode == 0,
              let parsed,
              (parsed["ok"] as? Bool) == true,
              let builtPath = parsed["path"] as? String,
              !builtPath.isEmpty else {
            let tail = Self.tailSummary(res.stderr.isEmpty ? res.stdout : res.stderr)
            throw CapabilityError.internalError(
                "Building app '\(cleanName)' failed (exit \(res.exitCode))\(tail.isEmpty ? "." : ": \(tail)")"
            )
        }

        let explicitTitle = input.title?.trimmingCharacters(in: .whitespacesAndNewlines)
        let resolvedTitle = (explicitTitle?.isEmpty == false ? explicitTitle! : nil)
            ?? (parsed["title"] as? String)
            ?? cleanName
        let isPythonSource = FileManager.default.fileExists(
            atPath: validatedWS.appendingPathComponent("python/\(cleanName)/main.py").path
        )
        let language = (parsed["language"] as? String)
            ?? input.language
            ?? (isPythonSource ? "python" : "rust")

        let out: [String: Any] = [
            "ok": true,
            "name": (parsed["name"] as? String) ?? cleanName,
            "title": resolvedTitle,
            "path": builtPath,
            "bytes": (parsed["bytes"] as? Int) ?? 0,
            "seconds": parsed["seconds"] ?? 0,
            "language": language,
            "workspacePath": validatedWS.path,
        ]
        return try Self.encodeCapabilityJSONObject(out)
    }

    @MainActor
    func installApp(
        name: String,
        title: String? = nil,
        bundleData: Data? = nil,
        binaryData: Data? = nil,
        manifestText: String? = nil,
        launch: Bool = false
    ) async throws -> (method: String, ok: Bool) {
        let cleanName = try CapabilityPathValidator.validateAppName(name)
        guard ramInspector.isAttached else {
            throw CapabilityError.conflict("Emulator must be running with RAM attached to install user apps.")
        }
        let payload: Data
        if let bundleData {
            guard bundleData.starts(with: Data("VBDL1\0\0\0".utf8)) else {
                throw CapabilityError.invalidArgument("Bundle file is not a valid VBDL1 archive.")
            }
            payload = bundleData
        } else if let binaryData {
            try EmulatorCPIO.validateAArch64ELF(binaryData)
            if binaryData.starts(with: Data("#!".utf8)) {
                try await AppDelegate.shared.ensureEmulatorPythonAndFont()
            }
            payload = try EmulatorVBDL1.packSingleApp(
                name: cleanName,
                binaryData: binaryData,
                manifestText: manifestText
            )
        } else {
            throw CapabilityError.invalidArgument("Provide either bundleData or binaryData.")
        }
        let cleanTitle = title?.trimmingCharacters(in: .whitespacesAndNewlines)
        let ok: Bool
        let method: String
        if ramInspector.shmRing.isGuestReady {
            method = "vshm"
            ok = await Task.detached(priority: .userInitiated) { [ramInspector] in
                ramInspector.shmRing.installArtifact(name: cleanName, title: cleanTitle, data: payload, rawELF: false).ok
            }.value
        } else {
            method = "ram"
            ok = await Task.detached(priority: .userInitiated) { [ramInspector] in
                ramInspector.pushBundle(name: cleanName, title: cleanTitle, vbdlData: payload)
            }.value
        }
        guard ok else {
            throw CapabilityError.internalError("Shared-RAM VBDL1 bundle push for '\(cleanName)' failed or timed out.")
        }
        if launch {
            _ = try? await launchApp(name: cleanName)
        }
        return (method: method, ok: true)
    }

    private func executeAppsInstall(
        input: AppInstallInput,
        context: CapabilityExecutionContext
    ) async throws -> Data {
        let cleanName = try CapabilityPathValidator.validateAppName(input.name)
        let pathCtx = context.pathValidatorContext

        var artifactURL: URL?
        let bundleData: Data?
        if let bPath = input.bundlePath?.trimmingCharacters(in: .whitespacesAndNewlines), !bPath.isEmpty {
            let url = try CapabilityPathValidator.validateReadableFile(
                at: bPath,
                maxBytes: 128 * 1024 * 1024,
                context: pathCtx,
                label: "bundlePath"
            )
            bundleData = try CapabilityPathValidator.readValidatedFile(
                at: url.path,
                maxBytes: 128 * 1024 * 1024,
                context: pathCtx,
                label: "bundlePath"
            )
            artifactURL = url
        } else {
            bundleData = nil
        }

        let binaryData: Data?
        if let binPath = input.binaryPath?.trimmingCharacters(in: .whitespacesAndNewlines), !binPath.isEmpty {
            let url = try CapabilityPathValidator.validateReadableFile(
                at: binPath,
                maxBytes: EmulatorCPIO.maxArchiveBytes,
                context: pathCtx,
                label: "binaryPath"
            )
            binaryData = try CapabilityPathValidator.readValidatedFile(
                at: url.path,
                maxBytes: EmulatorCPIO.maxArchiveBytes,
                context: pathCtx,
                label: "binaryPath"
            )
            artifactURL = url
        } else if let b64 = input.dataBase64, !b64.isEmpty {
            guard let decoded = Data(base64Encoded: b64),
                  decoded.count <= EmulatorCPIO.maxArchiveBytes else {
                throw CapabilityError.invalidArgument("Invalid or oversized dataBase64 payload.")
            }
            binaryData = decoded
        } else {
            binaryData = nil
        }

        let manifestText: String?
        if let mPath = input.manifestPath?.trimmingCharacters(in: .whitespacesAndNewlines), !mPath.isEmpty {
            let mData = try CapabilityPathValidator.readValidatedFile(
                at: mPath,
                maxBytes: 1024 * 1024,
                context: pathCtx,
                label: "manifestPath"
            )
            guard let text = String(data: mData, encoding: .utf8) else {
                throw CapabilityError.invalidArgument("manifestPath is not valid UTF-8.")
            }
            manifestText = text
        } else {
            manifestText = input.manifest
        }

        if let resolved = resolveSource(),
           Self.isBuiltInInitfsApp(name: cleanName, initfsURL: resolved.initfs) {
            guard let binaryData, bundleData == nil else {
                throw CapabilityError.invalidArgument(
                    "'\(cleanName)' is a built-in ROM app in initfs.cpio; provide binaryPath or use /v1/os/initfs/patch."
                )
            }
            try EmulatorCPIO.validateAArch64ELF(binaryData)
            if !input.reboot && on && ramInspector.isVHSPAvailable() {
                let res = try await hotSwapApp(
                    name: cleanName,
                    binaryData: binaryData,
                    title: input.title,
                    launch: input.launch,
                    persist: true
                )
                guard res.ok && !res.rolledBack else {
                    let msg = res.detail.isEmpty
                        ? "Live hot-swap for '\(cleanName)' failed (\(res.statusLabel))."
                        : res.detail
                    throw CapabilityError.internalError(msg)
                }
                return try Self.encodeCapabilityJSONObject([
                    "ok": true,
                    "name": cleanName,
                    "method": "hotswap",
                    "rebooted": false,
                    "launched": input.launch,
                ])
            }
            var setFiles: [(path: String, data: Data, mode: UInt32)] = [
                (path: "apps/\(cleanName)", data: binaryData, mode: 0o100755),
            ]
            if let manifestText {
                setFiles.append((path: "apps/.manifests/\(cleanName)", data: Data(manifestText.utf8), mode: 0o100644))
            }
            var titles: [String: String] = [:]
            if let title = input.title?.trimmingCharacters(in: .whitespacesAndNewlines), !title.isEmpty {
                titles[cleanName] = title
            }
            let op = EmulatorCPIO.PatchOperation(setFiles: setFiles, removePaths: [], homeTitles: titles)
            let patched = try await patchInitfsUnlocked(base: "active", operation: op, rebootIfRunning: true)
            return try Self.encodeCapabilityJSONObject([
                "ok": true,
                "name": cleanName,
                "method": "initfs",
                "rebooted": patched.rebooted,
                "launched": false,
            ])
        }

        guard ramInspector.isAttached else {
            throw CapabilityError.conflict("Emulator must be running with RAM attached to install user apps.")
        }

        let payload: Data
        let isPythonApp: Bool
        if let bundleData {
            guard bundleData.starts(with: Data("VBDL1\0\0\0".utf8)) else {
                throw CapabilityError.invalidArgument("Bundle file is not a valid VBDL1 archive.")
            }
            payload = bundleData
            isPythonApp = false
        } else if let binaryData {
            try EmulatorCPIO.validateAArch64ELF(binaryData)
            isPythonApp = binaryData.starts(with: Data("#!".utf8))
            if isPythonApp {
                try await AppDelegate.shared.ensureEmulatorPythonAndFont()
            }
            payload = try EmulatorVBDL1.packSingleApp(
                name: cleanName,
                binaryData: binaryData,
                manifestText: manifestText
            )
        } else {
            throw CapabilityError.invalidArgument("Provide either bundlePath or binaryPath/dataBase64.")
        }

        let cleanTitle = input.title?.trimmingCharacters(in: .whitespacesAndNewlines)
        let ok: Bool
        if ramInspector.shmRing.isGuestReady {
            ok = await Task.detached(priority: .userInitiated) { [ramInspector] in
                ramInspector.shmRing.installArtifact(name: cleanName, title: cleanTitle, data: payload, rawELF: false).ok
            }.value
        } else {
            ok = await Task.detached(priority: .userInitiated) { [ramInspector] in
                ramInspector.pushBundle(name: cleanName, title: cleanTitle, vbdlData: payload)
            }.value
        }
        guard ok else {
            throw CapabilityError.internalError("Shared-RAM VBDL1 bundle push for '\(cleanName)' failed or timed out.")
        }

        let resolvedTitle = (cleanTitle?.isEmpty == false ? cleanTitle! : cleanName)
        let installedBytes = binaryData?.count ?? payload.count
        await AppDelegate.shared.syncEmulatorInstalledApp(
            name: cleanName,
            title: resolvedTitle,
            workspace: context.activeWorkspace,
            artifactURL: artifactURL,
            bytes: installedBytes
        )

        await MainActor.run {
            AppDelegate.shared.emulatorTenant?.recordStudioInstalledApp(name: cleanName, title: resolvedTitle, bytes: installedBytes)
            AppDelegate.shared.emulatorTenant?.refreshPhoneApps()
        }

        var launched = false
        if input.launch {
            _ = try await launchApp(name: cleanName)
            launched = true
        }
        return try Self.encodeCapabilityJSONObject([
            "ok": true,
            "name": cleanName,
            "method": "vbdl1",
            "rebooted": false,
            "launched": launched,
        ])
    }

    // MARK: - Backend Serialization & Process Helpers

    private func encodedStatusPayload() async throws -> CapabilityResponsePayload {
        let snap = try await statusSnapshot()
        let osObj = try JSONSerialization.jsonObject(with: snap.osJSON)
        var dict: [String: Any] = [
            "ok": true,
            "pid": Int(snap.pid),
            "supportDir": snap.supportDir,
            "socketPath": snap.socketPath,
            "state": snap.state,
            "on": snap.on,
            "running": snap.running,
            "ramAttached": snap.ramAttached,
            "emulatorPaired": snap.emulatorPaired,
            "emulatorOnline": snap.emulatorOnline,
            "physicalPhonePaired": snap.physicalPhonePaired,
            "os": osObj,
            "glass": [
                "running": snap.glass.running,
                "ready": snap.glass.ready,
                "port": snap.glass.port,
                "baseURL": snap.glass.baseURL as Any,
                "pid": snap.glass.pid as Any,
            ],
        ]
        if let err = snap.error { dict["error"] = err }
        if let repoPath = snap.repoPath {
            dict["repoPath"] = repoPath
            dict["canModifyOS"] = true
        } else {
            dict["canModifyOS"] = false
        }
        if let powerJSON = snap.powerJSON,
           let powerObj = try? JSONSerialization.jsonObject(with: powerJSON) {
            dict["power"] = powerObj
        }
        if let cmpsJSON = snap.compositorJSON,
           let cmpsObj = try? JSONSerialization.jsonObject(with: cmpsJSON) {
            dict["compositor"] = cmpsObj
        }
        if let pidJSON = snap.pidRecordJSON,
           let pidObj = try? JSONSerialization.jsonObject(with: pidJSON) {
            dict["pidRecord"] = pidObj
        }
        if let accel = snap.accel { dict["accel"] = accel }
        if let accelPolicy = snap.accelPolicy { dict["accelPolicy"] = accelPolicy }
        if let reason = snap.accelFallbackReason { dict["accelFallbackReason"] = reason }
        if let pollFPS = snap.pollFPS { dict["pollFPS"] = pollFPS }
        if let bmJSON = snap.bootMetricsJSON,
           let bmObj = try? JSONSerialization.jsonObject(with: bmJSON) {
            dict["bootMetrics"] = bmObj
        }
        if let cmpsMsJSON = snap.compositorMsJSON,
           let cmpsMsObj = try? JSONSerialization.jsonObject(with: cmpsMsJSON) {
            dict["compositorMs"] = cmpsMsObj
        }
        if let shmJSON = snap.shmJSON,
           let shmObj = try? JSONSerialization.jsonObject(with: shmJSON) {
            dict["shm"] = shmObj
        }
        if let vhspReady = snap.vhspReady { dict["vhspReady"] = vhspReady }
        if let hotswapJSON = snap.hotswapJSON,
           let hsObj = try? JSONSerialization.jsonObject(with: hotswapJSON) {
            dict["hotswap"] = hsObj
        }
        if let audioJSON = snap.audioJSON,
           let audioObj = try? JSONSerialization.jsonObject(with: audioJSON) {
            dict["audio"] = audioObj
        }
        return .json(try Self.encodeCapabilityJSONObject(dict))
    }

    private func powerActionResponse(action: String) throws -> Data {
        var out: [String: Any] = ["ok": true, "action": action]
        if let pw = ramInspector.readPowerState(),
           let pwObj = try? JSONSerialization.jsonObject(with: try Self.encodeCapabilityJSON(pw)) {
            out["power"] = pwObj
        }
        return try Self.encodeCapabilityJSONObject(out)
    }

    private static func optionalValidatedFile(
        _ rawPath: String?,
        maxBytes: Int,
        context: CapabilityPathValidator.Context,
        label: String
    ) throws -> URL? {
        guard let trimmed = rawPath?.trimmingCharacters(in: .whitespacesAndNewlines),
              !trimmed.isEmpty else {
            return nil
        }
        return try CapabilityPathValidator.validateReadableFile(
            at: trimmed,
            maxBytes: maxBytes,
            context: context,
            label: label
        )
    }

    private static func decodeCapabilityInput<T: Decodable>(_ type: T.Type, from data: Data) throws -> T {
        let payload = data.isEmpty ? Data("{}".utf8) : data
        do {
            return try JSONDecoder().decode(T.self, from: payload)
        } catch {
            throw CapabilityError.invalidArgument("Invalid parameters: \(error.localizedDescription)")
        }
    }

    private static func encodeCapabilityJSON<T: Encodable>(_ value: T) throws -> Data {
        let enc = JSONEncoder()
        enc.outputFormatting = [.sortedKeys]
        enc.dateEncodingStrategy = .iso8601
        return try enc.encode(value)
    }

    private static func encodeCapabilityJSONObject(_ dict: [String: Any]) throws -> Data {
        try JSONSerialization.data(withJSONObject: dict, options: [.sortedKeys])
    }

    /// A whole system applied here can go to the phone too, rebuilt for it from the same source:
    /// the checkout this app works in, pinned as it is now. Files built anywhere else stay in Preview:
    /// the phone would get something other than what was tried, and building runs that folder's tools.
    /// Returns what to tell whoever applied it.
    private func stageForPhone(files: [URL], localRepo: URL?, description: String?) async -> (Bool, String) {
        guard !files.isEmpty else { return (false, "Nothing in it runs on a phone.") }
        let host = AppDelegate.shared
        guard let root = [localRepo, host.effectiveLocalRepo].compactMap({ $0 }).first(where: OwnerOSBuild.isPhoneCheckout) else {
            return (false, OwnerOSBuild.checkoutOnly)
        }
        guard files.allSatisfy({ OwnerOSBuild.checkout(containing: $0)?.resolvingSymlinksInPath().path == root.resolvingSymlinksInPath().path }) else {
            return (false, "Not ready to send to a phone: these files were not built in \(root.path).")
        }
        do {
            let source = try await host.ownerOS.source(of: root)
            return await MainActor.run {
                let summary = description?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
                host.promotionService.stage(
                    kind: .osFull, targetName: "os", title: "Your VioletOS",
                    summary: summary.isEmpty ? "Applied in Preview" : summary,
                    workspacePath: root.path, sourceID: source.id, canTry: source.tries)
                return (true, "Ready to send to a Moto G Play 2024 from Review & Send. Violet Agent builds it for the phone then.")
            }
        } catch {
            return (false, "Not ready to send to a phone: \(error.localizedDescription)")
        }
    }

    /// Reads both outputs while it runs: a child that fills one unread pipe never ends.
    static func runSubprocess(
        executableURL: URL,
        arguments: [String],
        currentDirectoryURL: URL?,
        environment: [String: String]
    ) async throws -> (exitCode: Int32, stdout: String, stderr: String) {
        let proc = Process()
        proc.executableURL = executableURL
        proc.arguments = arguments
        proc.currentDirectoryURL = currentDirectoryURL
        proc.environment = environment

        let outPipe = Pipe()
        let errPipe = Pipe()
        AgentIsolation.setCloseOnExec(outPipe.fileHandleForReading.fileDescriptor)
        AgentIsolation.setCloseOnExec(errPipe.fileHandleForReading.fileDescriptor)
        proc.standardOutput = outPipe
        proc.standardError = errPipe
        proc.standardInput = FileHandle.nullDevice

        final class SubprocessBox: @unchecked Sendable {
            let lock = NSLock()
            var outData = Data()
            var errData = Data()
        }
        let box = SubprocessBox()
        let group = DispatchGroup()

        return try await withCheckedThrowingContinuation { cont in
            group.enter()
            group.enter()
            group.enter()

            DispatchQueue.global(qos: .userInitiated).async {
                let data = outPipe.fileHandleForReading.readDataToEndOfFile()
                box.lock.lock()
                box.outData = data
                box.lock.unlock()
                group.leave()
            }
            DispatchQueue.global(qos: .userInitiated).async {
                let data = errPipe.fileHandleForReading.readDataToEndOfFile()
                box.lock.lock()
                box.errData = data
                box.lock.unlock()
                group.leave()
            }
            proc.terminationHandler = { _ in
                group.leave()
            }

            do {
                try proc.run()
            } catch {
                try? outPipe.fileHandleForWriting.close()
                try? errPipe.fileHandleForWriting.close()
                proc.terminationHandler = nil
                group.leave()
                cont.resume(throwing: error)
                return
            }

            group.notify(queue: DispatchQueue.global(qos: .userInitiated)) {
                box.lock.lock()
                let out = String(decoding: box.outData, as: UTF8.self)
                let err = String(decoding: box.errData, as: UTF8.self)
                box.lock.unlock()
                cont.resume(returning: (proc.terminationStatus, out, err))
            }
        }
    }

    private static func parseLastJSONLine(from stdout: String) -> [String: Any]? {
        for rawLine in stdout.split(whereSeparator: \.isNewline).reversed() {
            let trimmed = rawLine.trimmingCharacters(in: .whitespacesAndNewlines)
            guard trimmed.hasPrefix("{"),
                  let data = trimmed.data(using: .utf8),
                  let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
                continue
            }
            return obj
        }
        return nil
    }

    private static func tailSummary(_ text: String, maxChars: Int = 500) -> String {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard trimmed.count > maxChars else { return trimmed }
        return String(trimmed.suffix(maxChars))
    }
}

/// Preview is a local workspace. Phone changes and sending are separate, explicit actions.
struct PhonePanel: View {
    @ObservedObject var emulator: Emulator
    let close: () -> Void
    let pair: () -> Void
    var compact: (() -> Void)? = nil
    var showChat = false
    @ObservedObject private var host = AppDelegate.shared
    @ObservedObject private var phoneTwin = AppDelegate.shared.phoneTwinSync
    @State private var showingControls = false
    @State private var typing = false
    @State private var busy = false
    @State private var problem: String?
    @State private var confirmation: Change?
    @State private var helpOpen = false

    private enum Change: Identifiable {
        case reset, replace(String, UInt64)
        var id: String { String(describing: self) }
    }

    private var sourceKey: String? {
        guard let phone = host.physicalPhone,
              phoneTwin.status.phoneKey == nil || phoneTwin.status.phoneKey == phone.key else { return nil }
        return phone.key
    }

    private var sourceName: String {
        sourceKey == nil ? "your phone" : (host.physicalPhone?.displayName ?? "your phone")
    }

    private var working: Bool { busy || phoneTwin.status.syncing }

    private var subtitle: String {
        switch emulator.state {
        case .off: return "Off"
        case .missing: return "Setup needed"
        case .starting: return "Starting…"
        case .failed: return "Couldn’t start"
        case .running:
            if phoneTwin.awaitingHandsetMirror { return "Waiting for your Violet" }
            if working { return "Updating Preview…" }
            if phoneTwin.status.pendingChange != nil { return "Changes on your phone" }
            if phoneTwin.status.lastError != nil { return "Sync paused" }
            if emulator.displayStatus.asleep { return "Screen asleep" }
            if emulator.displayStatus.locked { return "Screen locked" }
            if phoneTwin.status.mode == .mirrored { return "From \(sourceName)" }
            return "On this Mac"
        }
    }

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 8) {
                VStack(alignment: .leading, spacing: 1) {
                    Text("Preview").font(Violet.text(15).weight(.semibold)).foregroundStyle(Violet.ink)
                    Text(subtitle).font(Violet.text(12)).foregroundStyle(Violet.inkSoft)
                        .lineLimit(2).help(subtitle)
                }
                .accessibilityElement(children: .ignore)
                .accessibilityLabel("Preview")
                .accessibilityValue(subtitle)
                .accessibilityIdentifier("phone_panel.status")
                Spacer(minLength: 2)
                if working {
                    ProgressView().controlSize(.small)
                } else if emulator.state == .running {
                    if let pending = phoneTwin.status.pendingChange, let key = sourceKey {
                        Button("Review") { confirmation = .replace(key, pending.generation) }
                            .buttonStyle(Pill(kind: .plain, height: 28))
                            .accessibilityIdentifier("phone_twin.refresh")
                    } else if phoneTwin.status.lastError != nil {
                        Button("Details") { showSyncIssue() }
                            .buttonStyle(Pill(kind: .plain, height: 28))
                    } else if emulator.displayStatus.asleep {
                        Button("Wake") { powerKey() }.buttonStyle(Pill(kind: .plain, height: 28))
                    }
                }
                options
                Button(action: close) { Image(systemName: showChat ? "sidebar.left" : "sidebar.right") }
                    .buttonStyle(RoundKey(dark: false, size: 28))
                    .accessibilityLabel(showChat ? "Show chat" : "Hide Preview")
                    .help(showChat ? "Show chat" : "Hide Preview  ⌘3")
                    .accessibilityIdentifier("phone_panel.close")
            }
            .frame(minHeight: 56)

            if let fallback = emulator.osStatus.bootState.lastFallbackReason, !emulator.watchdogBannerDismissed {
                EmulatorFallbackBanner(reason: fallback) { emulator.watchdogBannerDismissed = true }
                    .padding(.bottom, 6)
            }
            if let rollback = emulator.hotswapRollbackNotice {
                EmulatorFallbackBanner(reason: rollback) { emulator.clearHotSwapNotice() }
                    .padding(.bottom, 6)
            }
            EmulatorScreen(emulator: emulator, accessibilityScope: "phone_panel.preview")
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .layoutPriority(-1)
                .padding(.vertical, 4)
            if emulator.state == .running && !phoneTwin.awaitingHandsetMirror && !host.requiresPhysicalPhoneSelection {
                EmulatorQuickControlsRow(emulator: emulator, typing: $typing, problem: $problem)
                    .padding(.vertical, 8)
            }
            PreviewChanges(pair: pair)
        }
        .padding(.horizontal, 16)
        .padding(.bottom, 10)
        .frame(width: 340)
        .frame(maxHeight: .infinity)
        .background(Violet.side)
        .overlay(alignment: .leading) { Rectangle().fill(Violet.line).frame(width: 1) }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("phone_panel")
        .onChange(of: emulator.state) { _, state in if state != .running { typing = false } }
        .sheet(isPresented: $showingControls) {
            EmulatorControlsView(emulator: emulator, close: { showingControls = false })
        }
        .alert(item: $confirmation) { change in
            switch change {
            case .reset:
                return Alert(title: Text("Reset Preview?"),
                    message: Text("This removes the apps and settings copied from your phone and restores the original system on this Mac. You may lose local edits. Your phone stays unchanged."),
                    primaryButton: .destructive(Text("Reset Preview")) {
                        perform { _ = try await phoneTwin.resetToStock() }
                    }, secondaryButton: .cancel())
            case let .replace(key, generation):
                return Alert(title: Text("Use changes from \(sourceName)?"),
                    message: Text("Apps and settings from your phone may replace edits in Preview. Cancel to review your work first. Your phone stays unchanged."),
                    primaryButton: .destructive(Text("Replace in Preview")) {
                        guard sourceKey == key, phoneTwin.status.pendingChange?.generation == generation else {
                            problem = "Your phone changed again. Review the latest changes first."
                            return
                        }
                        sync(key, replace: true)
                    }, secondaryButton: .cancel())
            }
        }
        .alert("Preview", isPresented: Binding(get: { problem != nil }, set: { if !$0 { problem = nil } })) {
            Button("OK") { problem = nil }
        } message: { Text(problem ?? "") }
        .alert("Using Preview", isPresented: $helpOpen) {
            Button("Got it") {}
        } message: {
            Text("Click to tap, drag to swipe, or click a text field and type. Hold Option while dragging to pinch.\n\nTry changes here on your Mac. When an app is ready, review it below the screen and choose what to send to your phone.")
        }
    }

    private var options: some View {
        Menu {
            if let compact { Button("Hide chat", action: compact) }
            Button("How to use Preview") { helpOpen = true }
            if let key = sourceKey {
                Button("Sync from Phone") { sync(key) }
                    .disabled(working || emulator.state != .running)
                    .accessibilityIdentifier("phone_twin.sync_now")
            }
            Divider()
            if emulator.state == .running && !phoneTwin.awaitingHandsetMirror && !host.requiresPhysicalPhoneSelection {
                Button(typing ? "Hide Text Entry" : "Enter Text…") { typing.toggle() }
                    .accessibilityIdentifier("phone_panel.keyboard")
                Button(emulator.displayStatus.asleep ? "Wake Screen" : "Lock Screen") { powerKey() }
                    .accessibilityIdentifier("emulator.quick.power")
                Button(emulator.audioMuted ? "Unmute Sound" : "Mute Sound") { emulator.toggleAudioMuted() }
                    .accessibilityIdentifier("emulator.quick.audio_mute")
                Button("Restart Preview") { perform { _ = try await emulator.runUICapability(.reboot) } }
                    .disabled(working)
                    .accessibilityIdentifier("emulator.quick.reboot")
            }
            Button(emulator.on ? "Turn Off Preview" : "Start Preview") {
                let action: CapabilityID = emulator.on ? .stop : .start
                perform { _ = try await emulator.runUICapability(action) }
            }
            .disabled(working)
            .accessibilityIdentifier("emulator.quick.start_stop")
            Divider()
            Button("Developer Tools…") { showingControls = true }
                .accessibilityIdentifier("emulator.quick.controls")
            if phoneTwin.status.mode == .mirrored {
                Button("Reset Preview…", role: .destructive) { confirmation = .reset }
                    .disabled(working || emulator.state != .running)
                    .accessibilityIdentifier("phone_twin.reset_stock")
            }
        } label: {
            Image(systemName: "ellipsis").font(.system(size: 14, weight: .semibold))
                .foregroundStyle(Violet.ink).frame(width: 28, height: 28)
                .background(Circle().fill(Violet.fill))
        }
        .menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize()
        .accessibilityLabel("Preview options").help("Preview options")
        .accessibilityIdentifier("phone_panel.more")
    }

    private func powerKey() {
        perform {
            let data = try JSONEncoder().encode(PowerKeyInput(holdMs: 120))
            _ = try await emulator.runUICapability(.powerKey, inputData: data)
        }
    }

    private func showSyncIssue() {
        problem = "Preview couldn’t sync. Check that your phone is connected, then choose Sync from Phone in Preview options."
    }

    private func sync(_ key: String, replace: Bool = false) {
        perform {
            do { _ = try await phoneTwin.syncNow(phoneKey: key, force: replace) }
            catch { if replace || phoneTwin.status.pendingChange == nil { showSyncIssue() } }
        }
    }

    private func perform(_ work: @escaping @MainActor () async throws -> Void) {
        guard !busy else { return }
        busy = true
        Task { @MainActor in
            defer { busy = false }
            do { try await work() }
            catch { problem = error.localizedDescription }
        }
    }
}

private struct PreviewActionStyle: ButtonStyle {
    @Environment(\.isEnabled) private var enabled
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(Violet.text(13).weight(.semibold))
            .padding(.horizontal, 15)
            .foregroundStyle(Violet.onKey)
            .background(RoundedRectangle(cornerRadius: 12, style: .continuous).fill(Violet.key))
            .opacity(enabled ? (configuration.isPressed ? 0.72 : 1) : 0.4)
    }
}

struct PreviewChanges: View {
    let pair: () -> Void
    @ObservedObject private var host = AppDelegate.shared
    @ObservedObject private var promotions = AppDelegate.shared.promotionService
    @State private var showingReview = false
    @State private var notice: PromotionNotice?

    var body: some View {
        let items = promotions.activePromotions
        let ready = items.contains { [.staged, .failed, .rolledBack, .wentBack].contains($0.state) }
        let label = ready ? "Review & Send" : "View Progress"
        VStack(spacing: 6) {
            if !items.isEmpty || showingReview {
                Button {
                    notice = nil
                    showingReview = true
                } label: {
                    HStack(spacing: 9) {
                        Image(systemName: ready ? "paperplane" : "clock")
                        Text(label)
                        Text("\(items.count)").font(.system(size: 11, weight: .bold))
                            .padding(.horizontal, 6).frame(minWidth: 19, minHeight: 19)
                            .background(Capsule().fill(Violet.onKey.opacity(0.13)))
                    }
                    .frame(maxWidth: .infinity, minHeight: 38)
                    .contentShape(Rectangle())
                }
                .buttonStyle(PreviewActionStyle())
                .accessibilityLabel(label)
                .accessibilityValue(items.count == 1 ? "1 change" : "\(items.count) changes")
                .accessibilityIdentifier("promotion.review")
                .help("Choose what to send to your phone")
                .popover(isPresented: $showingReview, arrowEdge: .leading) {
                    PromotionStagingPopover(promotions: promotions, host: host,
                        close: { showingReview = false }, pair: {
                            showingReview = false
                            pair()
                        }, notice: $notice)
                }
            }
            let remark = notice?.message(in: promotions.items)
            if let says = remark ?? promotions.installedNotice, !showingReview {
                HStack {
                    Text(says).font(Violet.text(12)).foregroundStyle(Violet.inkSoft)
                        .lineLimit(4).help(says)
                    Spacer(minLength: 0)
                    Button { if remark == nil { promotions.installedID = nil } else { notice = nil } } label: { Image(systemName: "xmark") }
                        .buttonStyle(.plain).help("Dismiss message")
                }
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("promotion.bar")
    }
}

private struct PromotionStagingPopover: View {
    @ObservedObject var promotions: PromotionService
    @ObservedObject var host: HostModel
    let close: () -> Void
    let pair: () -> Void
    @Binding var notice: PromotionNotice?
    @State private var busyID: String?
    @State private var expandedDiffID: String?
    @State private var removing: StagedPromotion?

    private var online: Bool { host.physicalTenant?.online ?? false }

    private func destination(_ item: StagedPromotion) -> String {
        guard let key = item.targetPhoneKey else { return host.physicalPhone?.displayName ?? "your phone" }
        return host.saved.phones.first { $0.key == key }?.displayName ?? "its paired phone"
    }

    var body: some View {
        let says = notice?.message(in: promotions.items) ?? promotions.installedNotice
        VStack(alignment: .leading, spacing: 16) {
            HStack(alignment: .top, spacing: 12) {
                VStack(alignment: .leading, spacing: 6) {
                    Text("Send to phone").font(Violet.text(19).weight(.semibold))
                    if let phone = host.physicalPhone {
                        HStack(spacing: 6) {
                            Image(systemName: "iphone")
                            Text(phone.displayName).fixedSize(horizontal: false, vertical: true)
                            Text(online ? "Connected" : "Offline").foregroundStyle(.secondary).fixedSize()
                        }.font(Violet.text(12))
                    } else {
                        Text("Pair your Violet to send apps and updates.")
                            .font(Violet.text(13)).foregroundStyle(.secondary)
                        Button("Pair a Phone…", action: pair).buttonStyle(Pill(height: 30))
                            .accessibilityIdentifier("promotion.pair")
                    }
                }
                Spacer(minLength: 0)
                Button(action: close) { Image(systemName: "xmark") }
                    .buttonStyle(RoundKey(dark: false, size: 26)).help("Close review")
                    .accessibilityIdentifier("promotion.review.close")
            }
            if promotions.activePromotions.isEmpty {
                if says == nil { Text("No pending changes.").foregroundStyle(.secondary) }
            } else {
                ViewThatFits(in: .vertical) {
                    candidates.fixedSize(horizontal: false, vertical: true)
                    ScrollView { candidates }
                }
                .frame(maxHeight: 310, alignment: .top).fixedSize(horizontal: false, vertical: true)
            }
            if let says {
                Text(says).font(Violet.text(12)).foregroundStyle(.secondary)
                    .lineLimit(4).help(says).accessibilityIdentifier("promotion.review.notice")
            } else if host.physicalPhone != nil && !promotions.activePromotions.isEmpty {
                Text(promotions.isTrying(phoneKey: host.physicalPhone?.key) ? "Keep the system on your phone, or restart it, before you send anything else."
                        : online ? "Send one change at a time. Finish installing on your phone."
                            : "Queued changes send automatically when your phone reconnects.")
                    .font(Violet.text(12)).foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .padding(20).frame(width: 368, alignment: .leading)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("promotion.review_panel")
        .alert(item: $removing) { item in
            let app = item.kind == .app
            return Alert(title: Text(app ? "Remove \(item.title) from the list?" : "Restore Preview?"),
                message: Text(app
                    ? "The app stays in Preview. Removing it here won’t delete anything on your phone."
                    : "This removes the pending change and requests the original version in Preview. Your phone stays unchanged."),
                primaryButton: .destructive(Text(app ? "Remove from List" : "Restore Preview")) {
                    guard promotions.promotion(id: item.id) == item else {
                        report("This change was updated. Review it again.")
                        return
                    }
                    promotions.revert(id: item.id)
                    report(app ? "Removed \(item.title) from the list. Preview is unchanged." : "Restore requested. Check Preview before continuing.")
                }, secondaryButton: .cancel())
        }
    }

    private var candidates: some View {
        VStack(spacing: 0) {
            ForEach(promotions.activePromotions) { item in
                Divider()
                candidate(item).padding(.vertical, 12)
            }
            Divider()
        }
    }

    private func report(_ text: String) {
        notice = PromotionNotice(text: text)
    }

    private func candidate(_ item: StagedPromotion) -> some View {
        let bound = item.targetPhoneKey == nil || item.targetPhoneKey == host.physicalPhone?.key
        let failed = item.state == .failed || item.state == .rolledBack
        let ready = item.state == .staged || item.state == .wentBack || failed
        let active = item.state == .promoting || busyID == item.id
        let progress = promotions.progress[item.id]
        let sendingOS = item.kind == .osFull && item.state == .promoting
        let trying = promotions.isTrying(phoneKey: host.physicalPhone?.key)
        let pending = promotions.activePromotions.contains { $0.state == .offered || $0.state == .promoting || $0.state == .queued }
        return VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 10) {
                Image(systemName: item.kind == .app ? "app.dashed" : "gearshape")
                    .font(.system(size: 18)).frame(width: 36, height: 36)
                    .background(RoundedRectangle(cornerRadius: 10).fill(Violet.fill))
                VStack(alignment: .leading, spacing: 3) {
                    Text(item.title).font(Violet.text(14).weight(.semibold))
                        .fixedSize(horizontal: false, vertical: true)
                    Text(bound ? status(item) : "For \(destination(item))")
                        .font(Violet.text(12)).foregroundStyle(failed ? Violet.problemInk : Violet.inkSoft)
                        .fixedSize(horizontal: false, vertical: true)
                }
                Spacer(minLength: 0)
                if active {
                    ProgressView().controlSize(.small)
                } else if ready && bound, let phone = host.physicalPhone {
                    Button {
                        guard phone.key == host.physicalPhone?.key, promotions.promotion(id: item.id) == item else {
                            report("The phone or app changed. Review it again.")
                            return
                        }
                        busyID = item.id
                        notice = nil
                        host.promoteDraftToPhysicalPhone(id: item.id) { ok, message in
                            busyID = nil
                            notice = PromotionNotice(text: message, offerID: ok ? item.id : nil)
                        }
                    } label: {
                        Text(online ? (failed ? "Retry" : "Send") : "Queue")
                            .fixedSize().frame(height: 30)
                    }
                    .buttonStyle(PreviewActionStyle())
                    .disabled(busyID != nil || pending || trying)
                    .accessibilityIdentifier("promotion.send.\(item.id)")
                }
                if sendingOS {
                    Button("Stop") { host.ownerOS.cancel(id: item.id) }
                        .buttonStyle(.link)
                        .accessibilityIdentifier("promotion.stop.\(item.id)")
                } else if [.awaitingRestart, .rolledBack, .trying, .wentBack].contains(item.state) {
                    Button { promotions.stopWaiting(id: item.id) } label: {
                        Image(systemName: "minus.circle").font(.system(size: 15)).frame(width: 24, height: 28)
                    }
                    .buttonStyle(.plain).foregroundStyle(.secondary)
                    .help(item.state == .awaitingRestart
                        ? "Remove from List. Your phone still starts this system at its next restart."
                        : item.state == .trying ? "Remove from List. Your phone stays as it is." : "Remove from List")
                    .accessibilityLabel("Remove from List")
                    .accessibilityIdentifier("promotion.remove.\(item.id)")
                } else if !active && item.state != .offered {
                    Button { removing = item } label: {
                        Image(systemName: "minus.circle").font(.system(size: 15)).frame(width: 24, height: 28)
                    }
                    .buttonStyle(.plain).foregroundStyle(.secondary)
                    .help(item.kind == .app ? "Remove from List" : "Restore Preview")
                    .accessibilityLabel(item.kind == .app ? "Remove from List" : "Restore Preview")
                    .disabled(busyID != nil)
                    .accessibilityIdentifier("promotion.remove.\(item.id)")
                }
            }
            if sendingOS, let code = progress?.keyCode {
                if progress?.stage == "approving" {
                    HStack(spacing: 8) {
                        Text(code).font(.system(size: 17, weight: .semibold, design: .monospaced)).textSelection(.enabled)
                        Text("Allow it only if your phone shows this code.")
                            .font(Violet.text(12)).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                    }
                    .accessibilityElement(children: .combine)
                    .accessibilityIdentifier("promotion.code.\(item.id)")
                }
                ForEach(progress?.warnings ?? [], id: \.self) { warning in
                    Text(warning).font(Violet.text(12)).foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            if item.kind == .osFull, item.canTry == false, item.state == .staged || item.state == .offered,
               host.physicalTenant?.ownerOSPhone?.tries == true {
                Text("This version has no “Try it first”, so your phone can only install it.")
                    .font(Violet.text(12)).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            }
            if let error = item.lastError, !error.isEmpty {
                Text(error).font(Violet.text(12)).foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if let diff = item.diffSummary, !diff.isEmpty {
                Button(expandedDiffID == item.id ? "Hide Changes" : "View Changes") {
                    expandedDiffID = expandedDiffID == item.id ? nil : item.id
                }.buttonStyle(.link)
                if expandedDiffID == item.id {
                    Text(diff).font(.system(size: 11, design: .monospaced)).textSelection(.enabled)
                }
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("promotion.item.\(item.id)")
    }

    private func status(_ item: StagedPromotion) -> String {
        switch item.state {
        case .staged: return item.kind == .app ? "App" : "System update"
        case .queued:
            return promotions.isTrying(phoneKey: item.targetPhoneKey ?? host.physicalPhone?.key)
                ? "Waiting until you keep the system you are trying, or restart your phone"
                : "Waiting for \(destination(item)) to connect"
        case .offered:
            return host.physicalTenant?.ownerOSPhone?.tries == true && item.canTry == true
                ? "Choose Install or Try it first on \(destination(item))" : "Continue on \(destination(item))"
        case .promoting: return promotions.progress[item.id]?.line(phone: destination(item)) ?? "Sending to \(destination(item))…"
        case .awaitingRestart: return "Waiting for your phone to restart. Unlock it to \(item.asTry == true ? "try the system" : "finish")."
        case .trying: return "Trying it on \(destination(item)). A restart goes back."
        case .wentBack: return "Your phone went back to the system from before."
        case .failed: return item.kind == .osFull ? "Not installed on \(destination(item))" : "Couldn’t send to \(destination(item))"
        case .rolledBack:
            return item.asTry == true ? "Stopped early on \(destination(item)) and went back" : "Didn’t start on \(destination(item))"
        case .promoted: return "Installed on \(destination(item))"
        case .dismissed: return "Removed from list"
        case .superseded: return "Replaced by a newer change"
        }
    }
}

/// Zero-copy Metal/IOSurface `CAMetalLayer` surface (with `CALayer` fallback) for emulator frames.
private struct EmulatorSurfaceView: NSViewRepresentable {
    let emulator: Emulator

    final class SurfaceNSView: NSView {
        weak var emulator: Emulator?
        private var displayLink: CADisplayLink?
        private var windowObservers: [NSObjectProtocol] = []
        private var hasInitialSyncPresent = false
        private var isDetached = false

        init(emulator: Emulator) {
            self.emulator = emulator
            super.init(frame: .zero)
            wantsLayer = true
            layerContentsRedrawPolicy = .never
        }
        required init?(coder: NSCoder) { fatalError() }

        private func currentBackingScale() -> CGFloat {
            window?.backingScaleFactor ?? NSScreen.main?.backingScaleFactor ?? 2.0
        }

        private func currentWindowVisibility() -> Bool {
            guard let window else { return false }
            return window.occlusionState.contains(.visible) && !window.isMiniaturized
        }

        override func makeBackingLayer() -> CALayer {
            if emulator?.isLegacyRenderer == true {
                let l = CALayer()
                l.contentsGravity = .resizeAspect
                l.magnificationFilter = .trilinear
                l.minificationFilter = .trilinear
                l.actions = ["contents": NSNull(), "bounds": NSNull(), "position": NSNull()]
                return l
            }
            let l = CAMetalLayer()
            emulator?.configureMetalLayer(l, scale: currentBackingScale())
            return l
        }

        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            removeWindowObservers()
            invalidateDisplayLink()

            let scale = currentBackingScale()
            layer?.contentsScale = scale

            guard let window else {
                if let layer {
                    emulator?.updateSurfaceVisibility(layer: layer, isVisible: false, displayLink: nil)
                }
                return
            }

            let center = NotificationCenter.default
            let names: [Notification.Name] = [
                NSWindow.didChangeOcclusionStateNotification,
                NSWindow.didMiniaturizeNotification,
                NSWindow.didDeminiaturizeNotification,
                NSWindow.didChangeScreenNotification,
            ]
            for name in names {
                let obs = center.addObserver(forName: name, object: window, queue: .main) { [weak self] _ in
                    self?.handleWindowStateChange()
                }
                windowObservers.append(obs)
            }

            let visible = currentWindowVisibility()
            if let metalLayer = layer as? CAMetalLayer, emulator?.isLegacyRenderer == false {
                displayLink = emulator?.attachDisplayLink(for: self, layer: metalLayer, isVisible: visible)
            } else if let layer {
                emulator?.updateSurfaceVisibility(layer: layer, isVisible: visible, displayLink: nil)
            }
            updateDrawableSizeAndSyncPresent(forceSync: visible)
        }

        override func viewDidChangeBackingProperties() {
            super.viewDidChangeBackingProperties()
            let scale = currentBackingScale()
            layer?.contentsScale = scale
            if let fallback = layer?.sublayers?.first(where: { $0.name == "violetLegacyFallback" }) {
                fallback.contentsScale = scale
            }
            updateDrawableSizeAndSyncPresent(forceSync: true)
        }

        override func layout() {
            super.layout()
            if let layer, let fallback = layer.sublayers?.first(where: { $0.name == "violetLegacyFallback" }) {
                CATransaction.begin()
                CATransaction.setDisableActions(true)
                fallback.frame = layer.bounds
                CATransaction.commit()
            }
            updateDrawableSizeAndSyncPresent(forceSync: !hasInitialSyncPresent)
        }

        private func handleWindowStateChange() {
            let visible = currentWindowVisibility()
            if let layer {
                emulator?.updateSurfaceVisibility(layer: layer, isVisible: visible, displayLink: displayLink)
            }
            if visible {
                updateDrawableSizeAndSyncPresent(forceSync: false)
            }
        }

        private func updateDrawableSizeAndSyncPresent(forceSync: Bool) {
            guard let metalLayer = layer as? CAMetalLayer,
                  emulator?.isLegacyRenderer == false,
                  bounds.width > 0,
                  bounds.height > 0 else { return }
            let scale = currentBackingScale()
            metalLayer.contentsScale = scale
            let targetSize = CGSize(
                width: max(1, round(bounds.width * scale)),
                height: max(1, round(bounds.height * scale))
            )
            let sizeChanged = (metalLayer.drawableSize != targetSize)
            if sizeChanged {
                metalLayer.drawableSize = targetSize
                emulator?.updateSurfaceDrawableSize(
                    layer: metalLayer,
                    drawableSize: targetSize,
                    preferredLayerDevice: metalLayer.preferredDevice
                )
            }
            if (sizeChanged || forceSync), currentWindowVisibility() {
                hasInitialSyncPresent = true
                emulator?.syncPresentIfReady(layer: metalLayer)
            }
        }

        private func removeWindowObservers() {
            let center = NotificationCenter.default
            for obs in windowObservers {
                center.removeObserver(obs)
            }
            windowObservers.removeAll()
        }

        private func invalidateDisplayLink() {
            displayLink?.invalidate()
            displayLink = nil
        }

        func attach(to emulator: Emulator) {
            isDetached = false
            self.emulator = emulator
            let scale = currentBackingScale()
            let drawableSize = CGSize(
                width: max(1, round(bounds.width * scale)),
                height: max(1, round(bounds.height * scale))
            )
            if let layer {
                emulator.attachSurface(layer, isVisible: currentWindowVisibility(), drawableSize: drawableSize)
            }
            if let window, let metalLayer = layer as? CAMetalLayer, !emulator.isLegacyRenderer {
                invalidateDisplayLink()
                displayLink = emulator.attachDisplayLink(
                    for: self,
                    layer: metalLayer,
                    isVisible: window.occlusionState.contains(.visible) && !window.isMiniaturized
                )
            }
        }

        func detach() {
            guard !isDetached else { return }
            isDetached = true
            removeWindowObservers()
            invalidateDisplayLink()
            if let layer {
                emulator?.detachSurface(layer)
            }
        }

        deinit {
            detach()
        }
    }

    func makeNSView(context: Context) -> SurfaceNSView {
        let view = SurfaceNSView(emulator: emulator)
        view.attach(to: emulator)
        return view
    }

    func updateNSView(_ nsView: SurfaceNSView, context: Context) {
        if nsView.emulator !== emulator {
            nsView.detach()
            nsView.attach(to: emulator)
        }
    }

    static func dismantleNSView(_ nsView: SurfaceNSView, coordinator: ()) {
        nsView.detach()
    }
}

/// The phone's screen, live: the emulator's frame in a phone's body, taps passed through; before it runs, what to do
/// A different handset's cached pixels cannot stand in for the selected Violet.
private struct HandsetMirrorPending: View {
    let scope: String
    @ObservedObject private var host = AppDelegate.shared
    @ObservedObject private var twin = AppDelegate.shared.phoneTwinSync
    @State private var confirming = false
    @State private var reviewPhoneKey: String?
    @State private var reviewGeneration: UInt64?
    @State private var busy = false
    @State private var issue: String?

    var body: some View {
        VStack(spacing: 16) {
            Image(systemName: "iphone").font(.system(size: 30)).foregroundStyle(.white.opacity(0.8))
            Text(host.requiresPhysicalPhoneSelection ? "Choose your Violet" : "Waiting for your Violet")
                .font(Violet.text(17).weight(.medium)).foregroundStyle(.white)
                .accessibilityIdentifier("\(scope).waiting")
            Text(host.requiresPhysicalPhoneSelection
                 ? "Open Violet in the sidebar to choose the phone for this app."
                 : "Preview will appear after this phone’s apps and Home have synced. Your local edits are kept for review.")
                .font(Violet.text(12.5)).foregroundStyle(.white.opacity(0.7))
                .multilineTextAlignment(.center).fixedSize(horizontal: false, vertical: true)
            if !host.requiresPhysicalPhoneSelection, host.physicalPhone != nil {
                if twin.status.syncing || busy {
                    ProgressView().controlSize(.small).tint(.white)
                } else if twin.status.pendingChange != nil {
                    Button("Review phone changes") {
                        reviewPhoneKey = host.physicalPhone?.key
                        reviewGeneration = twin.status.pendingChange?.generation
                        confirming = true
                    }
                        .buttonStyle(Pill(kind: .raised, height: 32))
                        .accessibilityIdentifier("\(scope).review")
                } else {
                    Button("Sync from Phone") { sync(force: false) }
                        .buttonStyle(Pill(kind: .raised, height: 32))
                        .accessibilityIdentifier("\(scope).sync")
                }
            }
            if let issue {
                Text(issue).font(Violet.text(12)).foregroundStyle(.white.opacity(0.7))
                    .multilineTextAlignment(.center)
            }
        }
        .padding(22)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .accessibilityElement(children: .contain)
        .onChange(of: host.physicalPhone?.key) { _, _ in confirming = false }
        .alert("Replace conflicting Preview edits?", isPresented: $confirming) {
            Button("Cancel", role: .cancel) {}
            Button("Replace in Preview", role: .destructive) { sync(force: true) }
        } message: {
            Text("This copies the selected phone’s apps and settings into Preview. Conflicting local edits may be replaced. The phone is unchanged.")
        }
    }

    private func sync(force: Bool) {
        guard !busy, let key = host.physicalPhone?.key else { return }
        if force, reviewPhoneKey != key || reviewGeneration != twin.status.pendingChange?.generation {
            issue = "The phone’s changes were updated. Review them again."
            return
        }
        busy = true
        issue = nil
        Task { @MainActor in
            defer { busy = false }
            do { _ = try await twin.syncNow(phoneKey: key, force: force) }
            catch { if twin.status.pendingChange == nil { issue = "Sync paused. Check that your Violet is connected and try again." } }
        }
    }
}

/// (or, with `still`, Violet's Home as the emulator showed it, for a page that shows the phone before it is paired).
struct EmulatorScreen: View {
    @ObservedObject var emulator: Emulator
    var still = false
    var accessibilityScope = "preview"
    @ObservedObject private var phoneTwin = AppDelegate.shared.phoneTwinSync
    @ObservedObject private var host = AppDelegate.shared
    @FocusState private var screenFocused: Bool
    @State private var optionMultiTouchActive = false
    @State private var pinchActive = false

    /// Violet's Home, as the app read it from the emulator (PhoneHome.png)
    static let home: NSImage? = Bundle.main.image(forResource: "PhoneHome")

    var body: some View {
        GeometryReader { g in
            let h = max(13, min(g.size.height, (g.size.width - 12) / 0.45 + 12))
            let w = (h - 12) * 0.45 + 12
            ZStack {
                RoundedRectangle(cornerRadius: w * 0.13, style: .continuous).fill(Color(white: 0.06))
                    .overlay(
                        RoundedRectangle(cornerRadius: w * 0.13, style: .continuous)
                            .strokeBorder(screenFocused ? Violet.live : Violet.line, lineWidth: screenFocused ? 1.5 : 1)
                    )
                ZStack {
                    Color(white: 0.09)
                    if phoneTwin.awaitingHandsetMirror || host.requiresPhysicalPhoneSelection {
                        HandsetMirrorPending(scope: accessibilityScope)
                    } else if emulator.state == .running || emulator.frame != nil {
                        EmulatorSurfaceView(emulator: emulator)
                            .gesture(DragGesture(minimumDistance: 0, coordinateSpace: .local)
                                .onChanged { v in
                                    screenFocused = true
                                    let nx = max(0.0, min(1.0, Double(v.location.x / (w - 12))))
                                    let ny = max(0.0, min(1.0, Double(v.location.y / (h - 12))))
                                    let px = Int((nx * Double(Emulator.width)).rounded())
                                    let py = Int((ny * Double(Emulator.height)).rounded())
                                    if NSEvent.modifierFlags.contains(.option), emulator.ramInspector.shmRing.isDisplayReady {
                                        let st: UInt8 = optionMultiTouchActive ? 2 : 1
                                        optionMultiTouchActive = true
                                        _ = emulator.sendMultiTouch(contacts: [
                                            ShmTouchContact(x: px, y: py, slotId: 0, state: st),
                                            ShmTouchContact(x: 719 - px, y: 1599 - py, slotId: 1, state: st),
                                        ])
                                    } else {
                                        optionMultiTouchActive = false
                                        emulator.touch(x: nx, y: ny, down: true)
                                    }
                                }
                                .onEnded { v in
                                    let nx = max(0.0, min(1.0, Double(v.location.x / (w - 12))))
                                    let ny = max(0.0, min(1.0, Double(v.location.y / (h - 12))))
                                    let px = Int((nx * Double(Emulator.width)).rounded())
                                    let py = Int((ny * Double(Emulator.height)).rounded())
                                    if optionMultiTouchActive {
                                        optionMultiTouchActive = false
                                        _ = emulator.sendMultiTouch(contacts: [
                                            ShmTouchContact(x: px, y: py, slotId: 0, state: 3),
                                            ShmTouchContact(x: 719 - px, y: 1599 - py, slotId: 1, state: 3),
                                        ], resetAll: true)
                                    } else {
                                        emulator.touch(x: 0, y: 0, down: false)
                                    }
                                })
                            .simultaneousGesture(MagnifyGesture()
                                .onChanged { v in
                                    guard emulator.ramInspector.shmRing.isDisplayReady else { return }
                                    let st: UInt8 = pinchActive ? 2 : 1
                                    pinchActive = true
                                    let dy = max(60, min(680, Int(220.0 * v.magnification)))
                                    _ = emulator.sendMultiTouch(contacts: [
                                        ShmTouchContact(x: 360, y: 800 - dy, slotId: 0, state: st),
                                        ShmTouchContact(x: 360, y: 800 + dy, slotId: 1, state: st),
                                    ])
                                }
                                .onEnded { _ in
                                    pinchActive = false
                                    _ = emulator.sendMultiTouch(contacts: [], resetAll: true)
                                })
                    } else if still, let home = Self.home {
                        Image(nsImage: home).resizable().interpolation(.high)
                    } else {
                        ZStack {
                            if let home = Self.home { Image(nsImage: home).resizable().interpolation(.high).opacity(0.16) }
                            idle.padding(18)
                        }
                    }
                }
                .frame(width: w - 12, height: h - 12)
                .clipShape(RoundedRectangle(cornerRadius: w * 0.11, style: .continuous))
                .accessibilityIdentifier("emulator.screen")
            }
            .frame(width: w, height: h)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .focusable(true)
            .focusEffectDisabled()
            .focused($screenFocused)
            .onKeyPress { press in
                guard !phoneTwin.awaitingHandsetMirror, !host.requiresPhysicalPhoneSelection,
                      emulator.state == .running, emulator.ramInspector.shmRing.isGuestReady else { return .ignored }
                guard press.modifiers.isDisjoint(with: [.command, .control]) else { return .ignored }
                // Some Mac keyboards report forward Delete as a private function-key scalar.
                // Violet's text fields expose one delete operation (Backspace).
                if [0x08, 0x7F, 0xF728].contains(press.key.character.unicodeScalars.first?.value ?? 0) ||
                    [0x08, 0x7F, 0xF728].contains(press.characters.unicodeScalars.first?.value ?? 0) {
                    emulator.sendKeyAsync(EmulatorShmRing.keyHidBase | 0x2a)
                    return .handled
                }
                switch press.key {
                case .return:
                    emulator.sendKeyAsync(EmulatorShmRing.keyHidBase | 0x28)
                    return .handled
                case .delete:
                    emulator.sendKeyAsync(EmulatorShmRing.keyHidBase | 0x2a)
                    return .handled
                case .tab:
                    emulator.sendKeyAsync(EmulatorShmRing.keyHidBase | 0x2b)
                    return .handled
                case .escape:
                    emulator.sendKeyAsync(EmulatorShmRing.keyHidBase | 0x29)
                    return .handled
                case .rightArrow:
                    emulator.sendKeyAsync(EmulatorShmRing.keyHidBase | 0x4f)
                    return .handled
                case .leftArrow:
                    emulator.sendKeyAsync(EmulatorShmRing.keyHidBase | 0x50)
                    return .handled
                case .downArrow:
                    emulator.sendKeyAsync(EmulatorShmRing.keyHidBase | 0x51)
                    return .handled
                case .upArrow:
                    emulator.sendKeyAsync(EmulatorShmRing.keyHidBase | 0x52)
                    return .handled
                default:
                    if !press.characters.isEmpty, !press.characters.unicodeScalars.contains(where: {
                        CharacterSet.controlCharacters.contains($0) || (0xF700...0xF8FF).contains($0.value)
                    }) {
                        emulator.sendTextAsync(press.characters)
                        return .handled
                    }
                    return .ignored
                }
            }
        }
    }

    /// the dark screen before the emulator shows its own
    @ViewBuilder private var idle: some View {
        VStack(spacing: 14) {
            switch emulator.state {
            case .starting:
                AgentRing(mode: .load, colour: .white).frame(width: 64, height: 64)
                Text("Starting VioletOS").font(Violet.text(13)).foregroundStyle(.white.opacity(0.7))
            case .missing:
                if AppDelegate.shared.hasLocalCheckout {
                    Text("This checkout has no emulator built. Build it once (a few minutes), or choose a VioletOS folder that has one.")
                        .font(Violet.text(12.5)).foregroundStyle(.white.opacity(0.7)).multilineTextAlignment(.center)
                    Button("Build the emulator") { emulator.build() }.buttonStyle(Pill(kind: .raised, height: 32))
                    Button("Choose a folder…") { emulator.choose() }.buttonStyle(Pill(height: 32)).environment(\.colorScheme, .dark)
                } else {
                    Text("The optional local emulator needs a VioletOS source folder with the emulator built. Choose that folder, or pair a VioletOS phone.")
                        .font(Violet.text(12.5)).foregroundStyle(.white.opacity(0.7)).multilineTextAlignment(.center)
                    Button("Choose a folder…") { emulator.choose() }.buttonStyle(Pill(kind: .raised, height: 32))
                }
            case .failed(let why):
                Text(why).font(Violet.text(12)).foregroundStyle(.white.opacity(0.6)).multilineTextAlignment(.center).lineLimit(5)
                Button("Try Again") { emulator.start() }.buttonStyle(Pill(kind: .raised, height: 32))
            default:
                Text("Try apps here before sending them to your phone.")
                    .font(Violet.text(12.5)).foregroundStyle(.white.opacity(0.7)).multilineTextAlignment(.center)
                Button("Start Preview") { emulator.start() }.buttonStyle(Pill(kind: .raised, height: 32))
                    .accessibilityIdentifier("emulator.idle.start")
            }
        }
        .environment(\.colorScheme, .dark)
    }
}

private struct ShowPhoneKey: EnvironmentKey { static let defaultValue: () -> Void = {} }
extension EnvironmentValues {
    /// opens the phone panel on the right
    var showPhone: () -> Void {
        get { self[ShowPhoneKey.self] }
        set { self[ShowPhoneKey.self] = newValue }
    }
}

extension Emulator: PhoneTwinPreviewApplier {
    func waitUntilPreviewReady() async -> Bool {
        if ramInspector.isAttached && ramInspector.shmRing.isGuestReady { return true }
        // Wait briefly for QEMU to finish booting VSHM rather than silently dropping the delta.
        for _ in 0..<48 {
            try? await Task.sleep(nanoseconds: 250_000_000)
            if ramInspector.isAttached && ramInspector.shmRing.isGuestReady { return true }
        }
        return false
    }

    func applyTwinDelta(
        addedOrUpdatedApps: [TwinAppApplyItem],
        removedAppNames: [String],
        preservingDrafts: Set<String>,
        prefsFileURL: URL?,
        clearPrefs: Bool
    ) async throws {
        guard await waitUntilPreviewReady() else {
            throw PhoneTwinError.applyFailed("Preview emulator VSHM is not ready yet.")
        }
        // The installed catalog may already have lost a draft title after a manual replace.
        // The promotion owns its display name. The guest inventory confirms it still exists.
        let draftTitles = await MainActor.run {
            AppDelegate.shared.promotionService.activePromotions
                .filter { $0.kind == .app && preservingDrafts.contains($0.targetName) }
                .reduce(into: [String: String]()) { $0[$1.targetName] = $1.title }
        }
        let allPersisted: Bool = try await Task.detached(priority: .userInitiated) { [ramInspector] in
            let metadataNames: Set<String> = [".home", ".manifests"]
            let regularRemovals = removedAppNames.filter { !metadataNames.contains($0) }
            let metadataRemovals = removedAppNames.filter { metadataNames.contains($0) }
            let regularApps = addedOrUpdatedApps.filter { !metadataNames.contains($0.name) }
            let metadataFiles = addedOrUpdatedApps.filter { metadataNames.contains($0.name) }
            // Capture titles before installing phone apps, which also updates Home.
            var drafts: [String: String] = [:]
            if !preservingDrafts.isEmpty && metadataFiles.contains(where: { $0.name == ".home" }) {
                let inventory = ramInspector.shmRing.listApps()
                guard inventory.ok, let rows = inventory.json?["apps"] as? [[String: Any]] else {
                    throw PhoneTwinError.applyFailed("Could not check installed Preview drafts.")
                }
                for row in rows {
                    if let name = row["name"] as? String, preservingDrafts.contains(name) {
                        drafts[name] = draftTitles[name] ?? (row["title"] as? String) ?? name
                    }
                }
            }
            var persistedAll = true

            for name in regularRemovals {
                _ = ramInspector.shmRing.uninstallApp(name: name)
            }
            for item in regularApps {
                let data = try Data(contentsOf: item.fileURL)
                // Phone Twin mirrors unpacked /apps/<name> entries (raw ELFs or #! scripts).
                // Only route through the VBDL1 bundle installer if the payload actually starts with "VBDL1".
                let isVBundle = data.count >= 5
                    && data[0] == 0x56 && data[1] == 0x42 && data[2] == 0x44
                    && data[3] == 0x4C && data[4] == 0x31
                let res = ramInspector.shmRing.installArtifact(name: item.name, title: item.name, data: data, rawELF: !isVBundle)
                if !res.ok {
                    throw PhoneTwinError.applyFailed(res.errorMessage ?? "Failed to install mirrored app '\(item.name)' into Preview.")
                }
                if (res.json?["persisted"] as? Bool) != true {
                    persistedAll = false
                }
            }
            // Apply `/apps/.home` and `/apps/.manifests` AFTER installing app binaries so exact
            // tile order and display-name casing from the phone are preserved verbatim.
            for item in metadataFiles {
                let raw = try Data(contentsOf: item.fileURL)
                let data = item.name == ".home" ? try TwinPreviewDirtyScope.homeCatalog(raw, installedDrafts: drafts) : raw
                let res = ramInspector.shmRing.installArtifact(name: item.name, title: item.name, data: data, rawELF: true)
                if !res.ok {
                    throw PhoneTwinError.applyFailed(res.errorMessage ?? "Failed to apply mirrored '\(item.path)' into Preview.")
                }
                if (res.json?["persisted"] as? Bool) != true {
                    persistedAll = false
                }
            }
            for name in metadataRemovals {
                _ = ramInspector.shmRing.uninstallApp(name: name)
            }
            if prefsFileURL != nil || clearPrefs {
                let prefsData = try prefsFileURL.map { try Data(contentsOf: $0) } ?? Data()
                let res = ramInspector.shmRing.pushData(relativePath: "twin_prefs.blob", data: prefsData)
                if !res.ok {
                    throw PhoneTwinError.applyFailed(res.errorMessage ?? "Failed to push mirrored prefs blob into Preview.")
                }

            }
            return persistedAll
        }.value
        await MainActor.run {
            self.lastTwinApplyAllPersisted = allPersisted
            self.twinAppliedLaunchGeneration = self.currentLaunchGeneration()
        }
    }

    func readPersistedTwinDiskState() async -> TwinDiskState? {
        guard ramInspector.isAttached && ramInspector.shmRing.isGuestReady else { return nil }
        return await Task.detached(priority: .userInitiated) { [ramInspector] in
            let res = ramInspector.shmRing.readData(relativePath: "twin_disk_state.json", maxLen: 4096)
            guard res.ok, !res.data.isEmpty else { return nil }
            return try? JSONDecoder().decode(TwinDiskState.self, from: res.data)
        }.value
    }

    func writePersistedTwinDiskState(_ state: TwinDiskState?) async {
        let shouldPersist = await MainActor.run { self.lastTwinApplyAllPersisted }
        guard ramInspector.isAttached && ramInspector.shmRing.isGuestReady else { return }
        await Task.detached(priority: .userInitiated) { [ramInspector] in
            if let state, shouldPersist, let data = try? JSONEncoder().encode(state) {
                _ = ramInspector.shmRing.pushData(relativePath: "twin_disk_state.json", data: data)
            } else {
                _ = ramInspector.shmRing.pushData(relativePath: "twin_disk_state.json", data: Data())
            }
        }.value
    }

    func resetPreviewToStock(mirroredAppNames: [String]) async throws {
        let shmReady = ramInspector.isAttached && ramInspector.shmRing.isGuestReady
        if shmReady {
            try await Task.detached(priority: .userInitiated) { [ramInspector] in
                let metadataNames: Set<String> = [".home", ".manifests"]
                for name in mirroredAppNames where !metadataNames.contains(name) {
                    _ = ramInspector.shmRing.uninstallApp(name: name)
                }
                _ = ramInspector.shmRing.uninstallApp(name: ".home")
                _ = ramInspector.shmRing.uninstallApp(name: ".manifests")
                _ = ramInspector.shmRing.pushData(relativePath: "twin_disk_state.json", data: Data())
                let cleared = ramInspector.shmRing.pushData(relativePath: "twin_prefs.blob", data: Data())
                guard cleared.ok else {
                    throw PhoneTwinError.applyFailed(cleared.errorMessage ?? "Could not clear mirrored preferences.")
                }
            }.value
        }
        let running = await MainActor.run { self.on }
        _ = try await resetOS(rebootIfRunning: running)
    }
}
