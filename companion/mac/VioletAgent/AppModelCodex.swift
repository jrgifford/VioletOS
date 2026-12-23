// Phone apps' questions answered by Codex (AppModel.swift): the builder's
// ChatGPT sign-in, or its local provider.
import Foundation

/// A phone app receives one answer from its input alone. Pin the app server's
/// permissions and check its effective configuration before submitting that input.
enum AppQuestionPermissions {
    static let id = "violet_phone_app"
    static let failure = "Codex could not isolate the app's question."
    static let disabledFeatures = ["shell_tool", "view_image", "apps", "plugins", "multi_agent", "memories", "hooks",
                                   "browser_use", "computer_use", "image_generation", "code_mode", "skill_search",
                                   "goals", "default_mode_request_user_input"]
    static let arguments = ["--strict-config", "-c", "default_permissions=\"violet_phone_app\"",
                            "-c", "permissions.violet_phone_app={ filesystem = { \":root\" = \"deny\" }, network = { enabled = false } }",
                            "-c", "project_doc_max_bytes=0", "-c", "web_search=\"disabled\"",
                            "-c", "features.skip_host_skill_discovery=true"]
        + disabledFeatures.flatMap { ["-c", "features.\($0)=false"] }

    static let execution: [String: Any] = ["permissions": id, "environments": [], "runtimeWorkspaceRoots": []]

    static func verified(_ config: [String: Any]) -> Bool {
        func setFields(_ value: Any?) -> [String: Any] {
            ((value as? [String: Any]) ?? [:]).filter { !($0.value is NSNull) }
        }
        let fields = setFields(config)
        let profiles = setFields(fields["permissions"])
        let profile = setFields(profiles[id])
        let servers = setFields(fields["mcp_servers"])
        let features = setFields(fields["features"])
        return fields["default_permissions"] as? String == id
            && fields["sandbox_mode"] == nil && fields["sandbox_workspace_write"] == nil && fields["profile"] == nil
            && Set(profile.keys) == ["filesystem", "network"]
            && setFields(profile["filesystem"]) as? [String: String] == [":root": "deny"]
            && setFields(profile["network"]) as? [String: Bool] == ["enabled": false]
            && fields["instructions"] == nil && fields["model_instructions_file"] == nil
            && fields["project_doc_max_bytes"] as? Int == 0 && fields["web_search"] as? String == "disabled"
            && servers.values.allSatisfy { setFields($0)["enabled"] as? Bool == false }
            && features["skip_host_skill_discovery"] as? Bool == true
            && disabledFeatures.allSatisfy { features[$0] as? Bool == false }
    }
}

/// Cloud agent session (`Codex` or `Antigravity`) in a process of its own, with an isolated session per question.
final class CodexAnswerer: AppAnswerer {
    private let session: any CloudAgentSession
    private let serviceName: String
    private var ready = false
    private var waiting: (id: UUID, run: () -> Void)?
    private var failed: String?
    var label: String { "\(serviceName) (\(session.model))" }

    convenience init(login: CodexLogin, workspace: URL, log: @escaping (String) -> Void) {
        try? FileManager.default.createDirectory(at: workspace, withIntermediateDirectories: true)
        let codex = Codex("apps", workspace: workspace, instructions: AppModelText.instructions, tools: [], sandbox: "read-only", effort: "low")
        self.init(session: codex, serviceName: "Codex", log: log) { ready in
            codex.start(login: login, account: { _ in }, ready: ready)
        }
    }

    init(session: any CloudAgentSession, serviceName: String, log: @escaping (String) -> Void,
         start: (@escaping (String?) -> Void) -> Void) {
        self.session = session
        self.serviceName = serviceName
        session.onLog = log
        session.onStop = { [weak self] in
            self?.ready = false
            self?.failed = "\(serviceName) stopped."
        }
        start { [weak self] error in
            guard let self else { return }
            self.ready = error == nil
            self.failed = error
            let next = self.waiting
            self.waiting = nil
            next?.run()
        }
    }

    func answer(_ q: AppQuestion, done: @escaping (Result<String, AppModelError>) -> Void) -> () -> Void {
        let id = UUID()
        var cancelled = false
        var cancelAsk: (() -> Void)?
        let run = { [weak self] in
            guard let self, !cancelled else { return }
            guard self.ready else {
                return done(.failure(AppModelError(code: "unavailable", message: self.failed ?? "\(self.serviceName) is not ready.")))
            }
            var input: [[String: Any]] = [["type": "text", "text": AppModelText.system(q) + "\n\n---\n\n" + q.prompt]]
            for image in q.images {
                input.append(["type": "image", "url": "data:\(image.mime);base64,\(image.data.base64EncodedString())"])
            }
            let schema = q.schema.flatMap { AppModelText.strict($0) ? $0 : nil }
            cancelAsk = self.session.ask(input, schema: schema) { text, error in
                guard !cancelled else { return }
                if let text { done(.success(text)) } else { done(.failure(AppModelError(code: "failed", message: error ?? "\(self.serviceName) did not answer."))) }
            }
        }
        if ready || failed != nil { run() } else { waiting = (id, run) }
        return { [weak self] in
            cancelled = true
            if self?.waiting?.id == id { self?.waiting = nil }
            cancelAsk?()
        }
    }

    func stop() { session.stop() }
}
