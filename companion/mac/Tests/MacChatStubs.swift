// What MacChat.swift and VoiceChat.swift name from the rest of the app, as far as MacChatHost needs it. The host's
// choices and folders are real; what builds, draws, listens or opens a browser does nothing.
import Combine
import Foundation

/// Defaults kept in memory: a suite would leave a file in the person's Preferences.
final class MemoryDefaults: UserDefaults {
    private var kept: [String: Any] = [:]
    override func object(forKey key: String) -> Any? { kept[key] }
    override func data(forKey key: String) -> Data? { kept[key] as? Data }
    override func string(forKey key: String) -> String? { kept[key] as? String }
    override func set(_ value: Any?, forKey key: String) { kept[key] = value }
    override func removeObject(forKey key: String) { kept[key] = nil }
}

final class AppDelegate {
    struct Phone { let key: String }
    struct Tenant { let workspace: URL? }
    final class Onboarding { func connectedChatGPT() {} }
    struct Services { let builds = HostJobQueue() }

    static let shared = AppDelegate()
    static var home = URL(fileURLWithPath: "/nonexistent")

    let modelChoices = ModelChoices(defaults: MemoryDefaults())
    let onboarding = Onboarding()
    let buildServices = Services()
    let tenants: [String: Tenant] = [:]
    var codexHome: URL { Self.home }
    var support: URL { Self.home }
    var repo: URL { Self.home }
    var workspaceTemplate: URL { Self.home }
    var effectiveLocalRepo: URL? { nil }
    var shownPhone: Phone? { nil }
    var emulatorTenant: Tenant? { nil }
    var emulatorPhone: Phone? { nil }
    func log(_ line: String) {}
    func chatGPTConnected(_ account: ChatGPTAccount, client: String?) { modelChoices.signedIn(account, client: client) }
    func chatGPTDidSignOut() {}
    func chatGPTDidSignIn(home: URL) {}
    func antigravityConnected(_ account: ChatGPTAccount, client: String?) { modelChoices.antigravitySignedIn(account, client: client) }
    func antigravityDidSignOut() {}
    func antigravityDidSignIn() {}
}

struct CapabilityExecutionContext {
    enum Caller { case macChat }
    var caller: Caller
    var supportDirectory: URL
    var activeWorkspace: URL?
    var localRepo: URL?
    var activePhoneKey: String?
    var isEmulatorTarget: Bool
}
final class Emulator {
    final class Coordinator {
        func executeCodexTool(name: String, arguments: [String: Any], context: CapabilityExecutionContext) async -> [String: Any] { [:] }
    }
    static let shared = Emulator()
    let coordinator = Coordinator()
    var osWorkspaceURL: URL? { nil }
    var supportDirectory: URL { AppDelegate.home }
}
final class HermeticToolchain {
    struct Workspace { func ensureSeeded() throws {} }
    static let shared = HermeticToolchain()
    let osWorkspace = Workspace()
}
enum CapabilityCatalog { enum Audience { case macChat }; static func codexTools(for: Audience) -> [[String: Any]] { [] } }
enum CapabilityPathValidator { static func validateAppName(_ name: String) throws -> String { name } }
enum AgentSetupTool { static func withoutChariot(_ e: [String: String]) -> [String: String] { e } }
enum ChatGPTFixture { case signedOut, signedIn, succeeds, cancels, fails, missing
    static func from(_ e: [String: String]) -> ChatGPTFixture? { nil }
}
enum MacAppBuild {
    struct Built { var ok = false; var path: String?; var error = "" }
    static func run(_ name: String, in folder: URL) async -> Built { Built() }
}
enum AppBuildDeployPipeline {
    struct Synced { let binaryURL: URL }
    static func syncBuiltAppToWorkspace(name: String, from: URL, to: URL, builtBinaryURL: URL?) async throws -> Synced { Synced(binaryURL: from) }
}
struct BuildCardState {
    enum Status { case queued, running, done, failed, stopped }
    var title: String, status: Status, position: Double, detail: String, steps: [String]
    var seconds: Double?, started: Date?, canStop = false, retryLabel: String?
    var code: String?, installed = true, appName: String?, file: URL?, deviceID: String?
    var macPlan = false
}
struct ConversationItem {
    enum Kind {
        case message(user: Bool, text: String, linkURL: String?, linkLabel: String?)
        case build(BuildCardState), proposal(title: String, brief: String), plan([String])
    }
    let id: String, at: Date, kind: Kind
    var saidAt: Date? = nil
}

/// Ears without a microphone.
final class Dictation: ObservableObject {
    @Published var listening = false
    @Published var text = ""
    @Published var problem: String?
    func start() { text = ""; listening = true }
    func cancel() { text = ""; listening = false }
    func pretend(_ said: String) { text = said }
}
